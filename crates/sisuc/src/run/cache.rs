//! Executable cache helpers for `sisu run`.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::codegen::OptLevel;
use crate::mir::Takes;
use crate::{Allocator, Backend, Sanitizer};

/// Schema tag included in every cache key.
pub(super) const SCHEMA_VERSION: &str = "sisu-run-cache-v1";

/// Default maximum total size of cached executables (1 GiB).
pub(super) const DEFAULT_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// Minimum age before stale `.tmp-sisu-*` staging entries are swept (1 hour).
pub(super) const STALE_TMP_AGE: Duration = Duration::from_secs(3600);

/// Parsed value of `SISU_CACHE_MAX_SIZE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SizeLimit {
    Bytes(u64),
    Unlimited,
}

/// Summary of entries evicted during post-write cache maintenance.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct EvictionReport {
    pub(super) evicted_count: usize,
    pub(super) evicted_bytes: u64,
}

/// Metadata stamp identifying a compiler or runtime binary without reading its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileStamp {
    pub(super) len: u64,
    pub(super) mtime_secs: i64,
    pub(super) mtime_nanos: u32,
    pub(super) ino: u64,
}

impl FileStamp {
    /// Extracts size, modification time, and inode from Unix file metadata.
    pub(super) fn from_metadata(meta: &fs::Metadata) -> Self {
        let nanos = meta.mtime_nsec().clamp(0, 999_999_999);
        Self {
            len: meta.len(),
            mtime_secs: meta.mtime(),
            mtime_nanos: u32::try_from(nanos).expect("clamped mtime_nsec should fit in u32"),
            ino: meta.ino(),
        }
    }
}

/// Inputs hashed into a `sisu run` cache key.
pub(super) struct CacheKeyInput<'a> {
    pub(super) schema: &'a str,
    pub(super) pkg_version: &'a str,
    pub(super) commit: &'a str,
    pub(super) llvm_version: (u32, u32, u32),
    pub(super) target_triple: &'a [u8],
    pub(super) compiler: FileStamp,
    pub(super) runtime: FileStamp,
    pub(super) backend: &'a Backend,
    pub(super) is_inline: bool,
    pub(super) display_path: &'a str,
    // shortcut: hashes the entry file only, hash every imported file when modules land.
    pub(super) source: &'a str,
}

/// Result of inspecting the cache directory and entry path for one key.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Lookup {
    Hit(PathBuf),
    Miss { dir: PathBuf, path: PathBuf },
    Fallback(String),
}

/// Computes the 64-character lowercase hex SHA-256 cache key for `input`.
pub(super) fn compute_key(input: &CacheKeyInput<'_>) -> String {
    let mut hasher = Sha256::new();
    hash_bytes(&mut hasher, input.schema.as_bytes());
    hash_bytes(&mut hasher, input.pkg_version.as_bytes());
    hash_bytes(&mut hasher, input.commit.as_bytes());
    hasher.update(input.llvm_version.0.to_le_bytes());
    hasher.update(input.llvm_version.1.to_le_bytes());
    hasher.update(input.llvm_version.2.to_le_bytes());
    hash_bytes(&mut hasher, input.target_triple);
    hash_stamp(&mut hasher, input.compiler);
    hash_stamp(&mut hasher, input.runtime);

    let Backend {
        level,
        rc_checks,
        linker,
        allocator,
        sanitize,
        units,
        takes,
    } = input.backend;
    let level = match level {
        OptLevel::O0 => 0u8,
        OptLevel::O2 => 1,
        OptLevel::O3 => 2,
    };
    hasher.update([level, u8::from(*rc_checks)]);
    match linker.as_deref() {
        None => hasher.update([0u8]),
        Some(linker) => {
            hasher.update([1u8]);
            hash_bytes(&mut hasher, linker.as_bytes());
        }
    }
    // Sanitizers always link the system allocator, so hash the effective allocator.
    let effective_allocator = if sanitize.is_some() {
        Allocator::System
    } else {
        allocator.unwrap_or_default()
    };
    let allocator = match effective_allocator {
        Allocator::Mimalloc => 0u8,
        Allocator::System => 1,
    };
    let sanitize = match sanitize {
        None => 0u8,
        Some(Sanitizer::Address) => 1,
    };
    hasher.update([allocator, sanitize]);
    match units {
        None => hasher.update([0u8]),
        Some(units) => {
            hasher.update([1u8]);
            let units = u64::try_from(*units).expect("codegen unit count should fit in u64");
            hasher.update(units.to_le_bytes());
        }
    }
    let takes = match takes {
        Takes::On => 0u8,
        Takes::Off => 1,
    };
    hasher.update([takes, u8::from(input.is_inline)]);
    hash_bytes(&mut hasher, input.display_path.as_bytes());
    hash_bytes(&mut hasher, input.source.as_bytes());

    format_hex(&hasher.finalize())
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).expect("byte slice length should fit in u64");
    hasher.update(len.to_le_bytes());
    hasher.update(bytes);
}

