//! Translate empty fields in a finished transcript. Work on a snapshot of
//! the user's draft. Only the editor can accept the batch or save a revision.
use super::{
    Cue, Mode, Result, STOPPED, Studio, Track, document,
    revision::{self, Correction},
};
use crate::translation::Translator;
use serde::Serialize;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Serialize)]
pub struct Suggestion {
    pub index: usize,
    pub translated: String,
}

#[derive(Serialize, Default)]
pub struct SuggestionStatus {
    pub completed: usize,
    pub total: usize,
    pub done: bool,
    pub suggestions: Vec<Suggestion>,
    pub error: &'static str,
}

#[derive(Default)]
struct Progress {
    cancelled: AtomicBool,
    completed: AtomicUsize,
}

impl Progress {
    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(STOPPED)
        } else {
            Ok(())
        }
    }
}

pub struct SuggestionJob {
    progress: Arc<Progress>,
    total: usize,
    result: mpsc::Receiver<Result<Vec<Suggestion>>>,
}

impl Drop for SuggestionJob {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Ordering::Release);
    }
}

impl SuggestionJob {
    /// Single consumer. Read the terminal batch once, then drop the job.
    pub fn poll(&mut self) -> SuggestionStatus {
        let mut status = SuggestionStatus {
            total: self.total,
            ..Default::default()
        };
        match self.result.try_recv() {
            Ok(Ok(entries)) => {
                status.suggestions = entries;
                status.done = true;
            }
            Ok(Err(error)) => {
                status.error = error;
                status.done = true;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                status.error = "Не удалось завершить перевод.";
                status.done = true;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        status.completed = self.progress.completed.load(Ordering::Acquire);
        status
    }
}

fn translate(
    root: &Path,
    tracks: &[Track],
    phrases: Vec<(usize, Cue)>,
    progress: &Progress,
) -> Result<Vec<Suggestion>> {
    let mut models = BTreeMap::new();
    let mut result = Vec::with_capacity(phrases.len());
    let mut context = std::vec::IntoIter::default();
    for (i, &(index, ref cue)) in phrases.iter().enumerate() {
        progress.check()?;
        let track = tracks.get(cue.track).ok_or("Проверь язык дорожки.")?;
        let lang = cue.source_language(track);
        let translator = match models.entry(lang) {
            Entry::Vacant(slot) => slot.insert(Translator::load(root, lang)?),
            Entry::Occupied(slot) => slot.into_mut(),
        };
        if context.len() == 0 {
            // The filtered list omits manual translations. Only adjacent
            // original indices may belong to the same sentence.
            let adjacent = phrases[i..]
                .iter()
                .enumerate()
                .take_while(|(offset, (at, _))| index + offset == *at)
                .map(|(_, (_, item))| item);
            context = document::sentence(adjacent, translator).unwrap_or_default();
        }
        let translated = match context.next() {
            Some(line) => line,
            None => document::translate_phrase(&cue.original, translator, || progress.check())?,
        };
        if !translated.is_empty() {
            result.push(Suggestion { index, translated });
        }
        progress.completed.fetch_add(1, Ordering::Release);
    }
    Ok(result)
}

impl Studio {
    pub fn suggest(&self, root: PathBuf, edits: &[Correction]) -> Result<SuggestionJob> {
        let mut cues = {
            let state = self.control.lock();
            if self.mode == Mode::Text || !state.view.done || state.cues.is_empty() {
                return Err("Дождись готовой расшифровки.");
            }
            state.cues.clone()
        };
        revision::apply(&mut cues, edits)?;
        let phrases = cues
            .into_iter()
            .enumerate()
            .filter(|(_, cue)| cue.translated.trim().is_empty() && !cue.original.trim().is_empty())
            .collect::<Vec<_>>();
        let total = phrases.len();
        if total == 0 {
            return Err("Все поля перевода уже заполнены.");
        }
        let progress = Arc::new(Progress::default());
        let (sender, result) = mpsc::channel();
        let worker = progress.clone();
        let tracks = self.tracks.clone();
        thread::Builder::new()
            .name("studio-translate".to_owned())
            .spawn(move || {
                let _ = sender.send(translate(&root, &tracks, phrases, &worker));
            })
            .map_err(|_| "Не удалось запустить перевод.")?;
        Ok(SuggestionJob {
            progress,
            total,
            result,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{archive, export};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn fixture() -> (PathBuf, Studio, Vec<Correction>) {
        let dest = export::create_folder(&std::env::temp_dir()).unwrap();
        let tracks = [
            Track {
                name: "Микрофон".into(),
                language: "ru".into(),
            },
            Track {
                name: "Player".into(),
                language: "en".into(),
            },
        ];
        let cues = [
            "Пример",
            "The weather is nice today.",
            "Привет",
            "Explanation",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, text)| Cue {
            language: None,
            track: i % 2,
            original: text.into(),
            translated: if i == 3 {
                "Пояснение".into()
            } else {
                String::new()
            },
            start: i as u64 * 300,
            end: i as u64 * 300 + 240,
        })
        .collect::<Vec<_>>();
        export::save(&dest, Mode::File, &tracks, &cues, 1200).unwrap();
        let project = Studio::open_project(&dest.join(archive::NAME)).unwrap();
        let edits = vec![
            Correction {
                index: 0,
                language: None,
                original: "Сегодня хорошая погода.".into(),
                translated: " ".into(),
            },
            Correction {
                index: 2,
                language: None,
                original: "Привет".into(),
                translated: "Hi there!".into(),
            },
        ];
        (dest, project, edits)
    }

    fn wait(mut job: SuggestionJob) -> SuggestionStatus {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let state = job.poll();
            assert_eq!(state.total, 2);
            assert!(state.completed <= state.total);
            if state.done {
                return state;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn edits_are_private_on_cancel_and_errors() {
        let (dir, project, edits) = fixture();
        let old = project.cues();
        let failed = wait(project.suggest(dir.clone(), &edits).unwrap());
        assert!(failed.suggestions.is_empty() && !failed.error.is_empty());
        let stop = project.suggest(dir.clone(), &edits).unwrap();
        let progress = stop.progress.clone();
        drop(stop);
        assert_eq!(progress.check(), Err(STOPPED));
        let complete = old
            .iter()
            .enumerate()
            .map(|(index, cue)| Correction {
                index,
                language: None,
                original: cue.original.clone(),
                translated: "OK".into(),
            })
            .collect::<Vec<_>>();
        assert!(project.suggest(dir.clone(), &complete).is_err());
        assert_eq!(old, project.cues());
        assert!(project.snapshot().revision.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned translation files"]
    fn translates_only_gaps_using_edited_text_and_each_tracks_language() {
        let (dir, project, edits) = fixture();
        let old = project.cues();
        let source = std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
            .unwrap_or_else(|| "../Vendor/Models".into());
        let result = wait(project.suggest(source.into(), &edits).unwrap());
        assert!(result.error.is_empty(), "{}", result.error);
        assert_eq!(result.completed, result.total);
        assert_eq!(result.suggestions.len(), 2);
        for (index, expected) in [(0, "weather"), (1, "погод")] {
            let suggestion = &result.suggestions[index];
            assert_eq!(suggestion.index, index);
            assert!(suggestion.translated.to_lowercase().contains(expected));
        }
        assert_eq!(old, project.cues());
        assert!(project.snapshot().revision.is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
