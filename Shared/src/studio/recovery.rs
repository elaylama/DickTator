//! A rolling, ready-to-open project for interrupted recordings. A dedicated
//! writer is fed the common flushed WAV position, never audio or live drafts.
//! A failed update leaves the last complete checkpoint in place.
use super::{Control, Cue, Mode, Playback, Result, Track, archive, export};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

const HOUR: u64 = 3_600_000;
const RATE: u64 = Playback::RATE as u64;
const PART: u64 = RATE * 3600;
const FAILED: &str = "Не удалось сохранить промежуточный проект.";

#[derive(Default)]
pub(super) struct Recovery {
    last: Option<PathBuf>,
}

impl Recovery {
    pub fn listen(&mut self, dir: &Path, control: &Control, tracks: &[Track], rx: Receiver<u64>) {
        for through in rx {
            let cues = control
                .lock()
                .cues
                .iter()
                .filter(|c| c.end <= through)
                .cloned()
                .collect::<Vec<_>>();
            // Checkpoints are optional. Normal recording, the WAV headers
            // and the final export do not depend on this file.
            let _ = self.save(dir, through, tracks, &cues);
        }
    }

    fn save(&mut self, dir: &Path, through: u64, tracks: &[Track], cues: &[Cue]) -> Result<()> {
        let data = archive::encode(Mode::Record, through, tracks, cues, true)?;
        let name = format!("recovery-{through:012}.dicktator");
        let path = dir.join(&name);
        if path.try_exists().map_err(|_| FAILED)? {
            return Err(FAILED);
        }
        let partial = format!("{name}.part");
        export::write_file(dir, &partial, &data)?;
        let tmp = dir.join(partial);
        if fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(tmp);
            return Err(FAILED);
        }
        self.clear();
        self.last = Some(path);
        Ok(())
    }

    pub fn clear(&mut self) {
        if let Some(path) = self.last.take() {
            let _ = fs::remove_file(path);
        }
    }
}

// Number of stereo playback frames actually backed by this part, not just
// by a time in the manifest. A write may have stopped between two tracks.
fn flushed(path: &Path) -> Option<u64> {
    let (spec, data) = open_part(path)?;
    let frames = data.limit() / (u64::from(spec.channels) * 2);
    Some((frames * RATE).div_ceil(u64::from(spec.sample_rate)))
}

/// Bounded PCM16 data only, shared with the overview reader. An interrupted
/// writer can leave a tail beyond the last flushed header.
pub(super) fn open_part(path: &Path) -> Option<(hound::WavSpec, std::io::Take<File>)> {
    if !archive::regular_file(path) {
        return None;
    }
    // The app's PCM16 files have a short header. Never scan a whole user
    // supplied file to find a data chunk while opening a project.
    let file = File::open(path).ok()?;
    let bytes = file.metadata().ok()?.len();
    let reader = hound::WavReader::new(file.take(128)).ok()?;
    let spec = reader.spec();
    if !(8_000..=192_000).contains(&spec.sample_rate)
        || !(1..=2).contains(&spec.channels)
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return None;
    }
    let frames = u64::from(reader.duration());
    let input = reader.into_inner();
    let header = 128 - input.limit();
    let length = frames * u64::from(spec.channels) * 2;
    if header + length > bytes {
        return None;
    }
    let converted = (frames * RATE).div_ceil(u64::from(spec.sample_rate));
    (converted <= PART).then(|| (spec, input.into_inner().take(length)))
}

/// End positions in playback frames. Inspect only the last checkpoint's
/// part and its neighbours, including a split in the middle of a write.
pub(super) fn ends(dir: &Path, tracks: usize, saved: u64) -> Option<Vec<u64>> {
    let first = saved.saturating_sub(1) / HOUR;
    (0..tracks)
        .map(|track| {
            let read = |part: u64| flushed(&dir.join(export::wave_name(track, part as usize + 1)));
            let mut part = first;
            let frames = match read(part) {
                Some(n) => n,
                None if part > 0 => {
                    part -= 1;
                    read(part)?
                }
                None => return None,
            };
            let mut end = part.checked_mul(PART)?.checked_add(frames)?;
            if frames == PART
                && let Some(next) = read(part + 1)
            {
                end = end.checked_add(next)?;
            }
            Some(end)
        })
        .collect()
}

