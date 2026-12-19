# linauto (vendored)

`linauto-protocol`, `linauto-capture` and `linauto-ipc` from [linauto](https://github.com/masterxq/linauto) 0.6.0
(commit `9719fbe`), the phone's side of the projection protocol that car head units speak, by its authors,
GPL-3.0-or-later (`LICENSE`). Luch uses them for its experimental car output (`luchd/src/car`, `docs/car.md`).

Changed here: the manifests (no workspace of their own; `vendored-openssl` added), and `linauto-capture`
without its command-line reader. The sources are as upstream; to update, copy `crates/linauto-protocol` and
`crates/linauto-capture/src` again and run `cargo test -p linauto-protocol`.

linauto is not affiliated with Google; neither is Luch. "Android Auto" is a trademark of Google LLC.
