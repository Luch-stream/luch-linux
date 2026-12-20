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
    // App ID and host directory relative to the Flatpak's own data directory.
    pub(super) flatpak: Option<(&'static str, &'static str)>,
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
            "config/google-chrome/NativeMessagingHosts",
        )),
    },
    Browser {
        name: "Chromium",
        profiles: &[".config/chromium"],
        native_hosts: ".config/chromium/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: Some((
            "org.chromium.Chromium",
            "config/chromium/NativeMessagingHosts",
        )),
    },
    Browser {
        name: "Brave",
        profiles: &[".config/BraveSoftware/Brave-Browser"],
        native_hosts: ".config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
        engine: Engine::Chromium,
        flatpak: Some((
            "com.brave.Browser",
            "config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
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
            "config/microsoft-edge/NativeMessagingHosts",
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
        flatpak: Some(("org.mozilla.firefox", MOZILLA_HOSTS)),
    },
    Browser {
        name: "Zen",
        profiles: &[".zen", ".config/zen"],
        native_hosts: MOZILLA_HOSTS,
        engine: Engine::Gecko,
        flatpak: None,
    },
];

pub fn browser_names() -> String {
    BROWSERS
        .iter()
        .map(|b| b.name)
        .collect::<Vec<_>>()
        .join(", ")
}
