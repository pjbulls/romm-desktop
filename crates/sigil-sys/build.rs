use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn c_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    v.sort();
    v
}

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("vendor/argosy-sigil");
    if !root.join("include/sigil.h").exists() {
        panic!(
            "vendored argosy-sigil is missing at {} (see crates/sigil-sys/VENDOR.md)",
            root.display()
        );
    }
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-changed=build.rs");

    let chdr = root.join("third_party/libchdr");
    let zstd = chdr.join("deps/zstd-1.5.6/lib");
    let zlib = chdr.join("deps/zlib-1.3.1");
    let lzma = chdr.join("deps/lzma-24.05");
    let aes = root.join("third_party/tiny-AES-c");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let msvc = env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc");

    let mut b = cc::Build::new();
    b.warnings(false);

    b.files(c_files(&zstd.join("common")));
    b.files(c_files(&zstd.join("decompress")));
    for f in [
        "adler32", "compress", "crc32", "deflate", "infback", "inffast", "inflate", "inftrees", "trees",
        "uncompr", "zutil",
    ] {
        b.file(zlib.join(format!("{f}.c")));
    }
    for f in [
        "Alloc", "Bra86", "BraIA64", "CpuArch", "Delta", "LzFind", "Lzma86Dec", "LzmaDec", "Sort",
    ] {
        b.file(lzma.join(format!("src/{f}.c")));
    }
    for f in ["bitstream", "cdrom", "chd", "flac", "huffman"] {
        b.file(chdr.join(format!("src/libchdr_{f}.c")));
    }
    b.file(aes.join("aes.c"));
    b.files(c_files(&root.join("src")));
    // Ours, not Sigil's: exposes its Xbox re-signer, which has no public entry point.
    println!("cargo:rerun-if-changed=src/xbox_seal_shim.c");
    b.file("src/xbox_seal_shim.c");

    b.include(root.join("include"));
    b.include(root.join("src"));
    b.include(chdr.join("include"));
    b.include(&zstd).include(zstd.join("common"));
    b.include(&zlib);
    b.include(lzma.join("include"));
    b.include(&aes);

    b.define("ZSTD_DISABLE_ASM", "1");
    // Sigil's CMakeLists.txt gives its bundled zlib `Z_PREFIX` (PUBLIC, so every source that
    // includes zlib.h sees it) and renames zlib's one unprefixed global, `z_errmsg`. Together
    // they keep every zlib symbol in this library under a `z_` / `sigil_` name, so it cannot
    // collide with a system or other-crate zlib linked into the same binary. One compile unit
    // here, so both apply to all of it; nothing outside zlib's own sources names `z_errmsg`.
    b.define("Z_PREFIX", None);
    b.define("z_errmsg", "sigil_z_errmsg");
    b.define("_7ZIP_ST", None);
    b.define("FLAC__NO_DLL", None);
    b.define("FLAC__HAS_OGG", "0");
    b.define("AES128", "1").define("CBC", "0").define("CTR", "1").define("ECB", "1");
    b.define("SIGIL_VERSION_STRING", "\"2.2.0\"");
    if target_os == "linux" {
        b.define("_POSIX_C_SOURCE", "200809L");
        b.define("_DEFAULT_SOURCE", None);
        b.define("_FILE_OFFSET_BITS", "64");
    }

    if msvc {
        b.flag(format!("/FI{}", root.join("src/sigil_compat.h").display()));
    } else {
        b.std("c99");
        b.flag_if_supported("-fvisibility=hidden");
    }

    b.compile("sigil");

    if target_os == "windows" {
        println!("cargo:rustc-link-lib=shell32");
    }
}
