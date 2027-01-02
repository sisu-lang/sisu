//! Printing, writing and comparing text: `char`s, and strings as bytes with a length. Each
//! type has one formatter, which both `print` and interpolation use.

use alloc::borrow::Cow;
use alloc::string::String;
use core::fmt::Write;

/// Writes formatted text into a fixed byte slice without heap allocation.
pub(crate) struct BufWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> BufWriter<'a> {
    pub(crate) const fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    pub(crate) const fn len(&self) -> usize {
        self.len
    }
}

impl Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let space = self.buf.len().saturating_sub(self.len);
        if bytes.len() > space {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

/// The longest text of an `i64` or a `u64`: `-9223372036854775808` or `18446744073709551615`.
const INT_BYTES: usize = 20;

/// `value` in decimal, in `buffer`.
pub(crate) fn int_text(value: i64, buffer: &mut [u8; INT_BYTES]) -> &[u8] {
    let mut writer = BufWriter::new(buffer);
    write!(writer, "{value}").expect("20 bytes should hold every `i64`");
    let len = writer.len();
    &buffer[..len]
}

/// `value` in decimal, in `buffer`.
pub(crate) fn u64_text(value: u64, buffer: &mut [u8; INT_BYTES]) -> &[u8] {
    let mut writer = BufWriter::new(buffer);
    write!(writer, "{value}").expect("20 bytes should hold every `u64`");
    let len = writer.len();
    &buffer[..len]
}

/// `bytes` as valid UTF-8: borrowed when it is already, else with each maximal subpart of an
/// ill-formed sequence replaced by one `U+FFFD`, as `String::from_utf8_lossy` does.
pub(crate) fn repair(bytes: &[u8]) -> Cow<'_, [u8]> {
    match String::from_utf8_lossy(bytes) {
        Cow::Borrowed(_) => Cow::Borrowed(bytes),
        Cow::Owned(text) => Cow::Owned(text.into_bytes()),
    }
}

/// `true` or `false`.
pub(crate) fn bool_text(value: bool) -> &'static [u8] {
    if value { b"true" } else { b"false" }
}

/// The UTF-8 encoding of the `char` with scalar value `c`, in `buffer`. Generated code passes
/// only scalar values, so the arm that aborts is never reached.
fn char_text(c: u32, buffer: &mut [u8; 4]) -> &[u8] {
    match char::from_u32(c) {
        Some(c) => c.encode_utf8(buffer).as_bytes(),
        None => crate::os::abort(),
    }
}

/// Prints the `char` with scalar value `c` and a newline to standard output. Sisu's `print`
/// calls this for a `char` argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_print_char(c: u32) {
    crate::print_bytes(char_text(c, &mut [0; 4]));
}

/// Writes the `char` with scalar value `c` and a newline to standard error. Sisu's `eprint`
/// calls this for a `char` argument.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_eprint_char(c: u32) {
    crate::eprint_bytes(char_text(c, &mut [0; 4]));
}

/// Copies `text` to `out` and returns the end of the copy: `out` plus `text.len()`.
///
/// # Safety
///
/// `out` has room for `text.len()` bytes, which do not overlap `text`.
#[expect(
    unsafe_code,
    reason = "writes through the pointer generated code passes"
)]
pub(crate) unsafe fn write(text: &[u8], out: *mut u8) -> *mut u8 {
    // SAFETY: the caller promises room for `text.len()` bytes at `out`, apart from `text`.
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len()) };
    out.wrapping_add(text.len())
}

/// Writes `value` in decimal, as `print` does, to `out`, and returns the end of the text: `out`
/// plus the bytes it wrote, at most 20. Interpolation calls this for an `i64` or a widened `u8`.
///
/// # Safety
///
/// `out` has room for the decimal text of `value`, at most 20 bytes.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_write_int(value: i64, out: *mut u8) -> *mut u8 {
    // SAFETY: the caller promises room for the text, at most the 20 bytes `int_text` gives.
    unsafe { write(int_text(value, &mut [0; INT_BYTES]), out) }
}

/// Writes `value` in decimal, as `print` does, to `out`, and returns the end of the text: `out`
/// plus the bytes it wrote, at most 20. Interpolation calls this for a `u64` or a widened `u16`
/// or `u32`.
///
/// # Safety
///
/// `out` has room for the decimal text of `value`, at most 20 bytes.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_write_u64(value: u64, out: *mut u8) -> *mut u8 {
    // SAFETY: the caller promises room for the text, at most the 20 bytes `u64_text` gives.
    unsafe { write(u64_text(value, &mut [0; INT_BYTES]), out) }
}

/// Writes `true` or `false`, as `print` does, to `out`, and returns the end of the text: `out`
/// plus the bytes it wrote, at most 5. Interpolation calls this for a `bool`.
///
/// # Safety
///
/// `out` has room for 5 bytes.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_write_bool(value: bool, out: *mut u8) -> *mut u8 {
    // SAFETY: the caller promises room for 5 bytes, the length of `false`.
    unsafe { write(bool_text(value), out) }
}

/// Writes the UTF-8 encoding of the `char` with scalar value `c`, as `print` does, to `out`,
/// and returns the end of the text: `out` plus the bytes it wrote, at most 4. Interpolation
/// calls this for a `char`.
///
/// # Safety
///
/// `out` has room for 4 bytes.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_write_char(c: u32, out: *mut u8) -> *mut u8 {
    // SAFETY: the caller promises room for 4 bytes, the longest UTF-8 encoding.
    unsafe { write(char_text(c, &mut [0; 4]), out) }
}

