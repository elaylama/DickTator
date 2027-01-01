//! Symphonia 0.6 reads the ISO media header but does not expose its
//! language on MP4 tracks. Read just tkhd.track_ID and mdhd.language.
//! Bound every field to its box and keep audio decoding independent of
//! metadata errors. No free-form strings from the file are displayed.
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
};

type Languages = BTreeMap<u32, &'static str>;

pub(super) fn languages(path: &Path) -> Option<Languages> {
    let file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    Boxes {
        file: BufReader::new(file),
        budget: 4096,
    }
    .tags(size)
}

struct Boxes<R> {
    file: R,
    budget: usize,
}

impl<R: Read + Seek> Boxes<R> {
    fn read<const N: usize>(&mut self, area: &Range<u64>, offset: u64) -> Option<[u8; N]> {
        let start = area.start.checked_add(offset)?;
        if start.checked_add(N as u64)? > area.end {
            return None;
        }
        self.file.seek(SeekFrom::Start(start)).ok()?;
        let mut bytes = [0; N];
        self.file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }

    fn children(&mut self, mut area: Range<u64>, kind: &[u8; 4]) -> Option<Vec<Range<u64>>> {
        let mut matches = Vec::new();
        while area.start < area.end {
            self.budget = self.budget.checked_sub(1)?;
            let header = self.read::<8>(&area, 0)?;
            let (size, width) = match u32::from_be_bytes(header[..4].try_into().ok()?) {
                0 => (area.end - area.start, 8),
                1 => (u64::from_be_bytes(self.read(&area, 8)?), 16),
                n => (u64::from(n), 8),
            };
            let end = area.start.checked_add(size)?;
            if size < width || end > area.end {
                return None;
            }
            if &header[4..] == kind {
                matches.push(area.start + width..end);
            }
            area.start = end;
        }
        Some(matches)
    }

    fn single(&mut self, area: Range<u64>, kind: &[u8; 4]) -> Option<Range<u64>> {
        let boxes = self.children(area, kind)?;
        let [payload] = boxes.as_slice() else {
            return None;
        };
        Some(payload.clone())
    }

    fn tags(&mut self, size: u64) -> Option<Languages> {
        let movie = self.single(0..size, b"moov")?;
        let mut result = Languages::new();
        for track in self.children(movie, b"trak")? {
            let tkhd = self.single(track.clone(), b"tkhd")?;
            let offset = match self.read(&tkhd, 0)? {
                [0] => 12,
                [1] => 20,
                _ => continue,
            };
            let id = u32::from_be_bytes(self.read(&tkhd, offset)?);
            let media = self.single(track, b"mdia")?;
            let mdhd = self.single(media, b"mdhd")?;
            let offset = match self.read(&mdhd, 0)? {
                [0] => 20,
                [1] => 32,
                _ => continue,
            };
            let tag = u16::from_be_bytes(self.read(&mdhd, offset)?);
            // Three five-bit letters with an ASCII offset of 0x60.
            let language = match tag {
                0x4ab3 => "ru", // rus
                0x15c7 => "en", // eng
                _ => continue,
            };
            if result.insert(id, language).is_some() {
                return None;
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn atom(tag: &[u8; 4], data: Vec<u8>) -> Vec<u8> {
        let size = ((data.len() + 8) as u32).to_be_bytes();
        [size.as_slice(), tag, &data].concat()
    }

    fn track(id: u32, version: u8, lang: u16) -> Vec<u8> {
        let mut info = vec![0; if version == 0 { 12 } else { 20 }];
        info[0] = version;
        info.extend(id.to_be_bytes());
        let mut media = vec![0; if version == 0 { 20 } else { 32 }];
        media[0] = version;
        media.extend(lang.to_be_bytes());
        atom(
            b"trak",
            [atom(b"mdia", atom(b"mdhd", media)), atom(b"tkhd", info)].concat(),
        )
    }

    fn parse(bytes: &[u8]) -> Option<Languages> {
        Boxes {
            file: Cursor::new(bytes),
            budget: 4096,
        }
        .tags(bytes.len() as u64)
    }

    #[test]
    fn tags_use_track_ids_and_both_header_versions() {
        let data = atom(
            b"moov",
            [
                track(81, 1, 0x4ab3),
                track(6, 0, 0x55c4),
                track(2, 0, 0x15c7),
            ]
            .concat(),
        );
        assert_eq!(
            parse(&data).unwrap(),
            BTreeMap::from([(2, "en"), (81, "ru")])
        );
        assert!(parse(&data[..data.len() - 1]).is_none());
        assert!(
            parse(&atom(
                b"moov",
                [track(5, 0, 0x4ab3), track(5, 1, 0x15c7)].concat()
            ))
            .is_none()
        );
        assert!(parse(b"\0\0\0\x01moov\xff\xff\xff\xff\xff\xff\xff\xff").is_none());
    }
}
