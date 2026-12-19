//! `dev.luch.Camera1`: phones' cameras and microphones for this computer, on luchd's object next to `dev.luch.Luch1`
//! (docs/dbus.md, docs/camera.md). JSON in and out, as there.

use std::sync::Arc;

use serde_json::Value;
use zbus::{fdo, interface, object_server::SignalEmitter, Connection};

use super::Manager;

pub struct Api {
    pub manager: Arc<Manager>,
}

fn object(text: &str) -> fdo::Result<Value> {
    if text.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| fdo::Error::InvalidArgs(format!("not a JSON object: {text}")))
}

#[interface(name = "dev.luch.Camera1")]
impl Api {
    /// Whether nodes can be made here: PipeWire is installed.
    #[zbus(property)]
    async fn available(&self) -> bool {
        super::pw::available()
    }

    /// Every phone that offers its camera or microphone, and every one enabled here: a JSON array of {"id", "name",
    /// "connected", "enabled", "camera" (the welcome's), "options", "state"}.
    #[zbus(property)]
    async fn phones(&self) -> String {
        self.manager.phones().await.to_string()
    }

    /// Makes the phone's camera and microphone nodes, there from now on (after a restart too). `options`: a JSON
    /// object, or "": {"video", "audio", "width", "height", "fps", "lens"}. Returns the phone's row.
    async fn enable(&self, id: String, options: String) -> fdo::Result<String> {
        self.manager
            .enable(&id, &object(&options)?)
            .await
            .map(|v| v.to_string())
            .map_err(fdo::Error::Failed)
    }

    /// Takes the phone's nodes away.
    async fn disable(&self, id: String) -> fdo::Result<()> {
        self.manager.disable(&id).await.map_err(fdo::Error::Failed)
    }

    /// Asks the phone for its camera and microphone now, whether a program uses the nodes or not.
    async fn start(&self, id: String) -> fdo::Result<()> {
        self.manager.start(&id).await.map_err(fdo::Error::Failed)
    }

    /// Stops them now.
    async fn stop(&self, id: String) -> fdo::Result<()> {
        self.manager.stop(&id).await.map_err(fdo::Error::Failed)
    }

    /// Changes the lens, the torch and the zoom of the running camera, or the size, the rate and which nodes there
    /// are: a JSON object of {"lens", "torch", "zoom", "width", "height", "fps", "video", "audio"}.
    async fn change(&self, id: String, change: String) -> fdo::Result<()> {
        self.manager
            .set(&id, &object(&change)?)
            .await
            .map_err(fdo::Error::Failed)
    }

    /// The camera's newest picture, small, for a settings window: (width, height, RGBA rows top first, its number).
    /// (0, 0, [], 0) while there is none (the camera is off, or no picture came since the first call). Pictures are
    /// made small only for a few seconds after each call: call it as often as the window repaints (10 a second).
    async fn preview(&self, id: String) -> fdo::Result<(u32, u32, Vec<u8>, u64)> {
        match self
            .manager
            .preview(&id)
            .await
            .map_err(fdo::Error::Failed)?
        {
            Some(s) => Ok((s.width, s.height, s.rgba, s.seq)),
            None => Ok((0, 0, Vec::new(), 0)),
        }
    }

    /// The phone's state as JSON: {"state": "off" | "connecting" | "asking" | "on", ...}.
    async fn state(&self, id: String) -> fdo::Result<String> {
        self.manager
            .state(&id)
            .await
            .map(|v| v.to_string())
            .map_err(fdo::Error::Failed)
    }

    /// A phone's state changed: its id and the state as `State` gives it.
    #[zbus(signal)]
    async fn state_changed(emitter: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;
}

/// Tells D-Bus clients that the phones' list changed (a phone connected, a state changed).
pub async fn phones_changed(conn: &Connection) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, Api>(luch_proto::DBUS_PATH)
        .await
    {
        let _ = iface
            .get()
            .await
            .phones_changed(iface.signal_emitter())
            .await;
    }
}

/// Serves the interface, restores the nodes of the phones enabled before, and tells every change of state from then
/// on, in order.
pub async fn serve(
    conn: &Connection,
    phones: Arc<dyn super::Phones>,
    file: Option<std::path::PathBuf>,
) -> zbus::Result<Arc<Manager>> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, Value)>();
    let manager = Arc::new(Manager::new(
        Arc::new(super::Real),
        phones,
        file,
        super::Timing::default(),
        Arc::new(move |id, state| {
            let _ = tx.send((id.to_string(), state.clone()));
        }),
    ));
    conn.object_server()
        .at(
            luch_proto::DBUS_PATH,
            Api {
                manager: manager.clone(),
            },
        )
        .await?;
    let bus = conn.clone();
    tokio::spawn(async move {
        while let Some((id, state)) = rx.recv().await {
            if let Ok(e) = SignalEmitter::new(&bus, luch_proto::DBUS_PATH) {
                let _ = Api::state_changed(&e, &id, &state.to_string()).await;
            }
            phones_changed(&bus).await;
        }
    });
    if super::pw::available() {
        // PipeWire may come up after luchd at login: tried for a minute.
        let manager = manager.clone();
        let bus = conn.clone();
        tokio::spawn(async move {
            for _ in 0..20 {
                match manager.restore().await {
                    Ok(()) => break,
                    Err(e) => eprintln!("[luchd] camera: {e}"),
                }
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
            phones_changed(&bus).await;
        });
    }
    Ok(manager)
}