/// Copies the `len` bytes at `text` to `out`, and returns the end of the copy: `out` plus `len`.
/// Interpolation calls this for a `string` part.
///
/// # Safety
///
/// `text` and `out` are not null, `text[..len]` is readable, `out[..len]` is writable, and they
/// do not overlap. `len` may be 0.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_write_str(text: *const u8, len: usize, out: *mut u8) -> *mut u8 {
    // SAFETY: the caller promises `len` readable bytes at `text`.
    let text = unsafe { core::slice::from_raw_parts(text, len) };
    // SAFETY: the caller promises room for `len` bytes at `out`, apart from `text`.
    unsafe { write(text, out) }
}

/// Pads the `len` bytes of UTF-8 text at `text` with spaces to `width` code points, in place,
/// and returns the end of the padded text: `text` plus the new length. `align` 0 puts the text
/// on the left, 1 on the right and 2 in the centre, with the odd space on the right. Text of
/// `width` code points or more is left as it is. Interpolation calls this for a part with a
/// width, after writing the part at `text`. Codegen names the alignments `PAD_LEFT`,
/// `PAD_RIGHT` and `PAD_CENTER` in `crates/sisuc/src/codegen/abi.rs`.
///
/// # Safety
///
/// `text[..len]` is initialized and `text[..len + width]` is writable.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_pad(text: *mut u8, len: usize, width: usize, align: u8) -> *mut u8 {
    // SAFETY: the caller promises `len` initialized bytes at `text`.
    let bytes = unsafe { core::slice::from_raw_parts(text, len) };
    // A code point is every byte but a UTF-8 continuation byte, `0b10xx_xxxx`.
    let count = bytes
        .iter()
        .filter(|&&b| b & 0b1100_0000 != 0b1000_0000)
        .count();
    let Some(pad) = width.checked_sub(count) else {
        return text.wrapping_add(len);
    };
    let left = match align {
        0 => 0,
        1 => pad,
        _ => pad / 2,
    };
    // SAFETY: the caller promises `len + width` writable bytes, and `left + len` is at most
    // `len + pad`, which is no more, so the offset stays inside them.
    let moved = unsafe { text.add(left) };
    // SAFETY: the text moves right by `left` within the writable bytes, so the ranges overlap
    // and `copy` handles that.
    unsafe { core::ptr::copy(text, moved, len) };
    // SAFETY: `left` is at most `pad`, so the bytes before the moved text are writable.
    unsafe { core::ptr::write_bytes(text, b' ', left) };
    // SAFETY: the offset `left + len` is inside the writable bytes, as above.
    let tail = unsafe { text.add(left + len) };
    // SAFETY: `pad - left` bytes from `tail` end at `len + pad`, which is writable.
    unsafe { core::ptr::write_bytes(tail, b' ', pad - left) };
    text.wrapping_add(len + pad)
}

/// The `len` bytes at `bytes` as text. A Sisu string is valid UTF-8, so the arm that aborts is
/// never reached unless the compiler broke that invariant, which stops the program instead of
/// being undefined behavior.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable.
#[expect(
    unsafe_code,
    reason = "reads through the pointer generated code passes"
)]
unsafe fn utf8<'a>(bytes: *const u8, len: usize) -> &'a str {
    // SAFETY: the caller promises `len` readable bytes at `bytes`; a string's bytes pointer is
    // never null, even for the empty string.
    match core::str::from_utf8(unsafe { core::slice::from_raw_parts(bytes, len) }) {
        Ok(text) => text,
        Err(_) => crate::os::abort(),
    }
}

/// The scalar values at `chars` as text, which are the `n` values of a `[char]`. Generated code
/// holds only scalar values there, so the arm that aborts is never reached.
///
/// # Safety
///
/// `chars` is not null and aligned, and `n` `u32`s at it are readable.
#[expect(
    unsafe_code,
    reason = "reads through the pointer generated code passes"
)]
unsafe fn scalars<'a>(chars: *const u32, n: usize) -> impl Iterator<Item = char> + 'a {
    // SAFETY: the caller promises `n` readable `u32`s at `chars`; an array's elements pointer
    // is never null, even for the empty array.
    let values = unsafe { core::slice::from_raw_parts(chars, n) };
    values
        .iter()
        .map(|&c| char::from_u32(c).unwrap_or_else(|| crate::os::abort()))
}

/// How many code points the `len` bytes at `bytes` hold, which is the length of the `[char]`
/// that `chars()` returns.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable. They are valid UTF-8; if they are
/// not, the program aborts.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_utf8_count(bytes: *const u8, len: usize) -> usize {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    unsafe { utf8(bytes, len) }.chars().count()
}

/// Writes the code points of the `len` bytes at `bytes` to `out`, as many as `sisu_utf8_count`
/// counts for them. `chars()` calls this to fill the array it has sized.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable and valid UTF-8; if they are not,
/// the program aborts. `out` is aligned and has room for `sisu_utf8_count(bytes, len)` `u32`s,
/// apart from `bytes`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_utf8_decode(bytes: *const u8, len: usize, out: *mut u32) {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let text = unsafe { utf8(bytes, len) };
    for (i, c) in text.chars().enumerate() {
        // SAFETY: the caller promises room for one `u32` per code point, and `i` is below
        // their count, so the offset stays inside that room.
        let slot = unsafe { out.add(i) };
        // SAFETY: `slot` is one of those `u32`s, which are writable.
        unsafe { slot.write(u32::from(c)) };
    }
}

/// How many bytes the `n` scalar values at `chars` encode to, which is the length of the string
/// that `string(cs)` returns.
///
/// # Safety
///
/// `chars` is not null and aligned, and `n` `u32`s at it are readable. They are scalar values,
/// which a `[char]` holds; if one is not, the program aborts.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_utf8_len(chars: *const u32, n: usize) -> usize {
    // SAFETY: the caller promises `n` readable `u32`s at `chars`.
    unsafe { scalars(chars, n) }.map(char::len_utf8).sum()
}

