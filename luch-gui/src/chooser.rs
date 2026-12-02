//! Picking files in the desktop's own dialog, through the FileChooser portal, which any desktop serving
//! xdg-desktop-portal answers.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU32, Ordering},
};

use futures_util::StreamExt;
use zbus::{
    zvariant::{OwnedObjectPath, OwnedValue, Value},
    Connection, MatchRule, MessageStream,
};

#[zbus::proxy(
    interface = "org.freedesktop.portal.FileChooser",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop",
    gen_blocking = false
)]
trait FileChooser {
    fn open_file(
        &self,
        parent_window: &str,
        title: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
}

/// Files of these MIME types, under this name in the dialog.
pub struct Filter {
    pub name: String,
    pub mime: &'static [&'static str],
}

/// A number for each request of this process, for its path.
static REQUESTS: AtomicU32 = AtomicU32::new(0);

async fn responses(conn: &Connection, path: &str) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .path(path.to_string())?
        .build();
    MessageStream::for_match_rule(rule, conn, Some(4)).await
}

/// Opens the dialog and returns the chosen files' paths; none when the person closed it.
pub async fn pick(
    conn: &Connection,
    title: &str,
    many: bool,
    filter: Option<Filter>,
) -> zbus::Result<Vec<String>> {
    let token = format!("luch{}", REQUESTS.fetch_add(1, Ordering::Relaxed));
    // The request's path is known before it exists, so its answer cannot be missed.
    let sender = conn
        .unique_name()
        .map(|n| n.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let expected = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let mut answers = responses(conn, &expected).await?;
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", token.into());
    options.insert("multiple", many.into());
    if let Some(filter) = filter {
        let patterns: Vec<(u32, String)> = filter.mime.iter().map(|m| (1, m.to_string())).collect();
        options.insert("filters", Value::from(vec![(filter.name, patterns)]));
    }
    let handle = FileChooserProxy::new(conn)
        .await?
        .open_file("", title, options)
        .await?;
    // Portals from before the token answer on a path of their own.
    if handle.as_str() != expected {
        answers = responses(conn, handle.as_str()).await?;
    }
    let Some(answer) = answers.next().await else {
        return Ok(Vec::new());
    };
    let body = answer?.body();
    let (code, results): (u32, HashMap<String, OwnedValue>) = body.deserialize()?;
    if code != 0 {
        return Ok(Vec::new());
    }
    let uris: Vec<String> = results
        .get("uris")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| v.try_into().ok())
        .unwrap_or_default();
    Ok(uris.iter().filter_map(|uri| path(uri)).collect())
}

/// The path of a `file://` URI, percent-decoded; `None` for anything else.
pub fn path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let encoded = &rest.as_bytes()[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut i = 0;
    while i < encoded.len() {
        let hex = |at: usize| encoded.get(at).and_then(|c| (*c as char).to_digit(16));
        match (encoded[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                i += 3;
            }
            (c, ..) => {
                bytes.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_uri_is_decoded() {
        assert_eq!(
            path("file:///home/a/%D0%A4%D0%BE%D1%82%D0%BE%201.jpg").as_deref(),
            Some("/home/a/Фото 1.jpg")
        );
        assert_eq!(
            path("file://localhost/tmp/50%.png").as_deref(),
            Some("/tmp/50%.png")
        );
        assert_eq!(path("https://example.org/a.mp4"), None);
    }
}
