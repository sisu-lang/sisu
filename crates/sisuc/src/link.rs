//! Links an object file with the Sisu runtime into an executable. The system C
//! compiler drives the linker, so it also adds the C startup code and libc.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use crate::{Allocator, Sanitizer};

/// What a link needs besides the object file.
pub(crate) struct Linking<'a> {
    /// The runtime library, found before the compile.
    pub(crate) runtime: &'a Path,
    pub(crate) output: &'a Path,
    pub(crate) linker: Option<&'a str>,
    /// The sanitizer that the objects are built for; its runtime is linked in.
    pub(crate) sanitize: Option<Sanitizer>,
}

/// Links `objects`, in order, with `cc`'s default linker, or with `ld.<linker>` through
/// `cc -fuse-ld=<linker>`.
pub(crate) fn link(objects: &[PathBuf], linking: &Linking<'_>) -> Result<(), String> {
    let Linking {
        runtime,
        output,
        linker,
        sanitize,
    } = *linking;
    let mut cc = Command::new("cc");
    if sanitize.is_some() {
        cc.arg("-fsanitize=address");
    }
    if let Some(linker) = linker {
        cc.arg(format!("-fuse-ld={linker}"));
    }
    // The runtime archive holds the DWARF of Rust's standard library, and Sisu emits no debug info
    // of its own. `-S` drops it, and the symbol table stays, so Valgrind keeps the names.
    // `--gc-sections` drops uncalled runtime sections so small programs stay small. Linux only:
    // `ld64` does not copy DWARF, and nobody has checked `-S` or `-dead_strip` there. When Sisu
    // emits its own debug info, `-S` must go or become conditional.
    if cfg!(target_os = "linux") {
        cc.arg("-Wl,-S");
        cc.arg("-Wl,--gc-sections");
    }
    // `output`, not `status`: cc's messages go into the tool error, so stderr stays one format.
    let out = cc
        .args(objects)
        .arg(runtime)
        // libm, after the runtime, for the C math functions. Not for `fmod`, which `frem`
        // lowers to: the runtime's compiler_builtins defines it, weakly, and is linked first.
        .arg("-lm")
        .arg("-o")
        .arg(output)
        .output()
        .map_err(|e| format!("cannot run cc: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(cc_failure(
        out.status,
        &String::from_utf8_lossy(&out.stderr),
        linker,
    ))
}

