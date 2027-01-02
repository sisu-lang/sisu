//! Reading standard input a line at a time, for Sisu's `read_line`.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::os::{self, OsError};
use crate::repair::repair;
use crate::sync::SpinLock;

/// Buffered byte reader interface used by [`Lines`].
pub(crate) trait BufReadBytes {
    /// Reads bytes into `out` until `delim` is found or end of input is reached, returning the
    /// number of bytes appended (0 at end of input).
    fn read_until(&mut self, delim: u8, out: &mut Vec<u8>) -> Result<usize, OsError>;
}

const STDIN_BUF_CAPACITY: usize = 8192;

/// Buffered reader over a raw POSIX file descriptor, replacing `std::io::BufReader<Stdin>`.
struct FdBufReader {
    fd: i32,
    buf: Vec<u8>,
    pos: usize,
    cap: usize,
}

impl FdBufReader {
    const fn new(fd: i32) -> Self {
        Self {
            fd,
            buf: Vec::new(),
            pos: 0,
            cap: 0,
        }
    }
}

fn find_byte(avail: &[u8], byte: u8) -> Option<usize> {
    // SAFETY: `avail.as_ptr()` is valid for `avail.len()` readable bytes.
    #[expect(unsafe_code, reason = "calls libc `memchr` to scan buffered stdin")]
    let hit = unsafe { libc::memchr(avail.as_ptr().cast(), i32::from(byte), avail.len()) };
    if hit.is_null() {
        None
    } else {
        Some(hit.addr() - avail.as_ptr().addr())
    }
}

impl BufReadBytes for FdBufReader {
    fn read_until(&mut self, delim: u8, out: &mut Vec<u8>) -> Result<usize, OsError> {
        if self.buf.is_empty() {
            // Allocate lazily so `STDIN` stays out of `.data` on disk and programs that never
            // read standard input do not reserve the buffer.
            self.buf.resize(STDIN_BUF_CAPACITY, 0);
        }
        let mut total = 0;
        loop {
            if self.pos >= self.cap {
                // A closed standard input (`EBADF`) is treated as end of input.
                let n = match os::read_fd(self.fd, &mut self.buf) {
                    Ok(n) => n,
                    Err(OsError(libc::EBADF)) => 0,
                    Err(err) => return Err(err),
                };
                self.pos = 0;
                self.cap = n;
                if n == 0 {
                    return Ok(total);
                }
            }
            let avail = &self.buf[self.pos..self.cap];
            if let Some(found) = find_byte(avail, delim) {
                let take = found + 1;
                out.extend_from_slice(&avail[..take]);
                self.pos += take;
                return Ok(total + take);
            }
            out.extend_from_slice(avail);
            total += avail.len();
            self.pos = self.cap;
        }
    }
}

/// The lines of an input, read one at a time into one reused buffer. It holds no reader, so it
/// can live in a `static`; each call passes the reader in.
#[derive(Debug, Default)]
pub struct Lines {
    /// The last line read, without its line ending and repaired to valid UTF-8.
    line: Vec<u8>,
    /// Whether the input has ended: end of input is sticky, so no later call reads again. A
    /// last line without `\n` ends it too.
    ended: bool,
}

impl Lines {
    pub const fn new() -> Lines {
        Lines {
            line: Vec::new(),
            ended: false,
        }
    }

    /// The next line of `reader`, or `None` at the end of input and at every call after it. A
    /// line cut short by the end of input is the last line, even if the reader could give more.
    /// A final `\n` is removed, and a `\r` before it; a lone `\r` stays. Invalid UTF-8 is
    /// repaired over the whole line, so a character split across two reads stays whole.
    ///
    /// # Errors
    ///
    /// A failed read of `reader`, other than `Interrupted`, which `read_until` retries.
    pub(crate) fn next<R: BufReadBytes>(
        &mut self,
        reader: &mut R,
    ) -> Result<Option<&[u8]>, OsError> {
        if self.ended {
            return Ok(None);
        }
        self.line.clear();
        if reader.read_until(b'\n', &mut self.line)? == 0 {
            self.ended = true;
            return Ok(None);
        }
        if self.line.last() == Some(&b'\n') {
            self.line.pop();
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
        } else {
            // `read_until` stops short of `\n` only at end of input.
            self.ended = true;
        }
        if let Cow::Owned(repaired) = repair(&self.line) {
            self.line = repaired;
        }
        Ok(Some(&self.line))
    }
}

