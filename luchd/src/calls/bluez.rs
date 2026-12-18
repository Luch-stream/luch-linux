//! Asking BlueZ to bring up the hands-free link to a phone the computer is already paired with over Bluetooth, when
//! a call needs it and no telephony gateway is there yet. Only `Device1.ConnectProfile` of a paired device whose
//! name is the phone's (`welcome.calls.bt_name`): luchd never pairs, scans or changes the adapter here.
//!
//! Tested against a fake `org.bluez` in this file; not run against a real BlueZ or phone.

use std::{collections::HashMap, time::Duration};

use zbus::{
    zvariant::{OwnedObjectPath, OwnedValue},
    Connection,
};

/// HFP's Audio Gateway, the phone's side: what a hands-free connects to.
pub const HFP_AG: &str = "0000111f-0000-1000-8000-00805f9b34fb";

/// How long the phone may take to take the connection: a call is ringing meanwhile.
const WITHIN: Duration = Duration::from_secs(8);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// No paired Bluetooth device of that name offers hands-free calls.
    NoDevice,
    /// The profile was connected (or was already).
    Connected,
    /// BlueZ's refusal, by its error's name.
    Failed(String),
}

impl Outcome {
    /// For `voice_detail`, after "control only: ".
    pub fn words(&self) -> String {
        match self {
            Outcome::NoDevice => "the phone is not paired with this computer over Bluetooth".into(),
            Outcome::Connected => {
                "the Bluetooth hands-free link was connected, but no telephony gateway came of it"
                    .into()
            }
            Outcome::Failed(e) => {
                format!("the Bluetooth hands-free link could not be connected ({e})")
            }
        }
    }
}

/// Why no telephony service sees a phone whose hands-free link is up, when BlueZ's own took it.
pub const BLUEZ_OWN: &str = "BlueZ's own hands-free (bluetoothd started with -E, BlueZ 5.84 and later) took the \
    phone's link, and it carries no sound: start bluetoothd with -P hfp-hf too (where its systemd drop-in gives -E), \
    then connect the phone again";

/// Whether BlueZ's own hands-free (its `telephony` plugin, `org.bluez.Telephony1` under the device) has the
/// device at `device` (its object path).
pub async fn own_telephony(system: &Connection, device: &str) -> bool {
    let path = format!("{device}/telephony0");
    let asked = system.call_method(
        Some("org.bluez"),
        path.as_str(),
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &("org.bluez.Telephony1",),
    );
    matches!(
        tokio::time::timeout(Duration::from_secs(3), asked).await,
        Ok(Ok(_))
    )
}

type Props = HashMap<String, OwnedValue>;

fn get<T: TryFrom<OwnedValue>>(p: &Props, key: &str) -> Option<T> {
    T::try_from(p.get(key)?.try_clone().ok()?).ok()
}

