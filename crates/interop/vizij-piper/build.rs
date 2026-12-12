//! Self-provisioning build: everything Piper needs, fetched and prepared here so
//! `cargo build` is the whole setup — no API keys, no env vars, no manual steps.
//!
//! 1. Builds `libpiper` (cmake; it fetches espeak-ng) from a pinned piper1-gpl
//!    commit, against a prebuilt onnxruntime taken from its NuGet package.
//! 2. Downloads the default voice from Hugging Face.
//! 3. Patches the voice for phoneme alignments — the upstream Python
//!    `patch_voice_with_alignment` is a one-line graph edit (mark the model's
//!    single `Ceil` tensor as a graph output), reimplemented below as a minimal
//!    ONNX-protobuf surgery so the build needs no Python.
//! 4. Bakes the resulting paths in as compile-time defaults (overridable at run
//!    time via `PIPER_VOICE` / `PIPER_VOICE_CONFIG` / `PIPER_ESPEAK_DATA`).
//!
//! Artifacts land in `~/.cache/vizij-piper` (`%USERPROFILE%\.cache\vizij-piper`
//! on Windows; override: `VIZIJ_PIPER_CACHE`), so they survive `cargo clean` and
//! are shared across checkouts. Network is needed only on the first build.

use std::env;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Pinned piper1-gpl commit (the revision validated in the Piper bootstrap
/// exercise: exact alignment reconciliation on the Python and C APIs).
const PIPER_COMMIT: &str = "4bfd11c5b5998660c52aaa743c4fa05717104e98";

/// The onnxruntime release libpiper is built against: the version its
/// CMakeLists expects. It comes from the `Microsoft.ML.OnnxRuntime` NuGet
/// package, which carries the headers and every desktop platform's shared
/// library, because a NuGet version is immutable once published while a
/// GitHub release's assets can be removed. libpiper's own fallback downloads
/// the GitHub asset without checking the result, so a missing asset surfaces
/// only as a library CMake cannot find.
const ONNXRUNTIME_VERSION: &str = "1.22.0";

/// The default voice. Medium-quality US English — the bootstrap baseline voice.
const VOICE: &str = "en_US-lessac-medium";
const VOICE_URL_DIR: &str =
    "https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium";

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    let cache = cache_dir();
    std::fs::create_dir_all(&cache).expect("create the vizij-piper cache dir");

    let install = build_libpiper(&cache);
    let (voice, voice_config) = provision_voice(&cache);

    // The shared libraries stay in the cache install: an rpath finds them, and
    // on Windows the library loads them from there itself.
    println!("cargo:rustc-link-search=native={}", install.display());
    println!(
        "cargo:rustc-link-search=native={}",
        install.join("lib").display()
    );
    println!("cargo:rustc-link-lib=dylib=piper");
    println!("cargo:rustc-link-lib=dylib=onnxruntime");
    if target_os == "windows" {
        // Windows has no rpath. A binary delay-loads piper.dll instead, and the
        // library loads it, and the onnxruntime.dll it imports, by full path
        // from the install before its first call into it (`dll` in lib.rs).
        // `delayimp` holds MSVC's delay-load helper; it reaches consumers' links,
        // and the link-arg does not.
        println!("cargo:rustc-link-arg=/DELAYLOAD:piper.dll");
        println!("cargo:rustc-link-lib=delayimp");
        println!(
            "cargo:rustc-env=VIZIJ_PIPER_INSTALL_DIR={}",
            install.display()
        );
    } else {
        // Linux: old-style DT_RPATH (transitive) — RUNPATH would not be
        // searched when libpiper.so resolves its own libonnxruntime dependency.
        if target_os == "linux" {
            println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
        }
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", install.display());
        println!(
            "cargo:rustc-link-arg=-Wl,-rpath,{}",
            install.join("lib").display()
        );
    }
    // Exported over the DEP_PIPER_* channel (`links = "piper"`): the link-args
    // above cover only THIS crate's artifacts, so a consumer binary must add
    // the rpath itself — from DEP_PIPER_INSTALL_DIR in its own build script —
    // or, on Windows, `/DELAYLOAD:piper.dll`.
    println!("cargo:install_dir={}", install.display());

    // Baked-in defaults the library falls back to when the env vars are unset.
    println!(
        "cargo:rustc-env=VIZIJ_PIPER_DEFAULT_ESPEAK_DATA={}",
        install.join("espeak-ng-data").display()
    );
    println!(
        "cargo:rustc-env=VIZIJ_PIPER_DEFAULT_VOICE={}",
        voice.display()
    );
    println!(
        "cargo:rustc-env=VIZIJ_PIPER_DEFAULT_VOICE_CONFIG={}",
        voice_config.display()
    );

    generate_bindings(&install);
}