pub(super) fn duration(dir: &Path, tracks: usize, saved: u64) -> Option<u64> {
    ends(dir, tracks, saved)
        .and_then(|v| v.into_iter().max())
        .map(|n| n / (RATE / 1000))
        .filter(|&ms| ms > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{AudioExport, Correction, Studio, export::Wave};

    #[test]
    fn recovery_spans_an_hour_boundary_when_only_one_track_rolled_over() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let tracks = ["ru", "en"].map(|lang| Track {
            name: lang.into(),
            language: lang.into(),
        });
        // Create a short second part for track 1. Track 2 stopped 100 ms
        // before the split. Extend the two header-only WAVs without having
        // to generate an actual hour of PCM in this unit test.
        let mut tail = Wave::new(&dir, 0, 8000, 1).unwrap();
        tail.write(&[0.25; 800]).unwrap();
        tail.finish().unwrap();
        fs::rename(
            dir.join(export::wave_name(0, 1)),
            dir.join(export::wave_name(0, 2)),
        )
        .unwrap();
        for (i, ms) in [HOUR, HOUR - 100].into_iter().enumerate() {
            Wave::new(&dir, i, 8000, 1).unwrap().finish().unwrap();
            let n = (ms * 16) as u32;
            let mut file = File::options()
                .write(true)
                .open(dir.join(export::wave_name(i, 1)))
                .unwrap();
            assert_eq!(file.metadata().unwrap().len(), 44);
            file.seek(SeekFrom::Start(4)).unwrap();
            file.write_all(&(n + 36).to_le_bytes()).unwrap();
            file.seek(SeekFrom::Start(40)).unwrap();
            file.write_all(&n.to_le_bytes()).unwrap();
            file.set_len(u64::from(n) + 44).unwrap();
        }
        let mut recovery = Recovery::default();
        recovery.save(&dir, HOUR - 2000, &tracks, &[]).unwrap();
        let project = Studio::open_project(recovery.last.as_ref().unwrap()).unwrap();
        assert_eq!(project.snapshot().duration_ms, HOUR + 100);
        for (track, expected) in [(Some(0), 0.25), (Some(1), 0.), (None, 0.125)] {
            for start in [HOUR - 200, HOUR + 20] {
                let mut player = project.playback(start, track).unwrap();
                let mut audio = vec![0.; 32768];
                let frames = player.read(&mut audio).unwrap();
                assert_eq!(frames as u64, (HOUR + 100 - start) * 48);
                assert!((audio[frames * 2 - 800] - expected).abs() < 0.0001);
                assert_eq!(player.read(&mut audio).unwrap(), 0);
            }
        }
        assert!(!dir.join(export::wave_name(1, 2)).exists());

        // Move only the first hour with a later checkpoint. The revised
        // manifest must still find part 1 when part 2 is missing.
        fs::remove_file(dir.join(export::wave_name(0, 2))).unwrap();
        let cue = Cue {
            start: HOUR + 65_000,
            end: HOUR + 66_000,
            original: "Спасибо".into(),
            translated: "Thanks".into(),
            ..Cue::default()
        };
        recovery
            .save(&dir, HOUR + 70_000, &tracks[..1], &[cue])
            .unwrap();
        let restored = Studio::open_project(recovery.last.as_ref().unwrap()).unwrap();
        let edit = Correction {
            index: 0,
            language: None,
            original: "Спасибо!".into(),
            translated: "Thanks!".into(),
        };
        restored.revise(&[edit], None).unwrap();
        let revised =
            Studio::open_project(&dir.join(restored.snapshot().revision.unwrap())).unwrap();
        assert_eq!(revised.cues(), restored.cues());
        assert_eq!(revised.snapshot().duration_ms, HOUR);
        assert!(revised.playback(HOUR - 20, None).is_ok());
        assert!(revised.playback(HOUR, None).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unequal_flushed_tails_keep_the_longest_audio_and_pad_only_the_derived_output() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let mut recovery = Recovery::default();
        let tracks = ["ru", "en"].map(|lang| Track {
            name: lang.into(),
            language: lang.into(),
        });
        let cues = [Cue {
            language: None,
            track: 0,
            start: 20,
            end: 420,
            original: "Привет".into(),
            translated: "Hello".into(),
        }];
        let mut a = Wave::new(&dir, 0, 16000, 1).unwrap();
        a.write(&vec![0.25; 32000]).unwrap();
        a.finish().unwrap();
        let mut b = Wave::new(&dir, 1, 48000, 2).unwrap();
        b.write(&vec![0.5; 96000]).unwrap();
        b.finish().unwrap();
        let originals = [1, 2].map(|i| fs::read(dir.join(format!("track-{i:02}.wav"))).unwrap());
        recovery.save(&dir, 1000, &tracks, &cues).unwrap();
        let session = Studio::open_project(recovery.last.as_ref().unwrap()).unwrap();
        assert_eq!(session.snapshot().duration_ms, 2000);
        for (solo, peak) in [(None, 0.125), (Some(0), 0.25), (Some(1), 0.)] {
            let mut player = session.playback(1500, solo).unwrap();
            let mut buf = [0.; 1024];
            assert_eq!(player.read(&mut buf).unwrap(), 512);
            assert!((buf[400] - peak).abs() < 0.0001);
            let mut n = 512;
            loop {
                let count = player.read(&mut buf).unwrap();
                if count == 0 {
                    break;
                }
                n += count;
            }
            assert_eq!(n, 24000);
        }
        let edit = Correction {
            index: 0,
            language: None,
            original: "Привет!".into(),
            translated: "Hello!".into(),
        };
        session.revise(&[edit], None).unwrap();
        let revised =
            Studio::open_project(&dir.join(session.snapshot().revision.unwrap())).unwrap();
        let copy = AudioExport::default().run(&revised, &dir, Some(1)).unwrap();
        let mut reader = hound::WavReader::open(copy.join("track-02.wav")).unwrap();
        assert_eq!(reader.duration(), 96000);
        assert_eq!(reader.samples::<i16>().next().unwrap().unwrap(), 16384);
        reader.seek(48000).unwrap();
        assert!(reader.samples::<i16>().all(|v| v.unwrap() == 0));
        drop(reader);
        for (i, expected) in originals.iter().enumerate() {
            assert_eq!(
                fs::read(dir.join(export::wave_name(i, 1))).unwrap(),
                *expected
            );
        }
        // A truncated file cannot authorize padding from a manifest alone.
        let path = dir.join(export::wave_name(1, 1));
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(44)
            .unwrap();
        let partial = Studio::open_project(recovery.last.as_ref().unwrap()).unwrap();
        assert_eq!(partial.cues(), cues);
        assert!(!partial.snapshot().restored.unwrap().audio);
        assert!(partial.playback(0, None).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_recording_is_playable_and_failed_checkpoints_keep_the_previous_one() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let mut recovery = Recovery::default();
        let tracks = [Track {
            name: "Player".into(),
            language: "en".into(),
        }];
        let cues = [Cue {
            start: 10,
            end: 800,
            original: "Good morning.".into(),
            translated: "Доброе утро.".into(),
            ..Default::default()
        }];
        let mut wav = Wave::new(&dir, 0, 16000, 1).unwrap();
        wav.write(&vec![0.25; 16_000]).unwrap();
        assert_eq!(wav.flushed_ms(), 1000);
        recovery.save(&dir, 1000, &tracks, &cues).unwrap();
        let first = recovery.last.clone().unwrap();
        wav.write(&vec![0.25; 32_000]).unwrap();
        wav.finish().unwrap();
        let foreign = dir.join("recovery-000000002000.dicktator");
        fs::write(&foreign, "keep").unwrap();
        assert!(recovery.save(&dir, 2000, &tracks, &cues).is_err());
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "keep");

        let session = Studio::open_project(&first).unwrap();
        let status = session.snapshot();
        assert!(status.restored.unwrap().recovery);
        assert_eq!(status.duration_ms, 3000);
        assert_eq!(session.cues(), cues);
        let mut player = session.playback(2500, None).unwrap();
        let mut audio = [0.; 1024];
        assert_eq!(player.read(&mut audio).unwrap(), 512);
        assert!(audio.iter().any(|v| *v > 0.2));
        drop(player);
        recovery.save(&dir, 3000, &tracks, &cues).unwrap();
        assert!(!first.exists());
        let latest = recovery.last.clone().unwrap();
        assert!(latest.is_file());
        archive::save(
            &dir,
            archive::NAME,
            Mode::Record,
            3000,
            &tracks,
            &cues,
            false,
        )
        .unwrap();
        recovery.clear();
        assert!(!latest.exists());
        assert!(foreign.exists());
        assert!(
            !Studio::open_project(&dir.join(archive::NAME))
                .unwrap()
                .snapshot()
                .restored
                .unwrap()
                .recovery
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
