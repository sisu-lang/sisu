//! `sisu run`: runs clean programs from the executable cache, or compiles into a private
//! temporary directory, starts the binary, and exits with its exit code.

mod cache;

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::time::SystemTime;

use inkwell::targets::TargetMachine;

use self::cache::{CacheKeyInput, FileStamp, Lookup};
use crate::report::{Format, tool_error_after_summary};
use crate::timings::Timings;
use crate::tir::Program;
use crate::{
    Backend, Report, RunOptions, Source, compile, fresh_names, front_end, link, read_source,
};

enum CachePlan {
    Disabled,
    Fallback,
    Miss { dir: PathBuf, path: PathBuf },
}

struct RunContext<'a> {
    format: &'a Format,
    name: &'a str,
    text: &'a str,
    runtime: &'a Path,
    args: &'a [OsString],
    backend: &'a Backend,
    verbose: bool,
}

/// Compiles `source` and runs it with `args`, its stdin, stdout and stderr those of `sisu`.
/// Finishes `reporter`, which writes in `format`, before the program starts.
pub(crate) fn run(
    mut reporter: Report,
    format: &Format,
    source: &Source,
    args: &[OsString],
    backend: &Backend,
    options: RunOptions,
) -> ExitCode {
    let (mut child, exe) = {
        // Found here, not by `ld` after a whole compile.
        let runtime = match link::runtime_library(backend.allocator.unwrap_or_default()) {
            Ok(runtime) => runtime,
            Err(message) => {
                reporter.tool_error(&message);
                reporter.finish();
                return ExitCode::FAILURE;
            }
        };
        let Some((name, text)) = read_source(&mut reporter, source) else {
            reporter.finish();
            return ExitCode::FAILURE;
        };
        let ctx = RunContext {
            format,
            name: &name,
            text: &text,
            runtime: &runtime,
            args,
            backend,
            verbose: options.verbose,
        };

        let launched = if options.no_cache {
            if options.verbose {
                reporter.raw_line("sisu: cache: disabled (--no-cache)");
            }
            build_and_spawn(reporter, &ctx, CachePlan::Disabled)
        } else {
            match resolve_and_lookup(source, &name, &text, &runtime, backend) {
                Lookup::Hit(path) => spawn_hit(reporter, &ctx, &path),
                Lookup::Miss { dir, path } => {
                    build_and_spawn(reporter, &ctx, CachePlan::Miss { dir, path })
                }
                Lookup::Fallback(reason) => {
                    if options.verbose {
                        reporter.raw_line(&format!("sisu: cache: fallback ({reason})"));
                    }
                    build_and_spawn(reporter, &ctx, CachePlan::Fallback)
                }
            }
        };
        match launched {
            Ok(pair) => pair,
            Err(code) => return code,
        }
    };
    wait_for_child(format, &exe, &mut child)
}

fn build_and_spawn(
    mut reporter: Report,
    ctx: &RunContext<'_>,
    plan: CachePlan,
) -> Result<(Child, PathBuf), ExitCode> {
    if let Err(message) =
        crate::check_temp_dir().and_then(|()| link::probe_linker(ctx.backend.linker.as_deref()))
    {
        reporter.tool_error(&message);
        reporter.finish();
        return Err(ExitCode::FAILURE);
    }
    let Some(program) = front_end(&mut reporter, ctx.name, ctx.text, &mut Timings::off()) else {
        reporter.finish();
        return Err(ExitCode::FAILURE);
    };
    let CachePlan::Miss { dir, path } = plan else {
        return run_uncached(reporter, ctx, program);
    };
    if reporter.warning_count() > 0 {
        if ctx.verbose {
            reporter.raw_line("sisu: cache: skipped (build has warnings)");
        }
        return run_uncached(reporter, ctx, program);
    }
    run_and_cache(reporter, ctx, &dir, &path, program)
}