fn cache_dir() -> PathBuf {
    if let Ok(dir) = env::var("VIZIJ_PIPER_CACHE") {
        return PathBuf::from(dir);
    }
    env::home_dir()
        .expect("a home directory (or set VIZIJ_PIPER_CACHE)")
        .join(".cache")
        .join("vizij-piper")
}

/// Build libpiper once per (commit, target); reuse the cached install afterward.
fn build_libpiper(cache: &Path) -> PathBuf {
    let target = env::var("TARGET").unwrap();
    let install = cache.join(format!("libpiper-{}-{target}", &PIPER_COMMIT[..12]));
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let lib_name = match target_os.as_str() {
        "macos" => "libpiper.dylib",
        "windows" => "piper.dll",
        _ => "libpiper.so",
    };
    if install.join(lib_name).exists() && install.join("espeak-ng-data").exists() {
        return install;
    }

    // Short directory names on purpose: espeak-ng's data compiler holds paths
    // in a ~160-byte buffer, and deep build paths get silently truncated
    // (observed as `Bad vowel file` / truncated file names). Keep the whole
    // espeak build path comfortably under that.
    let src = cache.join(format!("src-{}", &PIPER_COMMIT[..12]));
    if !src.join("libpiper/CMakeLists.txt").exists() {
        let url = format!("https://github.com/OHF-Voice/piper1-gpl/archive/{PIPER_COMMIT}.tar.gz");
        let tarball = cache.join(format!("piper1-gpl-{}.tar.gz", &PIPER_COMMIT[..12]));
        download(&url, &tarball);
        // cmake's tar, not the system's: on Windows the PATH can put GNU tar
        // (Git's) first, which reads a `C:` path as a remote host.
        run(Command::new("cmake")
            .current_dir(cache)
            .args(["-E", "tar", "xzf"])
            .arg(&tarball));
        let _ = std::fs::remove_file(&tarball);
        let unpacked = cache.join(format!("piper1-gpl-{PIPER_COMMIT}"));
        std::fs::rename(&unpacked, &src).expect("rename the unpacked piper source");
        assert!(
            src.join("libpiper/CMakeLists.txt").exists(),
            "piper source tarball did not unpack where expected"
        );
    }
    let espeak_build_path_len = src
        .join("libpiper/build/espeak_ng/src/espeak_ng_external-build")
        .as_os_str()
        .len();
    assert!(
        espeak_build_path_len < 140,
        "the build path is too deep for espeak-ng's fixed path buffers \
         ({espeak_build_path_len} chars) — set VIZIJ_PIPER_CACHE to a shorter directory"
    );

    let onnxruntime = provision_onnxruntime(cache);
    let build = src.join("libpiper/build");
    // current_dir(cache): libpiper's CMakeLists writes paths relative to the
    // working directory (a `download/` dir when it fetches onnxruntime
    // itself) — keep anything it writes in the cache, never in the crate.
    // `:PATH` makes CMake store the paths with forward slashes: its generated
    // install script quotes them, where a Windows `\` reads as an escape.
    run(Command::new("cmake")
        .current_dir(cache)
        .arg("-B")
        .arg(&build)
        .arg("-S")
        .arg(src.join("libpiper"))
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg(format!("-DCMAKE_INSTALL_PREFIX:PATH={}", install.display()))
        .arg(format!("-DONNXRUNTIME_DIR:PATH={}", onnxruntime.display())));
    // espeak-ng's data compiler resolves `../phsource` / `../dictsource`
    // relative to ESPEAK_DATA_PATH (the external project's build dir), i.e. one
    // level ABOVE it — where nothing puts them. Pre-plant symlinks to the
    // (future) espeak checkout; they dangle until the external project clones,
    // then resolve. Observed as `phsource/intonation: No such file or
    // directory` during `Compile intonations` otherwise. (Not on Windows,
    // where symlinks need Developer Mode — and upstream's Windows build does
    // without them.)
    if target_os != "windows" {
        let espeak_src = build.join("espeak_ng/src");
        std::fs::create_dir_all(&espeak_src).expect("create the espeak src dir");
        for dir in ["phsource", "dictsource"] {
            let link = espeak_src.join(dir);
            let target = espeak_src.join("espeak_ng_external").join(dir);
            let _ = std::fs::remove_file(&link);
            symlink(&target, &link).expect("plant the espeak data symlink");
        }
    }
    // Sequential on purpose: espeak-ng's data generation is order-sensitive
    // under a parallel make, and cargo exports its jobserver through MAKEFLAGS
    // (which would re-parallelize the child make) — scrub it. `--config`
    // matters to multi-config generators (Visual Studio on Windows); the
    // others ignore it.
    let mut cmake_build = Command::new("cmake");
    cmake_build
        .current_dir(cache)
        .arg("--build")
        .arg(&build)
        .args(["--config", "Release"])
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .env_remove("CARGO_MAKEFLAGS");
    if target_os == "windows" {
        // A labelled stopgap. The espeak-ng commit the pinned libpiper builds
        // tests `__has_include_next` in its compat headers; MSVC lacks it, and
        // MSVC 19.52 (Visual Studio 2026) rejects the undefined macro (C7780)
        // where 19.44 only warns. Every cl.exe reads `CL`, so a forced include
        // defines it as 0. It is redundant, and can go, from a PIPER_COMMIT
        // that includes piper1-gpl's own patch for this (80406f1).
        let shim = src.join("msvc-has-include-next.h");
        std::fs::write(
            &shim,
            "#ifndef __has_include_next\n#define __has_include_next(header) 0\n#endif\n",
        )
        .expect("write the MSVC __has_include_next shim");
        let cl = env::var("CL").unwrap_or_default();
        cmake_build.env("CL", format!("{cl} /FI\"{}\"", shim.display()));
    }
    run(&mut cmake_build);
    run(Command::new("cmake")
        .current_dir(cache)
        .arg("--install")
        .arg(&build)
        .args(["--config", "Release"]));
    // Guarantee the onnxruntime shared libraries are staged: on some platforms
    // libpiper's install step does not carry its prebuilt onnxruntime along —
    // pull any missing ones over from the build tree.
    copy_missing_onnxruntime(&build, &install.join("lib"));
    for dir in ["", "lib", "lib64"] {
        ensure_soname_links(&install.join(dir));
    }
    // CI-only layout dump: cargo:warning always prints, so a loader failure in
    // the workflow log comes with the install layout it failed against.
    if env::var("CI").is_ok() {
        for dir in ["", "lib", "lib64"] {
            if let Ok(entries) = std::fs::read_dir(install.join(dir)) {
                for entry in entries.flatten() {
                    println!(
                        "cargo:warning=piper install: {dir}/{}",
                        entry.file_name().to_string_lossy()
                    );
                }
            }
        }
    }
    install
}

