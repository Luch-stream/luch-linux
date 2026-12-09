fn main() {
    let mut cc = cc::Build::new();
    let libs = [
        "libavformat",
        "libavcodec",
        "libswscale",
        "libswresample",
        "libavutil",
        "libdrm",
    ];
    for lib in libs {
        let l = pkg_config::Config::new()
            .cargo_metadata(false)
            .probe(lib)
            .unwrap_or_else(|e| panic!("{lib}: {e}"));
        for p in l.include_paths {
            cc.include(p);
        }
    }
    // NVENC's options and which card shows the screen, shared with luch-kms (luch-kms/src/nvenc.h, cards.h).
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    cc.include(std::path::Path::new(&manifest).join("../luch-kms/src"));
    cc.file("src/enc.c")
        .file("src/aac.c")
        .file("src/conv.c")
        .flag("-O2")
        .compile("luchenc");
    // Native dependencies must follow the archive that references them for --as-needed.
    for lib in libs {
        pkg_config::probe_library(lib).unwrap_or_else(|e| panic!("{lib}: {e}"));
    }
    println!("cargo:rerun-if-changed=src/enc.c");
    println!("cargo:rerun-if-changed=src/aac.c");
    println!("cargo:rerun-if-changed=src/conv.c");
    println!("cargo:rerun-if-changed=src/conv.h");
    println!("cargo:rerun-if-changed=../luch-kms/src/nvenc.h");
    println!("cargo:rerun-if-changed=../luch-kms/src/cards.h");
}