fn hash_stamp(hasher: &mut Sha256, stamp: FileStamp) {
    hasher.update(stamp.len.to_le_bytes());
    hasher.update(stamp.mtime_secs.to_le_bytes());
    hasher.update(stamp.mtime_nanos.to_le_bytes());
    hasher.update(stamp.ino.to_le_bytes());
}

fn format_hex(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &byte in digest {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Resolves the cache directory from explicit environment values and platform.
pub(super) fn resolve_dir(
    sisu_cache_dir: Option<&OsStr>,
    xdg_cache_home: Option<&OsStr>,
    home: Option<&OsStr>,
    is_macos: bool,
) -> Option<PathBuf> {
    if let Some(dir) = sisu_cache_dir.filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir).join("run"));
    }
    if let Some(dir) = xdg_cache_home.filter(|dir| Path::new(dir).is_absolute()) {
        return Some(PathBuf::from(dir).join("sisu").join("run"));
    }
    let home = home.filter(|dir| !dir.is_empty())?;
    let suffix = if is_macos {
        "Library/Caches/sisu/run"
    } else {
        ".cache/sisu/run"
    };
    Some(PathBuf::from(home).join(suffix))
}

/// Resolves the cache directory from the current process environment.
pub(super) fn resolve_dir_from_env() -> Option<PathBuf> {
    let sisu_cache_dir: Option<OsString> = std::env::var_os("SISU_CACHE_DIR");
    let xdg_cache_home: Option<OsString> = std::env::var_os("XDG_CACHE_HOME");
    let home: Option<OsString> = std::env::var_os("HOME");
    resolve_dir(
        sisu_cache_dir.as_deref(),
        xdg_cache_home.as_deref(),
        home.as_deref(),
        cfg!(target_os = "macos"),
    )
}

/// Returns the effective user ID of the current process.
#[expect(unsafe_code, reason = "libc::geteuid has no equivalent in std")]
pub(super) fn current_euid() -> u32 {
    // SAFETY: `geteuid` takes no pointers, cannot fail, and has no preconditions.
    unsafe { libc::geteuid() }
}

/// Checks that `meta` describes a trusted directory owned by `expected_uid`.
pub(super) fn check_dir_trust(
    meta: &fs::Metadata,
    expected_uid: u32,
    path: &Path,
) -> Result<(), String> {
    if !meta.is_dir() {
        return Err(format!(
            "cache directory {} is not a directory",
            path.display()
        ));
    }
    if meta.uid() != expected_uid {
        return Err(format!(
            "cache directory {} is not owned by the current user",
            path.display()
        ));
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "cache directory {} is group-writable or world-writable",
            path.display()
        ));
    }
    Ok(())
}

/// Checks that `meta` describes a trusted executable file owned by `expected_uid`.
pub(super) fn check_entry_trust(
    meta: &fs::Metadata,
    expected_uid: u32,
    path: &Path,
) -> Result<(), String> {
    if !meta.is_file() {
        return Err(format!(
            "cache entry {} is not a regular file",
            path.display()
        ));
    }
    if meta.len() == 0 {
        return Err(format!("cache entry {} is empty", path.display()));
    }
    if meta.uid() != expected_uid {
        return Err(format!(
            "cache entry {} is not owned by the current user",
            path.display()
        ));
    }
    let mode = meta.permissions().mode();
    if mode & 0o100 == 0 {
        return Err(format!(
            "cache entry {} is not executable by its owner",
            path.display()
        ));
    }
    if mode & 0o022 != 0 {
        return Err(format!(
            "cache entry {} is group-writable or world-writable",
            path.display()
        ));
    }
    Ok(())
}