/// Writes the UTF-8 encoding of the `n` scalar values at `chars` to `out`, as many bytes as
/// `sisu_utf8_len` gives for them. `string(cs)` calls this to fill the string it has sized.
///
/// # Safety
///
/// `chars` is not null and aligned, and `n` `u32`s at it are readable and scalar values; if
/// one is not, the program aborts. `out` has room for `sisu_utf8_len(chars, n)` bytes, which do
/// not overlap `chars`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_utf8_encode(chars: *const u32, n: usize, out: *mut u8) {
    let mut at = out;
    // SAFETY: the caller promises `n` readable `u32`s at `chars`.
    for c in unsafe { scalars(chars, n) } {
        // SAFETY: the caller promises room for every encoded byte. The bytes before `at` do
        // not pass their total, so the room at `at` holds this `char`'s bytes.
        at = unsafe { write(c.encode_utf8(&mut [0; 4]).as_bytes(), at) };
    }
}

/// Byte classes for Unicode `White_Space` scanning over valid UTF-8: `0` never starts white
/// space, `1` is ASCII white space, and `2` is a lead byte that can start non-ASCII white space.
const WS_CLASS: [u8; 256] = {
    let mut table = [0_u8; 256];
    table[b'\t' as usize] = 1;
    table[b'\n' as usize] = 1;
    table[0x0B] = 1;
    table[0x0C] = 1;
    table[b'\r' as usize] = 1;
    table[b' ' as usize] = 1;
    table[0xC2] = 2;
    table[0xE1] = 2;
    table[0xE2] = 2;
    table[0xE3] = 2;
    table
};

/// UTF-8 byte width of the non-ASCII Unicode `White_Space` character at `bytes[at]`, or `None`
/// when `bytes[at..]` does not start with white space.
#[cold]
#[inline(never)]
fn non_ascii_ws_width(bytes: &[u8], at: usize) -> Option<usize> {
    match &bytes[at..] {
        // U+0085 (NEL), U+00A0 (NBSP)
        [0xC2, 0x85 | 0xA0, ..] => Some(2),
        // U+1680 (OGHAM SPACE MARK), U+2000..=U+200A, U+2028, U+2029, U+202F, U+205F,
        // and U+3000 (IDEOGRAPHIC SPACE).
        [0xE1, 0x9A, 0x80, ..]
        | [0xE2, 0x80, 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF, ..]
        | [0xE2, 0x81, 0x9F, ..]
        | [0xE3, 0x80, 0x80, ..] => Some(3),
        _ => None,
    }
}

/// First byte at or after `at` in valid UTF-8 `bytes` that is not Unicode `White_Space`, or
/// `bytes.len()`.
fn skip_spaces(bytes: &[u8], mut at: usize) -> usize {
    while let Some(&byte) = bytes.get(at) {
        match WS_CLASS[usize::from(byte)] {
            1 => at += 1,
            2 => {
                let Some(width) = non_ascii_ws_width(bytes, at) else {
                    break;
                };
                at += width;
            }
            _ => break,
        }
    }
    at
}

/// First byte at or after `at` in valid UTF-8 `bytes` that starts a Unicode `White_Space`
/// character, or `bytes.len()`. UTF-8 continuation bytes have class 0, so a non-space class-2 lead
/// can step by 1 byte without decoding.
fn skip_word(bytes: &[u8], mut at: usize) -> usize {
    while let Some(&byte) = bytes.get(at) {
        match WS_CLASS[usize::from(byte)] {
            0 => at += 1,
            1 => break,
            _ => {
                if non_ascii_ws_width(bytes, at).is_some() {
                    break;
                }
                at += 1;
            }
        }
    }
    at
}

/// How many words the `len` bytes at `bytes` hold, which is the length of the `[string]` that
/// `words()` returns, and what `s.words().len()` compiles to. A word is a run of characters
/// that are not Unicode `White_Space`.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable and valid UTF-8. String bytes always
/// hold valid UTF-8 (ADR 0014), so only debug builds check them (ADR 0016). The check runs here
/// for `s.words().len()` and in `sisu_words_scan` for `words()`. A check in `sisu_word_next`
/// would rescan the string for every word.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_words_count(bytes: *const u8, len: usize) -> usize {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len) };
    debug_assert!(
        core::str::from_utf8(bytes).is_ok(),
        "a string's bytes should be valid UTF-8"
    );
    let (mut count, mut at) = (0, skip_spaces(bytes, 0));
    while at < bytes.len() {
        count += 1;
        at = skip_spaces(bytes, skip_word(bytes, at));
    }
    count
}

/// Scans the words of the `len` bytes at `bytes`, writes up to `cap` `(start, end)` byte offset
/// pairs into `out`, and returns the total word count. A word is a run of characters that are not
/// Unicode `White_Space`.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable and valid UTF-8, as a string's bytes
/// always are (ADR 0014); only a debug build checks them (ADR 0016). When `cap > 0`, `out` is
/// non-null, aligned as `usize`, writable for `2 * cap` `usize` values (within `isize::MAX`
/// bytes), and does not overlap `bytes`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_words_scan(
    bytes: *const u8,
    len: usize,
    out: *mut usize,
    cap: usize,
) -> usize {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len) };
    debug_assert!(
        core::str::from_utf8(bytes).is_ok(),
        "a string's bytes should be valid UTF-8"
    );
    let spans = if cap == 0 {
        &mut []
    } else {
        // SAFETY: `cap > 0`, and the caller promises `out` is writable for `2 * cap` `usize`s
        // aligned as `usize`, which matches `[MaybeUninit<usize>; 2]`.
        unsafe {
            core::slice::from_raw_parts_mut(out.cast::<[core::mem::MaybeUninit<usize>; 2]>(), cap)
        }
    };
    let (mut count, mut at) = (0, skip_spaces(bytes, 0));
    while at < bytes.len() && count < spans.len() {
        let start = at;
        let end = skip_word(bytes, start);
        spans[count][0].write(start);
        spans[count][1].write(end);
        count += 1;
        at = skip_spaces(bytes, end);
    }
    while at < bytes.len() {
        count += 1;
        at = skip_spaces(bytes, skip_word(bytes, at));
    }
    count
}