fn resolve_and_lookup(
    source: &Source,
    name: &str,
    text: &str,
    runtime: &Path,
    backend: &Backend,
) -> Lookup {
    let Some(dir) = cache::resolve_dir_from_env() else {
        return Lookup::Fallback("cache directory is unavailable".to_owned());
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return Lookup::Fallback(format!("cannot locate sisu: {e}")),
    };
    let compiler_meta = match fs::metadata(&exe) {
        Ok(meta) => meta,
        Err(e) => return Lookup::Fallback(format!("cannot stat {}: {e}", exe.display())),
    };
    let runtime_meta = match fs::metadata(runtime) {
        Ok(meta) => meta,
        Err(e) => return Lookup::Fallback(format!("cannot stat {}: {e}", runtime.display())),
    };
    let llvm_version = inkwell::support::get_llvm_version();
    let target_triple = TargetMachine::get_default_triple();
    let key = cache::compute_key(&CacheKeyInput {
        schema: cache::SCHEMA_VERSION,
        pkg_version: env!("CARGO_PKG_VERSION"),
        commit: env!("SISU_COMMIT"),
        llvm_version,
        target_triple: target_triple.as_str().to_bytes(),
        compiler: FileStamp::from_metadata(&compiler_meta),
        runtime: FileStamp::from_metadata(&runtime_meta),
        backend,
        is_inline: matches!(source, Source::Inline(_)),
        display_path: name,
        source: text,
    });
    cache::lookup(&dir, &key, cache::current_euid())
}

fn spawn_hit(
    mut reporter: Report,
    ctx: &RunContext<'_>,
    path: &Path,
) -> Result<(Child, PathBuf), ExitCode> {
    cache::touch_mtime(path);
    if ctx.verbose {
        reporter.raw_line(&format!("sisu: cache: hit {}", path.display()));
    }
    if !reporter.finish() {
        return Err(ExitCode::FAILURE);
    }
    spawn_cached_or_fallback(ctx, path, None)
}

fn run_and_cache(
    mut reporter: Report,
    ctx: &RunContext<'_>,
    dir: &Path,
    cache_path: &Path,
    program: Program,
) -> Result<(Child, PathBuf), ExitCode> {
    if let Err(reason) = cache::ensure_cache_dir(dir, cache::current_euid()) {
        if ctx.verbose {
            reporter.raw_line(&format!("sisu: cache: fallback ({reason})"));
        }
        return run_uncached(reporter, ctx, program);
    }
    // shortcut: a Ctrl-C or abort before cleanup leaves a `.tmp-sisu-*` dir in `<cache_dir>`.
    // Later cache writes sweep those leftovers after one hour.
    let staging_dir = match private_dir(dir, cache::staging_names()) {
        Ok(staging_dir) => staging_dir,
        Err(reason) => {
            if ctx.verbose {
                reporter.raw_line(&format!("sisu: cache: fallback ({reason})"));
            }
            return run_uncached(reporter, ctx, program);
        }
    };
    let staged_exe = staging_dir.join("program");
    if let Err(message) = compile(
        &program,
        ctx.name,
        ctx.text,
        ctx.runtime,
        &staged_exe,
        &staging_dir,
        ctx.backend,
        &mut Timings::off(),
    ) {
        reporter.tool_error(&message);
        if let Err(e) = fs::remove_dir_all(&staging_dir) {
            reporter.tool_error(&format!("cannot remove {}: {e}", staging_dir.display()));
        }
        reporter.finish();
        return Err(ExitCode::FAILURE);
    }
    if let Err(e) = fs::set_permissions(&staged_exe, Permissions::from_mode(0o700)) {
        if e.kind() == ErrorKind::NotFound {
            let complete = reporter.finish();
            remove_dir_after_summary(ctx.format, &staging_dir);
            if complete {
                tool_error_after_summary(
                    ctx.format,
                    &format!("cannot run {}: {e}", staged_exe.display()),
                );
            }
            return Err(ExitCode::FAILURE);
        }
        if ctx.verbose {
            reporter.raw_line(&format!(
                "sisu: cache: fallback (cannot set permissions on {}: {e})",
                staged_exe.display()
            ));
        }
        return spawn_staged_then_cleanup(reporter, ctx, &staging_dir, &staged_exe, &program);
    }
    if let Err(err) = cache::sync_and_install(&staged_exe, cache_path) {
        if ctx.verbose {
            reporter.raw_line(&format!(
                "sisu: cache: fallback (cannot install cached executable: {err})"
            ));
        }
        return spawn_staged_then_cleanup(reporter, ctx, &staging_dir, &staged_exe, &program);
    }
    // Best-effort cleanup of the empty staging directory after atomic rename.
    drop(fs::remove_dir_all(&staging_dir));
    if ctx.verbose {
        reporter.raw_line(&format!(
            "sisu: cache: miss, stored {}",
            cache_path.display()
        ));
    }
    run_post_write_eviction(&mut reporter, ctx.verbose, dir, cache_path);
    if !reporter.finish() {
        return Err(ExitCode::FAILURE);
    }
    spawn_cached_or_fallback(ctx, cache_path, Some(&program))
}