/// Lay out onnxruntime as libpiper's CMakeLists reads `ONNXRUNTIME_DIR`:
/// `include/` with the C and C++ API headers, `lib/` with the library under
/// the name the linker searches and, on Linux and macOS, also under the
/// install name the library records, which is what libpiper's dependency on it
/// names. On Windows the linker reads the import library `onnxruntime.lib`,
/// which names the DLL itself. Idempotent: the layout is cached per version
/// and platform.
fn provision_onnxruntime(cache: &Path) -> PathBuf {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let (rid, file, install_name) = match (os.as_str(), arch.as_str()) {
        ("linux", "x86_64") => (
            "linux-x64",
            "libonnxruntime.so",
            Some("libonnxruntime.so.1".to_string()),
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            "libonnxruntime.so",
            Some("libonnxruntime.so.1".to_string()),
        ),
        ("macos", "x86_64") => (
            "osx-x64",
            "libonnxruntime.dylib",
            Some(format!("libonnxruntime.{ONNXRUNTIME_VERSION}.dylib")),
        ),
        ("macos", "aarch64") => (
            "osx-arm64",
            "libonnxruntime.dylib",
            Some(format!("libonnxruntime.{ONNXRUNTIME_VERSION}.dylib")),
        ),
        ("windows", "x86_64") => ("win-x64", "onnxruntime.lib", None),
        ("windows", "aarch64") => ("win-arm64", "onnxruntime.lib", None),
        _ => panic!("vizij-piper: no prebuilt onnxruntime for {arch} {os}"),
    };
    let dir = cache.join(format!("onnxruntime-{ONNXRUNTIME_VERSION}-{rid}"));
    let lib = dir.join("lib");
    let named = install_name
        .as_ref()
        .is_none_or(|name| lib.join(name).exists());
    if lib.join(file).exists() && named && dir.join("include").exists() {
        return dir;
    }
    let package = cache.join(format!("onnxruntime-{ONNXRUNTIME_VERSION}.nupkg"));
    if !package.exists() {
        download(
            &format!(
                "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/\
                 {ONNXRUNTIME_VERSION}/microsoft.ml.onnxruntime.{ONNXRUNTIME_VERSION}.nupkg"
            ),
            &package,
        );
    }
    let unpacked = cache.join(format!("onnxruntime-{ONNXRUNTIME_VERSION}-nupkg"));
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked).expect("create the onnxruntime unpack dir");
    // cmake's tar reads zip archives and extracts only the members matching
    // the patterns. Not `unzip`: a Windows PATH has none outside Git Bash.
    run(Command::new("cmake")
        .current_dir(&unpacked)
        .args(["-E", "tar", "xf"])
        .arg(&package)
        .arg("build/native/include/*")
        .arg(format!("runtimes/{rid}/native/*")));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the onnxruntime dir");
    std::fs::rename(unpacked.join("build/native/include"), dir.join("include"))
        .expect("move the onnxruntime headers into place");
    std::fs::rename(unpacked.join(format!("runtimes/{rid}/native")), &lib)
        .expect("move the onnxruntime libraries into place");
    if let Some(name) = install_name {
        symlink(file, lib.join(name)).expect("link the onnxruntime library under its install name");
    }
    let _ = std::fs::remove_dir_all(&unpacked);
    dir
}

