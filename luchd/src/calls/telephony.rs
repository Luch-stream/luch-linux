//! The computer as a phone's Bluetooth hands-free (HFP, the HF role), through the service that runs it: PipeWire's
//! own telephony (`org.pipewire.Telephony` on the session bus, PipeWire 1.4+ with the `hfp_hf` role), or oFono
//! (`org.ofono` on the system bus, its `hfp` modems). luchd carries no voice here: answering or dialling on that
//! link is what makes the phone send the call's voice to the computer, as to a headset, and PipeWire plays it.
//!
//! Both are written from their published D-Bus APIs and tested against fakes of them in this file. oFono's is its
//! documented `Manager`, `VoiceCallManager` and `VoiceCall`. PipeWire's is as its `spa/plugins/bluez5/telephony.c`
//! has it (an ObjectManager at `/org/pipewire/Telephony` listing `AudioGateway1` objects, each an ObjectManager of
//! its `Call1` objects, with oFono's words for a call's state); **neither was run against the real service, nor
//! against a phone**: what the fakes prove is that luchd and this reading of the APIs agree.

use std::{collections::HashMap, time::Duration};

use zbus::{
    zvariant::{OwnedObjectPath, OwnedValue},
    Connection,
};

use super::plan::{Gateway, Hands, HfCall};

/// How long one call to the service may take: a person is waiting on a ringing phone.
const WITHIN: Duration = Duration::from_secs(3);

const PW: &str = "org.pipewire.Telephony";
const PW_ROOT: &str = "/org/pipewire/Telephony";
const PW_AG: &str = "org.pipewire.Telephony.AudioGateway1";
const PW_CALL: &str = "org.pipewire.Telephony.Call1";
const OFONO: &str = "org.ofono";
const OFONO_VCM: &str = "org.ofono.VoiceCallManager";
const OFONO_CALL: &str = "org.ofono.VoiceCall";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    PipeWire,
    Ofono,
}

type Props = HashMap<String, OwnedValue>;
type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// The names that differ between the two services.
trait Names {
    fn word(&self) -> &'static str;
    fn dest(&self) -> &'static str;
    fn gateway(&self) -> &'static str;
    fn call(&self) -> &'static str;
}

impl Names for Kind {
    fn word(&self) -> &'static str {
        match self {
            Kind::PipeWire => "pipewire",
            Kind::Ofono => "ofono",
        }
    }
    fn dest(&self) -> &'static str {
        match self {
            Kind::PipeWire => PW,
            Kind::Ofono => OFONO,
        }
    }
    fn gateway(&self) -> &'static str {
        match self {
            Kind::PipeWire => PW_AG,
            Kind::Ofono => OFONO_VCM,
        }
    }
    fn call(&self) -> &'static str {
        match self {
            Kind::PipeWire => PW_CALL,
            Kind::Ofono => OFONO_CALL,
        }
    }
}

/// The hands-free service found.
#[derive(Clone)]
pub struct Telephony {
    conn: Connection,
    kind: Kind,
}

fn text(p: &Props, key: &str) -> Option<String> {
    let v = p.get(key)?.try_clone().ok()?;
    String::try_from(v).ok().filter(|s| !s.is_empty())
}

fn hf_call(path: &str, p: &Props) -> HfCall {
    HfCall {
        path: path.to_string(),
        state: text(p, "State").unwrap_or_default(),
        // "withheld" is oFono's word for no number.
        number: text(p, "LineIdentification").filter(|n| n.chars().any(|c| c.is_ascii_digit())),
    }
}

impl Telephony {
    /// The service of `kind` on `conn` (the session bus for PipeWire, the system bus for oFono; a test's own).
    pub fn on(conn: Connection, kind: Kind) -> Telephony {
        Telephony { conn, kind }
    }

    /// PipeWire's on the session bus when it owns its name, else oFono on the system bus, else none.
    pub async fn find(session: &Connection, system: Option<&Connection>) -> Option<Telephony> {
        async fn owned(conn: &Connection, name: &'static str) -> bool {
            let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else {
                return false;
            };
            let Ok(name) = zbus::names::BusName::try_from(name) else {
                return false;
            };
            matches!(
                tokio::time::timeout(WITHIN, dbus.name_has_owner(name)).await,
                Ok(Ok(true))
            )
        }
        if owned(session, PW).await {
            return Some(Telephony::on(session.clone(), Kind::PipeWire));
        }
        let system = system?;
        if owned(system, OFONO).await {
            return Some(Telephony::on(system.clone(), Kind::Ofono));
        }
        None
    }