fn run_post_write_eviction(reporter: &mut Report, verbose: bool, dir: &Path, cache_path: &Path) {
    let raw_max_size = std::env::var_os("SISU_CACHE_MAX_SIZE");
    let (limit, invalid_max_size) = cache::parse_max_size(raw_max_size.as_deref());
    if verbose && let Some(raw) = invalid_max_size {
        reporter.raw_line(&format!(
            "sisu: cache: invalid SISU_CACHE_MAX_SIZE ({raw}); using default 1 GiB"
        ));
    }
    let keep_name = cache_path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    match cache::evict_and_sweep(
        dir,
        limit,
        keep_name,
        SystemTime::now(),
        cache::STALE_TMP_AGE,
    ) {
        Ok(report) if verbose && report.evicted_count > 0 => {
            let noun = if report.evicted_count == 1 {
                "entry"
            } else {
                "entries"
            };
            reporter.raw_line(&format!(
                "sisu: cache: evicted {} {noun} ({} bytes)",
                report.evicted_count, report.evicted_bytes
            ));
        }
        Err(reason) if verbose => {
            reporter.raw_line(&format!("sisu: cache: eviction failed ({reason})"));
        }
        Ok(_) | Err(_) => {}
    }
}

fn spawn_cached_or_fallback(
    ctx: &RunContext<'_>,
    path: &Path,
    built_program: Option<&Program>,
) -> Result<(Child, PathBuf), ExitCode> {
    match Command::new(path).args(ctx.args).spawn() {
        Ok(child) => Ok((child, path.to_path_buf())),
        Err(e) => {
            if ctx.verbose {
                verbose_after_summary(&format!(
                    "sisu: cache: fallback (cannot run {}: {e})",
                    path.display()
                ));
            }
            spawn_fallback(ctx, built_program)
        }
    }
}

fn spawn_staged_then_cleanup(
    reporter: Report,
    ctx: &RunContext<'_>,
    staging_dir: &Path,
    staged_exe: &Path,
    program: &Program,
) -> Result<(Child, PathBuf), ExitCode> {
    let complete = reporter.finish();
    let spawned = complete.then(|| Command::new(staged_exe).args(ctx.args).spawn());
    remove_dir_after_summary(ctx.format, staging_dir);
    match spawned {
        None => Err(ExitCode::FAILURE),
        Some(Ok(child)) => Ok((child, staged_exe.to_path_buf())),
        Some(Err(e)) => {
            if ctx.verbose {
                verbose_after_summary(&format!(
                    "sisu: cache: fallback (cannot run {}: {e})",
                    staged_exe.display()
                ));
            }
            spawn_fallback(ctx, Some(program))
        }
    }
}