/// Copy every `libonnxruntime*` shared object found in the build tree into the
/// install's lib dir, unless a file of that name is already staged.
fn copy_missing_onnxruntime(build: &Path, lib_dir: &Path) {
    std::fs::create_dir_all(lib_dir).expect("create the install lib dir");
    let mut stack = vec![build.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy().into_owned();
            if !name.starts_with("libonnxruntime") {
                continue;
            }
            let dest = lib_dir.join(&name);
            if !dest.exists() {
                std::fs::copy(&path, &dest).expect("stage an onnxruntime library");
            }
        }
    }
}

/// A library installed only as `libX.so.<major>.<minor>…` is missing the
/// `libX.so.<major>` SONAME link its dependents' DT_NEEDED names, and the
/// loader then fails even with a correct rpath. Create any missing links
/// (no-op on macOS, whose dylib naming is complete).
fn ensure_soname_links(lib_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(lib_dir) else {
        return; // the layout varies by platform; absent dirs are fine
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy().into_owned();
        // libfoo.so.MAJOR.MINOR.PATCH -> libfoo.so.MAJOR
        let Some(so_pos) = name.find(".so.") else {
            continue;
        };
        let version = &name[so_pos + 4..];
        let mut parts = version.split('.');
        let (Some(major), Some(_minor)) = (parts.next(), parts.next()) else {
            continue; // already a major-only name
        };
        let link = lib_dir.join(format!("{}.so.{major}", &name[..so_pos]));
        if !link.exists() {
            symlink(entry.path(), &link).expect("create the SONAME symlink");
        }
    }
}

/// The build script compiles for the host, so a Windows host needs `symlink` to
/// compile. A Windows target never calls it: it plants no espeak links, its
/// onnxruntime needs no second name, and it installs no `.so` libraries. Only
/// a Unix target built on a Windows host reaches this error. The signature is
/// std's, so the call sites read (and lint) the same on every host.
#[cfg(not(unix))]
fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!(
            "building libpiper for a Unix target needs a Unix host (symlink {} -> {})",
            link.as_ref().display(),
            target.as_ref().display()
        ),
    ))
}

