//! A saved live Matroska/WebM stream may have an unknown-sized Segment.
//! Symphonia 0.6 then reports UnexpectedEof after the last packet. Only
//! accept that error at a complete element boundary (RFC 8794 §6.2).
use std::{
    fs::File,
    io::{BufReader, Read, Seek},
    path::Path,
};

const EBML: u64 = 0x1a45dfa3;
const SEGMENT: u64 = 0x18538067;
const CLUSTER: u64 = 0x1f43b675;

struct Reader<R> {
    input: R,
    left: u64,
}
impl<R: Read + Seek> Reader<R> {
    fn integer(&mut self, id: bool) -> Option<u64> {
        let mut bytes = [0u8; 8];
        self.input.read_exact(&mut bytes[..1]).ok()?;
        let width = bytes[0].leading_zeros() as usize + 1;
        if width > if id { 4 } else { 8 } {
            return None;
        }
        self.left = self.left.checked_sub(width as u64)?;
        self.input.read_exact(&mut bytes[1..width]).ok()?;
        let value = u64::from_be_bytes(bytes) >> (8 * (8 - width));
        if id {
            return Some(value);
        }
        let mask = (1 << (7 * width)) - 1;
        Some(if value & mask == mask {
            u64::MAX
        } else {
            value & mask
        })
    }

    fn skip(&mut self, bytes: u64) -> Option<()> {
        self.left = self.left.checked_sub(bytes)?;
        self.input.seek_relative(i64::try_from(bytes).ok()?).ok()
    }

    fn complete(mut self) -> Option<()> {
        if self.integer(true)? != EBML {
            return None;
        }
        let header = self.integer(false)?;
        self.skip(header)?;
        if self.integer(true)? != SEGMENT || self.integer(false)? != u64::MAX {
            return None;
        }
        let mut cluster = false;
        // Skip sized clusters in one step. For unbounded clusters walk their
        // children so a partial final SimpleBlock is still rejected.
        for _ in 0..1_048_576 {
            if self.left == 0 {
                return cluster.then_some(());
            }
            let id = self.integer(true)?;
            let size = self.integer(false)?;
            if id == CLUSTER {
                cluster = true;
                if size == u64::MAX {
                    continue;
                }
            }
            self.skip(size)?;
        }
        None
    }
}

pub(super) fn complete(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(info) = file.metadata() else {
        return false;
    };
    Reader {
        input: BufReader::new(file),
        left: info.len(),
    }
    .complete()
    .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn only_an_open_segment_at_a_whole_cluster_or_block_boundary_is_complete() {
        let mut data =
            *b"\x1a\x45\xdf\xa3\x80\x18\x53\x80\x67\xff\x1f\x43\xb6\x75\x84\xa3\x82\x12\x34";
        let complete = |bytes: &[u8]| {
            Reader {
                input: Cursor::new(bytes),
                left: bytes.len() as u64,
            }
            .complete()
            .is_some()
        };
        for size in [0x84, 0xff] {
            data[14] = size;
            assert!(complete(&data));
            for n in [0, 3, 5, 9, 10, 13, 16, 17, 18] {
                assert!(!complete(&data[..n]));
            }
        }
        data[9] = 0x89;
        assert!(!complete(&data));
        data[9] = 0;
        assert!(!complete(&data));
    }
}