    pub fn word(&self) -> &'static str {
        self.kind.word()
    }

    async fn call<B, R>(&self, path: &str, iface: &str, member: &str, body: &B) -> Result<R, String>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType + Sync,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        let asked = self
            .conn
            .call_method(Some(self.kind.dest()), path, Some(iface), member, body);
        let m = tokio::time::timeout(WITHIN, asked)
            .await
            .map_err(|_| format!("the {} telephony service did not answer", self.word()))?
            // The service's own words: a D-Bus error's name and text, never what was dialled.
            .map_err(|e| match e {
                zbus::Error::MethodError(name, _, _) => format!(
                    "the {} telephony service refused it ({})",
                    self.word(),
                    name.as_str()
                ),
                _ => format!("the {} telephony service could not be asked", self.word()),
            })?;
        m.body().deserialize::<R>().map_err(|_| {
            format!(
                "the {} telephony service answered something else",
                self.word()
            )
        })
    }

    /// The gateways and their calls now. A service that does not answer has none.
    pub async fn hands(&self) -> Hands {
        let gateways = match self.kind {
            Kind::PipeWire => self.pipewire().await,
            Kind::Ofono => self.ofono().await,
        }
        .unwrap_or_default();
        Hands {
            service: Some(self.word()),
            gateways,
        }
    }

    async fn managed(&self, path: &str) -> Result<Managed, String> {
        self.call(
            path,
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            &(),
        )
        .await
    }

    async fn pipewire(&self) -> Result<Vec<Gateway>, String> {
        let root = self.managed(PW_ROOT).await?;
        let mut gateways: Vec<Gateway> = Vec::new();
        let mut calls: Vec<HfCall> = Vec::new();
        for (path, ifaces) in &root {
            if let Some(p) = ifaces.get(PW_AG) {
                gateways.push(Gateway {
                    path: path.to_string(),
                    // Whichever of these a version has; none: the gateway is told by its calls alone.
                    name: text(p, "Name").or_else(|| text(p, "Alias")),
                    calls: Vec::new(),
                });
            }
            if let Some(p) = ifaces.get(PW_CALL) {
                calls.push(hf_call(path.as_str(), p));
            }
        }
        // Each gateway lists its own calls; a root that listed them too says the same again.
        for g in &gateways {
            if let Ok(own) = self.managed(&g.path).await {
                for (path, ifaces) in &own {
                    if let Some(p) = ifaces.get(PW_CALL) {
                        calls.push(hf_call(path.as_str(), p));
                    }
                }
            }
        }
        calls.sort_by(|a, b| a.path.cmp(&b.path));
        calls.dedup_by(|a, b| a.path == b.path);
        gateways.sort_by(|a, b| a.path.cmp(&b.path));
        for c in calls {
            // The longest gateway path the call's begins with: /ag1 is not /ag10's.
            let of = gateways
                .iter_mut()
                .filter(|g| c.path.starts_with(&format!("{}/", g.path)))
                .max_by_key(|g| g.path.len());
            if let Some(g) = of {
                g.calls.push(c);
            }
        }
        Ok(gateways)
    }

    async fn ofono(&self) -> Result<Vec<Gateway>, String> {
        let modems: Vec<(OwnedObjectPath, Props)> = self
            .call("/", "org.ofono.Manager", "GetModems", &())
            .await?;
        let mut gateways = Vec::new();
        for (path, p) in modems {
            if text(&p, "Type").as_deref() != Some("hfp") {
                continue;
            }
            let calls: Vec<(OwnedObjectPath, Props)> = self
                .call(path.as_str(), OFONO_VCM, "GetCalls", &())
                .await
                .unwrap_or_default();
            gateways.push(Gateway {
                path: path.to_string(),
                name: text(&p, "Name"),
                calls: calls.iter().map(|(c, p)| hf_call(c.as_str(), p)).collect(),
            });
        }
        gateways.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(gateways)
    }

    /// Answers the ringing call at `path`: the phone then sends its voice here.
    pub async fn answer(&self, path: &str) -> Result<(), String> {
        self.call(path, self.kind.call(), "Answer", &()).await
    }

    pub async fn hangup(&self, path: &str) -> Result<(), String> {
        self.call(path, self.kind.call(), "Hangup", &()).await
    }

    /// Dials through the phone at `gateway`.
    pub async fn dial(&self, gateway: &str, number: &str) -> Result<(), String> {
        match self.kind {
            Kind::PipeWire => self.call(gateway, PW_AG, "Dial", &(number,)).await,
            // The second argument is hide_callerid: "" leaves it to the network.
            Kind::Ofono => self
                .call::<_, OwnedObjectPath>(gateway, OFONO_VCM, "Dial", &(number, ""))
                .await
                .map(|_| ()),
        }
    }

    pub async fn hangup_all(&self, gateway: &str) -> Result<(), String> {
        self.call(gateway, self.kind.gateway(), "HangupAll", &())
            .await
    }

    /// DTMF tones in the gateway's active call.
    pub async fn tones(&self, gateway: &str, tones: &str) -> Result<(), String> {
        self.call(gateway, self.kind.gateway(), "SendTones", &(tones,))
            .await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::calls::tests::p2p;
    use std::sync::{Arc, Mutex};
    use zbus::{fdo, interface, zvariant::Value};

    /// What a fake service was asked to do, in order.
    pub type Asked = Arc<Mutex<Vec<String>>>;

    pub struct PwGateway(pub Asked, pub Option<&'static str>);

    #[interface(name = "org.pipewire.Telephony.AudioGateway1")]
    impl PwGateway {
        fn dial(&self, number: String) {
            self.0.lock().unwrap().push(format!("Dial {number}"));
        }
        fn hangup_all(&self) {
            self.0.lock().unwrap().push("HangupAll".into());
        }
        fn send_tones(&self, tones: String) -> fdo::Result<()> {
            if tones == "D" {
                return Err(fdo::Error::Failed("no active call".into()));
            }
            self.0.lock().unwrap().push(format!("SendTones {tones}"));
            Ok(())
        }
        #[zbus(property)]
        fn name(&self) -> String {
            self.1.unwrap_or_default().to_string()
        }
    }

    pub struct PwCall(pub Asked, pub &'static str, pub &'static str);

    #[interface(name = "org.pipewire.Telephony.Call1")]
    impl PwCall {
        fn answer(&self) {
            self.0.lock().unwrap().push("Answer".into());
        }
        fn hangup(&self) {
            self.0.lock().unwrap().push("Hangup".into());
        }
        #[zbus(property)]
        fn state(&self) -> String {
            self.1.to_string()
        }
        #[zbus(property)]
        fn line_identification(&self) -> String {
            self.2.to_string()
        }
        #[zbus(property)]
        fn name(&self) -> String {
            String::new()
        }
    }

    /// A fake PipeWire telephony on `server`: one gateway named `name` with one call, as upstream lays them out.
    pub async fn fake_pipewire(
        server: &Connection,
        name: Option<&'static str>,
        state: &'static str,
        number: &'static str,
    ) -> Asked {
        let asked = Asked::default();
        let os = server.object_server();
        os.at(PW_ROOT, fdo::ObjectManager).await.unwrap();
        let ag = format!("{PW_ROOT}/ag1");
        os.at(ag.as_str(), fdo::ObjectManager).await.unwrap();
        os.at(ag.as_str(), PwGateway(asked.clone(), name))
            .await
            .unwrap();
        os.at(format!("{ag}/call1"), PwCall(asked.clone(), state, number))
            .await
            .unwrap();
        asked
    }

    #[tokio::test]
    async fn pipewires_gateways_and_calls_are_read_and_driven() {
        let (client, server) = p2p().await;
        let asked = fake_pipewire(&server, Some("Pixel 8"), "incoming", "+15550100").await;
        let t = Telephony::on(client, Kind::PipeWire);
        let h = t.hands().await;
        assert_eq!(h.service, Some("pipewire"));
        assert_eq!(h.gateways.len(), 1);
        let g = &h.gateways[0];
        assert_eq!(g.path, "/org/pipewire/Telephony/ag1");
        assert_eq!(g.name.as_deref(), Some("Pixel 8"));
        assert_eq!(g.calls.len(), 1);
        assert_eq!(g.calls[0].path, "/org/pipewire/Telephony/ag1/call1");
        assert_eq!(g.calls[0].state, "incoming");
        assert_eq!(g.calls[0].number.as_deref(), Some("+15550100"));

        t.answer(&g.calls[0].path).await.unwrap();
        t.hangup(&g.calls[0].path).await.unwrap();
        t.dial(&g.path, "+15550123").await.unwrap();
        t.tones(&g.path, "12#").await.unwrap();
        t.hangup_all(&g.path).await.unwrap();
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "Answer",
                "Hangup",
                "Dial +15550123",
                "SendTones 12#",
                "HangupAll"
            ]
        );
        // A refusal is the service's error name, and never repeats what was sent.
        let e = t.tones(&g.path, "D").await.unwrap_err();
        assert!(e.contains("refused"), "{e}");
        // Nothing there at all: an error in words, and hands without gateways.
        let e = t
            .answer("/org/pipewire/Telephony/ag9/call1")
            .await
            .unwrap_err();
        assert!(e.contains("pipewire"), "{e}");
    }

    struct OfonoManager;

    #[interface(name = "org.ofono.Manager")]
    impl OfonoManager {
        fn get_modems(&self) -> Vec<(OwnedObjectPath, HashMap<String, OwnedValue>)> {
            let modem = |path: &str, kind: &str, name: &str| {
                let mut p = HashMap::new();
                p.insert("Type".to_string(), Value::from(kind).try_into().unwrap());
                p.insert("Name".to_string(), Value::from(name).try_into().unwrap());
                (OwnedObjectPath::try_from(path).unwrap(), p)
            };
            vec![
                modem("/usb_modem", "hardware", "Modem"),
                modem("/hfp/org/bluez/hci0/dev_00", "hfp", "Pixel 8"),
            ]
        }
    }

    struct OfonoCalls(Asked);

    #[interface(name = "org.ofono.VoiceCallManager")]
    impl OfonoCalls {
        fn get_calls(&self) -> Vec<(OwnedObjectPath, HashMap<String, OwnedValue>)> {
            let mut p = HashMap::new();
            p.insert(
                "State".to_string(),
                Value::from("incoming").try_into().unwrap(),
            );
            p.insert(
                "LineIdentification".to_string(),
                Value::from("withheld").try_into().unwrap(),
            );
            vec![(
                OwnedObjectPath::try_from("/hfp/org/bluez/hci0/dev_00/voicecall01").unwrap(),
                p,
            )]
        }
        fn dial(&self, number: String, hide: String) -> OwnedObjectPath {
            self.0
                .lock()
                .unwrap()
                .push(format!("Dial {number} [{hide}]"));
            OwnedObjectPath::try_from("/hfp/org/bluez/hci0/dev_00/voicecall02").unwrap()
        }
        fn hangup_all(&self) {
            self.0.lock().unwrap().push("HangupAll".into());
        }
        fn send_tones(&self, tones: String) {
            self.0.lock().unwrap().push(format!("SendTones {tones}"));
        }
    }

    struct OfonoCall(Asked);

    #[interface(name = "org.ofono.VoiceCall")]
    impl OfonoCall {
        fn answer(&self) {
            self.0.lock().unwrap().push("Answer".into());
        }
        fn hangup(&self) {
            self.0.lock().unwrap().push("Hangup".into());
        }
    }

    #[tokio::test]
    async fn ofonos_hands_free_modems_and_calls_are_read_and_driven() {
        let (client, server) = p2p().await;
        let asked = Asked::default();
        let os = server.object_server();
        os.at("/", OfonoManager).await.unwrap();
        os.at("/hfp/org/bluez/hci0/dev_00", OfonoCalls(asked.clone()))
            .await
            .unwrap();
        os.at(
            "/hfp/org/bluez/hci0/dev_00/voicecall01",
            OfonoCall(asked.clone()),
        )
        .await
        .unwrap();
        let t = Telephony::on(client, Kind::Ofono);
        let h = t.hands().await;
        assert_eq!(h.service, Some("ofono"));
        // The USB modem is no hands-free link.
        assert_eq!(h.gateways.len(), 1);
        let g = &h.gateways[0];
        assert_eq!(g.name.as_deref(), Some("Pixel 8"));
        assert_eq!(g.calls[0].state, "incoming");
        assert_eq!(g.calls[0].number, None);
        t.answer(&g.calls[0].path).await.unwrap();
        t.dial(&g.path, "+15550123").await.unwrap();
        t.tones(&g.path, "1").await.unwrap();
        t.hangup(&g.calls[0].path).await.unwrap();
        t.hangup_all(&g.path).await.unwrap();
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "Answer",
                "Dial +15550123 []",
                "SendTones 1",
                "Hangup",
                "HangupAll"
            ]
        );
    }

    #[tokio::test]
    async fn a_service_that_is_not_there_has_no_gateways() {
        let (client, _server) = p2p().await;
        let h = Telephony::on(client, Kind::PipeWire).hands().await;
        assert_eq!(h.service, Some("pipewire"));
        assert!(h.gateways.is_empty());
    }
}