/// Download the default voice (model + config) and patch the model for
/// alignments. Idempotent: the patched model is cached.
fn provision_voice(cache: &Path) -> (PathBuf, PathBuf) {
    let voices = cache.join("voices");
    std::fs::create_dir_all(&voices).expect("create the voices dir");
    let model = voices.join(format!("{VOICE}.onnx"));
    let config = voices.join(format!("{VOICE}.onnx.json"));
    let patched = voices.join(format!("{VOICE}.alignment.onnx"));

    if !config.exists() {
        download(&format!("{VOICE_URL_DIR}/{VOICE}.onnx.json"), &config);
    }
    if !patched.exists() {
        if !model.exists() {
            download(&format!("{VOICE_URL_DIR}/{VOICE}.onnx"), &model);
        }
        let bytes = std::fs::read(&model).expect("read the downloaded voice model");
        let out = patch_alignment(&bytes).expect("patch the voice for alignments");
        std::fs::write(&patched, out).expect("write the patched voice model");
    }
    // libpiper resolves `<model>.json` when no config is given; our wrapper
    // passes the config path explicitly, so the `.alignment.onnx` name is fine.
    (patched, config)
}

fn download(url: &str, to: &Path) {
    let tmp = to.with_extension("part");
    run(Command::new("curl")
        .arg("-fsSL")
        .arg("--retry")
        .arg("3")
        .arg("-o")
        .arg(&tmp)
        .arg(url));
    std::fs::rename(&tmp, to).expect("move the downloaded file into place");
}

fn run(cmd: &mut Command) {
    let desc = format!("{cmd:?}");
    let status = cmd.status().unwrap_or_else(|e| panic!("spawn {desc}: {e}"));
    assert!(status.success(), "command failed: {desc}");
}

fn generate_bindings(install: &Path) {
    let bindings = bindgen::Builder::default()
        .header(install.join("include/piper.h").to_str().unwrap())
        // macOS's C SDK ships no uchar.h (char32_t); libc++ does — parse the
        // header as C++. Linux is fine either way.
        .clang_args(["-x", "c++", "-std=c++17"])
        .clang_arg(format!("-I{}", install.join("include").display()))
        .allowlist_function("piper_.*")
        .allowlist_type("piper_.*")
        .allowlist_var("PIPER_.*")
        .generate()
        .expect("bindgen over piper.h");
    bindings
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("bindings.rs"))
        .expect("write bindings.rs");
}

// ONNX alignment patch — a minimal protobuf surgery.
//==============================================================================
// Upstream's `piper.patch_voice_with_alignment` marks the model's single `Ceil`
// tensor as a graph output, exposing per-phoneme-id sample counts. In protobuf
// terms: find GraphProto.node (field 1) with NodeProto.op_type (field 4) ==
// "Ceil", take its NodeProto.output (field 2), and append a
// ValueInfoProto { name (field 1) } to GraphProto.output (field 12) inside
// ModelProto.graph (field 7). Only the two enclosing length prefixes change.