enum TempBuildError {
    Dir(String),
    Compile {
        message: String,
        cleanup: Option<String>,
    },
}

fn build_in_temp(
    ctx: &RunContext<'_>,
    program: &Program,
) -> Result<(PathBuf, PathBuf), TempBuildError> {
    // shortcut: a Ctrl-C or abort before cleanup leaves the temp dir in TMPDIR.
    // A signal handler would close the Ctrl-C gap, if it ever matters.
    let dir = private_dir(&std::env::temp_dir(), fresh_names("")).map_err(TempBuildError::Dir)?;
    let exe = dir.join("program");
    if let Err(message) = compile(
        program,
        ctx.name,
        ctx.text,
        ctx.runtime,
        &exe,
        &dir,
        ctx.backend,
        &mut Timings::off(),
    ) {
        let cleanup = fs::remove_dir_all(&dir)
            .err()
            .map(|e| format!("cannot remove {}: {e}", dir.display()));
        return Err(TempBuildError::Compile { message, cleanup });
    }
    Ok((dir, exe))
}

fn spawn_and_remove(
    ctx: &RunContext<'_>,
    dir: &Path,
    exe: PathBuf,
) -> Result<(Child, PathBuf), ExitCode> {
    // `spawn` returns once `exec` has worked, so the running program keeps its inode.
    let spawned = Command::new(&exe).args(ctx.args).spawn();
    remove_dir_after_summary(ctx.format, dir);
    match spawned {
        Ok(child) => Ok((child, exe)),
        Err(e) => {
            tool_error_after_summary(ctx.format, &format!("cannot run {}: {e}", exe.display()));
            Err(ExitCode::FAILURE)
        }
    }
}

fn run_uncached(
    mut reporter: Report,
    ctx: &RunContext<'_>,
    program: Program,
) -> Result<(Child, PathBuf), ExitCode> {
    let built = build_in_temp(ctx, &program);
    drop(program);
    let (dir, exe) = match built {
        Ok(pair) => pair,
        Err(TempBuildError::Dir(message)) => {
            reporter.tool_error(&message);
            reporter.finish();
            return Err(ExitCode::FAILURE);
        }
        Err(TempBuildError::Compile { message, cleanup }) => {
            reporter.tool_error(&message);
            if let Some(cleanup) = cleanup {
                reporter.tool_error(&cleanup);
            }
            reporter.finish();
            return Err(ExitCode::FAILURE);
        }
    };
    // The warnings and their summary come before anything the program writes.
    if !reporter.finish() {
        // A report that did not reach stderr stops the run, but the directory still goes.
        remove_dir_after_summary(ctx.format, &dir);
        return Err(ExitCode::FAILURE);
    }
    spawn_and_remove(ctx, &dir, exe)
}

fn spawn_fallback(
    ctx: &RunContext<'_>,
    built_program: Option<&Program>,
) -> Result<(Child, PathBuf), ExitCode> {
    if let Err(message) =
        crate::check_temp_dir().and_then(|()| link::probe_linker(ctx.backend.linker.as_deref()))
    {
        tool_error_after_summary(ctx.format, &message);
        return Err(ExitCode::FAILURE);
    }
    let owned_program;
    let program = if let Some(program) = built_program {
        program
    } else {
        let (parsed, _) = front_end::front_end(ctx.text);
        let Some(parsed) = parsed else {
            tool_error_after_summary(ctx.format, "cannot compile fallback program");
            return Err(ExitCode::FAILURE);
        };
        owned_program = parsed;
        &owned_program
    };
    let (dir, exe) = match build_in_temp(ctx, program) {
        Ok(pair) => pair,
        Err(TempBuildError::Dir(message)) => {
            tool_error_after_summary(ctx.format, &message);
            return Err(ExitCode::FAILURE);
        }
        Err(TempBuildError::Compile { message, cleanup }) => {
            tool_error_after_summary(ctx.format, &message);
            if let Some(cleanup) = cleanup {
                tool_error_after_summary(ctx.format, &cleanup);
            }
            return Err(ExitCode::FAILURE);
        }
    };
    spawn_and_remove(ctx, &dir, exe)
}