/// The first word at or after byte `from` of the `len` bytes at `bytes`: writes its start to
/// `start` and returns its end. When no word is left, both are `len`. It reads only from
/// `from` to the end of the word, so `words()` does linear work in all.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable and valid UTF-8, as a string's bytes
/// always are (ADR 0014); this does not check them (ADR 0016). `from` is at most
/// `len` and on a character boundary, as 0 and the end of an earlier word are. `start` is
/// writable.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_word_next(
    bytes: *const u8,
    len: usize,
    from: usize,
    start: *mut usize,
) -> usize {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let raw = unsafe { core::slice::from_raw_parts(bytes, len) };
    let first = skip_spaces(raw, from);
    // SAFETY: the caller promises `start` is writable.
    unsafe { start.write(first) };
    skip_word(raw, first)
}

/// Next line at or after `at`: `(start, end, next_at)` where `bytes[start..end]` omits a
/// trailing `\n` or `\r\n` and `next_at` is the offset after the line ending.
fn line_step(bytes: &[u8], at: usize) -> Option<(usize, usize, usize)> {
    let rest = bytes.get(at..)?;
    if rest.is_empty() {
        return None;
    }
    if let Some(rel) = rest.iter().position(|&b| b == b'\n') {
        let nl = at + rel;
        let end = if rel > 0 && bytes[nl - 1] == b'\r' {
            nl - 1
        } else {
            nl
        };
        Some((at, end, nl + 1))
    } else {
        Some((at, bytes.len(), bytes.len()))
    }
}

/// How many lines the `len` bytes at `bytes` hold, which is the length of the `[string]` that
/// `lines()` returns. A line ends at `\n` or `\r\n`; a final line break does not start an empty
/// last line, and a lone `\r` stays inside its line.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable and valid UTF-8.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_lines_count(bytes: *const u8, len: usize) -> usize {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len) };
    debug_assert!(
        core::str::from_utf8(bytes).is_ok(),
        "a string's bytes should be valid UTF-8"
    );
    if bytes.is_empty() {
        return 0;
    }
    #[expect(
        clippy::naive_bytecount,
        reason = "the runtime avoids adding a dependency to count newlines"
    )]
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    newlines + usize::from(!bytes.ends_with(b"\n"))
}

/// Returns a pointer to the next line at or after `*at` in `bytes[..len]`, writes its length to
/// `out_len`, and advances `*at` past the line ending. When no line is left, writes `0` to
/// `out_len`, leaves `*at` unchanged, and returns null.
///
/// # Safety
///
/// - `bytes` is not null and `len` bytes at it are readable and valid UTF-8.
/// - `at` and `out_len` are non-null, aligned, writable for one `usize`, and do not overlap
///   `bytes`.
/// - `*at` is 0 or a value written by an earlier call to this function for the same buffer.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_line_next(
    bytes: *const u8,
    len: usize,
    at: *mut usize,
    out_len: *mut usize,
) -> *const u8 {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let raw = unsafe { core::slice::from_raw_parts(bytes, len) };
    // SAFETY: the caller promises `at` is non-null, aligned, and readable/writable.
    let pos = unsafe { at.read() };
    let Some((start, end, next_at)) = line_step(raw, pos) else {
        // SAFETY: the caller promises `out_len` is non-null, aligned, and writable.
        unsafe { out_len.write(0) };
        return core::ptr::null();
    };
    let ptr = raw[start..].as_ptr();
    // SAFETY: the caller promises `at` is non-null, aligned, and writable.
    unsafe { at.write(next_at) };
    // SAFETY: the caller promises `out_len` is non-null, aligned, and writable.
    unsafe { out_len.write(end - start) };
    ptr
}

/// Parses one or more ASCII decimal digits into a `u64`, returning `None` on empty input, any
/// non-digit byte, or overflow past `u64::MAX`.
fn parse_ascii_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut value: u64 = 0;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

/// Parses an optional `-` followed by one or more ASCII decimal digits into an `i64`.
fn parse_i64(bytes: &[u8]) -> Option<i64> {
    if let Some(rest) = bytes.strip_prefix(b"-") {
        let mag = parse_ascii_u64(rest)?;
        let min_mag = 1_u64 << 63;
        if mag > min_mag {
            return None;
        }
        if mag == min_mag {
            return Some(i64::MIN);
        }
        return Some(-i64::try_from(mag).ok()?);
    }
    i64::try_from(parse_ascii_u64(bytes)?).ok()
}

/// Parses `bytes[..len]` as a base-10 signed integer: an optional leading `-` followed by one or
/// more ASCII digits whose value fits in `[i64::MIN, i64::MAX]`. Rejects `+`, whitespace,
/// underscores, and `0x`. Writes the value to `out` and returns `true` on success; leaves `out`
/// unchanged and returns `false` on failure.
///
/// # Safety
///
/// - `bytes` is not null and `len` bytes at it are readable.
/// - `out` is non-null, aligned, and writable for one `i64`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_parse_i64(bytes: *const u8, len: usize, out: *mut i64) -> bool {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let raw = unsafe { core::slice::from_raw_parts(bytes, len) };
    let Some(value) = parse_i64(raw) else {
        return false;
    };
    // SAFETY: the caller promises `out` is non-null, aligned, and writable.
    unsafe { out.write(value) };
    true
}