fn patch_alignment(model: &[u8]) -> Result<Vec<u8>, String> {
    // Locate the graph field (7, length-delimited) among ModelProto's fields.
    let mut pos = 0usize;
    let mut graph_span = None;
    while pos < model.len() {
        let (tag, p) = read_varint(model, pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        pos = p;
        match wire {
            0 => {
                let (_, p) = read_varint(model, pos)?;
                pos = p;
            }
            2 => {
                let (len, p) = read_varint(model, pos)?;
                let start = p;
                let end = start + len as usize;
                if field == 7 {
                    graph_span = Some((start, end));
                }
                pos = end;
            }
            5 => pos += 4,
            1 => pos += 8,
            w => return Err(format!("unexpected wire type {w} in ModelProto")),
        }
    }
    let (gstart, gend) = graph_span.ok_or("no graph field in ModelProto")?;
    let graph = &model[gstart..gend];

    // Scan the graph: collect the Ceil node's output name and the existing
    // graph outputs (for idempotency).
    let mut ceil_outputs: Vec<String> = Vec::new();
    let mut existing_outputs: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while pos < graph.len() {
        let (tag, p) = read_varint(graph, pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        pos = p;
        match wire {
            0 => {
                let (_, p) = read_varint(graph, pos)?;
                pos = p;
            }
            2 => {
                let (len, p) = read_varint(graph, pos)?;
                let start = p;
                let end = start + len as usize;
                match field {
                    1 => {
                        // NodeProto: op_type (4, string), output (2, string).
                        let node = &graph[start..end];
                        let (op, outs) = scan_node(node)?;
                        if op == "Ceil" {
                            ceil_outputs.extend(outs);
                        }
                    }
                    12 => {
                        // ValueInfoProto: name (1, string).
                        if let Some(name) = scan_value_info_name(&graph[start..end])? {
                            existing_outputs.push(name);
                        }
                    }
                    _ => {}
                }
                pos = end;
            }
            5 => pos += 4,
            1 => pos += 8,
            w => return Err(format!("unexpected wire type {w} in GraphProto")),
        }
    }

    let ceil = match ceil_outputs.as_slice() {
        [] => return Err("no Ceil node found — not a Piper VITS voice?".into()),
        [one] => one.clone(),
        many => {
            return Err(format!(
                "multiple Ceil tensors, cannot autodetect: {many:?}"
            ))
        }
    };
    if existing_outputs.iter().any(|n| n == &ceil) {
        return Ok(model.to_vec()); // already patched
    }

    // Encode ValueInfoProto { name = ceil } and wrap it as graph field 12.
    let mut vi = Vec::new();
    vi.push(1 << 3 | 2);
    write_varint(&mut vi, ceil.len() as u64);
    vi.extend_from_slice(ceil.as_bytes());
    let mut appended = Vec::new();
    appended.push(12 << 3 | 2);
    write_varint(&mut appended, vi.len() as u64);
    appended.extend_from_slice(&vi);

    // Re-emit the ModelProto stream, copying every field and growing the graph
    // field by the appended output.
    let mut out = Vec::with_capacity(model.len() + appended.len() + 8);
    let mut pos = 0usize;
    while pos < model.len() {
        let field_start = pos;
        let (tag, p) = read_varint(model, pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        pos = p;
        match wire {
            2 => {
                let (len, p) = read_varint(model, pos)?;
                let start = p;
                let end = start + len as usize;
                if field == 7 {
                    write_varint(&mut out, tag);
                    write_varint(&mut out, len + appended.len() as u64);
                    out.extend_from_slice(&model[start..end]);
                    out.extend_from_slice(&appended);
                } else {
                    out.extend_from_slice(&model[field_start..end]);
                }
                pos = end;
            }
            0 => {
                let (_, p) = read_varint(model, pos)?;
                out.extend_from_slice(&model[field_start..p]);
                pos = p;
            }
            5 => {
                out.extend_from_slice(&model[field_start..pos + 4]);
                pos += 4;
            }
            1 => {
                out.extend_from_slice(&model[field_start..pos + 8]);
                pos += 8;
            }
            w => return Err(format!("unexpected wire type {w} in ModelProto")),
        }
    }
    Ok(out)
}

/// NodeProto: return (op_type, output names).
fn scan_node(node: &[u8]) -> Result<(String, Vec<String>), String> {
    let mut op = String::new();
    let mut outs = Vec::new();
    let mut pos = 0usize;
    while pos < node.len() {
        let (tag, p) = read_varint(node, pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        pos = p;
        match wire {
            0 => {
                let (_, p) = read_varint(node, pos)?;
                pos = p;
            }
            2 => {
                let (len, p) = read_varint(node, pos)?;
                let start = p;
                let end = start + len as usize;
                match field {
                    2 => outs.push(String::from_utf8_lossy(&node[start..end]).into_owned()),
                    4 => op = String::from_utf8_lossy(&node[start..end]).into_owned(),
                    _ => {}
                }
                pos = end;
            }
            5 => pos += 4,
            1 => pos += 8,
            w => return Err(format!("unexpected wire type {w} in NodeProto")),
        }
    }
    Ok((op, outs))
}

/// ValueInfoProto: return the name (field 1) if present.
fn scan_value_info_name(vi: &[u8]) -> Result<Option<String>, String> {
    let mut pos = 0usize;
    while pos < vi.len() {
        let (tag, p) = read_varint(vi, pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        pos = p;
        match wire {
            0 => {
                let (_, p) = read_varint(vi, pos)?;
                pos = p;
            }
            2 => {
                let (len, p) = read_varint(vi, pos)?;
                let start = p;
                let end = start + len as usize;
                if field == 1 {
                    return Ok(Some(String::from_utf8_lossy(&vi[start..end]).into_owned()));
                }
                pos = end;
            }
            5 => pos += 4,
            1 => pos += 8,
            w => return Err(format!("unexpected wire type {w} in ValueInfoProto")),
        }
    }
    Ok(None)
}

fn read_varint(buf: &[u8], mut pos: usize) -> Result<(u64, usize), String> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *buf.get(pos).ok_or("varint past end of buffer")?;
        pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok((value, pos));
        }
        shift += 7;
        if shift >= 64 {
            return Err("varint too long".into());
        }
    }
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}
