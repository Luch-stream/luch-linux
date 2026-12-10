//! Avahi owns service lifetimes. Resolve on announcements, once a minute, or on user request.
use super::*;
use std::collections::HashSet;
use tokio::{
    sync::{oneshot, Notify},
    task::{AbortHandle, JoinSet},
};

const REFRESH_EVERY: Duration = Duration::from_secs(60);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Service {
    iface: i32,
    proto: i32,
    name: String,
    domain: String,
}
type Answer = Result<Option<Receiver>, String>;
type Waiter = (String, oneshot::Sender<Result<Receiver, String>>);
struct Pending {
    generation: u64,
    abort: AbortHandle,
    waiters: Vec<Waiter>,
}

#[derive(Clone)]
pub struct Discovery {
    refresh: Arc<Notify>,
    requests: mpsc::Sender<Waiter>,
}
pub struct Worker {
    refresh: Arc<Notify>,
    requests: mpsc::Receiver<Waiter>,
}
impl Discovery {
    pub fn new() -> (Self, Worker) {
        let refresh = Arc::new(Notify::new());
        let (tx, rx) = mpsc::channel(8);
        (
            Self {
                refresh: refresh.clone(),
                requests: tx,
            },
            Worker {
                refresh,
                requests: rx,
            },
        )
    }
    pub fn refresh(&self) {
        self.refresh.notify_one();
    }
    pub async fn receiver(&self, id: String) -> Result<Receiver, String> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send((id, tx))
            .await
            .map_err(|_| "discovery stopped")?;
        rx.await.map_err(|_| "discovery stopped")?
    }
}

