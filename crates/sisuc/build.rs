//! Sets `SISU_COMMIT`, the short hash of the commit being built, for `sisu --version --verbose`,
//! and uses `mold` on Linux when `cc` can run it.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!(
        "cargo::rustc-env=SISU_COMMIT={}",
        commit().unwrap_or_else(|| "unknown".into())
    );
    configure_mold();
    // `HEAD` changes on a checkout. The HEAD reflog gets a line on every commit, checkout and
    // reset, whether the branch's ref is loose or packed, but it is missing when
    // `core.logAllRefUpdates` is false; then the current branch's ref and `packed-refs` stand in.
    // A watched file that is missing makes Cargo rerun on every build, so only existing paths
    // are watched.
    let git_path = |name: &str| git(&["rev-parse", "--git-path", name]).map(PathBuf::from);
    let mut watched = vec![git_path("HEAD"), git_path("logs/HEAD")];
    if !watched[1].as_ref().is_some_and(|path| path.exists()) {
        let branch = git(&["rev-parse", "--symbolic-full-name", "HEAD"])
            .filter(|name| name != "HEAD")
            .and_then(|name| git_path(&name));
        // A packed branch has no ref file until the next commit writes one, so until then the
        // nearest directory that exists is watched: Cargo sees the new file in it.
        watched.push(
            branch.and_then(|path| path.ancestors().find(|p| p.exists()).map(Path::to_path_buf)),
        );
        watched.push(git_path("packed-refs"));
    }
    for path in watched.into_iter().flatten().filter(|path| path.exists()) {
        println!("cargo::rerun-if-changed={}", path.display());
    }
}

/// Uses `mold` for Linux binaries and tests when the caller sets no linker and `cc` finds `mold`.
fn configure_mold() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    println!("cargo::rerun-if-env-changed=PATH");
    println!("cargo::rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    let target_linker_var = target_linker_env_var();
    if let Some(ref var) = target_linker_var {
        println!("cargo::rerun-if-env-changed={var}");
    }
    if rustflags_select_linker() {
        return;
    }
    let driver = target_linker_var
        .as_deref()
        .and_then(std::env::var_os)
        .filter(|value| !value.is_empty());
    if driver.is_none() && std::env::var_os("HOST") != std::env::var_os("TARGET") {
        return;
    }
    let driver = driver.as_deref().unwrap_or_else(|| OsStr::new("cc"));
    let ok = Command::new(driver)
        .args(["-fuse-ld=mold", "-Wl,--version"])
        .output()
        .is_ok_and(|out| out.status.success());
    if !ok {
        return;
    }
    if let Some(ld_mold) = find_on_path("ld.mold") {
        println!("cargo::rerun-if-changed={}", ld_mold.display());
    }
    println!("cargo::rustc-link-arg=-fuse-ld=mold");
}

/// Returns `CARGO_TARGET_<TRIPLE>_LINKER` for the build's target triple.
fn target_linker_env_var() -> Option<String> {
    let target = std::env::var("TARGET").ok()?;
    let upper = target.to_ascii_uppercase().replace(['-', '.'], "_");
    Some(format!("CARGO_TARGET_{upper}_LINKER"))
}

/// Returns whether `CARGO_ENCODED_RUSTFLAGS` already chooses a linker.
fn rustflags_select_linker() -> bool {
    let Ok(flags) = std::env::var("CARGO_ENCODED_RUSTFLAGS") else {
        return false;
    };
    flags.split('\x1f').any(|flag| {
        flag.contains("-fuse-ld=")
            || flag.contains("--ld-path=")
            || flag.starts_with("linker=")
            || flag.starts_with("-Clinker=")
            || flag.starts_with("linker-flavor=")
            || flag.starts_with("-Clinker-flavor=")
    })
}

/// Returns the first executable `program` on `PATH`.
fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    if path.is_empty() {
        return None;
    }
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// The output of `git args`, trimmed, or `None` if git fails.
fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The commit of the workspace being built, or `None` outside its git checkout. Git searches
/// parent directories, so a source tree unpacked inside another repository must not get that
/// repository's commit.
fn commit() -> Option<String> {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let root = Path::new(&manifest).join("../..").canonicalize().ok()?;
    let top = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?)
        .canonicalize()
        .ok()?;
    if top != root {
        return None;
    }
    git(&["rev-parse", "--short=7", "HEAD"])
}
