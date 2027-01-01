//! A source, its draft and its translation always travel together.
//! Each configured track occupies at most one column on the floating panel.
use super::{Project, Source, tr};
use crate::recognition::suffix;

#[derive(Default, Eq, PartialEq, Debug)]
pub struct Column {
    pub name: String,
    pub original: String,
    pub translated: String,
}

#[derive(Eq, PartialEq, Debug)]
pub struct Captions {
    pub columns: Vec<Column>,
    pub paused: bool,
    pub waiting: bool,
}

impl Captions {
    fn status(message: &str, paused: bool, waiting: bool) -> Self {
        Self {
            columns: vec![Column {
                original: message.into(),
                ..Column::default()
            }],
            paused,
            waiting,
        }
    }

    pub fn named(&self) -> bool {
        self.columns.first().is_some_and(|c| !c.name.is_empty())
    }

    pub fn same_layout(&self, other: &Self) -> bool {
        self.named() == other.named()
            && self.columns.len() == other.columns.len()
            && self
                .columns
                .iter()
                .zip(&other.columns)
                .all(|(a, b)| a.translated.is_empty() == b.translated.is_empty())
    }
}

impl Project {
    pub fn captions(&self) -> Captions {
        let state = &self.state;
        if state.paused {
            return Captions::status(tr("Пауза", "Paused"), true, false);
        }
        let mut columns = Vec::new();
        let mut audible = false;
        // Disabled lanes have no track or meter. A muted lane keeps both
        // indices, but its pending recognition must not reappear on screen.
        let lanes = self
            .source
            .iter()
            .enumerate()
            .filter_map(|(i, source)| source.as_ref().map(|input| (i, input)));
        for (track, (slot, (lane, input))) in self.tracks.iter().zip(lanes).enumerate() {
            if self.muted[lane] {
                continue;
            }
            audible = true;
            let meter = state.meters.get(track);
            let (original, translated) = if let Some(meter) = meter
                && !meter.draft.is_empty()
            {
                (&meter.draft, &meter.translated)
            } else if let Some(cue) = state.recent.iter().rfind(|cue| cue.track == track)
                && (state.duration_ms.saturating_sub(cue.end) < 6500
                    || meter
                        .and_then(|m| m.caption_until_ms)
                        .is_some_and(|until| state.duration_ms < until))
            {
                (&cue.original, &cue.translated)
            } else {
                continue;
            };
            let name = if self.tracks.len() > 1 {
                let title = match input {
                    Source::Application(app) => app.caption_name(),
                    _ => &slot.name,
                };
                format!("{} · {title}", track + 1)
            } else {
                String::new()
            };
            columns.push(Column {
                name,
                original: suffix(original, 250).into(),
                translated: suffix(translated, 250).into(),
            });
        }
        if !columns.is_empty() {
            return Captions {
                columns,
                paused: false,
                waiting: false,
            };
        }
        if !audible && self.source.iter().any(Option::is_some) {
            return Captions::status(
                tr("Все дорожки заглушены", "All tracks muted"),
                false,
                false,
            );
        }
        let message = if state.loading {
            tr("Подготовка…", "Preparing…")
        } else {
            tr("Ожидаю речь…", "Waiting for speech…")
        };
        Captions::status(message, false, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicktator_core::studio::{Cue, Meter, Mode, Track};

    fn speakers() -> Project {
        let mut j = Project::load(Mode::Live, |_| None);
        j.source = [None, Some(Source::Speakers), Some(Source::Speakers)];
        j.tracks = ["Player", "Call"]
            .map(|name| Track {
                name: name.into(),
                language: "auto".into(),
            })
            .to_vec();
        j.state.meters = vec![Meter::default(); 2];
        j
    }

    #[test]
    fn another_tracks_translation_cannot_follow_a_new_draft() {
        let mut j = speakers();
        let a = &mut j.state.meters[0];
        a.draft = "Я согласен".into();
        a.translated = "I agree".into();
        j.state.meters[1].draft = "A long reply ".repeat(30) + "with a new ending.";
        let rows = j.captions();
        assert!(rows.named());
        assert_eq!(rows.columns.len(), 2);
        assert_eq!(rows.columns[0].name, "1 · Player");
        assert_eq!(rows.columns[0].translated, "I agree");
        assert_eq!(rows.columns[1].name, "2 · Call");
        assert!(rows.columns[1].original.ends_with("with a new ending."));
        assert!(rows.columns[1].translated.is_empty());
        j.state.meters[0].translated.clear();
        j.state.meters[1].translated = "Новый ответ".into();
        let flipped = j.captions();
        assert!(!flipped.same_layout(&rows));
        assert!(flipped.columns[0].translated.is_empty());
        assert_eq!(flipped.columns[1].translated, "Новый ответ");
        j.state.meters[1].translated = "Изменение".into();
        assert!(j.captions().same_layout(&flipped));
    }

    #[test]
    fn a_draft_only_replaces_its_own_caption_and_muted_tracks_stay_hidden() {
        let mut j = speakers();
        j.state.duration_ms = 7499;
        let cue = |track, end, original: &str, translated: &str| Cue {
            track,
            end,
            original: original.into(),
            translated: translated.into(),
            ..Cue::default()
        };
        j.state.recent = vec![
            cue(0, 900, "А", "A"),
            cue(0, 1000, "Да", "Yes"),
            cue(1, 7510, "No", "Нет"),
        ];
        assert_eq!(j.captions().columns[0].translated, "Yes");
        assert_eq!(j.captions().columns[1].translated, "Нет");
        j.state.meters[1].draft = "Maybe".into();
        let c = j.captions();
        assert_eq!(c.columns.len(), 2);
        assert_eq!(c.columns[0].translated, "Yes");
        assert_eq!(c.columns[1].original, "Maybe");
        assert!(c.columns[1].translated.is_empty());
        j.muted[2] = true;
        let only = j.captions();
        assert_eq!(only.columns.len(), 1);
        assert_eq!(only.columns[0].name, "1 · Player");
        j.state.duration_ms = 7500;
        assert!(j.captions().waiting);
        j.state.meters[0].caption_until_ms = Some(10500);
        assert_eq!(j.captions().columns[0].translated, "Yes");
        j.state.duration_ms = 10500;
        assert!(j.captions().waiting);
        j.muted[1] = true;
        assert!(!j.captions().waiting);
        assert_eq!(
            j.captions().columns[0].original,
            tr("Все дорожки заглушены", "All tracks muted")
        );
        j.state.paused = true;
        assert!(j.captions().paused);
        assert_eq!(j.captions().columns[0].original, tr("Пауза", "Paused"));
    }

    #[test]
    fn a_single_input_needs_no_heading_and_three_inputs_keep_track_order() {
        let mut j = speakers();
        j.source[2] = None;
        j.tracks.pop();
        j.state.meters[0].draft = "One".into();
        let one = j.captions();
        assert!(!one.named());
        assert_eq!(one.columns[0].original, "One");
        j.source[0] = Some(Source::Mic(String::new()));
        j.source[2] = Some(Source::Speakers);
        j.tracks.extend([j.tracks[0].clone(), j.tracks[0].clone()]);
        j.state.meters[1].draft = "Two".into();
        j.state.meters.push(Meter {
            draft: "Three".into(),
            translated: "Три".into(),
            ..Meter::default()
        });
        let trio = j.captions();
        assert!(trio.named());
        assert_eq!(trio.columns.len(), 3);
        assert_eq!(trio.columns[2].translated, "Три");
        j.muted[1] = true;
        assert_eq!(j.captions().columns[1].name, "3 · Player");
    }
}
