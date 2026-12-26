//! Equality check for the prepared image already on disk.

use std::io::{self, Read};
use std::path::Path;

pub(crate) fn matches_file(path: &Path, bytes: &[u8]) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|info| info.len() == bytes.len() as u64)
    {
        return false;
    }
    matches_reader(&mut file, bytes).unwrap_or(false)
}

fn matches_reader(reader: &mut impl Read, bytes: &[u8]) -> io::Result<bool> {
    // The original and patched images are still live here; do not allocate a third image.
    let mut scratch = [0u8; 64 << 10];
    for chunk in bytes.chunks(scratch.len()) {
        let into = &mut scratch[..chunk.len()];
        reader.read_exact(into)?;
        if into != chunk {
            return Ok(false);
        }
    }
    // Detect growth after the length check as well as an equal prefix.
    loop {
        match reader.read(&mut scratch[..1]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result.map(|read| read == 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ShortReads<'a> {
        rest: &'a [u8],
        interrupt: bool,
        fail_at_eof: bool,
    }

    impl Read for ShortReads<'_> {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            if self.interrupt {
                self.interrupt = false;
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.rest.is_empty() && self.fail_at_eof {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let count = into.len().min(self.rest.len()).min(7);
            into[..count].copy_from_slice(&self.rest[..count]);
            self.rest = &self.rest[count..];
            self.interrupt = true;
            Ok(count)
        }
    }

    #[test]
    fn short_and_interrupted_reads_compare_all_bytes() {
        let bytes = vec![0xa7; 65_537];
        let mut reader = ShortReads {
            rest: &bytes,
            interrupt: true,
            fail_at_eof: false,
        };
        assert!(matches_reader(&mut reader, &bytes).unwrap());
    }

    #[test]
    fn truncation_extension_and_read_errors_never_match() {
        assert!(matches_reader(&mut &b"abc"[..], b"abcd").is_err());
        assert!(!matches_reader(&mut &b"abcde"[..], b"abcd").unwrap());
        assert!(!matches_reader(&mut &b"abc"[..], b"").unwrap());
        let mut failed = ShortReads {
            rest: b"abcd",
            interrupt: false,
            fail_at_eof: true,
        };
        assert_eq!(
            matches_reader(&mut failed, b"abcd").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut failed = ShortReads {
            rest: b"ab",
            interrupt: false,
            fail_at_eof: true,
        };
        assert!(matches_reader(&mut failed, b"abcd").is_err());
    }
}