/// Parses `bytes[..len]` as a base-10 unsigned integer: one or more ASCII digits whose value fits
/// in `[0, u64::MAX]`. Rejects `-`, `+`, whitespace, underscores, and `0x`. Writes the value to
/// `out` and returns `true` on success; leaves `out` unchanged and returns `false` on failure.
///
/// # Safety
///
/// - `bytes` is not null and `len` bytes at it are readable.
/// - `out` is non-null, aligned, and writable for one `u64`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_parse_u64(bytes: *const u8, len: usize, out: *mut u64) -> bool {
    // SAFETY: the caller promises `len` readable bytes at `bytes`.
    let raw = unsafe { core::slice::from_raw_parts(bytes, len) };
    let Some(value) = parse_ascii_u64(raw) else {
        return false;
    };
    // SAFETY: the caller promises `out` is non-null, aligned, and writable.
    unsafe { out.write(value) };
    true
}

/// Prints the `len` bytes at `bytes` and a newline to standard output. Sisu's `print` calls
/// this for a `string` argument. It writes the bytes as they are, zero bytes included.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable; valid UTF-8 is not required.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_print_str(bytes: *const u8, len: usize) {
    // SAFETY: the caller promises `len` readable bytes at `bytes`; a string's bytes pointer
    // is never null, even for the empty string.
    crate::print_bytes(unsafe { core::slice::from_raw_parts(bytes, len) });
}

/// Writes the `len` bytes at `bytes` and a newline to standard error. Sisu's `eprint` calls this
/// for a `string` argument. It writes the bytes as they are, zero bytes included.
///
/// # Safety
///
/// `bytes` is not null and `len` bytes at it are readable; valid UTF-8 is not required.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_eprint_str(bytes: *const u8, len: usize) {
    // SAFETY: the caller promises `len` readable bytes at `bytes`; a string's bytes pointer
    // is never null, even for the empty string.
    crate::eprint_bytes(unsafe { core::slice::from_raw_parts(bytes, len) });
}