/// Connects the hands-free profile of the paired device named `bt_name` on `system` (the system bus).
pub async fn connect_hfp(system: &Connection, bt_name: &str) -> Outcome {
    let asked = system.call_method(
        Some("org.bluez"),
        "/",
        Some("org.freedesktop.DBus.ObjectManager"),
        "GetManagedObjects",
        &(),
    );
    let objects: HashMap<OwnedObjectPath, HashMap<String, Props>> =
        match tokio::time::timeout(Duration::from_secs(3), asked).await {
            Ok(Ok(m)) => match m.body().deserialize() {
                Ok(o) => o,
                Err(_) => return Outcome::NoDevice,
            },
            _ => return Outcome::NoDevice,
        };
    let device = objects.iter().find_map(|(path, ifaces)| {
        let p = ifaces.get("org.bluez.Device1")?;
        let named = get::<String>(p, "Alias")
            .or_else(|| get::<String>(p, "Name"))
            .is_some_and(|n| n.trim().eq_ignore_ascii_case(bt_name.trim()));
        let paired = get::<bool>(p, "Paired").unwrap_or(false);
        let offers = get::<Vec<String>>(p, "UUIDs")
            .is_some_and(|u| u.iter().any(|u| u.eq_ignore_ascii_case(HFP_AG)));
        (named && paired && offers).then(|| path.clone())
    });
    let Some(path) = device else {
        return Outcome::NoDevice;
    };
    let asked = system.call_method(
        Some("org.bluez"),
        path.as_str(),
        Some("org.bluez.Device1"),
        "ConnectProfile",
        &(HFP_AG,),
    );
    match tokio::time::timeout(WITHIN, asked).await {
        Ok(Ok(_)) => Outcome::Connected,
        Ok(Err(zbus::Error::MethodError(name, _, _)))
            if name.as_str().ends_with(".AlreadyConnected") =>
        {
            Outcome::Connected
        }
        Ok(Err(zbus::Error::MethodError(name, _, _))) => Outcome::Failed(name.as_str().to_string()),
        Ok(Err(_)) => Outcome::Failed("no answer from BlueZ".into()),
        Err(_) => Outcome::Failed("the phone did not take the connection in time".into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::calls::tests::p2p;
    use std::sync::{Arc, Mutex};
    use zbus::{fdo, interface};

    pub struct Device {
        pub alias: &'static str,
        pub paired: bool,
        pub uuids: Vec<&'static str>,
        pub refuse: bool,
        pub asked: Arc<Mutex<Vec<String>>>,
    }

    #[interface(name = "org.bluez.Device1")]
    impl Device {
        fn connect_profile(&self, uuid: String) -> fdo::Result<()> {
            self.asked
                .lock()
                .unwrap()
                .push(format!("{} {uuid}", self.alias));
            if self.refuse {
                return Err(fdo::Error::Failed(
                    "br-connection-profile-unavailable".into(),
                ));
            }
            Ok(())
        }
        #[zbus(property)]
        fn alias(&self) -> String {
            self.alias.to_string()
        }
        #[zbus(property)]
        fn paired(&self) -> bool {
            self.paired
        }
        #[zbus(property, name = "UUIDs")]
        fn uuids(&self) -> Vec<String> {
            self.uuids.iter().map(|u| u.to_string()).collect()
        }
    }

    pub async fn fake_bluez(server: &Connection, refuse: bool) -> Arc<Mutex<Vec<String>>> {
        let asked = Arc::default();
        let os = server.object_server();
        os.at("/", fdo::ObjectManager).await.unwrap();
        let dev = |alias, paired, uuids: &[&'static str]| Device {
            alias,
            paired,
            uuids: uuids.to_vec(),
            refuse,
            asked: Arc::clone(&asked),
        };
        let a2dp = "0000110a-0000-1000-8000-00805f9b34fb";
        os.at(
            "/org/bluez/hci0/dev_01",
            dev("Pixel 8", true, &[a2dp, HFP_AG]),
        )
        .await
        .unwrap();
        os.at("/org/bluez/hci0/dev_02", dev("Headphones", true, &[a2dp]))
            .await
            .unwrap();
        os.at("/org/bluez/hci0/dev_03", dev("Old phone", false, &[HFP_AG]))
            .await
            .unwrap();
        asked
    }

    #[tokio::test]
    async fn only_the_paired_phone_of_that_name_is_connected() {
        let (client, server) = p2p().await;
        let asked = fake_bluez(&server, false).await;
        assert_eq!(connect_hfp(&client, "pixel 8").await, Outcome::Connected);
        assert_eq!(*asked.lock().unwrap(), [format!("Pixel 8 {HFP_AG}")]);
        // Headphones offer no calls, an unpaired phone is not touched, a stranger's name is nobody.
        for name in ["Headphones", "Old phone", "Someone"] {
            assert_eq!(
                connect_hfp(&client, name).await,
                Outcome::NoDevice,
                "{name}"
            );
        }
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_refusal_is_told_and_no_bluez_is_no_device() {
        let (client, server) = p2p().await;
        fake_bluez(&server, true).await;
        let o = connect_hfp(&client, "Pixel 8").await;
        assert!(
            matches!(&o, Outcome::Failed(e) if e.contains("Failed")),
            "{o:?}"
        );
        assert!(o.words().contains("could not be connected"));
        let (alone, _server) = p2p().await;
        assert_eq!(connect_hfp(&alone, "Pixel 8").await, Outcome::NoDevice);
    }
}
