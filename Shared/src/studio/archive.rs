//! Portable result, deliberately separate from application settings. The
//! manifest holds no filesystem paths. Audio always comes from fixed sibling
//! WAV names generated here, never a URI or path embedded in a document.
use super::{Clock, Control, Cue, Mode, Result, Snapshot, State, Studio, Track, export};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool, mpsc},
    time::Duration,
};

pub const NAME: &str = "session.dicktator";
// Only sessions with per-utterance languages need the new schema. An old
// client will refuse these instead of translating the entire track backwards.
fn version(tracks: &[Track]) -> u32 {
    if tracks.iter().any(|t| t.language == super::AUTO) {
        2
    } else {
        1
    }
}
const INVALID: &str = "Не удалось открыть проект. Проверь формат файла DickTator.";
const LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document<T, C> {
    version: u32,
    audio: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    recovery: bool,
    duration_ms: u64,
    tracks: T,
    cues: C,
}

#[derive(Clone, Debug, Serialize)]
pub struct Restored {
    pub audio: bool,
    pub recovery: bool,
    pub tracks: Vec<Track>,
}

pub fn is_project(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("dicktator"))
}

pub(super) fn save(
    folder: &Path,
    name: &str,
    mode: Mode,
    duration_ms: u64,
    tracks: &[Track],
    cues: &[Cue],
    recovery: bool,
) -> Result<()> {
    let json = encode(mode, duration_ms, tracks, cues, recovery)?;
    export::write_file(folder, name, &json)
}

pub(super) fn encode(
    mode: Mode,
    duration_ms: u64,
    tracks: &[Track],
    cues: &[Cue],
    recovery: bool,
) -> Result<String> {
    // A recovered recording may have lost its final WAV part. Keep every
    // cue in both copies. Playback still gets its length from the WAVs.
    // Ordinary recordings use the manifest itself as their playback limit.
    let duration_ms = if recovery || mode != Mode::Record {
        let last = cues.iter().map(|cue| cue.end).max().unwrap_or(0);
        duration_ms.max(last.min(i64::MAX as u64))
    } else {
        duration_ms
    };
    let data = Document {
        version: version(tracks),
        audio: mode == Mode::Record,
        recovery,
        duration_ms,
        tracks,
        cues,
    };
    let json = serde_json::to_string(&data).map_err(|_| "Не удалось сохранить проект.")?;
    if json.len() as u64 > LIMIT {
        return Err("Проект слишком большой. Текст и субтитры сохранены отдельно.");
    }
    Ok(json)
}

fn read(path: &Path) -> Result<Document<Vec<Track>, Vec<Cue>>> {
    let file = File::open(path).map_err(|_| INVALID)?;
    let meta = file.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(INVALID);
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() as u64 > LIMIT {
        return Err(INVALID);
    }
    let mut doc: Document<Vec<Track>, Vec<Cue>> =
        serde_json::from_slice(&data).map_err(|_| INVALID)?;
    if doc.version != version(&doc.tracks) {
        return Err("Версия проекта не поддерживается. Проверь обновления DickTator.");
    }
    if doc.tracks.is_empty()
        || doc.tracks.len() > 4
        || doc
            .tracks
            .iter()
            .any(|t| t.validate().is_err() || t.name.len() > 4096)
        || doc.duration_ms > i64::MAX as u64
        || doc.cues.iter().any(|cue| {
            cue.track >= doc.tracks.len()
                || (doc.tracks[cue.track].language == super::AUTO) != cue.language.is_some()
                || cue.start > cue.end
                || cue.end > doc.duration_ms + 60_000
                || cue.original.contains('\0')
                || cue.translated.contains('\0')
        })
    {
        return Err(INVALID);
    }
    doc.cues.sort_by_key(|cue| (cue.start, cue.track));
    Ok(doc)
}

pub(super) fn regular_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

