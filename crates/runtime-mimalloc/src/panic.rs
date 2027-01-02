//! Panic handler and unwind personality stub. They stay in a separate codegen unit from the
//! allocator symbols, so binaries that do not allocate do not pull in mimalloc.

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    sisu_runtime::panic_abort_with_info(info)
}

// Precompiled `alloc` and `compiler_builtins` in the sysroot carry unwind metadata referencing
// `rust_eh_personality` even though every Sisu binary links with `panic = "abort"`.
#[expect(
    unsafe_code,
    reason = "exports the symbol referenced by sysroot `alloc`/`compiler_builtins` unwind metadata"
)]
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() -> ! {
    sisu_runtime::panic_abort()
}