/// Checks before the compile that `cc` is available, or that `cc` finds `linker`.
///
/// Without `linker`, probes `cc` on `PATH` and falls back to `cc --version`. With `linker`,
/// runs `cc -fuse-ld=<linker> -Wl,--version` on Linux.
pub(crate) fn probe_linker(linker: Option<&str>) -> Result<(), String> {
    let Some(linker) = linker else {
        return probe_cc();
    };
    // shortcut: Linux only. Apple's clang looks for `ld64.<name>`, and nobody has checked that it
    // accepts `--version`; macOS keeps the late check in `link`. Probe on macOS after a check on
    // a Mac.
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let out = Command::new("cc")
        .arg(format!("-fuse-ld={linker}"))
        .arg("-Wl,--version")
        .output()
        .map_err(|e| format!("cannot run cc: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    // gcc's `collect2` reads `--version` as verbose: it prints its version and then the whole
    // linker command line, which is not part of the failure.
    let stderr = String::from_utf8_lossy(&out.stderr);
    let kept = if stderr.starts_with("collect2 version ") {
        stderr
            .split_once('\n')
            .and_then(|(_, rest)| rest.split_once('\n'))
            .map_or("", |(_, rest)| rest)
    } else {
        &stderr
    };
    Err(cc_failure(out.status, kept, Some(linker)))
}

/// The message for a `cc` that failed with `status` and `stderr`: its status, a note when
/// `linker` is not on PATH, and its stderr.
fn cc_failure(status: ExitStatus, stderr: &str, linker: Option<&str>) -> String {
    let mut message = format!("cc failed: {status}");
    // A missing `ld.lld` makes gcc say only "cannot find 'ld'", which names the wrong program.
    // `cc` also finds linkers off PATH, so the check waits until it has failed. Clang on macOS
    // looks for `ld64.<name>`.
    let prefix = if cfg!(target_os = "macos") {
        "ld64"
    } else {
        "ld"
    };
    if let Some(program) = linker.map(|linker| format!("{prefix}.{linker}"))
        && !on_path(&program)
    {
        message = format!("linker {program} not found on PATH; {message}");
    }
    match stderr.trim() {
        "" => message,
        detail => format!("{message}\n{detail}"),
    }
}

/// Checks before the compile that `cc` can run when `PATH` is set.
fn probe_cc() -> Result<(), String> {
    probe_cc_with(std::env::var_os("PATH").as_deref(), run_cc_version)
}

/// Checks whether `cc` is on `path`, or runs `fallback` when `path` is set and misses `cc`.
fn probe_cc_with(
    path: Option<&OsStr>,
    fallback: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let Some(path) = path else {
        return Ok(());
    };
    if executable_on_path("cc", path) {
        return Ok(());
    }
    fallback()
}

/// Runs `cc --version` so the OS reports why `cc` cannot run.
fn run_cc_version() -> Result<(), String> {
    Command::new("cc")
        .arg("--version")
        .output()
        .map(|_| ())
        .map_err(|e| format!("cannot run cc: {e}"))
}

/// Returns whether a directory in a non-empty `path` holds an executable `program` file.
fn executable_on_path(program: &str, path: &OsStr) -> bool {
    if path.is_empty() {
        return false;
    }
    std::env::split_paths(path).any(|dir| {
        std::fs::metadata(dir.join(program))
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

/// Returns whether a directory on `PATH` holds an executable `program` file.
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| executable_on_path(program, &path))
}

/// The command in a clone that builds the runtime archive where the running `sisu` looks for it:
/// `cargo build` fills `target/debug` for a debug `sisu` and `target/release` for a release one.
const fn rebuild_command(debug: bool) -> &'static str {
    if debug {
        "cargo build --workspace"
    } else {
        "cargo build --workspace --release"
    }
}

/// The file name of the runtime archive on `allocator`.
const fn archive_name(allocator: Allocator) -> &'static str {
    match allocator {
        Allocator::Mimalloc => "libsisu_runtime_mimalloc.a",
        Allocator::System => "libsisu_runtime_system.a",
    }
}

/// The runtime archive on `allocator`. It is next to `sisu`, in a Cargo target directory or in an
/// install: `libsisu_runtime_mimalloc.a` or `libsisu_runtime_system.a`.
pub(crate) fn runtime_library(allocator: Allocator) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate sisu: {e}"))?;
    let path = exe.with_file_name(archive_name(allocator));
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "runtime library not found at {}; run the Sisu install line again, or run \
             `{}` in a clone",
            path.display(),
            rebuild_command(cfg!(debug_assertions))
        ))
    }
}