/// Compares the `a_len` bytes at `a` with the `b_len` bytes at `b`, as byte slices' `Ord`
/// does: -1 when `a` sorts first, 0 when they are equal, 1 when `b` sorts first. For valid
/// UTF-8 this is code-point order.
///
/// # Safety
///
/// `a` and `b` are not null, and `a_len` bytes at `a` and `b_len` bytes at `b` are readable.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_str_compare(
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
) -> i64 {
    // SAFETY: the caller promises that the range of `a` is readable; the pointer is not null.
    let a = unsafe { core::slice::from_raw_parts(a, a_len) };
    // SAFETY: the caller promises that the range of `b` is readable; the pointer is not null.
    let b = unsafe { core::slice::from_raw_parts(b, b_len) };
    a.cmp(b) as i64
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::borrow::Cow;

    use super::{
        INT_BYTES, repair, sisu_line_next, sisu_lines_count, sisu_pad, sisu_parse_i64,
        sisu_parse_u64, sisu_str_compare, sisu_utf8_count, sisu_utf8_decode, sisu_utf8_encode,
        sisu_utf8_len, sisu_word_next, sisu_words_count, sisu_words_scan, sisu_write_bool,
        sisu_write_char, sisu_write_int, sisu_write_str, sisu_write_u64, u64_text,
    };

    /// The number of bytes of `buffer` before `end`, which a writer returned for `buffer`.
    fn written(buffer: &[u8], end: *mut u8) -> usize {
        end.addr() - buffer.as_ptr().addr()
    }

    /// `text` padded to `width` code points by `sisu_pad` with alignment `align`, in a buffer
    /// with room for exactly `text.len() + width` bytes.
    fn padded(text: &str, width: usize, align: u8) -> String {
        let mut out = vec![0; text.len() + width];
        out[..text.len()].copy_from_slice(text.as_bytes());
        // SAFETY: `out` has room for `text.len() + width` bytes and starts with `text`.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let end = unsafe { sisu_pad(out.as_mut_ptr(), text.len(), width, align) };
        out.truncate(written(&out, end));
        String::from_utf8(out).expect("padding should keep the text UTF-8")
    }

    /// Width counts code points, not bytes; a text at or past the width is not cut; left
    /// (0), right (1) and centre (2) alignment, with centre's odd space on the right.
    #[test]
    fn pad() {
        for (text, width, align, want) in [
            ("é", 5, 1, "    é"),
            ("日本", 7, 2, "  日本   "),
            ("abc", 2, 0, "abc"),
            ("abc", 3, 1, "abc"),
            ("ab", 4, 0, "ab  "),
            ("ab", 4, 1, "  ab"),
            ("ab", 4, 2, " ab "),
            ("ab", 5, 2, " ab  "),
        ] {
            assert_eq!(padded(text, width, align), want, "{text:?} {width} {align}");
        }
    }

    /// The text is copied and the end is `out` plus its length; the text is empty, one byte, and
    /// multi-byte.
    #[test]
    fn write_str_should_copy_the_text_and_return_its_end() {
        for text in ["", "a", "日本x"] {
            let mut out = vec![0; text.len()];
            // SAFETY: `text` is readable for its length, and `out` has room for as many bytes
            // and does not overlap it.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let end = unsafe { sisu_write_str(text.as_ptr(), text.len(), out.as_mut_ptr()) };
            assert_eq!(written(&out, end), text.len(), "{text:?}");
            assert_eq!(out, text.as_bytes(), "{text:?}");
        }
    }

    /// `i64::MIN` fills the 20 bytes that an `i64` may take; the others take fewer.
    #[test]
    fn write_int_should_write_the_extremes() {
        for (value, want) in [
            (i64::MIN, "-9223372036854775808"),
            (0, "0"),
            (i64::MAX, "9223372036854775807"),
        ] {
            let mut out = [0; 20];
            // SAFETY: `out` has room for 20 bytes.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let end = unsafe { sisu_write_int(value, out.as_mut_ptr()) };
            let len = written(&out, end);
            assert_eq!(&out[..len], want.as_bytes());
        }
    }

    /// `u64::MAX` fills the 20 bytes that a `u64` may take; smaller values take fewer.
    #[test]
    fn u64_text_and_write_u64_should_format_boundaries_within_twenty_bytes() {
        for (value, want) in [
            (0_u64, "0"),
            (1, "1"),
            (i64::MAX as u64, "9223372036854775807"),
            ((i64::MAX as u64) + 1, "9223372036854775808"),
            (u64::MAX, "18446744073709551615"),
        ] {
            let mut text_buf = [0; INT_BYTES];
            assert_eq!(u64_text(value, &mut text_buf), want.as_bytes());
            let mut out = vec![0; want.len()];
            // SAFETY: `out` holds `want.len()` bytes, which is the formatted length of `value`.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let end = unsafe { sisu_write_u64(value, out.as_mut_ptr()) };
            assert_eq!(written(&out, end), want.len(), "{value}");
            assert_eq!(out, want.as_bytes(), "{value}");
        }
    }

    /// `false` fills the 5 bytes that a `bool` may take.
    #[test]
    fn write_bool_should_write_the_words() {
        for (value, want) in [(true, "true"), (false, "false")] {
            let mut out = [0; 5];
            // SAFETY: `out` has room for 5 bytes.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let end = unsafe { sisu_write_bool(value, out.as_mut_ptr()) };
            let len = written(&out, end);
            assert_eq!(&out[..len], want.as_bytes());
        }
    }

    /// A `char` is written as its UTF-8 encoding, 1 to 4 bytes.
    #[test]
    fn write_char_should_write_one_to_four_bytes() {
        for c in ['a', 'ä', '€', '😀'] {
            let mut out = [0; 4];
            // SAFETY: `out` has room for 4 bytes.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let end = unsafe { sisu_write_char(u32::from(c), out.as_mut_ptr()) };
            let len = written(&out, end);
            assert_eq!(&out[..len], c.to_string().as_bytes());
        }
    }

    /// Each maximal subpart of an ill-formed sequence becomes one `U+FFFD`, and valid UTF-8 is
    /// borrowed as it is.
    #[test]
    fn repair_maximal_subparts() {
        let rows: [(&[u8], &str); 4] = [
            (b"a\xFF\xFFb", "a\u{FFFD}\u{FFFD}b"),
            (b"\xE2\x82", "\u{FFFD}"),
            (b"\xE2\x82A", "\u{FFFD}A"),
            ("häst".as_bytes(), "häst"),
        ];
        for (bytes, want) in rows {
            assert_eq!(*repair(bytes), *want.as_bytes(), "{bytes:?}");
        }
        assert!(matches!(repair("häst".as_bytes()), Cow::Borrowed(_)));
    }

    /// `"aä€😀"`: one code point of each UTF-8 width.
    const TEXT: &str = "aä€😀";

    /// The scalar values of `text`, which `sisu_utf8_count` counts and `sisu_utf8_decode` writes.
    #[test]
    fn utf8_decode_values() {
        // SAFETY: `TEXT` is valid UTF-8 and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let count = unsafe { sisu_utf8_count(TEXT.as_ptr(), TEXT.len()) };
        assert_eq!(count, 4);
        let mut out = vec![0; count];
        // SAFETY: `TEXT` is valid UTF-8, and `out` has room for its `count` code points.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        unsafe {
            sisu_utf8_decode(TEXT.as_ptr(), TEXT.len(), out.as_mut_ptr());
        }
        assert_eq!(out, [97, 228, 8364, 128_512]);
    }

    /// The bytes of `TEXT`, which `sisu_utf8_len` sizes and `sisu_utf8_encode` writes.
    #[test]
    fn utf8_encode_bytes() {
        let chars = [97, 228, 8364, 128_512];
        // SAFETY: `chars` holds four readable scalar values.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let len = unsafe { sisu_utf8_len(chars.as_ptr(), chars.len()) };
        assert_eq!(len, 10);
        let mut out = vec![0; len];
        // SAFETY: `chars` holds four readable scalar values, and `out` has room for their bytes.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        unsafe {
            sisu_utf8_encode(chars.as_ptr(), chars.len(), out.as_mut_ptr());
        }
        assert_eq!(out, [97, 195, 164, 226, 130, 172, 240, 159, 152, 128]);
    }

    /// Zero code points make zero bytes, and back.
    #[test]
    fn utf8_count_of_empty() {
        // SAFETY: no bytes are read, and a dangling pointer is the empty slice's.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let count = unsafe { sisu_utf8_count(b"".as_ptr(), 0) };
        // SAFETY: no scalar values are read, and a dangling pointer is the empty slice's.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let len = unsafe { sisu_utf8_len([].as_ptr(), 0) };
        assert_eq!((count, len), (0, 0));
    }

    /// The words of `text`, found as generated code finds them: counted once, then one
    /// `sisu_word_next` call each, from where the last word ended.
    fn words(text: &str) -> Vec<&str> {
        let (bytes, len) = (text.as_ptr(), text.len());
        // SAFETY: `text` is valid UTF-8 and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let count = unsafe { sisu_words_count(bytes, len) };
        let (mut found, mut from) = (Vec::new(), 0);
        for _ in 0..count {
            let mut start = 0;
            // SAFETY: `text` is valid UTF-8, `from` is 0 or the end of a word, which is a
            // character boundary, and `start` is writable.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let end = unsafe { sisu_word_next(bytes, len, from, &raw mut start) };
            found.push(&text[start..end]);
            from = end;
        }
        found
    }

    /// Whitespace is the Unicode `White_Space` property: a no-break space and an ideographic
    /// space split words, and the replacement character does not.
    #[test]
    fn words_split_on_white_space() {
        let rows: [(&str, &[&str]); 8] = [
            ("", &[]),
            ("  \t\n", &[]),
            (" a  b ", &["a", "b"]),
            ("a\tb\nc", &["a", "b", "c"]),
            ("a\u{A0}b", &["a", "b"]),
            ("a\u{3000}b", &["a", "b"]),
            ("\u{FFFD}a b\u{FFFD}", &["\u{FFFD}a", "b\u{FFFD}"]),
            ("häst😀", &["häst😀"]),
        ];
        for (text, want) in rows {
            assert_eq!(words(text), want, "{text:?}");
        }
    }

    /// Every scalar value splits words exactly when `char::is_whitespace` holds for it, which
    /// `split_whitespace` uses: the ASCII and non-ASCII paths of the byte-class table agree with
    /// the standard library. Each value sits between two words, then in a run of itself.
    #[test]
    #[cfg_attr(
        miri,
        ignore = "every scalar value takes hours under Miri; the other words tests cover each path"
    )]
    fn words_agree_with_split_whitespace_for_every_char() {
        let mut text = String::new();
        for c in char::MIN..=char::MAX {
            for repeat in [1, 3] {
                text.clear();
                text.push('a');
                text.extend(std::iter::repeat_n(c, repeat));
                text.push('b');
                let want: Vec<&str> = text.split_whitespace().collect();
                assert_eq!(words(&text), want, "{c:?} x{repeat}");
            }
        }
    }

    /// With no word left, `sisu_word_next` gives the end of the text as both start and end.
    #[test]
    fn word_next_without_a_word_is_the_end() {
        let text = "ab  ";
        let mut start = 0;
        // SAFETY: `text` is valid UTF-8, 2 is a character boundary, and `start` is writable.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let end = unsafe { sisu_word_next(text.as_ptr(), text.len(), 2, &raw mut start) };
        assert_eq!((start, end), (text.len(), text.len()));
    }

    #[test]
    fn words_scan_should_record_spans_up_to_cap_and_return_total_count() {
        let text = "  one two\u{A0}three\u{3000}four  ";
        let mut buf = [[usize::MAX; 2]; 6];
        // `cap = 0` counts without writing into `buf`.
        // SAFETY: `text` is valid UTF-8 and readable for its length; `cap == 0` writes nothing.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let total_zero =
            unsafe { sisu_words_scan(text.as_ptr(), text.len(), std::ptr::null_mut(), 0) };
        assert_eq!(total_zero, 4);

        // `cap = 2` fills the first two spans and still counts all four words.
        // SAFETY: `text` is valid UTF-8 and `buf` has room for 2 pairs (4 `usize`s).
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let total_two =
            unsafe { sisu_words_scan(text.as_ptr(), text.len(), buf.as_mut_ptr().cast(), 2) };
        assert_eq!(total_two, 4);
        assert_eq!(&text[buf[0][0]..buf[0][1]], "one");
        assert_eq!(&text[buf[1][0]..buf[1][1]], "two");
        assert_eq!(buf[2], [usize::MAX; 2]);

        // `cap = 6` fills all four spans and leaves trailing slots untouched.
        // SAFETY: `text` is valid UTF-8 and `buf` has room for 6 pairs (12 `usize`s).
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let total_all =
            unsafe { sisu_words_scan(text.as_ptr(), text.len(), buf.as_mut_ptr().cast(), 6) };
        assert_eq!(total_all, 4);
        let found: Vec<&str> = (0..total_all)
            .map(|i| &text[buf[i][0]..buf[i][1]])
            .collect();
        assert_eq!(found, ["one", "two", "three", "four"]);
        assert_eq!(buf[4], [usize::MAX; 2]);
    }

    // Covers every non-ASCII white-space arm and class-2 lookalike lead byte under Miri too.
    #[test]
    fn words_should_classify_non_ascii_white_space_and_lookalike_leads() {
        let spaces = [
            '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2005}', '\u{200A}', '\u{2028}',
            '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
        ];
        for sp in spaces {
            let text = format!("{sp}©a{sp}ᚁb{sp}—c{sp}あd{sp}");
            assert_eq!(words(&text), ["©a", "ᚁb", "—c", "あd"], "{sp:?}");
        }
        // Class-2 non-space characters at both leading and interior positions must not split.
        assert_eq!(words("©\u{1681}—あ"), ["©\u{1681}—あ"]);
    }

    fn compare(a: &[u8], b: &[u8]) -> i64 {
        // SAFETY: both slices are readable for their lengths.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        unsafe {
            sisu_str_compare(a.as_ptr(), a.len(), b.as_ptr(), b.len())
        }
    }

    /// The result is -1, 0 or 1, by the bytes, zero bytes included, a prefix sorting first.
    #[test]
    fn str_compare_orders_bytes() {
        let rows: [(&[u8], &[u8], i64); 6] = [
            (b"a", b"b", -1),
            (b"b", b"a", 1),
            (b"abc", b"abc", 0),
            (b"", b"a", -1),
            (b"a\0b", b"a\0c", -1),
            (b"a\0b", b"a", 1),
        ];
        for (a, b, want) in rows {
            assert_eq!(compare(a, b), want, "{a:?} against {b:?}");
        }
    }

    fn lines(text: &str) -> Vec<&str> {
        let (bytes, len) = (text.as_ptr(), text.len());
        // SAFETY: `text` is valid UTF-8 and readable for its length.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let count = unsafe { sisu_lines_count(bytes, len) };
        let (mut found, mut at) = (Vec::new(), 0);
        for _ in 0..count {
            let mut line_len = 0;
            // SAFETY: `text` is valid UTF-8, `at` starts at 0 and advances by `sisu_line_next`,
            // and both out pointers are writable.
            #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
            let ptr = unsafe { sisu_line_next(bytes, len, &raw mut at, &raw mut line_len) };
            assert!(!ptr.is_null(), "expected a line for {text:?}");
            // SAFETY: `ptr` points into `text` for `line_len` bytes.
            #[expect(unsafe_code, reason = "reads the line slice returned by the C ABI")]
            let slice = unsafe { std::slice::from_raw_parts(ptr, line_len) };
            found.push(std::str::from_utf8(slice).expect("a line should be valid UTF-8"));
        }
        let mut extra_len = usize::MAX;
        let saved_at = at;
        // SAFETY: `text` is valid UTF-8, `at` is at the end, and both out pointers are writable.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let end_ptr = unsafe { sisu_line_next(bytes, len, &raw mut at, &raw mut extra_len) };
        assert!(end_ptr.is_null(), "expected null past end for {text:?}");
        assert_eq!((extra_len, at), (0, saved_at), "{text:?}");
        found
    }

    fn parse_i64_value(text: &str) -> Option<i64> {
        let mut out = -123_i64;
        // SAFETY: `text` is non-null and readable for its length, and `out` is writable.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let ok = unsafe { sisu_parse_i64(text.as_ptr(), text.len(), &raw mut out) };
        if ok {
            Some(out)
        } else {
            assert_eq!(out, -123, "failed parse must leave out unchanged");
            None
        }
    }

    fn parse_u64_value(text: &str) -> Option<u64> {
        let mut out = 456_u64;
        // SAFETY: `text` is non-null and readable for its length, and `out` is writable.
        #[expect(unsafe_code, reason = "calls the runtime's C ABI function")]
        let ok = unsafe { sisu_parse_u64(text.as_ptr(), text.len(), &raw mut out) };
        if ok {
            Some(out)
        } else {
            assert_eq!(out, 456, "failed parse must leave out unchanged");
            None
        }
    }

    /// GIVEN strings with LF, CRLF, empty lines, trailing breaks, and lone CR characters
    /// WHEN `sisu_lines_count` and `sisu_line_next` scan each string
    /// THEN they split on `\n` and `\r\n`, drop a trailing line break, and keep a lone `\r`
    #[test]
    fn lines_should_match_str_lines_but_keep_a_lone_cr() {
        let rows: [(&str, &[&str]); 12] = [
            ("", &[]),
            ("\n", &[""]),
            ("\r\n", &[""]),
            ("a\n", &["a"]),
            ("a\r", &["a\r"]),
            ("a\rb", &["a\rb"]),
            ("a\r\nb", &["a", "b"]),
            ("a\n\nb", &["a", "", "b"]),
            ("a\r\n\r\n", &["a", ""]),
            ("a\r\r\n", &["a\r"]),
            ("a", &["a"]),
            ("a\nb", &["a", "b"]),
        ];
        for (text, want) in rows {
            assert_eq!(lines(text), want, "{text:?}");
        }
    }

    /// GIVEN valid and invalid signed integer strings
    /// WHEN `sisu_parse_i64` parses each string
    /// THEN only an optional `-` plus ASCII digits within `[i64::MIN, i64::MAX]` succeeds
    #[test]
    fn parse_i64_should_accept_only_ascii_digits() {
        let rows: [(&str, Option<i64>); 18] = [
            ("42", Some(42)),
            ("-7", Some(-7)),
            ("-0", Some(0)),
            ("007", Some(7)),
            ("9223372036854775807", Some(i64::MAX)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775808", None),
            ("-9223372036854775809", None),
            ("18446744073709551620", None),
            ("99999999999999999999", None),
            ("", None),
            ("-", None),
            ("+1", None),
            (" 1", None),
            ("1 ", None),
            ("1_0", None),
            ("0x1", None),
            ("١٢", None),
        ];
        for (text, want) in rows {
            assert_eq!(parse_i64_value(text), want, "{text:?}");
        }
    }

    /// GIVEN valid and invalid unsigned integer strings
    /// WHEN `sisu_parse_u64` parses each string
    /// THEN only ASCII digits within `[0, u64::MAX]` succeed and signs are rejected
    #[test]
    fn parse_u64_should_accept_only_ascii_digits() {
        let rows: [(&str, Option<u64>); 16] = [
            ("0", Some(0)),
            ("007", Some(7)),
            ("42", Some(42)),
            ("18446744073709551615", Some(u64::MAX)),
            ("18446744073709551616", None),
            ("18446744073709551620", None),
            ("99999999999999999999", None),
            ("-0", None),
            ("-1", None),
            ("", None),
            ("+1", None),
            (" 1", None),
            ("1 ", None),
            ("1_0", None),
            ("0x1", None),
            ("١٢", None),
        ];
        for (text, want) in rows {
            assert_eq!(parse_u64_value(text), want, "{text:?}");
        }
    }
}
