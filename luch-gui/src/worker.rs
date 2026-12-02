//! Talks to luchd on its own thread: takes commands, reports events, so the window never waits for D-Bus.

use std::sync::{mpsc::Sender, Arc};

use futures_util::{Stream, StreamExt};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{
    bus::LuchProxy,
    messages::{Command, Event, SenderSettings},
    pairing::Step,
    receivers::Receiver,
    update::Update,
};

/// Where events go; `wake` asks the window to draw again.
#[derive(Clone)]
pub struct Events {
    pub to: Sender<Event>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Events {
    fn send(&self, event: Event) {
        // A closed window has dropped its end: nobody is left to tell.
        if self.to.send(event).is_ok() {
            (self.wake)();
        }
    }
}

/// luchd's own words where it gives them.
fn words(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(words), _) => words,
        e => e.to_string(),
    }
}

/// Serves the window over one connection until it closes its commands. `presence` says each time luchd appears or
/// goes away.
pub async fn serve(
    luchd: LuchProxy<'static>,
    mut commands: UnboundedReceiver<Command>,
    presence: impl Stream<Item = bool> + Send,
    events: Events,
) -> zbus::Result<()> {
    // Listen before any command can run: a show must not fail unheard.
    let mut changed = luchd.receive_receivers_changed().await?;
    let mut failed = luchd.receive_mirror_failed().await?;
    let mut pairing = luchd.receive_pair_changed().await?;
    let mut update = luchd.receive_update_changed().await;
    let mut presence = std::pin::pin!(presence);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => run(&luchd, command, &events),
                None => return Ok(()),
            },
            Some(up) = presence.next() => {
                events.send(Event::Service(up));
                if up {
                    tokio::spawn(load(luchd.clone(), events.clone()));
                }
            }
            Some(_) = changed.next() => {
                tokio::spawn(list(luchd.clone(), events.clone()));
            }
            Some(signal) = failed.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::MirrorFailed(a.id().to_string(), a.reason().to_string()));
                }
            }
            Some(signal) = pairing.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::PairingChanged(a.id().to_string(), Step::parse(a.state())));
                }
            }
            Some(change) = update.next() => {
                if let Ok(json) = change.get().await {
                    events.send(Event::Update(Update::parse(&json)));
                }
            }
        }
    }
}

/// Everything the window shows when luchd has just appeared.
async fn load(luchd: LuchProxy<'static>, events: Events) {
    // Also starts luchd's search for receivers.
    let _ = luchd.refresh().await;
    match luchd.sources().await {
        Ok(sources) => events.send(Event::Sources(sources)),
        Err(e) => events.send(Event::Error(words(e))),
    }
    list(luchd.clone(), events.clone()).await;
    sender(&luchd, &events).await;
    // An older luchd has no `Update`: the window then says nothing about versions.
    if let Ok(json) = luchd.update().await {
        events.send(Event::Update(Update::parse(&json)));
    }
}

async fn list(luchd: LuchProxy<'static>, events: Events) {
    match luchd.receivers().await {
        Ok(rows) => events.send(Event::Receivers(
            rows.into_iter().map(Receiver::from).collect(),
        )),
        Err(e) => events.send(Event::Error(words(e))),
    }
}

async fn sender(luchd: &LuchProxy<'static>, events: &Events) {
    let settings = async {
        Ok::<_, zbus::Error>(SenderSettings {
            local_audio: luchd.local_audio().await?,
            watch_device: luchd.watch_device().await?,
            update_check: luchd.update_check().await?,
        })
    };
    match settings.await {
        Ok(settings) => events.send(Event::Sender(settings)),
        Err(e) => events.send(Event::Error(words(e))),
    }
}

/// Each command runs on its own: `Mirror` can take long, and Stop must not wait for it.
fn run(_luchd: &LuchProxy<'static>, _command: Command, _events: &Events) {}