/// The runtime archive on `allocator` for a unit test.
///
/// Nextest's setup script writes `SISU_TEST_RUNTIME_DIR`. Without it, search ancestors above the
/// binary's folder, then fall back two levels up.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn test_runtime(allocator: Allocator) -> PathBuf {
    let exe = std::env::current_exe().expect("the test binary should know its path");
    test_runtime_in(
        std::env::var_os("SISU_TEST_RUNTIME_DIR").as_deref(),
        &exe,
        allocator,
    )
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn test_runtime_in(env_dir: Option<&OsStr>, exe: &Path, allocator: Allocator) -> PathBuf {
    let archive = archive_name(allocator);
    if let Some(dir) = env_dir {
        let path = Path::new(dir).join(archive);
        if path.is_file() {
            return path;
        }
    }
    // Skip the binary and its immediate folder (such as `deps/`) so an instrumented copy never
    // wins over `target/debug/`.
    if let Some(dir) = exe.ancestors().skip(2).find(|d| d.join(archive).is_file()) {
        return dir.join(archive);
    }
    exe.parent()
        .and_then(Path::parent)
        .expect("the test binary should be two levels inside the target directory")
        .join(archive)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn rebuild_command_should_name_the_profile_of_the_running_sisu() {
        assert_eq!(rebuild_command(true), "cargo build --workspace");
        assert_eq!(rebuild_command(false), "cargo build --workspace --release");
    }

    #[test]
    fn test_runtime_in_should_prefer_env_dir_and_search_ancestors_for_archive() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                drop(std::fs::remove_dir_all(&self.0));
            }
        }

        let root =
            TempDir(std::env::temp_dir().join(format!("sisu-test-runtime-{}", std::process::id())));
        drop(std::fs::remove_dir_all(&root.0));

        let env_dir = root.0.join("env");
        let empty_dir = root.0.join("empty");
        let debug_dir = root.0.join("target/debug");
        let deps_dir = debug_dir.join("deps");
        let nightly_dir = debug_dir.join("build/sisuc/abc123");
        let nowhere_exe = root.0.join("nowhere/deps/sisuc-abc");
        for dir in [&env_dir, &empty_dir, &deps_dir, &nightly_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::create_dir_all(nowhere_exe.parent().unwrap()).unwrap();

        for allocator in [Allocator::Mimalloc, Allocator::System] {
            let name = archive_name(allocator);
            std::fs::write(env_dir.join(name), b"").unwrap();
            std::fs::write(deps_dir.join(name), b"").unwrap();
            std::fs::write(debug_dir.join(name), b"").unwrap();

            let stable_exe = deps_dir.join("sisuc-abc");
            let nightly_exe = nightly_dir.join("sisuc-abc");

            // 1. `Some(dir)` holding the archive wins even when `exe` is elsewhere.
            assert_eq!(
                test_runtime_in(Some(env_dir.as_os_str()), &nowhere_exe, allocator),
                env_dir.join(name),
            );
            // 2. `Some(empty_dir)` falls back to ancestor search under `exe`.
            assert_eq!(
                test_runtime_in(Some(empty_dir.as_os_str()), &stable_exe, allocator),
                debug_dir.join(name),
            );
            // 3. Stable layout skips `deps/` so `debug/` wins over `deps/`.
            assert_eq!(
                test_runtime_in(None, &stable_exe, allocator),
                debug_dir.join(name),
            );
            // 4. Nightly layout walks ancestors up to `target/debug/`.
            assert_eq!(
                test_runtime_in(None, &nightly_exe, allocator),
                debug_dir.join(name),
            );
            // 5. When no ancestor has the archive, fall back two levels up.
            assert_eq!(
                test_runtime_in(None, &nowhere_exe, allocator),
                root.0.join("nowhere").join(name),
            );
        }
    }

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("sisu-link-{label}-{}", std::process::id()));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    fn write_file_with_mode(path: &Path, mode: u32) {
        std::fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn executable_on_path_should_require_an_executable_file_in_a_non_empty_path() {
        use std::os::unix::fs::symlink;
        use std::path::Component;

        let root = ScratchDir::new("exec-on-path");
        let empty_dir = root.0.join("empty");
        let dir_named_cc = root.0.join("dir_cc");
        let non_exec_dir = root.0.join("non_exec");
        let exec_dir = root.0.join("exec");
        let broken_link_dir = root.0.join("broken_link");
        let exec_link_dir = root.0.join("exec_link");
        let non_exec_link_dir = root.0.join("non_exec_link");
        for dir in [
            &empty_dir,
            &dir_named_cc,
            &non_exec_dir,
            &exec_dir,
            &broken_link_dir,
            &exec_link_dir,
            &non_exec_link_dir,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }

        let cc_dir = dir_named_cc.join("cc");
        std::fs::create_dir(&cc_dir).unwrap();
        std::fs::set_permissions(&cc_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        let non_exec_cc = non_exec_dir.join("cc");
        write_file_with_mode(&non_exec_cc, 0o644);

        let exec_cc = exec_dir.join("cc");
        write_file_with_mode(&exec_cc, 0o755);

        symlink(root.0.join("missing"), broken_link_dir.join("cc")).unwrap();
        symlink(&exec_cc, exec_link_dir.join("cc")).unwrap();
        symlink(&non_exec_cc, non_exec_link_dir.join("cc")).unwrap();

        // Relative path to an executable file, so removing `path.is_empty()` fails here.
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
        let target = exec_cc.canonicalize().unwrap();
        let mut rel_exec = PathBuf::new();
        for component in cwd.components() {
            if matches!(component, Component::Normal(_)) {
                rel_exec.push("..");
            }
        }
        for component in target.components() {
            if let Component::Normal(part) = component {
                rel_exec.push(part);
            }
        }
        let rel_exec = rel_exec.to_str().unwrap();

        assert!(!executable_on_path("cc", OsStr::new("")));
        assert!(!executable_on_path(rel_exec, OsStr::new("")));
        assert!(!executable_on_path("cc", empty_dir.as_os_str()));
        assert!(!executable_on_path("cc", dir_named_cc.as_os_str()));
        assert!(!executable_on_path("cc", non_exec_dir.as_os_str()));
        assert!(executable_on_path("cc", exec_dir.as_os_str()));

        let joined = std::env::join_paths([&non_exec_dir, &exec_dir]).unwrap();
        assert!(executable_on_path("cc", &joined));

        assert!(!executable_on_path("cc", broken_link_dir.as_os_str()));
        assert!(executable_on_path("cc", exec_link_dir.as_os_str()));
        assert!(!executable_on_path("cc", non_exec_link_dir.as_os_str()));
    }

    #[test]
    fn probe_cc_with_should_skip_unset_path_avoid_fallback_when_found_and_delegate_otherwise() {
        let root = ScratchDir::new("probe-cc-with");
        let empty_dir = root.0.join("empty");
        let non_exec_dir = root.0.join("non_exec");
        let exec_dir = root.0.join("exec");
        for dir in [&empty_dir, &non_exec_dir, &exec_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        write_file_with_mode(&non_exec_dir.join("cc"), 0o644);
        write_file_with_mode(&exec_dir.join("cc"), 0o755);

        let mut calls = 0;
        assert_eq!(
            probe_cc_with(None, || {
                calls += 1;
                Err("should not run".to_owned())
            }),
            Ok(())
        );
        assert_eq!(calls, 0);

        assert_eq!(
            probe_cc_with(Some(exec_dir.as_os_str()), || {
                calls += 1;
                Err("should not run".to_owned())
            }),
            Ok(())
        );
        assert_eq!(calls, 0);

        assert_eq!(
            probe_cc_with(Some(OsStr::new("")), || {
                calls += 1;
                Ok(())
            }),
            Ok(())
        );
        assert_eq!(calls, 1);

        assert_eq!(
            probe_cc_with(Some(OsStr::new("")), || {
                calls += 1;
                Err("missing".to_owned())
            }),
            Err("missing".to_owned())
        );
        assert_eq!(calls, 2);

        assert_eq!(
            probe_cc_with(Some(non_exec_dir.as_os_str()), || {
                calls += 1;
                Ok(())
            }),
            Ok(())
        );
        assert_eq!(calls, 3);

        assert_eq!(
            probe_cc_with(Some(non_exec_dir.as_os_str()), || {
                calls += 1;
                Err("denied".to_owned())
            }),
            Err("denied".to_owned())
        );
        assert_eq!(calls, 4);

        assert_eq!(
            probe_cc_with(Some(empty_dir.as_os_str()), || {
                calls += 1;
                Err("missing".to_owned())
            }),
            Err("missing".to_owned())
        );
        assert_eq!(calls, 5);
    }

    #[test]
    fn run_cc_version_should_succeed_when_cc_is_available() {
        assert_eq!(run_cc_version(), Ok(()));
    }
}
