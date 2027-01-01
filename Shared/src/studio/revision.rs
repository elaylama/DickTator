//! Non-destructive corrections to text and automatically detected languages.
//! Timecodes, track IDs and the original audio files never change.
use super::{Cue, Mode, Result, SpokenLanguage, Studio, archive, export};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    /// Offset in the complete finished transcript, independent of filtering.
    pub index: usize,
    /// Omit to preserve the current language. Only auto tracks allow an override.
    #[serde(default)]
    pub language: Option<SpokenLanguage>,
    pub original: String,
    pub translated: String,
}

const INVALID: &str = "Проверь правки. У каждой фразы должен быть оригинал.";
const DESTINATION: &str = "Выбери папку для исправленной копии.";

pub(super) fn line(value: &str) -> Result<String> {
    if value.len() > 32 * 1024 || value.contains('\0') {
        return Err("Проверь длину и символы в исправленной фразе.");
    }
    // Preserve internal spaces. A blank line would terminate an SRT/VTT cue.
    let text = value
        .trim()
        .replace(['\r', '\n', '\t', '\u{2028}', '\u{2029}'], " ");
    if text.chars().any(char::is_control) {
        return Err(INVALID);
    }
    Ok(text)
}

pub(super) fn apply(cues: &mut [Cue], edits: &[Correction]) -> Result<bool> {
    let mut seen = BTreeSet::new();
    let mut changed = false;
    for edit in edits {
        let cue = cues.get_mut(edit.index).ok_or(INVALID)?;
        if !seen.insert(edit.index) {
            return Err(INVALID);
        }
        if edit.language.is_some() && cue.language.is_none() {
            return Err("Язык фразы можно изменить только на дорожке с автоопределением.");
        }
        let language = edit.language.or(cue.language);
        let original = line(&edit.original)?;
        let translated = line(&edit.translated)?;
        if original.is_empty() {
            return Err(INVALID);
        }
        changed |=
            language != cue.language || original != cue.original || translated != cue.translated;
        cue.language = language;
        cue.original = original;
        cue.translated = translated;
    }
    Ok(changed)
}

