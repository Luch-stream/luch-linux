//! The RemoteDesktop portal session that also carries the screencast: the person approves the picture and the
//! control in one dialog, once (the restore token), and touch lands on the stream it is shown in.

use std::os::fd::OwnedFd;

use ashpd::desktop::{
    remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions},
    screencast::{Screencast, SelectSourcesOptions, SourceType},
    PersistMode, Session,
};

/// A started RemoteDesktop session with its one stream.
pub struct Remote {
    pub rd: RemoteDesktop,
    pub session: Session<RemoteDesktop>,
    /// What the person allowed: keyboard, pointer, touch screen (any of them, or none).
    pub devices: DeviceType,
    /// The PipeWire node of the stream: NotifyTouch* and NotifyPointerMotionAbsolute name it.
    pub node: u32,
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
}

fn token_name(source: SourceType) -> &'static str {
    if source == SourceType::VIRTUAL {
        "restore-token-remote-virtual"
    } else if source == SourceType::WINDOW {
        "restore-token-remote-window"
    } else {
        "restore-token-remote"
    }
}

/// Forgets the RemoteDesktop session kept for `source`: the next show asks again in the dialog. A kept one restores
/// the person's earlier choice, remote interaction left off included, and would hold every later show to it.
pub fn forget(source: SourceType, dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join(token_name(source)));
}

/// Opens the combined session and the PipeWire remote of its stream. Its own restore token: a screencast
/// token does not restore a RemoteDesktop session.
/// `cancel`: the show was stopped while the dialog was up (mirror::dialog).
pub async fn open(
    source: SourceType,
    dir: &std::path::Path,
    cancel: &tokio::sync::Notify,
) -> Result<(Remote, OwnedFd), String> {
    let e = |e: ashpd::Error| crate::mirror::portal_error("remote desktop portal", e);
    let token_path = dir.join(token_name(source));
    // A window is picked each time, as in mirror::portal: no choice is restored or kept for it.
    let pick_each_time = source == SourceType::WINDOW;
    let token = std::fs::read_to_string(&token_path)
        .ok()
        .filter(|t| !t.trim().is_empty() && !pick_each_time);
    let persist = if pick_each_time {
        PersistMode::DoNot
    } else {
        PersistMode::ExplicitlyRevoked
    };
    let rd = RemoteDesktop::new().await.map_err(e)?;
    let sc = Screencast::new().await.map_err(e)?;
    crate::mirror::offers(&sc, source).await?;
    let cursor = crate::mirror::cursor_mode(&sc).await;
    let offered = rd
        .available_device_types()
        .await
        .unwrap_or(DeviceType::KEYBOARD | DeviceType::POINTER);
    // A token of another source type restores that one: then ask again, as mirror::portal does.
    for restore in [token.as_deref().map(str::trim), None] {
        let session = rd.create_session(Default::default()).await.map_err(e)?;
        let selected = rd
            .select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(
                        offered
                            & (DeviceType::KEYBOARD
                                | DeviceType::POINTER
                                | DeviceType::TOUCHSCREEN),
                    )
                    .set_persist_mode(persist)
                    .set_restore_token(restore),
            )
            .await;
        match selected {
            Ok(_) => {}
            Err(err) if restore.is_some() && crate::mirror::refused_restore_token(&err) => {
                eprintln!("[luchd] remote desktop portal: {err}; asking again");
                let _ = std::fs::remove_file(&token_path);
                let _ = session.close().await;
                continue;
            }
            Err(err) => return Err(e(err)),
        }
        sc.select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(cursor)
                .set_sources(source)
                .set_multiple(false),
        )
        .await
        .map_err(e)?;
        let options = Default::default();
        let token = crate::mirror::handle_token(&options);
        let started = match crate::mirror::dialog(
            rd.start(&session, None, options),
            cancel,
            crate::mirror::PORTAL_WAIT,
        )
        .await
        {
            Ok(r) => r.map_err(e)?.response().map_err(e)?,
            Err(why) => {
                crate::mirror::close_request(rd.connection(), token).await;
                let _ = session.close().await;
                return Err(why.into());
            }
        };
        let Some(stream) = started.streams().first() else {
            let _ = session.close().await;
            return Err("remote desktop portal: no stream selected".into());
        };
        // Only a kept token restores another type than asked; a choice made in the dialog stands (mirror::portal).
        if restore.is_some() && stream.source_type().is_some_and(|actual| actual != source) {
            let _ = session.close().await;
            continue;
        }
        if let Some(t) = started.restore_token() {
            let _ = std::fs::write(&token_path, t);
        }
        let (node, position, size) = (stream.pipe_wire_node_id(), stream.position(), stream.size());
        let devices = started.devices();
        let fd = sc
            .open_pipe_wire_remote(&session, Default::default())
            .await
            .map_err(e)?;
        return Ok((
            Remote {
                rd,
                session,
                devices,
                node,
                position,
                size,
            },
            fd,
        ));
    }
    Err("remote desktop portal returned a different source type".into())
}
