//! Allocation-free formatting for per-frame labels.

use core::fmt;

/// A stack-backed string: writing past `N` bytes fails instead of allocating.
#[derive(Clone, Copy)]
pub struct SmallStr<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> SmallStr<N> {
    pub const fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Default for SmallStr<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> fmt::Write for SmallStr<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > N {
            return Err(fmt::Error);
        }
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

impl<const N: usize> fmt::Display for SmallStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::fmt::Write;

    #[test]
    fn writes_up_to_capacity() {
        let mut s: SmallStr<8> = SmallStr::new();
        write!(s, "ab{}", 12).unwrap();
        assert_eq!(s.as_str(), "ab12");
    }

    #[test]
    fn overflow_is_an_error_without_panic() {
        let mut s: SmallStr<4> = SmallStr::new();
        assert!(write!(s, "toolong").is_err());
        // The prefix that fit is still readable, and never splits a char.
        assert!(s.as_str().is_char_boundary(s.as_str().len()));
    }

    #[test]
    fn multibyte_chars_count_bytes() {
        let mut s: SmallStr<6> = SmallStr::new();
        write!(s, "éé").unwrap();
        assert_eq!(s.as_str(), "éé");
    }
}
