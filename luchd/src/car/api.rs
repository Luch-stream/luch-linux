//! `dev.luch.Car1`: the experimental car output, on luchd's object next to `dev.luch.Luch1` (docs/car.md,
//! docs/dbus.md). JSON in and out.

use std::sync::Arc;

use serde_json::Value;
use zbus::{fdo, interface, object_server::SignalEmitter, Connection};

use super::{session::Ask, Manager};

pub struct Api {
    pub manager: Arc<Manager>,
}

#[interface(name = "dev.luch.Car1")]
impl Api {
    /// What the car output does now, JSON: `enabled`, `accepted` (the warning), `wireless`, `usb`, `max`,
    /// `state` ("off", "waiting", "connected"), `transport`, `car`, `showing` ("dashboard", "screen"), `driving`,
    /// `stage`, `last` (the last connection's record summary), `bluetooth` (in words), `usb_controllers`,
    /// `usb_service`, `records` (where the records are).
    #[zbus(property)]
    async fn state(&self) -> String {
        self.manager.state().await.to_string()
    }

    /// Turns the output on. `accept_experimental` must be true the first time: the person read that it is an
    /// experiment and that every connection is recorded in detail (kept on this computer, sent only with "Report a
    /// problem"). `options`: JSON or "": {"wireless", "usb", "max_width", "max_height", "max_fps"}.
    async fn enable(&self, accept_experimental: bool, options: String) -> fdo::Result<()> {
        let o: Value = if options.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&options).map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?
        };
        self.manager
            .enable(accept_experimental, &o)
            .await
            .map_err(fdo::Error::AccessDenied)
    }

    async fn disable(&self) {
        self.manager.disable().await;
    }

    /// A head unit over TCP (`host:port`): linauto's simulator, or one on the network.
    async fn connect_tcp(&self, address: String) -> fdo::Result<()> {
        self.manager
            .connect_tcp(&address)
            .await
            .map_err(fdo::Error::Failed)
    }

    /// This computer's screen on the car (parked only), or Luch's car screen again.
    async fn show_screen(&self) -> fdo::Result<()> {
        self.manager
            .ask(Ask::Screen)
            .await
            .map_err(fdo::Error::Failed)
    }

    async fn show_dashboard(&self) -> fdo::Result<()> {
        self.manager
            .ask(Ask::Dashboard)
            .await
            .map_err(fdo::Error::Failed)
    }

    /// Ends the connection to the car.
    async fn stop(&self) -> fdo::Result<()> {
        self.manager
            .ask(Ask::Stop)
            .await
            .map_err(fdo::Error::Failed)
    }

    /// The newest records' summaries (report.json), newest first, as a JSON array.
    async fn records(&self) -> String {
        Value::Array(
            super::record::newest(10)
                .into_iter()
                .filter(|(n, _)| n.ends_with("report.json"))
                .filter_map(|(_, t)| serde_json::from_str(&t).ok())
                .collect(),
        )
        .to_string()
    }
}

/// Tells D-Bus clients that the state changed.
pub async fn state_changed(conn: &Connection) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, Api>(luch_proto::DBUS_PATH)
        .await
    {
        let _ = iface
            .get()
            .await
            .state_changed(iface.signal_emitter())
            .await;
    }
}

/// Serves the interface and starts the output if it was on.
pub async fn serve(conn: &Connection, sys: Option<Connection>) -> zbus::Result<Arc<Manager>> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let manager = Manager::new(
        sys,
        Some(conn.clone()),
        Box::new(move || {
            let _ = tx.send(());
        }),
    );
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
        while rx.recv().await.is_some() {
            // A burst of changes is told once.
            while rx.try_recv().is_ok() {}
            state_changed(&bus).await;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
    manager.start_workers().await;
    let _ = SignalEmitter::new(conn, luch_proto::DBUS_PATH);
    Ok(manager)
}
