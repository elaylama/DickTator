//! Use the same clock when reviewing an import as when transcribing it.
//! A container's seek result can land a whole cluster late. A decoder's
//! first output can also be shorter after a seek, e.g. Vorbis overlap.
//! Remember one packet per second and its exact end in decoded frames.
use super::{AudioFile, FORMAT, Result, SeekMode, SeekTo};
use std::{
    fs,
    hash::{DefaultHasher, Hasher},
    path::Path,
    time::SystemTime,
};
use symphonia::core::{packet::Packet, units::Timestamp};

const CHANGED: &str = "Аудиофайл изменился. Открой его заново.";
const MAX_POINTS: usize = 86_400;

#[derive(PartialEq)]
struct Stamp(u64, Option<SystemTime>);

fn stamp(path: &Path) -> Result<Stamp> {
    let info = fs::metadata(path).map_err(|_| "Не удалось открыть файл")?;
    Ok(Stamp(info.len(), info.modified().ok()))
}

// Only for finding a packet again in this process. No media or fingerprints
// are stored on disk or in exported projects.
fn fingerprint(packet: &Packet) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(&packet.data);
    h.finish()
}

struct Point {
    pts: Timestamp,
    ordinal: u64,
    signature: u64,
    end: u64,
}

pub(in crate::studio) struct SeekIndex {
    stamp: Stamp,
    id: u32,
    packets: u64,
    rate: u32,
    stride: u64,
    points: Vec<Point>,
}

impl SeekIndex {
    pub(super) fn new(path: &Path, id: u32) -> Result<Self> {
        Ok(Self {
            stamp: stamp(path)?,
            id,
            packets: 0,
            rate: 0,
            stride: 1,
            points: Vec::new(),
        })
    }

    pub(super) fn note(&mut self, packet: &Packet, end: u64, rate: u32) {
        self.packets += 1;
        self.rate = rate;
        if end == 0
            || self
                .points
                .last()
                .is_some_and(|p| end - p.end < self.stride * u64::from(rate))
        {
            return;
        }
        if self.points.len() == MAX_POINTS {
            self.stride *= 2;
            let mut keep = false;
            self.points.retain(|_| {
                keep = !keep;
                keep
            });
        }
        self.points.push(Point {
            pts: packet.pts,
            ordinal: self.packets,
            signature: fingerprint(packet),
            end,
        });
    }

    // Read selected packets only. Seeking is a shortcut, never the source
    // of truth. On a bad cue table we can still find the original packet
    // by number, without decoding hours of audio or caching the whole file.
    fn locate(&self, file: &mut AudioFile, hint: Option<&Point>, point: &Point) -> Result<()> {
        if let Some(start) = hint {
            file.media
                .seek(
                    SeekMode::Accurate,
                    SeekTo::Timestamp {
                        ts: start.pts,
                        track_id: self.id,
                    },
                )
                .map_err(|_| FORMAT)?;
        }
        let mut n = 0;
        while let Some(packet) = file.media.next_packet().map_err(|_| FORMAT)? {
            if packet.track_id != self.id {
                continue;
            }
            n += 1;
            if hint.is_some() {
                if packet.pts > point.pts || n > point.ordinal {
                    break;
                }
                if packet.pts != point.pts {
                    continue;
                }
            } else if n != point.ordinal {
                continue;
            }
            if packet.pts != point.pts || fingerprint(&packet) != point.signature {
                break;
            }
            // Prime the decoder and discard this packet. Its *end* is known
            // even when a cold decoder emits fewer frames than on import.
            file.decoder.decode(&packet).map_err(|_| FORMAT)?;
            return Ok(());
        }
        Err(CHANGED)
    }

    pub(in crate::studio) fn open(&self, path: &Path, start_ms: u64) -> Result<AudioFile> {
        if self.stamp != stamp(path)? {
            return Err(CHANGED);
        }
        let fresh = || AudioFile::open(path, 0, Some(self.id));
        let mut file = fresh()?;
        if start_ms == 0 {
            return Ok(file);
        }
        let rate = u64::from(self.rate);
        let target = (start_ms * rate + 500) / 1000;
        // Leave at least half a second for stateful codecs to warm up.
        let at = self.points.partition_point(|p| p.end + rate / 2 <= target);
        let mut skip = target;
        if at > 1 {
            let point = &self.points[at - 1];
            let mut found = false;
            for offset in [2, 13] {
                let Some(i) = at.checked_sub(offset) else {
                    break;
                };
                if self.locate(&mut file, Some(&self.points[i]), point).is_ok() {
                    found = true;
                    break;
                }
                file = fresh()?;
            }
            if !found {
                self.locate(&mut file, None, point)?;
            }
            skip -= point.end;
        }
        file.skip = Some(skip as f64 / rate as f64);
        Ok(file)
    }
}
