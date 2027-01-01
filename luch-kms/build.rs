fn main() {
    let mut cc = cc::Build::new();
    let libs = [
        "libavcodec",
        "libavutil",
        "libdrm",
        "egl",
        "glesv2",
        "libva",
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
    cc.file("src/kms.c").flag("-O2").compile("luchkms");
    // Native dependencies must follow the archive that references them for --as-needed.
    for lib in libs {
        pkg_config::probe_library(lib).unwrap_or_else(|e| panic!("{lib}: {e}"));
    }
    println!("cargo:rerun-if-changed=src/kms.c");
    println!("cargo:rerun-if-changed=src/nvenc.h");
    println!("cargo:rerun-if-changed=src/cards.h");
    println!("cargo:rerun-if-changed=src/crash.h");
    println!("cargo:rerun-if-changed=src/game.h");
    println!("cargo:rerun-if-changed=src/efc.h");
    println!("cargo:rerun-if-changed=src/gamescope.h");
    println!("cargo:rerun-if-changed=src/layout.h");
    println!("cargo:rerun-if-changed=src/pointer.h");
    println!("cargo:rerun-if-changed=src/gamescope_colour.h");
    println!("cargo:rerun-if-changed=../luch-vkcap/vkcap.h");
}
