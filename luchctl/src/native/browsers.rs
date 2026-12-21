//! Browser profiles and native messaging destinations on Linux.

#[derive(Clone, Copy)]
pub(super) enum Engine {
    Chromium,
    Gecko,
}

/// Detection and registration are independent: Firefox and Zen share a host directory.
pub(super) struct Browser {
    name: &'static str,
    pub(super) profiles: &'static [&'static str],
    pub(super) native_hosts: &'static str,
    pub(super) engine: Engine,
    /// The Flathub app id and where it looks for host manifests inside its own data (`~/.var/app/<id>`).
    pub(super) flatpak: Option<(&'static str, &'static [&'static str])>,
}

const MOZILLA_HOSTS: &str = ".mozilla/native-messaging-hosts";

pub(super) const BROWSERS: &[Browser] = &[
    Browser {
        name: "Chrome",
        profiles: &[".config/google-chrome"],
        native_hosts: ".config/google-chrome/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: Some((
            "com.google.Chrome",
            &["config/google-chrome/NativeMessagingHosts"],
        )),
    },
    Browser {
        name: "Chromium",
        profiles: &[".config/chromium"],
        native_hosts: ".config/chromium/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: Some((
            "org.chromium.Chromium",
            &["config/chromium/NativeMessagingHosts"],
        )),
    },
    Browser {
        name: "Brave",
        profiles: &[".config/BraveSoftware/Brave-Browser"],
        native_hosts: ".config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: Some((
            "com.brave.Browser",
            &["config/BraveSoftware/Brave-Browser/NativeMessagingHosts"],
        )),
    },
    Browser {
        name: "Brave Origin",
        profiles: &[".config/BraveSoftware/Brave-Origin"],
        native_hosts: ".config/BraveSoftware/Brave-Origin/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: None,
    },
    Browser {
        name: "Edge",
        profiles: &[".config/microsoft-edge"],
        native_hosts: ".config/microsoft-edge/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: Some((
            "com.microsoft.Edge",
            &["config/microsoft-edge/NativeMessagingHosts"],
        )),
    },
    Browser {
        name: "Yandex",
        profiles: &[".config/yandex-browser"],
        native_hosts: ".config/yandex-browser/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: None,
    },
    Browser {
        name: "Firefox",
        profiles: &[".mozilla"],
        native_hosts: MOZILLA_HOSTS,
        engine: Engine::Gecko,
        flatpak: Some(("org.mozilla.firefox", &[MOZILLA_HOSTS])),
    },
    Browser {
        name: "Zen",
        profiles: &[".zen", ".config/zen"],
        native_hosts: MOZILLA_HOSTS,
        engine: Engine::Gecko,
        // Firefox's directory, as the Zen from the system reads; reports differ on whether the Flatpak reads its
        // own `.zen` one instead, so both get the manifest.
        flatpak: Some((
            "app.zen_browser.zen",
            &[MOZILLA_HOSTS, ".zen/native-messaging-hosts"],
        )),
    },
];

pub fn browser_names() -> String {
    BROWSERS
        .iter()
        .map(|b| b.name)
        .collect::<Vec<_>>()
        .join(", ")
}