#[derive(Default)]
struct Lookups {
    jobs: JoinSet<(Service, u64, Answer)>,
    pending: HashMap<Service, Pending>,
    generation: u64,
}
impl Lookups {
    fn start(
        &mut self,
        key: Service,
        lookup: impl std::future::Future<Output = Answer> + Send + 'static,
    ) {
        if self.pending.contains_key(&key) {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let service = key.clone();
        let abort = self
            .jobs
            .spawn(async move { (service, generation, lookup.await) });
        self.pending.insert(
            key,
            Pending {
                generation,
                abort,
                waiters: Vec::new(),
            },
        );
    }
    fn resolve(&mut self, sys: &Connection, key: &Service) {
        let (sys, service) = (sys.clone(), key.clone());
        self.start(key.clone(), async move {
            resolve(
                &sys,
                service.iface,
                service.proto,
                &service.name,
                p::RECEIVER_TYPE,
                &service.domain,
            )
            .await
            .map_err(|e| e.to_string())
        });
    }
    fn remove(&mut self, key: &Service) {
        if let Some(pending) = self.pending.remove(key) {
            pending.abort.abort();
            for (_, reply) in pending.waiters {
                let _ = reply.send(Err("receiver went away".into()));
            }
        }
    }
    fn finish(&mut self, key: &Service, generation: u64) -> Option<Pending> {
        // A removed/re-announced service must not receive a previous lookup's late result.
        if self.pending.get(key)?.generation != generation {
            return None;
        }
        self.pending.remove(key)
    }
}

async fn browser(sys: &Connection) -> zbus::Result<OwnedObjectPath> {
    // mDNS over both families: on an IPv6-only network a receiver is announced over IPv6 alone.
    let args = (
        AVAHI_IF_UNSPEC,
        AVAHI_PROTO_UNSPEC,
        p::RECEIVER_TYPE,
        "",
        0u32,
    );
    sys.call_method(
        Some(AVAHI),
        "/",
        Some(AVAHI_SERVER),
        "ServiceBrowserNew",
        &args,
    )
    .await?
    .body()
    .deserialize()
}
async fn free_browser(sys: &Connection, path: &OwnedObjectPath) {
    let _ = sys
        .call_method(
            Some(AVAHI),
            path,
            Some("org.freedesktop.Avahi.ServiceBrowser"),
            "Free",
            &(),
        )
        .await;
}

/// Where luch-recv, this computer's own receiver, keeps its id: its config dir, and the home's when luchd runs in a
/// sandbox whose config dir is another.
fn own_dirs() -> Vec<std::path::PathBuf> {
    // luch-recv's config_dir: ~/.config/luch-recv, or under $XDG_CONFIG_HOME (luch-recv is no dependency of luchd's).
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("XDG_CONFIG_HOME")
        .map(|c| std::path::PathBuf::from(c).join("luch-recv"))
        .into_iter()
        .collect();
    if let Some(home) = std::env::var_os("HOME") {
        let d = std::path::PathBuf::from(home)
            .join(".config")
            .join("luch-recv");
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// Whether `id` is a receiver of one of `dirs` (read only: a computer without luch-recv keeps no file for it).
fn is_own_in(id: &str, dirs: &[std::path::PathBuf]) -> bool {
    dirs.iter()
        .any(|d| std::fs::read_to_string(d.join("receiver-id")).is_ok_and(|s| s.trim() == id))
}

/// This computer's own receiver (luch-recv, "Receive on this computer") is not one to show on: it would show the
/// screen inside itself. It is found whenever it runs, so it is told apart by its id, as the Mac does.
pub(crate) fn is_own(id: &str) -> bool {
    is_own_in(id, &own_dirs())
}

/// Publish changed metadata only; a failed resolution leaves the last known receiver intact.
async fn remember(st: &Shared, conn: &Connection, r: &Receiver) {
    if is_tunnel(&r.ifname) {
        return;
    }
    if is_own(&r.id) {
        return;
    }
    let mut s = st.lock().await;
    s.via.entry(r.id.clone()).or_default().insert("mdns");
    if let Some(old) = s.found.get(&r.id) {
        if old == r
            || (old.ifindex != r.ifindex && (old.ifname == lan_iface() || r.ifname != lan_iface()))
        {
            return;
        }
    }
    eprintln!(
        "[luchd] found: {} id={} {}:{} via {}",
        r.name, r.id, r.address, r.port, r.ifname
    );
    s.found.insert(r.id.clone(), r.clone());
    drop(s);
    changed(conn).await;
}

/// Which of a receiver's addresses to connect to, of those mDNS resolved with the interface each came on
/// (luch_proto::addr::pick, PROTOCOL.md 2).
pub(crate) fn choose(found: &[(&str, &str)]) -> Option<String> {
    luch_proto::addr::pick(found)
}

/// An AAAA record's address (type 28, 16 bytes).
pub(crate) fn aaaa(ty: u16, rdata: &[u8]) -> Option<std::net::Ipv6Addr> {
    let b: [u8; 16] = rdata.try_into().ok()?;
    (ty == 28).then(|| std::net::Ipv6Addr::from(b))
}

impl Worker {
    /// Without a system bus there is no Avahi: a receiver asked for is what the other rungs found, as it is.
    pub async fn run_without_avahi(mut self, st: Shared) {
        while let Some((id, reply)) = self.requests.recv().await {
            let r = st.lock().await.found.get(&id).cloned();
            let _ = reply.send(r.ok_or_else(|| format!("unknown receiver: {id}")));
        }
    }

    pub async fn run(mut self, sys: Connection, st: Shared, conn: Connection) -> zbus::Result<()> {
        let rule = MatchRule::builder()
            .msg_type(MsgType::Signal)
            .sender(AVAHI)?
            .interface("org.freedesktop.Avahi.ServiceBrowser")?
            .build();
        let mut signals = MessageStream::for_match_rule(rule, &sys, None).await?;
        // Keep this browser alive: it is authoritative for ItemRemove throughout rescans. Without Avahi (not
        // installed, or not started, as on Arch) luchd still runs: the other rungs find receivers, and the browser
        // starts once Avahi is up.
        let mut told = false;
        let primary = loop {
            match browser(&sys).await {
                Ok(p) => break p,
                Err(e) => {
                    if !told {
                        eprintln!("[luchd] no Avahi ({e}): receivers are found without mDNS until avahi-daemon runs");
                        told = true;
                    }
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            }
        };
        let mut scan: Option<(OwnedObjectPath, Instant)> = None;
        let mut services = HashSet::new();
        let mut removed_during_scan = HashSet::new();
        let mut lookups = Lookups::default();
        let mut minute = tokio::time::interval(REFRESH_EVERY);
        minute.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        minute.tick().await;
        loop {
            tokio::select! {
                _ = async {
                    if let Some((_, until)) = &scan { tokio::time::sleep_until(*until).await; }
                    else { std::future::pending::<()>().await; }
                } => {
                    if let Some((path, _)) = scan.take() { free_browser(&sys, &path).await; }
                }
                _ = async { tokio::select! { _ = minute.tick() => {}, _ = self.refresh.notified() => {} } } => {
                    // Enumerate PTRs again, including services whose first resolution timed out.
                    // An overlapping refresh shares the scan and all in-flight lookups.
                    if scan.is_none() {
                        match browser(&sys).await {
                            Ok(path) => {
                                removed_during_scan.clear();
                                scan = Some((path, Instant::now() + HANDSHAKE_TIMEOUT));
                            }
                            Err(e) => eprintln!("[luchd] avahi refresh failed: {e}"),
                        }
                    }
                    for key in &services { lookups.resolve(&sys, key); }
                }
                Some((id, reply)) = self.requests.recv() => {
                    let receiver = st.lock().await.found.get(&id).cloned();
                    let Some(r) = receiver else { let _ = reply.send(Err(format!("unknown receiver: {id}"))); continue; };
                    if r.service.is_empty() { let _ = reply.send(Ok(r)); continue; }
                    let key = services.iter().find(|s| s.iface == r.ifindex && s.name == r.service).cloned();
                    let Some(key) = key else { let _ = reply.send(Err("receiver is no longer announced".into())); continue; };
                    lookups.resolve(&sys, &key);
                    lookups.pending.get_mut(&key).unwrap().waiters.push((id, reply));
                }
                Some(result) = lookups.jobs.join_next(), if !lookups.jobs.is_empty() => {
                    let Ok((key, generation, result)) = result else { continue; };
                    let Some(pending) = lookups.finish(&key, generation) else { continue; };
                    match &result {
                        Ok(Some(r)) => remember(&st, &conn, r).await,
                        Ok(None) => eprintln!("[luchd] ignored {}: no id or unsupported v", key.name),
                        Err(e) => eprintln!("[luchd] resolve {} failed: {e}; will retry on refresh", key.name),
                    }
                    for (id, reply) in pending.waiters {
                        let answer = match &result {
                            Ok(Some(r)) if r.id == id => Ok(r.clone()),
                            Ok(_) => Err("receiver identity or protocol changed".into()),
                            Err(e) => Err(e.clone()),
                        };
                        let _ = reply.send(answer);
                    }
                }
                msg = signals.next() => {
                    let Some(msg) = msg else { break; };
                    let msg = msg?;
                    let header = msg.header();
                    let path = header.path().map(|p| p.as_str());
                    let is_primary = path == Some(primary.as_str());
                    if !is_primary && path != scan.as_ref().map(|(p, _)| p.as_str()) { continue; }
                    let member = header.member().map(|m| m.as_str()).unwrap_or_default();
                    if !is_primary && matches!(member, "AllForNow" | "Failure") {
                        if let Some((path, _)) = scan.take() { free_browser(&sys, &path).await; }
                        continue;
                    }
                    if member == "Failure" { return Err(zbus::Error::Failure("avahi browser failed".into())); }
                    if member != "ItemNew" && member != "ItemRemove" { continue; }
                    let (iface, proto, name, ty, domain, _): (i32, i32, String, String, String, u32) = msg.body().deserialize()?;
                    if ty != p::RECEIVER_TYPE || is_tunnel(&ifname(iface)) { continue; }
                    let key = Service { iface, proto, name, domain };
                    if member == "ItemRemove" {
                        if !is_primary { continue; }
                        services.remove(&key);
                        if scan.is_some() { removed_during_scan.insert(key.clone()); }
                        lookups.remove(&key);
                        // Announced over IPv4 and IPv6 alike: gone when the last of them is.
                        if services.iter().any(|s| s.iface == key.iface && s.name == key.name) { continue; }
                        let mut s = st.lock().await;
                        let before = s.found.len();
                        let gone: Vec<String> = s.found.values()
                            .filter(|r| r.ifindex == key.iface && r.service == key.name)
                            .map(|r| r.id.clone()).collect();
                        for id in &gone {
                            s.found.remove(id);
                            s.via.remove(id);
                        }
                        if s.found.len() != before {
                            drop(s);
                            eprintln!("[luchd] gone: {} ({})", key.name, ifname(key.iface));
                            changed(&conn).await;
                        }
                    } else {
                        if !is_primary && removed_during_scan.contains(&key) { continue; }
                        if is_primary { removed_during_scan.remove(&key); }
                        services.insert(key.clone());
                        lookups.resolve(&sys, &key);
                    }
                }
            }
        }
        if let Some((path, _)) = scan {
            free_browser(&sys, &path).await;
        }
        free_browser(&sys, &primary).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn this_computers_own_receiver_is_not_listed() {
        let home = std::env::temp_dir().join(format!("luchd-own-{}", std::process::id()));
        let dir = home.join(".config").join("luch-recv");
        std::fs::create_dir_all(&dir).unwrap();
        // No receiver here yet: nothing is this computer's.
        assert!(!is_own_in("4f0c-own", std::slice::from_ref(&dir)));
        std::fs::write(dir.join("receiver-id"), "4f0c-own\n").unwrap();
        assert!(is_own_in("4f0c-own", std::slice::from_ref(&dir)));
        assert!(!is_own_in("another-tv", std::slice::from_ref(&dir)));
        // The id is only read, never made: a computer without luch-recv keeps no file for it.
        let empty = home.join("none").join("luch-recv");
        assert!(!is_own_in("4f0c-own", std::slice::from_ref(&empty)));
        assert!(!empty.exists());
        let _ = std::fs::remove_dir_all(&home);
    }
    use super::*;
    fn service() -> Service {
        Service {
            iface: 1,
            proto: 0,
            name: "receiver".into(),
            domain: "local".into(),
        }
    }

    /// A receiver with addresses of both families is reached at its IPv4 one; on an IPv6-only network at its global
    /// one, not the link-local; alone, the link-local one with this interface as its zone (PROTOCOL.md 2).
    #[test]
    fn the_address_of_a_receiver_is_picked_by_the_rule() {
        assert_eq!(
            choose(&[("fe80::1", "wlan0"), ("192.168.1.20", "wlan0")]).as_deref(),
            Some("192.168.1.20")
        );
        assert_eq!(
            choose(&[("fe80::1", "wlan0"), ("2001:db8::20", "wlan0")]).as_deref(),
            Some("2001:db8::20")
        );
        assert_eq!(
            choose(&[("fe80::1", "wlan0")]).as_deref(),
            Some("fe80::1%wlan0")
        );
        assert_eq!(choose(&[("fe80::1", "wg0")]), None);
        let mut rdata = [0u8; 16];
        rdata[0] = 0x20;
        rdata[1] = 0x01;
        rdata[15] = 0x20;
        assert_eq!(aaaa(28, &rdata), Some("2001::20".parse().unwrap()));
        assert_eq!(aaaa(1, &rdata[..4]), None);
    }

    #[tokio::test]
    async fn overlapping_refreshes_share_lookup_and_failure_can_be_retried() {
        let mut lookups = Lookups::default();
        let key = service();
        let (tx, rx) = oneshot::channel();
        lookups.start(key.clone(), async { Err("timeout".into()) });
        lookups
            .pending
            .get_mut(&key)
            .unwrap()
            .waiters
            .push(("id".into(), tx));
        lookups.start(key.clone(), async {
            panic!("duplicate lookup must never run")
        });
        assert_eq!(lookups.jobs.len(), 1);
        let (completed, generation, result) = lookups.jobs.join_next().await.unwrap().unwrap();
        assert_eq!(result.unwrap_err(), "timeout");
        let pending = lookups.finish(&completed, generation).unwrap();
        assert_eq!(pending.waiters.len(), 1);
        for (_, reply) in pending.waiters {
            let _ = reply.send(Err("timeout".into()));
        }
        assert_eq!(rx.await.unwrap().unwrap_err(), "timeout");
        lookups.start(key.clone(), async { Ok(None) });
        let (_, generation, result) = lookups.jobs.join_next().await.unwrap().unwrap();
        assert!(result.unwrap().is_none());
        assert!(lookups.finish(&key, generation).is_some());
    }

    #[tokio::test]
    async fn removal_cancels_waiters_and_rejects_late_results() {
        let mut lookups = Lookups::default();
        let key = service();
        let (tx, rx) = oneshot::channel();
        lookups.start(key.clone(), std::future::pending());
        let old_generation = lookups.pending[&key].generation;
        lookups
            .pending
            .get_mut(&key)
            .unwrap()
            .waiters
            .push(("id".into(), tx));
        lookups.remove(&key);
        assert_eq!(rx.await.unwrap().unwrap_err(), "receiver went away");
        lookups.start(key.clone(), std::future::pending());
        assert!(lookups.finish(&key, old_generation).is_none());
        assert!(lookups.pending.contains_key(&key));
    }
}
