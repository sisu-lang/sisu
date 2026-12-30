//! `sisu run`: runs clean programs from the executable cache, or compiles into a private
//! temporary directory, starts the binary, and exits with its exit code.

mod cache;

use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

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

    let plan = if options.no_cache {
        if options.verbose {
            reporter.raw_line("sisu: cache: disabled (--no-cache)");
        }
        CachePlan::Disabled
    } else {
        match resolve_and_lookup(source, &name, &text, &runtime, backend) {
            Lookup::Hit(path) => return run_hit(reporter, &ctx, &path),
            Lookup::Miss { dir, path } => CachePlan::Miss { dir, path },
            Lookup::Fallback(reason) => {
                if options.verbose {
                    reporter.raw_line(&format!("sisu: cache: fallback ({reason})"));
                }
                CachePlan::Fallback
            }
        }
    };

    if let Err(message) =
        crate::check_temp_dir().and_then(|()| link::probe_linker(backend.linker.as_deref()))
    {
        reporter.tool_error(&message);
        reporter.finish();
        return ExitCode::FAILURE;
    }
    let Some(program) = front_end(&mut reporter, &name, &text, &mut Timings::off()) else {
        reporter.finish();
        return ExitCode::FAILURE;
    };
    let CachePlan::Miss { dir, path } = plan else {
        return run_uncached(reporter, &ctx, &program);
    };
    if reporter.warning_count() > 0 {
        if options.verbose {
            reporter.raw_line("sisu: cache: skipped (build has warnings)");
        }
        return run_uncached(reporter, &ctx, &program);
    }
    run_and_cache(reporter, &ctx, &dir, &path, &program)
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

fn run_hit(mut reporter: Report, ctx: &RunContext<'_>, path: &Path) -> ExitCode {
    cache::touch_mtime(path);
    if ctx.verbose {
        reporter.raw_line(&format!("sisu: cache: hit {}", path.display()));
    }
    if !reporter.finish() {
        return ExitCode::FAILURE;
    }
    spawn_cached_or_fallback(ctx, path, None)
}

fn run_and_cache(
    mut reporter: Report,
    ctx: &RunContext<'_>,
    dir: &Path,
    cache_path: &Path,
    program: &Program,
) -> ExitCode {
    if let Err(reason) = cache::ensure_cache_dir(dir, cache::current_euid()) {
        if ctx.verbose {
            reporter.raw_line(&format!("sisu: cache: fallback ({reason})"));
        }
        return run_uncached(reporter, ctx, program);
    }
    let staging_dir = match private_dir(dir, fresh_names("").map(|n| format!(".tmp-{n}"))) {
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
        program,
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
        return ExitCode::FAILURE;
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
            return ExitCode::FAILURE;
        }
        if ctx.verbose {
            reporter.raw_line(&format!(
                "sisu: cache: fallback (cannot set permissions on {}: {e})",
                staged_exe.display()
            ));
        }
        return spawn_staged_then_cleanup(reporter, ctx, &staging_dir, &staged_exe, program);
    }
    if let Err(err) = cache::sync_and_install(&staged_exe, cache_path) {
        if ctx.verbose {
            reporter.raw_line(&format!(
                "sisu: cache: fallback (cannot install cached executable: {err})"
            ));
        }
        return spawn_staged_then_cleanup(reporter, ctx, &staging_dir, &staged_exe, program);
    }
    // Best-effort cleanup of the empty staging directory after atomic rename.
    drop(fs::remove_dir_all(&staging_dir));
    if ctx.verbose {
        reporter.raw_line(&format!(
            "sisu: cache: miss, stored {}",
            cache_path.display()
        ));
    }
    if !reporter.finish() {
        return ExitCode::FAILURE;
    }
    spawn_cached_or_fallback(ctx, cache_path, Some(program))
}

fn spawn_cached_or_fallback(
    ctx: &RunContext<'_>,
    path: &Path,
    built_program: Option<&Program>,
) -> ExitCode {
    match Command::new(path).args(ctx.args).spawn() {
        Ok(mut child) => wait_for_child(ctx.format, path, &mut child),
        Err(e) => {
            if ctx.verbose {
                verbose_after_summary(&format!(
                    "sisu: cache: fallback (cannot run {}: {e})",
                    path.display()
                ));
            }
            fallback_build_and_run(
                ctx.format,
                ctx.name,
                ctx.text,
                ctx.runtime,
                built_program,
                ctx.args,
                ctx.backend,
            )
        }
    }
}

