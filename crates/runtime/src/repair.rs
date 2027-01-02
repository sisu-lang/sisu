//! Lossy UTF-8 repair for runtime inputs (`args` and `stdin`).

use alloc::borrow::Cow;
use alloc::string::String;

/// `bytes` as valid UTF-8: borrowed when it is already, else with each maximal subpart of an
/// ill-formed sequence replaced by one `U+FFFD`, as `String::from_utf8_lossy` does.
pub(crate) fn repair(bytes: &[u8]) -> Cow<'_, [u8]> {
    match String::from_utf8_lossy(bytes) {
        Cow::Borrowed(_) => Cow::Borrowed(bytes),
        Cow::Owned(text) => Cow::Owned(text.into_bytes()),
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use alloc::borrow::Cow;

    use super::repair;

    /// Each maximal subpart of an ill-formed sequence becomes one `U+FFFD`, and valid UTF-8 is
    /// borrowed as it is.
    #[test]
    fn repair_should_replace_maximal_subparts() {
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
}
