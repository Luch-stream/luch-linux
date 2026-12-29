//! One window a session. The first takes the name `dev.luch.Luch` and answers `org.freedesktop.Application`, so that a
//! click on the tray icon, or a second start, brings it forward instead of opening another. The tray icon's menu also
//! asks it for its settings, and to close when Luch is quit (`ActivateAction`).

use std::{
    collections::HashMap,
    sync::{mpsc, Arc, OnceLock},
};

use eframe::egui;
use zbus::{
    connection::Builder,
    zvariant::{OwnedValue, Value},
};

const NAME: &str = "dev.luch.Luch";
const PATH: &str = "/dev/luch/Luch";

/// What the window is asked to do from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Come to the front.
    Show,
    /// Come to the front with the settings open.
    Settings,
    /// Come to the front with the devices to ask for their screen.
    Ask,
    /// Close: Luch is being quit.
    Quit,
}

/// One asking: what for, and the token to come to the front with, where the asker had one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub action: Action,
    pub token: Option<String>,
}

/// Each time the window is asked for.
pub struct Activations {
    asked: mpsc::Receiver<Asked>,
    window: Arc<OnceLock<egui::Context>>,
}

impl Activations {
    /// The window to wake when it is asked for.
    pub fn wake(&self, window: egui::Context) {
        let _ = self.window.set(window);
    }

    /// What has been asked since the last call, without waiting.
    pub fn pending(&self) -> impl Iterator<Item = Asked> + '_ {
        self.asked.try_iter()
    }
}

pub enum Claim {
    /// This is the session's window.
    Ours(Activations),
    /// Another one is, and has been asked to come forward.
    Theirs,
    /// No session bus to settle it on: open as usual.
    Alone,
}

enum Outcome {
    Ours,
    Theirs,
}

struct Application {
    tell: mpsc::Sender<Asked>,
    window: Arc<OnceLock<egui::Context>>,
}

impl Application {
    fn asked(&self, action: Action, platform_data: &HashMap<String, OwnedValue>) {
        let token = platform_data
            .get("activation-token")
            .and_then(|v| <&str>::try_from(v).ok())
            .map(String::from);
        let _ = self.tell.send(Asked { action, token });
        if let Some(window) = self.window.get() {
            window.request_repaint();
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, platform_data: HashMap<String, OwnedValue>) {
        self.asked(Action::Show, &platform_data);
    }

    fn open(&self, _uris: Vec<String>, platform_data: HashMap<String, OwnedValue>) {
        self.asked(Action::Show, &platform_data);
    }

    fn activate_action(
        &self,
        action_name: String,
        _parameter: Vec<OwnedValue>,
        platform_data: HashMap<String, OwnedValue>,
    ) {
        let action = match action_name.as_str() {
            "settings" => Action::Settings,
            "ask" => Action::Ask,
            "quit" => Action::Quit,
            _ => Action::Show,
        };
        self.asked(action, &platform_data);
    }
}

/// Takes the window's name on the bus at `address` (`None`: the session bus), or hands `token` to the window that has it.
pub fn claim(address: Option<String>, token: Option<String>) -> Claim {
    let (tell, asked) = mpsc::channel();
    let window = Arc::new(OnceLock::new());
    let application = Application {
        tell,
        window: window.clone(),
    };
    let (done, outcome) = mpsc::channel();
    // Its own thread, for as long as the window lives: the name is held and answered from there.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        if let Ok(runtime) = runtime {
            runtime.block_on(serve(address, application, token, done));
        }
    });
    match outcome.recv() {
        Ok(Outcome::Ours) => Claim::Ours(Activations { asked, window }),
        Ok(Outcome::Theirs) => Claim::Theirs,
        Err(_) => Claim::Alone,
    }
}

fn bus(address: &Option<String>) -> zbus::Result<Builder<'_>> {
    match address {
        Some(address) => Builder::address(address.as_str()),
        None => Builder::session(),
    }
}

/// Says over `done` whose the name is; dropping it unsaid means there is no telling.
async fn serve(
    address: Option<String>,
    application: Application,
    token: Option<String>,
    done: mpsc::Sender<Outcome>,
) {
    let held = async {
        bus(&address)?
            .serve_at(PATH, application)?
            .name(NAME)?
            .allow_name_replacements(false)
            .replace_existing_names(false)
            .build()
            .await
    };
    match held.await {
        Ok(_connection) => {
            let _ = done.send(Outcome::Ours);
            std::future::pending::<()>().await;
        }
        Err(zbus::Error::NameTaken) => {
            if hand_over(&address, token).await.is_ok() {
                let _ = done.send(Outcome::Theirs);
            }
        }
        Err(_) => {}
    }
}

/// Asks the window that holds the name to come forward.
async fn hand_over(address: &Option<String>, token: Option<String>) -> zbus::Result<()> {
    let mut data: HashMap<&str, Value> = HashMap::new();
    if let Some(token) = token {
        data.insert("activation-token", token.into());
    }
    let connection = bus(address)?.build().await?;
    connection
        .call_method(
            Some(NAME),
            PATH,
            Some("org.freedesktop.Application"),
            "Activate",
            &(data,),
        )
        .await?;
    Ok(())
}