impl Studio {
    /// Call on a background queue. Publish the new text in memory only when
    /// all exports have succeeded. No lock on state or playback during I/O.
    pub fn revise(&self, edits: &[Correction], destination: Option<&Path>) -> Result<PathBuf> {
        let _gate = self
            .revision_gate
            .try_lock()
            .map_err(|_| "Уже сохраняю правки.")?;
        let (mut cues, duration, recording, recovery) = {
            let state = self.control.lock();
            if self.mode == Mode::Text || !state.view.done || state.cues.is_empty() {
                return Err("Дождись готовой расшифровки.");
            }
            let recording = if self.mode == Mode::Record {
                Some(state.view.folder.clone().ok_or(DESTINATION)?)
            } else {
                None
            };
            let recovery = state.view.restored.as_ref().is_some_and(|r| r.recovery);
            (
                state.cues.clone(),
                state.view.duration_ms,
                recording,
                recovery,
            )
        };
        if !apply(&mut cues, edits)? {
            return Err("Нет изменений для сохранения.");
        }
        // When there's audio, keep the new playable manifest beside its WAVs.
        // The subfolder is a text-only export that can be shared separately.
        let parent = recording.as_deref().or(destination).ok_or(DESTINATION)?;
        if recording.is_some() && !parent.is_dir() {
            return Err("Папка записи недоступна. Верни её на место и повтори сохранение.");
        }
        let folder = export::create_folder(parent)?;
        export::save(&folder, Mode::File, &self.tracks, &cues, duration)?;
        let (location, name) = if let Some(dir) = recording {
            let base = folder
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(DESTINATION)?;
            let name = format!("{base}.dicktator");
            archive::save(
                &dir,
                &name,
                Mode::Record,
                duration,
                &self.tracks,
                &cues,
                recovery,
            )?;
            (dir, name)
        } else {
            (folder, archive::NAME.into())
        };
        let mut state = self.control.lock();
        state.view.recent = cues[cues.len().saturating_sub(12)..].to_vec();
        state.cues = cues;
        state.refresh_translation_status();
        state.view.folder = Some(location.clone());
        state.view.revision = Some(name);
        Ok(location)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{Track, export::Wave};
    use std::fs;

    fn project(with_audio: bool) -> (PathBuf, Studio) {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let track = Track {
            name: "Player".into(),
            language: "en".into(),
        };
        let cues = (0..15)
            .map(|i| Cue {
                language: None,
                track: 0,
                start: 10 * i,
                end: 10 * i + 5,
                original: format!("word {i}"),
                translated: String::new(),
            })
            .collect::<Vec<_>>();
        let mode = if with_audio {
            let mut wav = Wave::new(&dir, 0, 48000, 1).unwrap();
            wav.write(&[0.125; 9600]).unwrap();
            wav.finish().unwrap();
            Mode::Record
        } else {
            Mode::Live
        };
        export::save(&dir, mode, &[track], &cues, 200).unwrap();
        let studio = Studio::open_project(&dir.join(archive::NAME)).unwrap();
        (dir, studio)
    }
    fn edit() -> Correction {
        Correction {
            index: 1,
            language: None,
            original: "First\nline".into(),
            translated: "Первая строка".into(),
        }
    }

    #[test]
    fn text_only_drafts_keep_the_detected_language() {
        let mut draft = serde_json::json!({"index": 0, "original": "Hello", "translated": ""});
        let mut cues = [Cue {
            language: Some(SpokenLanguage::English),
            ..Cue::default()
        }];
        let legacy = serde_json::from_value(draft.clone()).unwrap();
        assert!(apply(&mut cues, &[legacy]).unwrap());
        assert_eq!(cues[0].language, Some(SpokenLanguage::English));
        draft["language"] = serde_json::Value::Null;
        let no_override = serde_json::from_value(draft.clone()).unwrap();
        assert!(!apply(&mut cues, &[no_override]).unwrap());
        draft["language"] = serde_json::json!("auto");
        assert!(serde_json::from_value::<Correction>(draft).is_err());
    }

    #[test]
    fn revisions_keep_the_original_and_reuse_audio() {
        let (root, project) = project(true);
        let original = root.join(archive::NAME);
        let old = fs::read(&original).unwrap();
        let wav = fs::read(root.join("track-01.wav")).unwrap();
        let changes = [
            edit(),
            Correction {
                index: 14,
                language: None,
                original: "One < Two".into(),
                translated: "".into(),
            },
        ];
        assert_eq!(project.revise(&changes, None).unwrap(), root);
        let state = project.snapshot();
        assert!(state.has_translation);
        assert_eq!(project.text(true).trim(), "Первая строка");
        assert_eq!(state.recent.last().unwrap().original, "One < Two");
        let version = root.join(state.revision.unwrap());
        let folder = version.with_extension("");
        let revised = Studio::open_project(&version).unwrap();
        let cue = revised.cues_matching("первая").pop().unwrap();
        assert_eq!((cue.track, cue.start, cue.end), (0, 10, 15));
        assert_eq!(cue.original, "First line");
        assert!(revised.playback(40, Some(0)).is_ok());
        assert_eq!(fs::read(&original).unwrap(), old);
        assert_eq!(fs::read(root.join("track-01.wav")).unwrap(), wav);
        let sub = fs::read_to_string(folder.join("transcript.vtt")).unwrap();
        assert!(sub.contains("One &lt; Two"));
        assert!(sub.contains("00:00:00.010 --> 00:00:00.015\nFirst line"));
        let shared = Studio::open_project(&folder.join(archive::NAME)).unwrap();
        assert_eq!(shared.cues(), revised.cues());
        assert!(!shared.snapshot().restored.unwrap().audio);
        assert!(!folder.join("track-01.wav").exists());
        let another = Correction {
            index: 3,
            language: None,
            original: "Second version".into(),
            translated: "".into(),
        };
        project.revise(&[another], None).unwrap();
        assert_ne!(version, root.join(project.snapshot().revision.unwrap()));
        assert_eq!(
            Studio::open_project(&version).unwrap().cues(),
            revised.cues()
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_translation_warning_survives_until_the_last_gap_is_filled() {
        let (root, project) = project(false);
        project.control.lock().view.translation_issue = Some("Missing translation model");
        let edits = project
            .cues()
            .into_iter()
            .enumerate()
            .map(|(index, cue)| Correction {
                index,
                language: None,
                original: cue.original,
                translated: format!("слово {index}"),
            })
            .collect::<Vec<_>>();
        // Leave a gap outside the twelve most recent phrases.
        project.revise(&edits[1..], Some(&root)).unwrap();
        assert!(project.snapshot().translation_issue.is_some());
        project.revise(&edits[..1], Some(&root)).unwrap();
        assert!(project.snapshot().translation_issue.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_edits_and_failed_save_do_not_modify_any_phrase() {
        let (root, project) = project(false);
        let old = project.cues();
        let path = root.join(archive::NAME);
        for invalid in [
            Correction {
                index: 15,
                ..edit()
            },
            Correction {
                index: 2,
                language: Some(SpokenLanguage::English),
                ..edit()
            },
            Correction {
                original: "\t\n".into(),
                index: 5,
                ..edit()
            },
            Correction {
                translated: "abc\0".into(),
                index: 3,
                ..edit()
            },
            edit(),
        ] {
            assert!(project.revise(&[edit(), invalid], Some(&root)).is_err());
        }
        assert!(project.revise(&[edit()], None).is_err());
        assert!(project.revise(&[edit()], Some(&path)).is_err());
        assert_eq!(project.cues(), old);
        assert!(project.snapshot().revision.is_none());
        let out = project.revise(&[edit()], Some(&root)).unwrap();
        let saved = Studio::open_project(&out.join(archive::NAME)).unwrap();
        assert_eq!(saved.cues(), project.cues());
        assert_eq!(saved.cues()[1].translated, edit().translated);
        assert_eq!(Studio::open_project(&path).unwrap().cues(), old);
        fs::remove_dir_all(root).unwrap();
    }
}