struct StdinState {
    lines: Lines,
    reader: FdBufReader,
}

/// The lines and buffer of standard input.
static STDIN: SpinLock<StdinState> = SpinLock::new(StdinState {
    lines: Lines::new(),
    reader: FdBufReader::new(0),
});

/// Reads the next line of standard input. Sisu's `read_line` calls this. Writes the line's
/// length to `len` and returns a pointer to its bytes, valid UTF-8 without the line ending; or
/// returns null, and writes nothing, at the end of input. A closed standard input is the end of
/// input. Any other failed read is a Sisu panic with no location.
///
/// # Safety
///
/// - `len` is non-null and writable for one `usize`.
/// - The returned bytes are read before the next call, which overwrites them.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_read_line(len: *mut usize) -> *const u8 {
    let mut state = STDIN.lock();
    let StdinState { lines, reader } = &mut *state;
    match lines.next(reader) {
        Ok(Some(line)) => {
            // SAFETY: the caller promises that `len` is writable.
            unsafe { len.write(line.len()) };
            // SAFETY of the caller's later read: the bytes live in `STDIN`, a `static`, after
            // the guard is dropped. A Sisu program runs on one thread, so nothing changes
            // them until the next call, before which the caller has copied them.
            line.as_ptr()
        }
        Ok(None) => core::ptr::null(),
        Err(error) => crate::exit_with_panic(
            format_args!("sisu: panic: "),
            format_args!("standard input could not be read: {error}"),
        ),
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::io::{BufRead, BufReader, Read};
    use std::rc::Rc;

    use super::{BufReadBytes, Lines};
    use crate::os::OsError;

    impl<R: Read> BufReadBytes for BufReader<R> {
        fn read_until(&mut self, delim: u8, out: &mut Vec<u8>) -> Result<usize, OsError> {
            BufRead::read_until(self, delim, out)
                .map_err(|err| OsError(err.raw_os_error().unwrap_or(libc::EIO)))
        }
    }

    /// A reader that gives its chunks in order: each `read` copies what fits from the current
    /// chunk and keeps the rest, and moves on only when it is used up. An empty chunk is one
    /// end-of-input result. It counts its `read` calls.
    struct Script {
        chunks: VecDeque<Vec<u8>>,
        reads: Rc<Cell<usize>>,
    }

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reads.set(self.reads.get() + 1);
            let Some(chunk) = self.chunks.front_mut() else {
                return Ok(0);
            };
            let n = chunk.len().min(buf.len());
            buf[..n].copy_from_slice(&chunk[..n]);
            chunk.drain(..n);
            if chunk.is_empty() {
                self.chunks.pop_front();
            }
            Ok(n)
        }
    }

    /// A 4-byte `BufReader` over `chunks`, and its `read` call count.
    fn script(chunks: &[&[u8]]) -> (BufReader<Script>, Rc<Cell<usize>>) {
        let reads = Rc::default();
        let script = Script {
            chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
            reads: Rc::clone(&reads),
        };
        (BufReader::with_capacity(4, script), reads)
    }

    /// The lines `next` gives over `chunks` before its first `None`, which must come within
    /// 100 calls.
    fn lines(chunks: &[&[u8]]) -> Vec<String> {
        let (mut reader, _) = script(chunks);
        let mut lines = Lines::new();
        let mut results = Vec::new();
        for _ in 0..100 {
            let Some(line) = lines
                .next(&mut reader)
                .expect("a script read should not fail")
            else {
                return results;
            };
            results.push(String::from_utf8(line.to_vec()).expect("a line should be valid UTF-8"));
        }
        panic!("`next` should reach the end of input within 100 calls")
    }

    #[test]
    fn lines_strip_endings() {
        assert_eq!(lines(&[b"a\nb\r\nc\rd\n\ne"]), ["a", "b", "c\rd", "", "e"]);
    }

    #[test]
    fn lines_keep_a_final_lone_cr() {
        assert_eq!(lines(&[b"tail\r"]), ["tail\r"]);
    }

    /// A `\r\n` and a `€` each split across two reads.
    #[test]
    fn lines_join_split_reads() {
        assert_eq!(
            lines(&[b"x\r", b"\ny\xE2", b"\x82\xAC", b"\n"]),
            ["x", "y€"]
        );
    }

    /// The repair runs over the whole line, so a character split across reads is not replaced.
    #[test]
    fn lines_repair_whole_line() {
        assert_eq!(lines(&[b"a", b"\xE2\x82", b"\xACb\n"]), ["a€b"]);
    }

    /// After the first `None`, `next` gives `None` again without reading, even though the
    /// reader has more.
    #[test]
    fn lines_end_is_sticky() {
        let (mut reader, reads) = script(&[b"a\n", b"", b"b\n"]);
        let mut lines = Lines::new();
        assert_eq!(
            lines.next(&mut reader).expect("reads"),
            Some(b"a".as_slice())
        );
        assert_eq!(lines.next(&mut reader).expect("reads"), None);
        let after_end = reads.get();
        assert_eq!(lines.next(&mut reader).expect("reads"), None);
        assert_eq!(reads.get(), after_end);
    }

    /// A read that stops short of `\n` is the end of input, so the partial line is the last
    /// one, as when Ctrl-D is pressed twice in a terminal.
    #[test]
    fn lines_end_after_a_partial_line_is_sticky() {
        let (mut reader, reads) = script(&[b"abc", b"", b"b\n"]);
        let mut lines = Lines::new();
        assert_eq!(
            lines.next(&mut reader).expect("reads"),
            Some(b"abc".as_slice())
        );
        assert_eq!(lines.next(&mut reader).expect("reads"), None);
        let after_end = reads.get();
        assert_eq!(lines.next(&mut reader).expect("reads"), None);
        assert_eq!(reads.get(), after_end);
    }

    #[test]
    fn lines_keep_zero_bytes() {
        assert_eq!(lines(&[b"a\0b\n"]), ["a\0b"]);
    }

    #[test]
    fn lines_repair_an_invalid_byte() {
        assert_eq!(lines(&[b"a\xFFb\n", b"c\n"]), ["a\u{FFFD}b", "c"]);
    }

    /// A reader whose every read fails.
    struct Failing;

    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from_raw_os_error(libc::EISDIR))
        }
    }

    #[test]
    fn lines_should_pass_on_a_failed_read() {
        let error = Lines::new()
            .next(&mut BufReader::new(Failing))
            .expect_err("a failed read should be an error");
        assert_eq!(error, OsError(libc::EISDIR));
    }

    #[cfg(not(miri))]
    #[test]
    fn fd_buf_reader_should_read_lines_longer_than_buffer() {
        use std::io::Write as _;
        use std::os::fd::AsRawFd as _;

        let (reader, mut writer) = std::io::pipe().expect("a pipe should open");
        let long = vec![b'a'; super::STDIN_BUF_CAPACITY + 250];
        let mut input = Vec::with_capacity(long.len() + 16);
        input.extend_from_slice(&long);
        input.extend_from_slice(b"\r\nshort\ntail");
        let handle = std::thread::spawn(move || {
            writer
                .write_all(&input)
                .expect("pipe write should deliver all bytes");
        });

        let mut fd_reader = super::FdBufReader::new(reader.as_raw_fd());
        let mut lines = Lines::new();
        assert_eq!(
            lines.next(&mut fd_reader).expect("long line should read"),
            Some(long.as_slice())
        );
        assert_eq!(
            lines.next(&mut fd_reader).expect("short line should read"),
            Some(b"short".as_slice())
        );
        assert_eq!(
            lines.next(&mut fd_reader).expect("tail line should read"),
            Some(b"tail".as_slice())
        );
        assert_eq!(lines.next(&mut fd_reader).expect("EOF should read"), None);
        handle.join().expect("writer thread should finish");
    }

    #[cfg(not(miri))]
    #[test]
    fn fd_buf_reader_should_treat_ebadf_as_end_of_input() {
        let mut fd_reader = super::FdBufReader::new(-1);
        let mut out = Vec::new();
        assert_eq!(fd_reader.read_until(b'\n', &mut out), Ok(0));
        assert_eq!(out, []);
    }

    #[test]
    fn find_byte_should_find_first_match_or_return_none() {
        assert_eq!(super::find_byte(b"", b'\n'), None);
        assert_eq!(super::find_byte(b"\nabc", b'\n'), Some(0));
        assert_eq!(super::find_byte(b"a\nb\nc", b'\n'), Some(1));
        assert_eq!(super::find_byte(b"abc\n", b'\n'), Some(3));
        assert_eq!(super::find_byte(b"abc", b'\n'), None);
        assert_eq!(super::find_byte(b"a\xFFb", 0xFF), Some(1));
    }
}
