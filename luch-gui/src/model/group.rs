//! Several receivers in step (`MirrorGroup`, docs/dbus.md). luchd makes one stream for all of them: stopping any
//! member stops the group, and silencing one silences all. Each member still has its own show in the model, read from
//! its own `Stats`, whose `group` part is the same for every member.

use std::collections::BTreeMap;

use super::{After, Model, Show};
use crate::{
    messages::{Command, GroupRequest, Request},
    pairing::refusal,
    receivers::Receiver,
    stats::{Group, Stats},
};

/// What a receiver plays in a group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Both,
    Picture,
    Sound,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Both, Role::Picture, Role::Sound];

    /// The word luchd takes.
    pub fn wire(self) -> &'static str {
        match self {
            Role::Both => "both",
            Role::Picture => "video",
            Role::Sound => "audio",
        }
    }

    pub fn parse(word: &str) -> Role {
        match word {
            "video" => Role::Picture,
            "audio" => Role::Sound,
            _ => Role::Both,
        }
    }
}

/// What the person picks before a group starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    /// The receivers ticked, with what each plays.
    pub roles: BTreeMap<String, Role>,
    /// Everyone at the same delay (`watch`), not the picture as fast as alone (`interactive`).
    pub together: bool,
}

impl Choice {
    /// The `MirrorGroup` call: the receivers in the order of the list, those with a picture first (luchd takes the
    /// first one's picture). Only sound everywhere is a group of sound only. `None` with fewer than two.
    pub fn plan(&self, order: &[String], source: &str) -> Option<GroupRequest> {
        let ticked: Vec<(&String, Role)> = order
            .iter()
            .filter_map(|id| self.roles.get(id).map(|role| (id, *role)))
            .collect();
        if ticked.len() < 2 {
            return None;
        }
        let (mut first, rest): (Vec<_>, Vec<_>) = ticked
            .into_iter()
            .partition(|(_, role)| *role != Role::Sound);
        let source = if first.is_empty() { "audio" } else { source };
        first.extend(rest);
        Some(GroupRequest {
            ids: first.iter().map(|(id, _)| (*id).clone()).collect(),
            roles: first.iter().map(|(_, role)| role.wire().into()).collect(),
            source: source.into(),
            mode: if self.together {
                "watch"
            } else {
                "interactive"
            }
            .into(),
        })
    }
}

/// A group call luchd refused, in its words.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupError {
    Start(String),
    Add(String),
    Remove(String),
}

impl GroupError {
    pub fn why(&self) -> &str {
        match self {
            GroupError::Start(why) | GroupError::Add(why) | GroupError::Remove(why) => why,
        }
    }
}

/// What a refusal means, for words a person understands; with the receiver's name where luchd gave it.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// Its Luch is too old to play in step.
    Old(String),
    /// It shows something else.
    Busy(String),
    /// It cannot decode the group's picture.
    Picture(String),
    Other,
}