/// Looks up `key` inside `dir` and verifies directory and entry trust.
pub(super) fn lookup(dir: &Path, key: &str, expected_uid: u32) -> Lookup {
    let path = dir.join(key);
    match fs::metadata(dir) {
        Ok(meta) => {
            if let Err(reason) = check_dir_trust(&meta, expected_uid, dir) {
                return Lookup::Fallback(reason);
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Lookup::Miss {
                dir: dir.to_path_buf(),
                path,
            };
        }
        Err(e) => {
            return Lookup::Fallback(format!(
                "cannot access cache directory {}: {e}",
                dir.display()
            ));
        }
    }
    match fs::symlink_metadata(&path) {
        Ok(meta) => match check_entry_trust(&meta, expected_uid, &path) {
            Ok(()) => Lookup::Hit(path),
            Err(reason) => Lookup::Fallback(reason),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => Lookup::Miss {
            dir: dir.to_path_buf(),
            path,
        },
        Err(e) => Lookup::Fallback(format!("cannot access cache entry {}: {e}", path.display())),
    }
}

/// Creates missing components of `dir` with mode `0o700` and verifies trust.
pub(super) fn ensure_cache_dir(dir: &Path, expected_uid: u32) -> Result<(), String> {
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    let mut current = PathBuf::new();
    for component in dir.components() {
        current.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        match builder.create(&current) {
            // Set mode only on directories we created, so existing ancestors keep their mode.
            Ok(()) => {
                fs::set_permissions(&current, Permissions::from_mode(0o700))
                    .map_err(|e| format!("cannot set permissions on {}: {e}", current.display()))?;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(format!(
                    "cannot create cache directory {}: {e}",
                    current.display()
                ));
            }
        }
    }
    let meta = fs::metadata(dir)
        .map_err(|e| format!("cannot access cache directory {}: {e}", dir.display()))?;
    check_dir_trust(&meta, expected_uid, dir)
}

/// Best-effort refresh of modification time using a read-only file handle.
pub(super) fn touch_mtime(path: &Path) {
    // Open read-only so concurrent execution does not fail with `ETXTBSY`.
    if let Ok(file) = fs::File::open(path) {
        drop(file.set_modified(SystemTime::now()));
    }
}

/// Flushes `staged_exe` to disk and renames it atomically to `cache_path`.
pub(super) fn sync_and_install(staged_exe: &Path, cache_path: &Path) -> Result<(), String> {
    let file = fs::File::open(staged_exe).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(staged_exe, cache_path).map_err(|e| e.to_string())
}

/// Parses `SISU_CACHE_MAX_SIZE` into a size limit and an optional invalid raw value.
pub(super) fn parse_max_size(raw: Option<&OsStr>) -> (SizeLimit, Option<String>) {
    let Some(raw) = raw else {
        return (SizeLimit::Bytes(DEFAULT_MAX_BYTES), None);
    };
    let Some(text) = raw.to_str() else {
        return (
            SizeLimit::Bytes(DEFAULT_MAX_BYTES),
            Some(raw.to_string_lossy().into_owned()),
        );
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (SizeLimit::Bytes(DEFAULT_MAX_BYTES), None);
    }
    if trimmed.eq_ignore_ascii_case("unlimited") {
        return (SizeLimit::Unlimited, None);
    }
    let digits_end = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let digits = &trimmed[..digits_end];
    let suffix = trimmed[digits_end..].trim_start();
    let parsed = (!digits.is_empty())
        .then(|| digits.parse::<u64>().ok())
        .flatten()
        .and_then(|value| {
            let mult = size_multiplier(suffix)?;
            value.checked_mul(mult)
        });
    match parsed {
        Some(bytes) => (SizeLimit::Bytes(bytes), None),
        None => (SizeLimit::Bytes(DEFAULT_MAX_BYTES), Some(text.to_owned())),
    }
}

fn size_multiplier(suffix: &str) -> Option<u64> {
    const KIB: u64 = 1024;
    const KB: u64 = 1000;
    if suffix.is_empty() || suffix.eq_ignore_ascii_case("b") {
        Some(1)
    } else if suffix.eq_ignore_ascii_case("k") || suffix.eq_ignore_ascii_case("kib") {
        Some(KIB)
    } else if suffix.eq_ignore_ascii_case("m") || suffix.eq_ignore_ascii_case("mib") {
        Some(KIB * KIB)
    } else if suffix.eq_ignore_ascii_case("g") || suffix.eq_ignore_ascii_case("gib") {
        Some(KIB * KIB * KIB)
    } else if suffix.eq_ignore_ascii_case("t") || suffix.eq_ignore_ascii_case("tib") {
        Some(KIB * KIB * KIB * KIB)
    } else if suffix.eq_ignore_ascii_case("kb") {
        Some(KB)
    } else if suffix.eq_ignore_ascii_case("mb") {
        Some(KB * KB)
    } else if suffix.eq_ignore_ascii_case("gb") {
        Some(KB * KB * KB)
    } else if suffix.eq_ignore_ascii_case("tb") {
        Some(KB * KB * KB * KB)
    } else {
        None
    }
}

/// Reports whether `name` is a 64-character lowercase ASCII hexadecimal cache key.
pub(super) fn is_hex_key(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Yields candidate staging directory names that `is_stale_tmp_name` matches.
pub(super) fn staging_names() -> impl Iterator<Item = String> {
    crate::fresh_names("").map(|n| format!(".tmp-{n}"))
}

/// Reports whether `name` matches `.tmp-sisu-<ascii-digits>-<ascii-digits>`.
pub(super) fn is_stale_tmp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".tmp-sisu-") else {
        return false;
    };
    let Some((pid, nanos)) = rest.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && !nanos.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && nanos.bytes().all(|b| b.is_ascii_digit())
}

struct CacheEntry {
    name: String,
    path: PathBuf,
    len: u64,
    mtime: SystemTime,
}

/// Sweeps stale staging entries and evicts oldest cached files until total size fits `limit`.
pub(super) fn evict_and_sweep(
    dir: &Path,
    limit: SizeLimit,
    keep_name: &str,
    now: SystemTime,
    stale_age: Duration,
) -> Result<EvictionReport, String> {
    let entries = fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut candidates = Vec::new();
    let mut total_bytes = 0u64;

    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path();
        if is_stale_tmp_name(&name) {
            sweep_if_stale(&path, now, stale_age);
            continue;
        }
        if matches!(limit, SizeLimit::Bytes(_)) && is_hex_key(&name) {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let len = meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total_bytes = total_bytes.saturating_add(len);
            candidates.push(CacheEntry {
                name,
                path,
                len,
                mtime,
            });
        }
    }

    let SizeLimit::Bytes(max_bytes) = limit else {
        return Ok(EvictionReport::default());
    };
    if total_bytes <= max_bytes {
        return Ok(EvictionReport::default());
    }
    candidates.sort_by(|left, right| {
        left.mtime
            .cmp(&right.mtime)
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut report = EvictionReport::default();
    for candidate in candidates {
        if total_bytes <= max_bytes {
            break;
        }
        if candidate.name == keep_name {
            continue;
        }
        if fs::remove_file(&candidate.path).is_ok() {
            total_bytes = total_bytes.saturating_sub(candidate.len);
            report.evicted_count += 1;
            report.evicted_bytes = report.evicted_bytes.saturating_add(candidate.len);
        }
    }
    Ok(report)
}

fn sweep_if_stale(path: &Path, now: SystemTime, stale_age: Duration) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    let Ok(mtime) = meta.modified() else {
        return;
    };
    if now.duration_since(mtime).is_ok_and(|age| age > stale_age) {
        if meta.is_dir() {
            drop(fs::remove_dir_all(path));
        } else {
            drop(fs::remove_file(path));
        }
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::codegen::OptLevel;
    use crate::mir::Takes;
    use crate::{Allocator, Sanitizer};
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    fn baseline_backend() -> Backend {
        Backend {
            level: OptLevel::O0,
            rc_checks: false,
            linker: None,
            allocator: None,
            sanitize: None,
            units: None,
            takes: Takes::On,
        }
    }

    fn baseline_stamp() -> FileStamp {
        FileStamp {
            len: 1024,
            mtime_secs: 1_700_000_000,
            mtime_nanos: 123,
            ino: 42,
        }
    }

    fn baseline_key_input(backend: &Backend) -> CacheKeyInput<'_> {
        CacheKeyInput {
            schema: SCHEMA_VERSION,
            pkg_version: "0.1.0",
            commit: "abc1234",
            llvm_version: (23, 1, 0),
            target_triple: b"x86_64-unknown-linux-gnu",
            compiler: baseline_stamp(),
            runtime: baseline_stamp(),
            backend,
            is_inline: false,
            display_path: "hello.sisu",
            source: "fn main() { print(1) }",
        }
    }

    #[test]
    fn resolve_dir_should_follow_env_and_platform_rules() {
        let rows = [
            (
                "SISU_CACHE_DIR overrides defaults",
                Some("/custom"),
                Some("/xdg"),
                Some("/home/u"),
                false,
                Some("/custom/run"),
            ),
            (
                "relative SISU_CACHE_DIR is accepted",
                Some("rel/cache"),
                Some("/xdg"),
                Some("/home/u"),
                false,
                Some("rel/cache/run"),
            ),
            (
                "empty SISU_CACHE_DIR falls through to XDG_CACHE_HOME",
                Some(""),
                Some("/xdg"),
                Some("/home/u"),
                false,
                Some("/xdg/sisu/run"),
            ),
            (
                "absolute XDG_CACHE_HOME wins on Linux",
                None,
                Some("/xdg"),
                Some("/home/u"),
                false,
                Some("/xdg/sisu/run"),
            ),
            (
                "absolute XDG_CACHE_HOME wins on macOS",
                None,
                Some("/xdg"),
                Some("/Users/u"),
                true,
                Some("/xdg/sisu/run"),
            ),
            (
                "relative XDG_CACHE_HOME is ignored",
                None,
                Some("relative/dir"),
                Some("/home/u"),
                false,
                Some("/home/u/.cache/sisu/run"),
            ),
            (
                "empty XDG_CACHE_HOME falls back to HOME",
                None,
                Some(""),
                Some("/home/u"),
                false,
                Some("/home/u/.cache/sisu/run"),
            ),
            (
                "Linux uses HOME/.cache/sisu/run",
                None,
                None,
                Some("/home/u"),
                false,
                Some("/home/u/.cache/sisu/run"),
            ),
            (
                "macOS uses HOME/Library/Caches/sisu/run",
                None,
                None,
                Some("/Users/u"),
                true,
                Some("/Users/u/Library/Caches/sisu/run"),
            ),
            ("all unset returns None", None, None, None, false, None),
        ];
        for (label, sisu, xdg, home, is_macos, want) in rows {
            let got = resolve_dir(
                sisu.map(OsStr::new),
                xdg.map(OsStr::new),
                home.map(OsStr::new),
                is_macos,
            );
            assert_eq!(got, want.map(PathBuf::from), "{label}");
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks every cache key input field against one baseline"
    )]
    fn compute_key_should_change_for_each_metadata_and_input_field() {
        let base_backend = baseline_backend();
        let base_input = baseline_key_input(&base_backend);
        let base = compute_key(&base_input);
        assert_eq!(base.len(), 64, "digest should be 64 hex chars: {base}");
        assert!(
            base.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "digest should be lowercase hex: {base}"
        );

        let mut cases = vec![
            (
                "schema",
                compute_key(&CacheKeyInput {
                    schema: "sisu-run-cache-v2",
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "pkg_version",
                compute_key(&CacheKeyInput {
                    pkg_version: "0.1.1",
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "commit",
                compute_key(&CacheKeyInput {
                    commit: "def5678",
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "llvm_major",
                compute_key(&CacheKeyInput {
                    llvm_version: (24, 1, 0),
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "llvm_minor",
                compute_key(&CacheKeyInput {
                    llvm_version: (23, 2, 0),
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "llvm_patch",
                compute_key(&CacheKeyInput {
                    llvm_version: (23, 1, 1),
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "target_triple",
                compute_key(&CacheKeyInput {
                    target_triple: b"aarch64-unknown-linux-gnu",
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "compiler_len",
                compute_key(&CacheKeyInput {
                    compiler: FileStamp {
                        len: 2048,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            // Pre-1970 negative seconds must remain distinct from epoch and positive timestamps.
            (
                "compiler_mtime_secs_pre_1970",
                compute_key(&CacheKeyInput {
                    compiler: FileStamp {
                        mtime_secs: -1,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "compiler_mtime_nanos",
                compute_key(&CacheKeyInput {
                    compiler: FileStamp {
                        mtime_nanos: 124,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "compiler_ino",
                compute_key(&CacheKeyInput {
                    compiler: FileStamp {
                        ino: 43,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "runtime_len",
                compute_key(&CacheKeyInput {
                    runtime: FileStamp {
                        len: 2048,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "runtime_mtime_secs_pre_1970",
                compute_key(&CacheKeyInput {
                    runtime: FileStamp {
                        mtime_secs: -1,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "runtime_mtime_nanos",
                compute_key(&CacheKeyInput {
                    runtime: FileStamp {
                        mtime_nanos: 124,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "runtime_ino",
                compute_key(&CacheKeyInput {
                    runtime: FileStamp {
                        ino: 43,
                        ..baseline_stamp()
                    },
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "is_inline",
                compute_key(&CacheKeyInput {
                    is_inline: true,
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "display_path",
                compute_key(&CacheKeyInput {
                    display_path: "other.sisu",
                    ..baseline_key_input(&base_backend)
                }),
            ),
            (
                "source",
                compute_key(&CacheKeyInput {
                    source: "fn main() { print(2) }",
                    ..baseline_key_input(&base_backend)
                }),
            ),
        ];

        let o2 = Backend {
            level: OptLevel::O2,
            ..baseline_backend()
        };
        let o3 = Backend {
            level: OptLevel::O3,
            ..baseline_backend()
        };
        let rc = Backend {
            rc_checks: true,
            ..baseline_backend()
        };
        let lld = Backend {
            linker: Some("lld".to_owned()),
            ..baseline_backend()
        };
        let system = Backend {
            allocator: Some(Allocator::System),
            ..baseline_backend()
        };
        let asan = Backend {
            sanitize: Some(Sanitizer::Address),
            ..baseline_backend()
        };
        let asan_system = Backend {
            allocator: Some(Allocator::System),
            sanitize: Some(Sanitizer::Address),
            ..baseline_backend()
        };
        let mimalloc = Backend {
            allocator: Some(Allocator::Mimalloc),
            ..baseline_backend()
        };
        assert_eq!(
            compute_key(&baseline_key_input(&base_backend)),
            compute_key(&baseline_key_input(&mimalloc)),
            "default allocator should match explicit mimalloc"
        );
        assert_eq!(
            compute_key(&baseline_key_input(&asan)),
            compute_key(&baseline_key_input(&asan_system)),
            "sanitize should normalize default allocator to system"
        );
        let units = Backend {
            units: Some(2),
            ..baseline_backend()
        };
        let no_take = Backend {
            takes: Takes::Off,
            ..baseline_backend()
        };

        let o2_key = compute_key(&baseline_key_input(&o2));
        let o3_key = compute_key(&baseline_key_input(&o3));
        assert_ne!(o2_key, o3_key, "O2 and O3 keys should differ");
        cases.push(("opt_o2", o2_key));
        cases.push(("opt_o3", o3_key));
        cases.push(("rc_checks", compute_key(&baseline_key_input(&rc))));
        cases.push(("linker", compute_key(&baseline_key_input(&lld))));
        cases.push(("allocator", compute_key(&baseline_key_input(&system))));
        cases.push(("sanitize", compute_key(&baseline_key_input(&asan))));
        cases.push(("units", compute_key(&baseline_key_input(&units))));
        cases.push(("takes", compute_key(&baseline_key_input(&no_take))));

        for (label, key) in cases {
            assert_ne!(key, base, "changing {label} should change the cache key");
        }

        // Length prefixing must separate shifted boundaries between adjacent string fields.
        let left = compute_key(&CacheKeyInput {
            display_path: "a",
            source: "bc",
            ..baseline_key_input(&base_backend)
        });
        let right = compute_key(&CacheKeyInput {
            display_path: "ab",
            source: "c",
            ..baseline_key_input(&base_backend)
        });
        assert_ne!(left, right, "adjacent variable fields must not collide");
    }

    #[test]
    fn trust_checks_should_reject_foreign_uid_for_dir_and_entry() {
        let root = std::env::temp_dir().join(format!("sisu-cache-trust-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(&root).expect("creates test dir");
        fs::set_permissions(&root, Permissions::from_mode(0o700)).expect("sets dir mode");

        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let entry = root.join(key);
        fs::write(&entry, b"binary").expect("writes entry");
        fs::set_permissions(&entry, Permissions::from_mode(0o700)).expect("sets entry mode");

        let dir_meta = fs::metadata(&root).expect("reads dir metadata");
        let entry_meta = fs::symlink_metadata(&entry).expect("reads entry metadata");
        let actual_uid = current_euid();
        let foreign_uid = actual_uid.wrapping_add(1);

        let dir_ok = check_dir_trust(&dir_meta, actual_uid, &root);
        let dir_err = check_dir_trust(&dir_meta, foreign_uid, &root);
        let entry_ok = check_entry_trust(&entry_meta, actual_uid, &entry);
        let entry_err = check_entry_trust(&entry_meta, foreign_uid, &entry);
        let hit = lookup(&root, key, actual_uid);
        let fallback = lookup(&root, key, foreign_uid);

        fs::remove_dir_all(&root).expect("removes test dir");

        assert!(dir_ok.is_ok(), "matching uid should trust dir: {dir_ok:?}");
        assert!(dir_err.is_err(), "foreign uid should reject dir");
        assert!(
            entry_ok.is_ok(),
            "matching uid should trust entry: {entry_ok:?}"
        );
        assert!(entry_err.is_err(), "foreign uid should reject entry");
        assert_eq!(hit, Lookup::Hit(entry));
        assert!(
            matches!(fallback, Lookup::Fallback(_)),
            "foreign uid lookup should fall back: {fallback:?}"
        );
    }

    #[test]
    fn trust_checks_should_reject_untrusted_types_empty_and_modes() {
        let root = std::env::temp_dir().join(format!("sisu-cache-modes-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(&root).expect("creates test dir");
        let uid = current_euid();

        let not_a_dir = root.join("file");
        fs::write(&not_a_dir, b"x").expect("writes file");
        fs::set_permissions(&not_a_dir, Permissions::from_mode(0o700)).expect("sets 0o700");
        let not_a_dir_meta = fs::metadata(&not_a_dir).expect("stats file");
        assert!(
            check_dir_trust(&not_a_dir_meta, uid, &not_a_dir)
                .is_err_and(|err| err.contains("not a directory"))
        );

        for (name, mode) in [("group_dir", 0o720), ("world_dir", 0o702)] {
            let dir = root.join(name);
            fs::create_dir(&dir).expect("creates writable dir");
            fs::set_permissions(&dir, Permissions::from_mode(mode)).expect("sets dir mode");
            let meta = fs::metadata(&dir).expect("stats writable dir");
            assert!(
                check_dir_trust(&meta, uid, &dir)
                    .is_err_and(|err| err.contains("group-writable or world-writable")),
                "{name} mode {mode:o}"
            );
        }

        let symlink = root.join("sym");
        std::os::unix::fs::symlink(&not_a_dir, &symlink).expect("creates symlink");
        let sym_meta = fs::symlink_metadata(&symlink).expect("stats symlink");
        assert!(
            check_entry_trust(&sym_meta, uid, &symlink)
                .is_err_and(|err| err.contains("not a regular file"))
        );

        let empty = root.join("empty");
        fs::write(&empty, b"").expect("writes empty file");
        fs::set_permissions(&empty, Permissions::from_mode(0o700)).expect("sets 0o700");
        let empty_meta = fs::symlink_metadata(&empty).expect("stats empty file");
        assert!(check_entry_trust(&empty_meta, uid, &empty).is_err());

        let no_exec = root.join("no_exec");
        fs::write(&no_exec, b"bin").expect("writes non-exec file");
        fs::set_permissions(&no_exec, Permissions::from_mode(0o600)).expect("sets 0o600");
        let no_exec_meta = fs::symlink_metadata(&no_exec).expect("stats non-exec file");
        assert!(check_entry_trust(&no_exec_meta, uid, &no_exec).is_err());

        for (name, mode) in [("group_file", 0o720), ("world_file", 0o702)] {
            let file = root.join(name);
            fs::write(&file, b"bin").expect("writes writable file");
            fs::set_permissions(&file, Permissions::from_mode(mode)).expect("sets file mode");
            let meta = fs::symlink_metadata(&file).expect("stats writable file");
            assert!(
                check_entry_trust(&meta, uid, &file)
                    .is_err_and(|err| err.contains("group-writable or world-writable")),
                "{name} mode {mode:o}"
            );
        }

        fs::remove_dir_all(&root).expect("removes test dir");
    }

    #[test]
    fn parse_max_size_should_handle_suffixes_zero_unlimited_and_invalid() {
        use std::os::unix::ffi::OsStrExt;

        let rows = [
            (None, SizeLimit::Bytes(DEFAULT_MAX_BYTES), None),
            (Some(""), SizeLimit::Bytes(DEFAULT_MAX_BYTES), None),
            (Some("   "), SizeLimit::Bytes(DEFAULT_MAX_BYTES), None),
            (Some("0"), SizeLimit::Bytes(0), None),
            (Some("0M"), SizeLimit::Bytes(0), None),
            (Some("1048576"), SizeLimit::Bytes(1_048_576), None),
            (Some("10b"), SizeLimit::Bytes(10), None),
            (Some("1KiB"), SizeLimit::Bytes(1024), None),
            (Some("512K"), SizeLimit::Bytes(524_288), None),
            (Some("64MiB"), SizeLimit::Bytes(67_108_864), None),
            (Some(" 64 MiB "), SizeLimit::Bytes(67_108_864), None),
            (Some("2g"), SizeLimit::Bytes(2_147_483_648), None),
            (Some("1GiB"), SizeLimit::Bytes(1_073_741_824), None),
            (Some("1t"), SizeLimit::Bytes(1_099_511_627_776), None),
            (Some("1TiB"), SizeLimit::Bytes(1_099_511_627_776), None),
            (Some("500KB"), SizeLimit::Bytes(500_000), None),
            (Some("100MB"), SizeLimit::Bytes(100_000_000), None),
            (Some("2GB"), SizeLimit::Bytes(2_000_000_000), None),
            (Some("1TB"), SizeLimit::Bytes(1_000_000_000_000), None),
            (Some("2tb"), SizeLimit::Bytes(2_000_000_000_000), None),
            (Some("unlimited"), SizeLimit::Unlimited, None),
            (Some("UNLIMITED"), SizeLimit::Unlimited, None),
            (
                Some("bogus"),
                SizeLimit::Bytes(DEFAULT_MAX_BYTES),
                Some("bogus"),
            ),
            (
                Some("10XB"),
                SizeLimit::Bytes(DEFAULT_MAX_BYTES),
                Some("10XB"),
            ),
            (
                Some("-5M"),
                SizeLimit::Bytes(DEFAULT_MAX_BYTES),
                Some("-5M"),
            ),
            (
                Some("99999999TB"),
                SizeLimit::Bytes(DEFAULT_MAX_BYTES),
                Some("99999999TB"),
            ),
        ];
        for (raw, want_limit, want_invalid) in rows {
            let got = parse_max_size(raw.map(OsStr::new));
            assert_eq!(
                got,
                (want_limit, want_invalid.map(str::to_owned)),
                "raw = {raw:?}"
            );
        }

        let non_utf8 = OsStr::from_bytes(b"\xff");
        assert_eq!(
            parse_max_size(Some(non_utf8)),
            (
                SizeLimit::Bytes(DEFAULT_MAX_BYTES),
                Some(non_utf8.to_string_lossy().into_owned()),
            )
        );
    }

    #[test]
    fn is_stale_tmp_name_should_match_only_pid_and_nanos() {
        for name in staging_names().take(4) {
            assert!(is_stale_tmp_name(&name), "name = {name:?}");
        }
        assert!(is_stale_tmp_name(".tmp-sisu-12-34"));
        for bad in [
            ".tmp-other-1-1",
            ".tmp-sisu-123",
            ".tmp-sisu--1",
            ".tmp-sisu-1-",
            ".tmp-sisu-a-1",
            ".tmp-sisu-1-a",
        ] {
            assert!(!is_stale_tmp_name(bad), "name = {bad:?}");
        }
    }

    #[test]
    fn evict_and_sweep_should_break_mtime_ties_by_name_and_report_read_dir_error() {
        let root = std::env::temp_dir().join(format!("sisu-cache-tie-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(&root).expect("creates test dir");

        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let key_a = "a".repeat(64);
        let key_b = "b".repeat(64);
        let key_c = "c".repeat(64);
        for key in [&key_a, &key_b, &key_c] {
            let path = root.join(key);
            fs::write(&path, b"0123456789").expect("writes entry");
            let file = fs::File::open(&path).expect("opens entry");
            file.set_modified(fixed).expect("sets identical mtime");
        }

        let report = evict_and_sweep(&root, SizeLimit::Bytes(20), &key_c, fixed, STALE_TMP_AGE)
            .expect("eviction succeeds");
        let a_exists = root.join(&key_a).exists();
        let b_exists = root.join(&key_b).exists();
        let c_exists = root.join(&key_c).exists();
        fs::remove_dir_all(&root).expect("removes test dir");

        assert_eq!(
            report,
            EvictionReport {
                evicted_count: 1,
                evicted_bytes: 10,
            }
        );
        assert!(!a_exists, "lexically smaller tied entry should be evicted");
        assert!(b_exists, "lexically larger tied entry should remain");
        assert!(c_exists, "keep_name entry should remain");

        let non_file_root =
            std::env::temp_dir().join(format!("sisu-cache-nonfile-{}", std::process::id()));
        drop(fs::remove_dir_all(&non_file_root));
        fs::create_dir_all(&non_file_root).expect("creates non-file test dir");
        let target = non_file_root.join("target");
        fs::write(&target, b"keep").expect("writes target file");
        let sym_key = "d".repeat(64);
        let dir_key = "e".repeat(64);
        let sym_path = non_file_root.join(&sym_key);
        let dir_path = non_file_root.join(&dir_key);
        std::os::unix::fs::symlink(&target, &sym_path).expect("creates 64-hex symlink");
        fs::create_dir(&dir_path).expect("creates 64-hex dir");
        let non_file_report = evict_and_sweep(
            &non_file_root,
            SizeLimit::Bytes(0),
            "",
            fixed,
            STALE_TMP_AGE,
        )
        .expect("eviction ignores non-file entries");
        let sym_intact =
            fs::symlink_metadata(&sym_path).is_ok_and(|meta| meta.file_type().is_symlink());
        let dir_intact = fs::symlink_metadata(&dir_path).is_ok_and(|meta| meta.is_dir());
        fs::remove_dir_all(&non_file_root).expect("removes non-file test dir");
        assert_eq!(non_file_report, EvictionReport::default());
        assert!(sym_intact, "64-hex symlink should remain intact");
        assert!(dir_intact, "64-hex directory should remain intact");

        let missing = root.join("missing");
        assert!(evict_and_sweep(&missing, SizeLimit::Unlimited, "", fixed, STALE_TMP_AGE).is_err());
    }

    #[test]
    fn evict_and_sweep_should_remove_only_old_staging_entries() {
        let root = std::env::temp_dir().join(format!("sisu-cache-sweep-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(&root).expect("creates test dir");

        let now = SystemTime::now();
        let set_mtime = |path: &Path, age_secs: u64| {
            let target = now - Duration::from_secs(age_secs);
            let file = fs::File::open(path).expect("opens entry");
            file.set_modified(target).expect("sets entry mtime");
        };

        let old_dir = root.join(".tmp-sisu-1-1");
        let fresh_dir = root.join(".tmp-sisu-2-2");
        let old_file = root.join(".tmp-sisu-3-3");
        let unrelated = root.join(".tmp-notes");

        fs::create_dir(&old_dir).expect("creates old dir");
        fs::write(old_dir.join("part"), b"x").expect("writes nested file");
        fs::create_dir(&fresh_dir).expect("creates fresh dir");
        fs::write(&old_file, b"stale").expect("writes old file");
        fs::write(&unrelated, b"keep").expect("writes unrelated file");

        set_mtime(&old_dir, 3601);
        set_mtime(&old_file, 3601);
        set_mtime(&fresh_dir, 60);
        set_mtime(&unrelated, 7200);

        let report = evict_and_sweep(&root, SizeLimit::Unlimited, "", now, STALE_TMP_AGE)
            .expect("sweep succeeds");
        let old_dir_exists = old_dir.exists();
        let old_file_exists = old_file.exists();
        let fresh_dir_exists = fresh_dir.exists();
        let unrelated_exists = unrelated.exists();

        fs::remove_dir_all(&root).expect("removes test dir");

        assert_eq!(report, EvictionReport::default());
        assert!(!old_dir_exists, "old staging dir should be removed");
        assert!(!old_file_exists, "old staging file should be removed");
        assert!(fresh_dir_exists, "fresh staging dir should remain");
        assert!(unrelated_exists, "unrelated file should remain");

        let missing = root.join("missing-entry");
        touch_mtime(&missing);
        sweep_if_stale(&missing, now, STALE_TMP_AGE);
    }
}
