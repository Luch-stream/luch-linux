# Elbrus (e2k)

The `luch-e2k` branch builds luchd, luchctl and luch-recv on Elbrus with Rust 1.87, the newest there (ALT
Sisyphus e2k, `rust-1.87.0-alt1.E2K`). `main` needs Rust 1.92 for gstreamer-rs 0.25. The branch differs from `main` in
these ways:

- gstreamer-rs 0.24 (glib 0.21) instead of 0.25, and ashpd 0.13 instead of 0.14. ashpd 0.13 names its flags as enum
  variants (`SourceType::Monitor`, `DeviceType::Pointer`) and takes `BitFlags` where 0.14 takes the flags themselves.
- `compat.rs` in luchd and luch-recv: `slice::as_chunks` as a trait. It became stable in 1.88; drop the file and its
  imports once e2k has Rust 1.88.
- Cargo.lock is resolved for Rust 1.87 (`CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update`).
- luch-gui is not built: eframe 0.38 needs Rust 1.95.

## Building

The machine needs the e2k patches of crates with machine code in `~/.cargo/config.toml` (`[patch.crates-io]`: `cc`,
`ring`, `libc`, `rustix`… from github.com/helce, `devel_e2k` branches). `ring` builds only with that patched `cc`
(1.11.1), so Cargo.lock keeps that one.

    sudo apt-get install rust rust-cargo gstreamer1.0-devel gst-plugins1.0-devel libavcodec-devel libavutil-devel \
        libva-devel libdrm-devel
    cargo build --release -p luchd -p luchctl -p luch-recv

The build takes about 16 minutes on 8 cores.

## Checked

Built on Simply Linux 11.2 (e2kv5, 8 cores) with GStreamer 1.26.10 and a Radeon RX 5600 (VA-API: `vah264enc`). With
nobody logged in to a desktop, luchd starts, takes its D-Bus name and searches with mDNS (Avahi) and the address scan.
luchctl talks to it, and luch-recv starts. Sending a screen and showing one were not tried: that needs a desktop
session on the machine.