fn spawn_staged_then_cleanup(
    reporter: Report,
    ctx: &RunContext<'_>,
    staging_dir: &Path,
    staged_exe: &Path,
    program: &Program,
) -> ExitCode {
    let complete = reporter.finish();
    let spawned = complete.then(|| Command::new(staged_exe).args(ctx.args).spawn());
    remove_dir_after_summary(ctx.format, staging_dir);
    match spawned {
        None => ExitCode::FAILURE,
        Some(Ok(mut child)) => wait_for_child(ctx.format, staged_exe, &mut child),
        Some(Err(e)) => {
            if ctx.verbose {
                verbose_after_summary(&format!(
                    "sisu: cache: fallback (cannot run {}: {e})",
                    staged_exe.display()
                ));
            }
            fallback_build_and_run(
                ctx.format,
                ctx.name,
                ctx.text,
                ctx.runtime,
                Some(program),
                ctx.args,
                ctx.backend,
            )
        }
    }
}

fn run_uncached(mut reporter: Report, ctx: &RunContext<'_>, program: &Program) -> ExitCode {
    // shortcut: a Ctrl-C or abort before cleanup leaves a temporary directory behind until the
    // next cache sweep removes stale entries.
    let dir = match private_dir(&std::env::temp_dir(), fresh_names("")) {
        Ok(dir) => dir,
        Err(message) => {
            reporter.tool_error(&message);
            reporter.finish();
            return ExitCode::FAILURE;
        }
    };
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
        reporter.tool_error(&message);
        if let Err(e) = fs::remove_dir_all(&dir) {
            reporter.tool_error(&format!("cannot remove {}: {e}", dir.display()));
        }
        reporter.finish();
        return ExitCode::FAILURE;
    }
    // The warnings and their summary come before anything the program writes.
    let complete = reporter.finish();
    // A report that did not reach stderr stops the run, but the directory still goes.
    let spawned = complete.then(|| Command::new(&exe).args(ctx.args).spawn());
    // `spawn` returns once `exec` has worked, so the running program keeps its inode.
    remove_dir_after_summary(ctx.format, &dir);
    let mut child = match spawned {
        None => return ExitCode::FAILURE,
        Some(Ok(child)) => child,
        Some(Err(e)) => {
            tool_error_after_summary(ctx.format, &format!("cannot run {}: {e}", exe.display()));
            return ExitCode::FAILURE;
        }
    };
    wait_for_child(ctx.format, &exe, &mut child)
}

/// Builds and runs `text` in a private temporary directory after `reporter.finish()` has run.
fn fallback_build_and_run(
    format: &Format,
    name: &str,
    text: &str,
    runtime: &Path,
    built_program: Option<&Program>,
    args: &[OsString],
    backend: &Backend,
) -> ExitCode {
    if let Err(message) =
        crate::check_temp_dir().and_then(|()| link::probe_linker(backend.linker.as_deref()))
    {
        tool_error_after_summary(format, &message);
        return ExitCode::FAILURE;
    }
    let owned_program;
    let program = if let Some(program) = built_program {
        program
    } else {
        let (parsed, _) = front_end::front_end(text);
        let Some(parsed) = parsed else {
            tool_error_after_summary(format, "cannot compile fallback program");
            return ExitCode::FAILURE;
        };
        owned_program = parsed;
        &owned_program
    };
    let dir = match private_dir(&std::env::temp_dir(), fresh_names("")) {
        Ok(dir) => dir,
        Err(message) => {
            tool_error_after_summary(format, &message);
            return ExitCode::FAILURE;
        }
    };
    let exe = dir.join("program");
    if let Err(message) = compile(
        program,
        name,
        text,
        runtime,
        &exe,
        &dir,
        backend,
        &mut Timings::off(),
    ) {
        tool_error_after_summary(format, &message);
        remove_dir_after_summary(format, &dir);
        return ExitCode::FAILURE;
    }
    let spawned = Command::new(&exe).args(args).spawn();
    remove_dir_after_summary(format, &dir);
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            tool_error_after_summary(format, &format!("cannot run {}: {e}", exe.display()));
            return ExitCode::FAILURE;
        }
    };
    wait_for_child(format, &exe, &mut child)
}

fn remove_dir_after_summary(format: &Format, dir: &Path) {
    if let Err(e) = fs::remove_dir_all(dir) {
        tool_error_after_summary(format, &format!("cannot remove {}: {e}", dir.display()));
    }
}

fn verbose_after_summary(line: &str) {
    drop(writeln!(io::stderr(), "{line}"));
}

fn wait_for_child(format: &Format, exe: &Path, child: &mut std::process::Child) -> ExitCode {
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
}