fn remove_dir_after_summary(format: &Format, dir: &Path) {
    if let Err(e) = fs::remove_dir_all(dir) {
        tool_error_after_summary(format, &format!("cannot remove {}: {e}", dir.display()));
    }
}

fn verbose_after_summary(line: &str) {
    drop(writeln!(io::stderr(), "{line}"));
}

fn wait_for_child(format: &Format, exe: &Path, child: &mut Child) -> ExitCode {
    match child.wait() {
        Ok(status) => exit_code(status),
        Err(e) => {
            tool_error_after_summary(format, &format!("cannot wait for {}: {e}", exe.display()));
            ExitCode::FAILURE
        }
    }
}

/// Creates a directory in `parent` that only its owner can read or write, under the first of
/// `names` that is free, and returns its path. `cc` creates the executable with the umask, so
/// the directory is what keeps others from reading or replacing it.
pub(crate) fn private_dir(
    parent: &Path,
    names: impl IntoIterator<Item = String>,
) -> Result<PathBuf, String> {
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    for name in names {
        let dir = parent.join(name);
        match builder.create(&dir) {
            // The umask can take bits from `mode`, as it did 0o700 under `umask 0777`, but not
            // from `set_permissions`.
            Ok(()) => {
                return match fs::set_permissions(&dir, Permissions::from_mode(0o700)) {
                    Ok(()) => Ok(dir),
                    Err(e) => {
                        let message = format!("cannot set the mode of {}: {e}", dir.display());
                        fs::remove_dir(&dir)
                            .map_err(|e| format!("{message}; cannot remove it: {e}"))
                            .and(Err(message))
                    }
                };
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
        }
    }
    Err(format!(
        "cannot create a temporary directory in {}",
        parent.display()
    ))
}

/// The program's exit code, or 128 plus the number of the signal that ended it, as a shell
/// reports it.
fn exit_code(status: ExitStatus) -> ExitCode {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn private_dir_should_take_first_free_name_with_owner_only_mode() {
        let parent = std::env::temp_dir().join(format!("sisu-private-dir-{}", std::process::id()));
        // It is absent unless an earlier run failed, so a failure here is expected and harmless.
        drop(fs::remove_dir_all(&parent));
        fs::create_dir_all(parent.join("taken")).expect("creates the directories");

        let dir =
            private_dir(&parent, ["taken", "free"].map(String::from)).expect("`free` is free");
        assert_eq!(dir, parent.join("free"));
        let mode = fs::metadata(&dir)
            .expect("reads metadata")
            .permissions()
            .mode();
        // With every name taken, it gives up.
        let taken = private_dir(&parent, ["taken".to_string()]);
        fs::remove_dir_all(&parent).expect("removes the directories");
        assert_eq!(mode & 0o077, 0, "mode {mode:o}");
        assert_eq!(
            taken,
            Err(format!(
                "cannot create a temporary directory in {}",
                parent.display()
            ))
        );
    }

    #[test]
    fn run_uncached_after_summary_should_report_parse_error_when_program_absent() {
        let backend = Backend {
            level: crate::codegen::OptLevel::O0,
            rc_checks: false,
            linker: None,
            allocator: None,
            sanitize: None,
            units: None,
            takes: crate::mir::Takes::On,
        };
        let format = Format::Text;
        let runtime = PathBuf::from("/nonexistent_runtime.a");
        let ctx = RunContext {
            format: &format,
            name: "bad.sisu",
            text: "fn main( {\n",
            runtime: &runtime,
            args: &[],
            backend: &backend,
            verbose: false,
        };
        assert_eq!(spawn_fallback(&ctx, None).err(), Some(ExitCode::FAILURE));
    }
}