impl Studio {
    /// Call on the same background queue as start. No models, capture
    /// workers or output devices are initialized just to open a project.
    pub fn open_project(path: &Path) -> Result<Self> {
        if !is_project(path) || !path.is_absolute() {
            return Err(INVALID);
        }
        let folder = path.parent().ok_or(INVALID)?;
        let doc = read(path)?;
        let tracks = doc.tracks;
        let present = doc.audio
            && (0..tracks.len())
                .all(|track| regular_file(&folder.join(export::wave_name(track, 1))));
        let duration = if doc.recovery && present {
            super::recovery::duration(folder, tracks.len(), doc.duration_ms)
        } else {
            Some(doc.duration_ms)
        };
        let audio = present && duration.is_some();
        let mode = if audio { Mode::Record } else { Mode::Live };
        let mut view = Snapshot {
            done: true,
            count: doc.cues.len(),
            has_translation: doc.cues.iter().any(|c| !c.translated.is_empty()),
            duration_ms: duration.unwrap_or(doc.duration_ms),
            recent: doc.cues[doc.cues.len().saturating_sub(12)..].to_vec(),
            folder: Some(folder.to_path_buf()),
            restored: Some(Restored {
                audio,
                recovery: doc.recovery,
                tracks: tracks.clone(),
            }),
            ..Default::default()
        };
        if doc.audio && !audio {
            view.error =
                "Открыт текст. Проверь, что все дорожки WAV целы и лежат рядом с проектом.".into();
        }
        let control = Arc::new(Control {
            restore_waveform: std::sync::Once::new(),
            waveform: Default::default(),
            media: Default::default(),
            state: Mutex::new(State {
                view,
                cues: doc.cues,
            }),
            stop: AtomicBool::new(true),
            clock: Mutex::new(Clock {
                start: None,
                end: None,
                before: Duration::ZERO,
                history: Default::default(),
                gains: vec![],
            }),
        });
        if !audio {
            let _ = control.waveform.set(Arc::default());
        }
        let (tx, _) = mpsc::sync_channel(0);
        Ok(Self {
            control,
            revision_gate: Mutex::new(()),
            tx,
            mode,
            tracks,
            input: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{
        Correction,
        export::{Wave, create_folder},
    };
    use std::fs;
    fn example() -> (Vec<Track>, Vec<Cue>) {
        (
            vec![Track {
                name: "Studio mic".into(),
                language: "en".into(),
            }],
            vec![Cue {
                language: None,
                track: 0,
                start: 5,
                end: 35,
                original: "Hi".into(),
                translated: "Привет".into(),
            }],
        )
    }
    #[test]
    fn portable_after_move_without_absolute_paths_or_models() {
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let mut wav = Wave::new(&dir, 0, 48000, 1).unwrap();
        wav.write(&[0.25; 4800]).unwrap();
        wav.finish().unwrap();
        let (tracks, cues) = example();
        save(&dir, NAME, Mode::Record, 100, &tracks, &cues, false).unwrap();
        let contents = fs::read_to_string(dir.join(NAME)).unwrap();
        assert!(!contents.contains(&*dir.to_string_lossy()));
        let moved = dir.join("Запись после переноса");
        fs::create_dir(&moved).unwrap();
        for name in [NAME, "track-01.wav"] {
            fs::rename(dir.join(name), moved.join(name)).unwrap();
        }
        let file = moved.join(NAME);
        {
            let project = Studio::open_project(&file).unwrap();
            assert!(project.snapshot().restored.unwrap().audio);
            let timeout = std::time::Instant::now() + Duration::from_secs(5);
            let rows = loop {
                if let Some(rows) = project.waveform() {
                    break rows;
                }
                assert!(std::time::Instant::now() < timeout);
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(rows.len(), 1);
            assert!(rows[0].iter().all(|&x| x > 0));
            assert!(Arc::ptr_eq(&rows, &project.waveform().unwrap()));
            assert_eq!(project.cues_matching("прив"), cues);
            let mut out = [0.; 960];
            assert_eq!(
                project
                    .playback(15, Some(0))
                    .unwrap()
                    .read(&mut out)
                    .unwrap(),
                480
            );
            assert!((out[100] - 0.25).abs() < 0.002);
            assert!(!project.feed(0, 48000, 1, &out));
        }
        fs::remove_file(moved.join("track-01.wav")).unwrap();
        let project = Studio::open_project(&file).unwrap();
        assert_eq!(project.cues(), cues);
        assert!(!project.snapshot().restored.unwrap().audio);
        assert!(project.waveform().unwrap().is_empty());
        assert!(project.playback(0, None).is_err());
        assert!(!project.snapshot().error.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recovered_copies_keep_the_transcript_beyond_the_available_audio() {
        use crate::studio::SpokenLanguage::{English, Russian};
        for auto in [false, true] {
            let dir = create_folder(&std::env::temp_dir()).unwrap();
            let mut wav = Wave::new(&dir, 0, 8000, 1).unwrap();
            wav.write(&[0.25; 8000]).unwrap();
            wav.finish().unwrap();
            let (mut tracks, mut cues) = example();
            if auto {
                tracks[0].language = "auto".into();
                cues[0].language = Some(English);
            }
            cues.push(Cue {
                track: 0,
                start: 70_000,
                end: 71_000,
                language: auto.then_some(English),
                original: "Bye".into(),
                translated: "Пока".into(),
            });
            let checkpoint = "recovery-000000072000.dicktator";
            save(&dir, checkpoint, Mode::Record, 72_000, &tracks, &cues, true).unwrap();
            let original = dir.join(checkpoint);
            let project = Studio::open_project(&original).unwrap();
            assert_eq!(project.snapshot().duration_ms, 1000);
            let edit = Correction {
                index: 1,
                language: auto.then_some(Russian),
                original: if auto { "Пока!" } else { "Bye!" }.into(),
                translated: if auto { "Bye!" } else { "Пока!" }.into(),
            };
            project.revise(&[edit], None).unwrap();
            assert_eq!(Studio::open_project(&original).unwrap().cues(), cues);
            let version = dir.join(project.snapshot().revision.unwrap());
            let revised = Studio::open_project(&version).unwrap();
            assert_eq!(revised.cues(), project.cues());
            assert_eq!(revised.cues()[1].language, auto.then_some(Russian));
            assert_eq!(revised.snapshot().duration_ms, 1000);
            assert!(revised.snapshot().restored.unwrap().recovery);
            let mut audio = [0.; 1024];
            let mut playback = revised.playback(990, None).unwrap();
            assert_eq!(playback.read(&mut audio).unwrap(), 480);
            assert_eq!(playback.read(&mut audio).unwrap(), 0);
            drop(playback);
            assert!(revised.playback(70_000, None).is_err());

            // Both the shareable revision and a standalone export lack WAVs.
            for folder in [version.with_extension(""), project.export(&dir).unwrap()] {
                let shared = Studio::open_project(&folder.join(NAME)).unwrap();
                assert_eq!(shared.cues(), project.cues());
                assert_eq!(shared.snapshot().duration_ms, 71_000);
                assert!(!shared.snapshot().restored.unwrap().audio);
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn mixed_tracks_need_per_cue_language_only_for_auto() {
        use crate::studio::SpokenLanguage::{English, Russian};
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let file = dir.join(NAME);
        let (mut tracks, mut cues) = example();
        let legacy = encode(Mode::Live, 100, &tracks, &cues, false).unwrap();
        // Manual-only sessions remain readable by earlier releases.
        let old: serde_json::Value = serde_json::from_str(&legacy).unwrap();
        assert_eq!(old["version"], 1);
        assert!(old["cues"][0].get("language").is_none());
        tracks.push(Track {
            name: "Call".into(),
            language: "auto".into(),
        });
        cues.extend([
            Cue {
                track: 1,
                start: 40,
                end: 60,
                language: Some(Russian),
                original: "Спасибо".into(),
                translated: "Thanks".into(),
            },
            Cue {
                track: 1,
                start: 60,
                end: 90,
                language: Some(English),
                original: "Sure".into(),
                translated: "Конечно".into(),
            },
        ]);
        save(&dir, NAME, Mode::Live, 100, &tracks, &cues, false).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(data["version"], 2);
        assert!(data["cues"][0].get("language").is_none());
        assert_eq!(data["cues"][1]["language"], "ru");
        assert_eq!(data["cues"][2]["language"], "en");
        let studio = Studio::open_project(&file).unwrap();
        assert_eq!(studio.cues(), cues);
        let copy = studio
            .revise(
                &[Correction {
                    index: 1,
                    language: None,
                    original: "Спасибо!".into(),
                    translated: "Thanks!".into(),
                }],
                Some(&dir),
            )
            .unwrap();
        let edited = Studio::open_project(&copy.join(NAME)).unwrap().cues();
        assert_eq!(edited[1].language, Some(Russian));
        assert_eq!(edited[2].language, Some(English));
        assert_eq!((edited[1].start, edited[1].end), (40, 60));
        assert_eq!(edited[1].translated, "Thanks!");
        assert_eq!(Studio::open_project(&file).unwrap().cues(), cues);

        for (path, value) in [
            ("/version", serde_json::json!(1)),
            ("/cues/0/language", serde_json::json!("ru")),
            ("/cues/1/language", serde_json::Value::Null),
            ("/cues/2/language", serde_json::json!("auto")),
            ("/cues/1/language", serde_json::json!("fr")),
            ("/cues/2/track", serde_json::json!(0)),
            ("/tracks/1/language", serde_json::json!("en")),
        ] {
            let mut invalid = data.clone();
            if let Some(slot) = invalid.pointer_mut(path) {
                *slot = value;
            } else {
                assert_eq!(path, "/cues/0/language");
                invalid["cues"][0]["language"] = value;
            }
            fs::write(&file, invalid.to_string()).unwrap();
            assert!(Studio::open_project(&file).is_err(), "{path}");
        }
        let mut missing = data;
        missing["cues"][1]
            .as_object_mut()
            .unwrap()
            .remove("language");
        fs::write(&file, missing.to_string()).unwrap();
        assert!(Studio::open_project(&file).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn language_only_revision_reroutes_the_auto_cue_in_every_export() {
        use crate::studio::SpokenLanguage::{English, Russian};
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let (mut tracks, mut cues) = example();
        tracks.push(Track {
            name: "Call".into(),
            language: "auto".into(),
        });
        cues.push(Cue {
            track: 1,
            start: 40,
            end: 80,
            language: Some(English),
            original: "Спасибо".into(),
            translated: "Thanks".into(),
        });
        // Keep both languages present before and after the correction.
        cues.push(Cue {
            track: 1,
            start: 80,
            end: 100,
            language: Some(Russian),
            original: "Пока".into(),
            translated: "Bye".into(),
        });
        export::save(&dir, Mode::Live, &tracks, &cues, 100).unwrap();
        let project = Studio::open_project(&dir.join(NAME)).unwrap();
        let edits: [Correction; 1] = serde_json::from_str(
            r#"[{"index":1,"language":"ru","original":"Спасибо","translated":"Thanks"}]"#,
        )
        .unwrap();
        let fixed = Correction {
            index: 0,
            language: Some(Russian),
            original: cues[0].original.clone(),
            translated: cues[0].translated.clone(),
        };
        assert!(project.revise(&[fixed], Some(&dir)).is_err());
        let copy = project.revise(&edits, Some(&dir)).unwrap();
        assert_eq!(Studio::open_project(&dir.join(NAME)).unwrap().cues(), cues);
        cues[1].language = Some(Russian);
        assert_eq!(project.cues(), cues);
        assert_eq!(project.snapshot().recent, cues);
        assert_eq!(Studio::open_project(&copy.join(NAME)).unwrap().cues(), cues);
        assert!(project.revise(&edits, Some(&dir)).is_err());
        for ext in ["txt", "srt", "vtt"] {
            for (lang, old, new) in [("ru", "Thanks", "Спасибо"), ("en", "Спасибо", "Thanks")]
            {
                let name = format!("{lang}.{ext}");
                let before = fs::read_to_string(dir.join(&name)).unwrap();
                let after = fs::read_to_string(copy.join(&name)).unwrap();
                assert!(before.contains(old), "{name}");
                assert_eq!(after, before.replace(old, new), "{name}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_auto_source_can_export_two_complete_languages() {
        use crate::studio::SpokenLanguage::{English, Russian};
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let (mut tracks, mut cues) = example();
        tracks[0].language = "auto".into();
        cues[0].language = Some(English);
        cues.push(Cue {
            track: 0,
            start: 41,
            end: 82,
            language: Some(Russian),
            original: "Спасибо".into(),
            translated: "Thanks".into(),
        });
        for count in 0..=2 {
            let out = create_folder(&dir).unwrap();
            export::save(&out, Mode::Live, &tracks, &cues[..count], 100).unwrap();
            assert_eq!(
                Studio::open_project(&out.join(NAME)).unwrap().cues(),
                &cues[..count]
            );
            for ext in ["txt", "srt", "vtt"] {
                for (name, keep, omit) in [
                    ("en", ["Hi", "Thanks"], ["Привет", "Спасибо"]),
                    ("ru", ["Привет", "Спасибо"], ["Hi", "Thanks"]),
                ] {
                    let file = out.join(format!("{name}.{ext}"));
                    if count == 2 {
                        let text = fs::read_to_string(file).unwrap();
                        assert!(keep.iter().all(|word| text.contains(word)));
                        assert!(omit.iter().all(|word| !text.contains(word)));
                    } else {
                        assert!(!file.exists());
                    }
                }
            }
        }
        // Incomplete translations must not produce misleading "complete" files.
        cues[0].translated.clear();
        export::save(&dir, Mode::Live, &tracks, &cues, 100).unwrap();
        assert!(!dir.join("ru.vtt").exists() && !dir.join("en.txt").exists());
        assert!(dir.join("transcript.srt").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn exports_without_audio_and_invalid_projects() {
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let (tracks, cues) = example();
        save(&dir, NAME, Mode::Live, 100, &tracks, &cues, false).unwrap();
        let file = dir.join(NAME);
        let project = Studio::open_project(&file).unwrap();
        assert_eq!(project.cues(), cues);
        assert_eq!(project.text(true).trim(), "Привет");
        assert!(project.snapshot().error.is_empty());
        assert!(project.playback(0, None).is_err());
        let json = fs::read_to_string(&file).unwrap();
        for invalid in [
            json.replace("\"track\":0", "\"track\":4"),
            json.replace("\"version\":1", "\"version\":2"),
            json.replace("\"start\":5", "\"start\":77"),
            json.replace("\"end\":35", "\"end\":60101"),
            json.replace("\"language\":\"en\"", "\"language\":\"zz\""),
            json.replace("\"audio\":false", "\"path\":\"dir\""),
            "{".to_string(),
        ] {
            fs::write(&file, invalid).unwrap();
            assert!(Studio::open_project(&file).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