impl Model {
    /// Every group playing now, in the order of the list. Members the person is taking out are left out already.
    pub fn groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        for r in &self.receivers {
            let Some(g) = self.group_of(&r.id) else {
                continue;
            };
            if groups.iter().all(|other| other.id != g.id) {
                let mut g = g.clone();
                g.members.retain(|m| !self.removing.contains(&m.id));
                groups.push(g);
            }
        }
        groups
    }

    /// The group a receiver plays in now.
    pub fn group_of(&self, id: &str) -> Option<&Group> {
        match self.shows.get(id) {
            Some(Show::Showing(Stats { group, .. })) => group.as_ref(),
            _ => None,
        }
    }

    /// A group asked for here that has not started playing yet.
    pub fn starting_group(&self) -> Option<&GroupRequest> {
        self.receivers.iter().find_map(|r| {
            let request = self.group_requests.get(&r.id)?;
            let on_its_way = match self.shows.get(&r.id)? {
                Show::Starting { .. } | Show::Waiting | Show::Ending(_) => true,
                Show::Showing(stats) => stats.group.is_none(),
                _ => false,
            };
            on_its_way.then_some(request)
        })
    }

    /// The receivers a show runs on together with this one, this one too.
    pub(super) fn together_with(&self, id: &str) -> Vec<String> {
        let mut ids = vec![id.to_string()];
        let others = match (self.group_of(id), self.group_requests.get(id)) {
            (Some(g), _) => g.members.iter().map(|m| m.id.clone()).collect(),
            (None, Some(request)) => request.ids.clone(),
            (None, None) => Vec::new(),
        };
        for other in others {
            let shown = !matches!(self.shows.get(&other), None | Some(Show::Failed(_)));
            if shown && !ids.contains(&other) {
                ids.push(other);
            }
        }
        ids
    }

    /// The person asked for a group.
    pub fn start_group(&mut self, request: GroupRequest) -> Vec<Command> {
        self.group_error = None;
        self.left.clear();
        for id in &request.ids {
            self.shows
                .insert(id.clone(), Show::Starting { since: None });
            let single = Request {
                id: id.clone(),
                source: request.source.clone(),
                size: None,
            };
            self.requests.insert(id.clone(), single);
            self.group_requests.insert(id.clone(), request.clone());
        }
        vec![Command::MirrorGroup(request)]
    }

    pub(super) fn group_mirrored(
        &mut self,
        ids: &[String],
        answer: Result<(), String>,
        now: std::time::Instant,
    ) -> Vec<Command> {
        let Some((first, rest)) = ids.split_first() else {
            return Vec::new();
        };
        let request = self.group_requests.get(first).cloned();
        match answer {
            Ok(()) => {
                // Given up while luchd was connecting: the first one stops them all.
                let commands = self.mirrored(first, Ok(()), now);
                for id in rest {
                    match self.shows.get_mut(id) {
                        Some(show @ Show::Starting { since: None }) => {
                            *show = Show::Starting { since: Some(now) }
                        }
                        Some(show @ Show::Stopping { pending: true }) => {
                            *show = Show::Stopping { pending: false }
                        }
                        _ => {}
                    }
                }
                commands
            }
            Err(why) => {
                let asked = ids
                    .iter()
                    .any(|id| matches!(self.shows.get(id), Some(Show::Starting { .. })));
                for id in ids {
                    if matches!(
                        self.shows.get(id),
                        Some(Show::Starting { .. } | Show::Stopping { pending: true })
                    ) {
                        self.shows.remove(id);
                    }
                    self.group_requests.remove(id);
                    self.requests.remove(id);
                }
                if !asked {
                    return Vec::new();
                }
                match (refusal(&why), request) {
                    (Some((id, step)), Some(request)) => {
                        self.ask_pairing(id, step, After::Group(request))
                    }
                    _ => self.group_error = Some(GroupError::Start(why)),
                }
                Vec::new()
            }
        }
    }

    /// Puts another receiver into the group `member` plays in.
    pub fn add_to_group(&mut self, member: &str, id: &str, role: &str) -> Vec<Command> {
        self.group_error = None;
        self.joining.insert(id.into(), (member.into(), role.into()));
        vec![Command::AddToGroup {
            member: member.into(),
            id: id.into(),
            role: role.into(),
        }]
    }

    /// Receivers on their way into a group.
    pub fn joining(&self) -> impl Iterator<Item = &String> {
        self.joining.keys()
    }

    /// `AddToGroup` answered. Once it plays, luchd's list says so.
    pub(super) fn joined(&mut self, id: &str, answer: Result<(), String>) {
        let Some((member, role)) = self.joining.remove(id) else {
            return;
        };
        if let Err(why) = answer {
            match refusal(&why) {
                Some((pair, step)) => {
                    let then = After::Join {
                        member,
                        id: id.into(),
                        role,
                    };
                    self.ask_pairing(pair, step, then);
                }
                None => self.group_error = Some(GroupError::Add(why)),
            }
        }
    }

    /// Takes a receiver out of its group; the others play on.
    pub fn remove_from_group(&mut self, id: &str) -> Vec<Command> {
        self.group_error = None;
        self.removing.insert(id.into());
        vec![Command::RemoveFromGroup(id.into())]
    }

    pub(super) fn removed(&mut self, id: &str, answer: Result<(), String>) {
        if let Err(why) = answer {
            self.removing.remove(id);
            self.group_error = Some(GroupError::Remove(why));
        }
    }

    /// A member's correction (`local`: this computer), shown at once; the next numbers confirm it.
    pub fn set_offset(&mut self, id: &str, ms: i32) -> Vec<Command> {
        for show in self.shows.values_mut() {
            let Show::Showing(Stats { group: Some(g), .. }) = show else {
                continue;
            };
            if id == "local" {
                if let Some(local) = &mut g.local {
                    local.offset_ms = ms;
                }
            }
            for m in g.members.iter_mut().filter(|m| m.id == id) {
                m.offset_ms = ms;
            }
        }
        vec![Command::SetOffset(id.into(), ms)]
    }

    /// Before luchd's new list goes in: members it no longer lists as playing, while others of their group still
    /// play, left by themselves (or were taken out here, which is no news).
    pub(super) fn note_leavers(&mut self, receivers: &[Receiver]) {
        let playing = |id: &str| receivers.iter().any(|r| r.id == id && r.mirroring);
        for (id, show) in &self.shows {
            let Show::Showing(Stats { group: Some(g), .. }) = show else {
                continue;
            };
            if playing(id) || self.removing.contains(id) {
                continue;
            }
            let others_play = g.members.iter().any(|m| &m.id != id && playing(&m.id));
            let name = g.members.iter().find(|m| &m.id == id).map(|m| &m.name);
            if let (true, Some(name)) = (others_play, name) {
                if !self.left.contains(name) {
                    self.left.push(name.clone());
                }
            }
        }
        self.removing.retain(|id| playing(id));
    }

    /// What luchd's refusal means, and of which receiver.
    pub fn refusal(&self, why: &str) -> Refusal {
        let name = self
            .receivers
            .iter()
            .map(|r| r.name.clone())
            .filter(|name| !name.is_empty() && why.starts_with(name.as_str()))
            .max_by_key(String::len);
        let Some(name) = name else {
            return Refusal::Other;
        };
        // luchd's words (main.rs, mirror.rs).
        if why.contains("cannot play in step") {
            Refusal::Old(name)
        } else if why.contains("is playing already") {
            Refusal::Busy(name)
        } else if why.contains("cannot decode") {
            Refusal::Picture(name)
        } else {
            Refusal::Other
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::{messages::Event, pairing::Step};

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn choice(roles: &[(&str, Role)], together: bool) -> Choice {
        Choice {
            roles: roles.iter().map(|(id, r)| (id.to_string(), *r)).collect(),
            together,
        }
    }

    #[test]
    fn the_picture_leads_and_two_are_needed() {
        let order = ids(&["den", "tv", "kitchen"]);
        let c = choice(&[("den", Role::Sound), ("tv", Role::Both)], false);
        assert_eq!(
            c.plan(&order, "fast"),
            Some(GroupRequest {
                ids: ids(&["tv", "den"]),
                roles: ids(&["both", "audio"]),
                source: "fast".into(),
                mode: "interactive".into(),
            })
        );
        assert_eq!(
            choice(&[("tv", Role::Both)], false).plan(&order, "fast"),
            None
        );
        // A receiver no longer listed does not count.
        let gone = choice(&[("tv", Role::Both), ("attic", Role::Sound)], false);
        assert_eq!(gone.plan(&order, "fast"), None);
    }

    #[test]
    fn sound_everywhere_is_a_group_of_sound_only() {
        let order = ids(&["den", "kitchen"]);
        let c = choice(&[("den", Role::Sound), ("kitchen", Role::Sound)], true);
        let plan = c.plan(&order, "fast").unwrap();
        assert_eq!(
            (plan.source.as_str(), plan.mode.as_str()),
            ("audio", "watch")
        );
        assert_eq!(plan.roles, ids(&["audio", "audio"]));
    }

    fn receiver(id: &str, mirroring: bool) -> Receiver {
        Receiver {
            id: id.into(),
            name: format!("{id} name"),
            mirroring,
            ..Receiver::default()
        }
    }

    fn request() -> GroupRequest {
        GroupRequest {
            ids: ids(&["tv", "den"]),
            roles: ids(&["both", "audio"]),
            source: "fast".into(),
            mode: "watch".into(),
        }
    }

    fn group_stats(members: &[&str]) -> Stats {
        let members: Vec<String> = members
            .iter()
            .map(|id| format!(r#"{{"id":"{id}","name":"{id} name","role":"both","offset_ms":0}}"#))
            .collect();
        Stats::parse(&format!(
            r#"{{"sender":{{"fps":60}},"group":{{"id":"g","mode":"watch","members":[{}],
                "local":{{"in_step":true,"playing":true,"offset_ms":0}}}}}}"#,
            members.join(",")
        ))
    }

    /// A group of `tv` and `den` playing, started here.
    fn playing() -> Model {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(vec![receiver("tv", false), receiver("den", false)], t);
        m.start_group(request());
        m.apply(Event::GroupMirrored(ids(&["tv", "den"]), Ok(())), t);
        m.listed(vec![receiver("tv", true), receiver("den", true)], t);
        for id in ["tv", "den"] {
            m.stats(id, group_stats(&["tv", "den"]), t);
        }
        m
    }

    #[test]
    fn a_group_starts_on_every_member() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(vec![receiver("tv", false), receiver("den", false)], t);
        assert_eq!(m.start_group(request()), [Command::MirrorGroup(request())]);
        assert_eq!(m.starting_group(), Some(&request()));
        m.apply(Event::GroupMirrored(ids(&["tv", "den"]), Ok(())), t);
        assert_eq!(m.show("den"), Some(&Show::Starting { since: Some(t) }));
        m.stats("tv", Stats::parse(r#"{"sender":{"fps":60}}"#), t);
        assert_eq!(
            m.starting_group(),
            Some(&request()),
            "until it plays as a group"
        );
        let m = playing();
        assert_eq!(m.starting_group(), None);
        assert_eq!(m.groups().len(), 1);
        assert_eq!(m.group_of("den").map(|g| g.members.len()), Some(2));
    }

    #[test]
    fn a_group_already_playing_is_learnt_from_its_numbers() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(vec![receiver("tv", true), receiver("den", true)], t);
        m.stats("tv", group_stats(&["tv", "den"]), t);
        assert_eq!(m.groups()[0].id, "g");
        assert_eq!(m.starting_group(), None);
    }

    #[test]
    fn one_stop_ends_the_group_and_one_mute_silences_it() {
        let mut m = playing();
        assert_eq!(m.stop("den"), [Command::Stop("den".into())]);
        assert_eq!(m.show("tv"), Some(&Show::Stopping { pending: false }));
        assert_eq!(m.show("den"), Some(&Show::Stopping { pending: false }));

        let mut m = playing();
        assert_eq!(m.hush("tv", true), [Command::MuteShow("tv".into(), true)]);
        assert!(matches!(m.show("den"), Some(Show::Showing(s)) if s.muted));
    }

    #[test]
    fn a_group_given_up_while_connecting_is_stopped_once() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.start_group(request());
        m.stop("den");
        assert_eq!(m.show("tv"), Some(&Show::Stopping { pending: true }));
        let answer = Event::GroupMirrored(ids(&["tv", "den"]), Ok(()));
        assert_eq!(m.apply(answer, t), [Command::Stop("tv".into())]);
        assert_eq!(m.show("den"), Some(&Show::Stopping { pending: false }));
    }

    #[test]
    fn a_refused_group_says_why_once_and_not_on_the_cards() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.listed(vec![receiver("tv", false), receiver("den", false)], t);
        m.start_group(request());
        let why = "den name cannot play in step yet: update it";
        m.apply(
            Event::GroupMirrored(ids(&["tv", "den"]), Err(why.into())),
            t,
        );
        assert_eq!((m.show("tv"), m.show("den")), (None, None));
        assert_eq!(m.group_error, Some(GroupError::Start(why.into())));
        assert_eq!(m.refusal(why), Refusal::Old("den name".into()));
        assert_eq!(m.retry("tv"), [], "a card has nothing of it to try again");
    }

    #[test]
    fn a_group_waits_for_the_code_of_a_receiver_never_paired() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.start_group(request());
        let why = "den name asks for pairing: enter the code it shows (`luchctl pair den`)";
        m.apply(
            Event::GroupMirrored(ids(&["tv", "den"]), Err(why.into())),
            t,
        );
        assert_eq!(m.group_error, None);
        assert_eq!(
            m.pairing.as_ref().map(|p| (p.id.as_str(), &p.step)),
            Some(("den", &Step::Code))
        );
        assert_eq!(
            m.apply(Event::Paired("den".into(), Ok(())), t),
            [Command::MirrorGroup(request())]
        );
    }

    #[test]
    fn a_group_that_failed_is_tried_again_as_a_group() {
        let mut m = playing();
        let t = Instant::now();
        m.listed(vec![receiver("tv", false), receiver("den", false)], t);
        m.apply(Event::MirrorFailed("tv".into(), "pipeline".into()), t);
        m.apply(Event::MirrorFailed("den".into(), "pipeline".into()), t);
        assert_eq!(m.retry("den"), [Command::MirrorGroup(request())]);
    }

    #[test]
    fn a_receiver_joins_or_is_refused_in_words() {
        let mut m = playing();
        let t = Instant::now();
        assert_eq!(
            m.add_to_group("tv", "kitchen", "audio"),
            [Command::AddToGroup {
                member: "tv".into(),
                id: "kitchen".into(),
                role: "audio".into()
            }]
        );
        assert_eq!(m.joining().collect::<Vec<_>>(), ["kitchen"]);
        m.apply(Event::Joined("kitchen".into(), Ok(())), t);
        assert_eq!(m.joining().count(), 0);
        assert_eq!(m.group_error, None);

        m.add_to_group("tv", "attic", "both");
        let why = "attic is playing already: stop it first";
        m.apply(Event::Joined("attic".into(), Err(why.into())), t);
        assert_eq!(m.group_error, Some(GroupError::Add(why.into())));
        assert_eq!(m.refusal(why), Refusal::Other, "not on the list: no name");

        m.add_to_group("tv", "attic", "both");
        let why = "attic asks for pairing: enter the code it shows (`luchctl pair attic`)";
        m.apply(Event::Joined("attic".into(), Err(why.into())), t);
        assert_eq!(
            m.apply(Event::Paired("attic".into(), Ok(())), t),
            [Command::AddToGroup {
                member: "tv".into(),
                id: "attic".into(),
                role: "both".into()
            }]
        );
    }

    #[test]
    fn a_member_taken_out_goes_quietly_one_that_left_is_told() {
        let mut m = playing();
        let t = Instant::now();
        assert_eq!(
            m.remove_from_group("den"),
            [Command::RemoveFromGroup("den".into())]
        );
        assert_eq!(
            m.groups()[0].members.len(),
            1,
            "gone from the group at once"
        );
        m.apply(Event::Removed("den".into(), Ok(())), t);
        m.listed(vec![receiver("tv", true), receiver("den", false)], t);
        assert!(m.left.is_empty());
        assert_eq!(m.show("den"), None);

        let mut m = playing();
        m.listed(vec![receiver("tv", true), receiver("den", false)], t);
        assert_eq!(m.left, ["den name"]);
        assert_eq!(m.show("den"), None);
        assert!(m.show("tv").is_some(), "the others play on");

        // The whole group ending is no member leaving.
        let mut m = playing();
        m.listed(vec![receiver("tv", false), receiver("den", false)], t);
        assert!(m.left.is_empty());
    }

    #[test]
    fn a_refused_removal_keeps_the_member() {
        let mut m = playing();
        m.remove_from_group("den");
        m.apply(
            Event::Removed("den".into(), Err("the group ended".into())),
            Instant::now(),
        );
        assert_eq!(m.groups()[0].members.len(), 2);
        assert_eq!(
            m.group_error,
            Some(GroupError::Remove("the group ended".into()))
        );
    }

    #[test]
    fn a_correction_shows_at_once() {
        let mut m = playing();
        assert_eq!(
            m.set_offset("den", 40),
            [Command::SetOffset("den".into(), 40)]
        );
        assert_eq!(m.groups()[0].members[1].offset_ms, 40);
        m.set_offset("local", -15);
        assert_eq!(m.groups()[0].local.as_ref().unwrap().offset_ms, -15);
    }

    #[test]
    fn a_single_show_after_a_group_is_its_own() {
        let mut m = playing();
        let t = Instant::now();
        m.stop("tv");
        m.listed(vec![receiver("tv", false), receiver("den", false)], t);
        m.start(Request {
            id: "tv".into(),
            source: "fast".into(),
            size: None,
        });
        m.apply(Event::Mirrored("tv".into(), Err("no".into())), t);
        assert!(matches!(
            m.retry("tv")[..],
            [Command::Mirror(Request { .. })]
        ));
    }
}
