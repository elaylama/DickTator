mod captions;
pub use captions::Captions;

use super::{
    audio::Source, editor::Editor, layout::*, paint::Signal, playback::Player, session::Session,
    settings, transcript::Transcript,
};
use crate::interface::tr;
use crate::recognition::{AUTO_INDEX, SPEECH_LANGUAGES, speech_index};
use dicktator_core::studio::{
    AudioExport, Config, MediaTrack, Mode, Snapshot, SpokenLanguage, Studio, Track, TrackIssue,
    Waveform, audio_tracks, is_project, is_subtitle,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

type Saved = Result<PathBuf, &'static str>;
type Probed = Result<Vec<MediaTrack>, &'static str>;

#[derive(Default)]
pub struct Notice {
    pub text: String,
    pub success: bool,
    pub folder: Option<PathBuf>,
}

impl From<&str> for Notice {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            success: false,
            folder: None,
        }
    }
}

impl Notice {
    pub fn clear(&mut self) {
        self.text.clear();
        self.success = false;
        self.folder = None;
    }
    pub fn confirm(&mut self, text: String) {
        self.text = text;
        self.success = true;
        self.folder = None;
    }
}

#[derive(Default)]
pub struct Media {
    pub tracks: Vec<MediaTrack>,
    pub selected: Option<usize>,
    pending: Option<Receiver<Probed>>,
}

impl Media {
    pub fn probing(&self) -> bool {
        self.pending.is_some()
    }
    fn chosen(&self) -> Option<&MediaTrack> {
        self.tracks.get(self.selected?)
    }
}

// Bound the work done by native Rich Edit on its UI thread. Search, copy,
// playback and export keep the full result and its original cue numbers.
const PAGE_SIZE: usize = 200;

#[derive(Default)]
pub struct Search {
    pub expanded: bool,
    pub query: String,
    pub matches: Option<Vec<usize>>,
    pub page: usize,
    pub pending: Option<Instant>,
}

impl Search {
    pub fn count(&self, total: usize) -> usize {
        self.matches.as_ref().map_or(total, Vec::len)
    }
    pub fn pages(&self, total: usize) -> usize {
        self.count(total).div_ceil(PAGE_SIZE)
    }
    pub fn ranges(&self, total: usize) -> Vec<String> {
        let n = self.count(total);
        (0..n)
            .step_by(PAGE_SIZE)
            .map(|i| {
                ui_format!(
                    "{}–{} из {n}",
                    "{}–{} of {n}",
                    i + 1,
                    (i + PAGE_SIZE).min(n)
                )
            })
            .collect()
    }
    pub fn original(&self, row: usize, total: usize) -> Option<usize> {
        let offset = self.page * PAGE_SIZE + row;
        if let Some(hits) = &self.matches {
            hits.get(offset).copied()
        } else {
            (offset < total).then_some(offset)
        }
    }
    fn transcript(
        &self,
        studio: &Studio,
        mode: Mode,
        tracks: &[Track],
        total: usize,
    ) -> Transcript {
        let cues = if mode == Mode::Text {
            studio.cues()
        } else {
            studio.cues_at((0..PAGE_SIZE).filter_map(|i| self.original(i, total)))
        };
        Transcript::from_cues(mode, tracks, &cues, &[])
    }
}

pub struct Project {
    pub mode: Mode,
    pub source: [Option<Source>; 3],
    // Retain the endpoint ID while the lane is off. Empty selects the system default.
    disabled_mic: String,
    pub languages: [usize; 3],
    // Captions have no acoustic evidence. Keep this separate across imports.
    subtitle_language: usize,
    pub automatic_language: bool,
    pub gain: [u16; 3],
    pub muted: [bool; 3],
    pub player: Option<Player>,
    pub position: u64,
    pub solo: Option<usize>,
    pub waveform: Option<Arc<Waveform>>,
    pub resume_after_drag: bool,
    pub playback_error: String,
    pub three: bool,
    pub translate: bool,
    pub floating: bool,
    pub file: Option<PathBuf>,
    pub media: Media,
    pub folder: Option<PathBuf>,
    pub state: Snapshot,
    pub running: bool,
    pub stopping: bool,
    pub session: Option<Session>,
    pub tracks: Vec<Track>,
    pub notice: Notice,
    pub signal: Signal,
    pub result: Transcript,
    pub search: Search,
    pub editor: Option<Editor>,
    pub copied: Option<bool>,
    pub save: Option<Receiver<Saved>>,
    pub wav: Option<Arc<AudioExport>>,
    discard: bool,
}

pub fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        ms / 3_600_000,
        ms / 60000 % 60,
        ms / 1000 % 60
    )
}

impl Project {
    pub fn new(mode: Mode) -> Self {
        Self::load(mode, settings::read)
    }

    // Record and Live are both constructed when Studio opens. Neither may
    // overwrite the other's settings with its initial, possibly stale values.
    const INPUTS: [&str; 2] = ["Mic", "App"];

    fn load(mode: Mode, read: impl Fn(&str) -> Option<String>) -> Self {
        let mut languages = [AUTO_INDEX; 3];
        let mut subtitle_language = 0;
        let mut folder = None;
        if mode.streams() {
            for (slot, input) in Self::INPUTS.into_iter().enumerate() {
                let saved = read(&format!("Studio{mode:?}{input}"))
                    .or_else(|| read(&format!("Studio{input}")));
                languages[slot] = speech_index(saved.as_deref());
            }
            if mode == Mode::Record {
                folder = read("StudioDirectory")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute());
            }
        } else if mode == Mode::Text {
            languages[0] = usize::from(read("StudioText").as_deref() == Some("en"));
        } else {
            let speech = read("StudioFile");
            let subtitle = read("StudioSubtitle").or_else(|| speech.clone());
            languages[0] = speech_index(speech.as_deref());
            subtitle_language = usize::from(subtitle.as_deref() == Some("en"));
        }
        let translate = mode == Mode::Text
            || read(&format!("StudioTranslate{mode:?}")).as_deref() != Some("off");
        Self {
            mode,
            source: [Some(Source::Mic(String::new())), None, None],
            disabled_mic: String::new(),
            languages,
            subtitle_language,
            automatic_language: true,
            gain: [100; 3],
            muted: [false; 3],
            player: None,
            position: 0,
            solo: None,
            waveform: None,
            resume_after_drag: false,
            playback_error: String::new(),
            three: false,
            translate,
            floating: mode == Mode::Live,
            file: None,
            media: Media::default(),
            folder,
            state: Snapshot::default(),
            running: false,
            stopping: false,
            session: None,
            tracks: vec![],
            notice: Notice::default(),
            signal: Signal::default(),
            result: Transcript::default(),
            search: Search::default(),
            editor: None,
            copied: None,
            save: None,
            wav: None,
            discard: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.running || self.save.is_some()
    }
    pub fn select_file(&mut self, path: PathBuf) -> bool {
        if self.busy() || self.editor.is_some() {
            self.notice = tr(
                "Заверши работу с текущим файлом и повтори открытие.",
                "Finish the current file and try opening it again.",
            )
            .into();
            return false;
        }
        self.clear();
        // A replacement drops the old receiver. A late reply can never
        // populate another file's picker or reopen a locked session.
        self.media = Media::default();
        if !is_project(&path) && !is_subtitle(&path) {
            let input = path.clone();
            let (tx, rx) = mpsc::channel();
            self.media.pending = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(audio_tracks(&input));
            });
        }
        self.file = Some(path);
        true
    }

    pub fn poll_media(&mut self) -> bool {
        let Some(rx) = &self.media.pending else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                Err(tr("Не удалось прочитать файл.", "Unable to read the file."))
            }
        };
        self.media.pending = None;
        match result {
            Ok(mut streams) => {
                // These labels are generated by audio_tracks, never names supplied by the user.
                if crate::interface::english() {
                    for track in &mut streams {
                        track.label = track
                            .label
                            .replacen("Дорожка ", "Track ", 1)
                            .replace(" · моно", " · Mono")
                            .replace(" · стерео", " · Stereo")
                            .replace(" кан.", " ch")
                            .replace(" Гц", " Hz");
                    }
                }
                self.media.tracks = streams;
                if self.media.tracks.len() == 1 {
                    self.choose_track(Some(0));
                }
            }
            Err(error) => self.notice = error.into(),
        }
        true
    }

    pub fn choose_track(&mut self, index: Option<usize>) {
        if self.busy() || self.editor.is_some() || index == self.media.selected {
            return;
        }
        self.clear();
        self.media.selected = index.filter(|&i| i < self.media.tracks.len());
    }

    pub fn import_language(&self) -> usize {
        if self.subtitles() {
            self.subtitle_language
        } else {
            self.languages[0]
        }
    }

    pub fn choose_import_language(&mut self, language: usize) {
        if self.mode != Mode::File || self.archive() || self.busy() {
            return;
        }
        if self.subtitles() {
            if language < AUTO_INDEX {
                self.subtitle_language = language;
            }
        } else if language < SPEECH_LANGUAGES.len() {
            self.languages[0] = language;
        }
    }

    fn fallback_language(&self, tracks: &[Track]) -> Option<SpokenLanguage> {
        if !tracks
            .iter()
            .any(|track| track.language == dicktator_core::studio::AUTO)
        {
            return None;
        }
        // A language tag is only a first-utterance hint. It must not
        // switch off Auto or override the user's explicit track language.
        Some(match self.media.chosen().and_then(|t| t.language) {
            Some("ru") => SpokenLanguage::Russian,
            Some("en") => SpokenLanguage::English,
            _ if crate::interface::english() => SpokenLanguage::English,
            _ => SpokenLanguage::Russian,
        })
    }

    pub fn lane_language(&self, lane: usize) -> usize {
        let selected = self.languages[lane];
        if !self.running || selected != AUTO_INDEX || self.source[lane].is_none() {
            return selected;
        }
        let track = self.source[..lane].iter().flatten().count();
        speech_index(
            self.state
                .meters
                .get(track)
                .and_then(|meter| meter.language.map(SpokenLanguage::code)),
        )
    }

    pub fn can_import(&self) -> bool {
        self.file.is_some() && (self.archive() || self.subtitles() || self.media.chosen().is_some())
    }
    pub fn subtitles(&self) -> bool {
        self.mode == Mode::File && self.file.as_deref().is_some_and(is_subtitle)
    }
    pub fn archive(&self) -> bool {
        self.mode == Mode::File
            && self
                .file
                .as_deref()
                .is_some_and(dicktator_core::studio::is_project)
    }
    pub fn file_label(&self) -> Option<&str> {
        let path = self.file.as_deref()?;
        let name = path.file_name()?.to_str()?;
        if name.eq_ignore_ascii_case("session.dicktator")
            && let Some(parent) = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
        {
            return Some(parent);
        }
        Some(name)
    }
    pub fn reviewable(&self) -> bool {
        self.state.done
            && !self.running
            && self.state.duration_ms > 0
            && !self.subtitles()
            && self.state.restored.as_ref().is_none_or(|info| info.audio)
            && ((self.mode == Mode::File
                && (self.state.restored.is_some() || self.state.progress == Some(100)))
                || (self.mode == Mode::Record && self.state.folder.is_some()))
    }
    pub fn poll_waveform(&mut self) -> bool {
        if self.waveform.is_some() || !self.reviewable() {
            return false;
        }
        self.waveform = self
            .session
            .as_ref()
            .and_then(|session| session.studio.as_ref())
            .and_then(|studio| studio.waveform());
        self.waveform.is_some()
    }

    pub fn pause_playback(&mut self) {
        self.resume_after_drag = false;
        if let Some(player) = self.player.take() {
            self.position = player.position().min(self.state.duration_ms);
            super::PLAYBACK_STOP.replace(None);
        }
    }
    pub fn seek(&mut self, position: u64, play: bool) {
        self.pause_playback();
        if !self.reviewable() {
            return;
        }
        self.position = position.min(self.state.duration_ms);
        self.playback_error.clear();
        if !play {
            return;
        }
        let Some(studio) = self.session.as_ref().and_then(|s| s.studio.as_ref()) else {
            return;
        };
        if self.position == self.state.duration_ms {
            self.position = 0;
        }
        match Player::start(studio, self.position, self.solo) {
            Ok(player) => {
                super::PLAYBACK_STOP.replace(Some(player.stop.clone()));
                self.player = Some(player);
            }
            Err(message) => self.playback_error = message.into(),
        }
    }
    pub fn poll_player(&mut self) -> bool {
        let Some(player) = self.player.as_ref() else {
            return false;
        };
        self.position = player.position().min(self.state.duration_ms);
        let Some(result) = player.finished() else {
            return false;
        };
        self.pause_playback();
        match result {
            Ok(()) => self.position = 0,
            Err(error) => self.playback_error = error.into(),
        }
        true
    }
    pub fn can_stop(&self) -> bool {
        self.running && !self.stopping && !self.state.finishing
    }
    pub fn connecting(&self) -> bool {
        self.can_stop()
            && self.mode.streams()
            && self.session.as_ref().is_some_and(|s| s.studio.is_none())
    }
    pub fn capturing(&self) -> bool {
        self.can_stop()
            && self.mode.streams()
            && self.session.as_ref().is_some_and(|s| s.studio.is_some())
    }
    pub fn toggle_microphone(&mut self) {
        if self.busy() {
            return;
        }
        let source = self.source[0]
            .is_none()
            .then(|| Source::Mic(std::mem::take(&mut self.disabled_mic)));
        self.choose_source(0, source);
    }

    pub fn allows_app(&self, lane: usize, app: &super::loopback::Application) -> bool {
        let other = match lane {
            1 => 2,
            2 if self.three => 1,
            _ => return false,
        };
        match &self.source[other] {
            Some(Source::Speakers) => false,
            Some(Source::Application(selected)) => selected != app,
            _ => true,
        }
    }

    pub fn add_application(&mut self) {
        if !self.busy() && !self.three && matches!(self.source[1], Some(Source::Application(_))) {
            // An extra track has no identity after deletion. A new one
            // must never inherit a forced language from another program.
            self.languages[2] = AUTO_INDEX;
            self.three = true;
        }
    }

    pub fn swap_apps(&mut self) {
        if self.busy()
            || !self.three
            || !self.source[1..]
                .iter()
                .all(|s| matches!(s, Some(Source::Application(_))))
        {
            return;
        }
        self.source.swap(1, 2);
        self.gain.swap(1, 2);
        self.muted.swap(1, 2);
        self.languages.swap(1, 2);
        self.notice.clear();
    }

    pub fn choose_source(&mut self, lane: usize, source: Option<Source>) {
        if self.busy() || self.source[lane] == source {
            return;
        }
        // Validate again when consuming a queued selection. The other source
        // may have changed since the picker opened.
        match &source {
            Some(Source::Application(app)) if !self.allows_app(lane, app) => return,
            Some(Source::Speakers) if lane != 1 => return,
            Some(Source::Speakers) => {
                self.choose_source(2, None);
                self.three = false;
            }
            Some(Source::Mic(_)) if lane != 0 => return,
            None if lane == 0 => {
                if let Some(Source::Mic(id)) = self.source[0].take() {
                    self.disabled_mic = id;
                }
            }
            _ => {}
        }
        self.source[lane] = source;
        self.gain[lane] = 100;
        self.muted[lane] = false;
    }

    fn initial_gain(&self) -> Vec<u16> {
        if !self.mode.streams() {
            return vec![];
        }
        self.source
            .iter()
            .enumerate()
            .filter(|(_, source)| source.is_some())
            .map(|(i, _)| if self.muted[i] { 0 } else { self.gain[i] })
            .collect()
    }

    pub fn mix(&mut self, lane: usize, percent: u16, muted: bool) {
        if !self.mode.streams()
            || self.save.is_some()
            || !(1..=200).contains(&percent)
            || !self.source.get(lane).is_some_and(Option::is_some)
        {
            return;
        }
        if self.running {
            let index = self.source[..lane].iter().flatten().count();
            let Some(studio) = self.session.as_ref().and_then(|s| s.studio.as_ref()) else {
                return;
            };
            if !self.capturing() || !studio.set_gain(index, if muted { 0 } else { percent }) {
                return;
            }
        }
        self.gain[lane] = percent;
        self.muted[lane] = muted;
        if muted {
            self.signal.levels[lane] = 0;
        }
    }
    pub fn translated(&self) -> bool {
        self.state.has_translation
    }
    pub fn search(&mut self, query: String) {
        if query == self.search.query {
            return;
        }
        self.search.query = query;
        self.search.pending = Some(Instant::now() + Duration::from_millis(110));
        if self.search.query.is_empty() {
            self.filter();
        }
    }
    // Take the native field as the source of truth for an immediate command.
    // Typing still uses the debounce; repeated commands reuse the same hits.
    pub fn apply_query(&mut self, query: String) -> bool {
        if self.search.pending.is_none() && self.search.query == query {
            return false;
        }
        self.search.query = query;
        self.filter();
        true
    }
    pub fn filter(&mut self) {
        self.search.pending = None;
        self.search.page = 0;
        if let Some(studio) = self.session.as_ref().and_then(|s| s.studio.as_ref()) {
            self.search.matches = (!self.search.query.trim().is_empty())
                .then(|| studio.cue_indices(&self.search.query));
            self.result = self
                .search
                .transcript(studio, self.mode, &self.tracks, self.state.count);
        }
    }
    pub fn paged(&self) -> bool {
        self.mode != Mode::Text
            && self.state.done
            && self.editor.is_none()
            && self.search.pages(self.state.count) > 1
    }
    pub fn locate(&mut self) -> Option<usize> {
        if self.search.pending.is_some() {
            self.filter();
        }
        let studio = self.session.as_ref()?.studio.as_ref()?;
        let row = studio.nearest_row(self.position, self.solo, self.search.matches.as_deref())?;
        self.show_page(row / PAGE_SIZE);
        Some(row % PAGE_SIZE)
    }

    pub fn show_page(&mut self, page: usize) {
        if self.paged()
            && self.search.page != page
            && page < self.search.pages(self.state.count)
            && let Some(studio) = self.session.as_ref().and_then(|s| s.studio.as_ref())
        {
            self.search.page = page;
            self.result = self
                .search
                .transcript(studio, self.mode, &self.tracks, self.state.count);
        }
    }
    pub fn has_unmuted_source(&self) -> bool {
        self.source
            .iter()
            .enumerate()
            .any(|(i, source)| source.is_some() && !self.muted[i])
    }

    pub fn status(&self) -> &'static str {
        if self.stopping || self.state.finishing {
            return tr("Завершаю…", "Finishing…");
        }
        if self.state.paused {
            return tr("Пауза", "Pause");
        }
        if self.mode.streams() && !self.state.done && (!self.running || self.capturing()) {
            if self.source.iter().all(Option::is_none) {
                return tr("Нет источников", "No sources");
            }
            if !self.has_unmuted_source() {
                return if self.running && self.mode == Mode::Record {
                    tr("Запись без звука", "Recording silence")
                } else {
                    tr("Всё заглушено", "All muted")
                };
            }
        }
        if self.running {
            if self
                .session
                .as_ref()
                .and_then(|s| s.studio.as_ref())
                .is_none()
            {
                return if self.mode.streams() {
                    tr("Подключаю…", "Connecting…")
                } else {
                    tr("Подготовка…", "Preparing…")
                };
            }
            return match self.mode {
                Mode::Record => tr("Идёт запись", "Recording"),
                Mode::Live => tr("Слушаю", "Listening"),
                Mode::File if self.subtitles() && self.translate => tr("Перевожу…", "Translating…"),
                Mode::File if self.archive() || self.subtitles() => tr("Открываю…", "Opening…"),
                Mode::File => tr("Распознаю…", "Transcribing…"),
                Mode::Text => tr("Перевожу…", "Translating…"),
            };
        }
        if self.state.done {
            if self.state.error == "Обработка отменена" {
                return tr("Отменено", "Cancelled");
            }
            if !self.state.error.is_empty() {
                return tr("Обработка прервана", "Processing interrupted");
            }
            if self.mode == Mode::Record && self.state.folder.is_some() {
                tr("Запись завершена", "Recording complete")
            } else {
                tr("Готово", "Done")
            }
        } else if self.mode == Mode::Record {
            tr("Готов к записи", "Ready to record")
        } else {
            tr("Готов к работе", "Ready")
        }
    }

    pub fn message(&self) -> &str {
        if !self.playback_error.is_empty() {
            &self.playback_error
        } else if !self.notice.text.is_empty() {
            &self.notice.text
        } else if self.state.translation_issue.is_some() && self.state.error.is_empty() {
            // One missing model must not hide the transcript, interrupt
            // capture or replace a more important device or disk error.
            tr(
                "Часть фраз без перевода. Проверь модели.",
                "Some phrases lack a translation. Check the models.",
            )
        } else {
            ""
        }
    }

    pub fn screen(&self, page: i32) -> Screen {
        Screen {
            page,
            compact: false,
            three: self.three,
            running: self.running,
            lanes: self.source.each_ref().map(Option::is_some),
            result: !self.result.plain.is_empty(),
            copy: self.state.count > 0,
            translation: self.translated(),
            export: !self.running && (self.state.count > 0 || self.state.folder.is_some()),
            review: self.reviewable(),
            wave_rows: self.waveform.as_ref().map_or(0, |rows| rows.len() as i32),
            expanded: self.search.expanded,
            editing: self.editor.is_some(),
            detected_cue: self.editor.as_ref().is_some_and(|editor| editor.detected()),
            paged: self.paged(),
            archive: self.archive(),
            subtitle: self.subtitles(),
            file_streams: self.mode == Mode::File && self.media.tracks.len() > 1,
            multi: self.tracks.len() > 1,
            clear: self.state.done && !self.busy(),
            message: !self.message().is_empty(),
            wav_folder: self.notice.folder.is_some() && self.playback_error.is_empty(),
        }
    }

    pub fn detect_language(&mut self, text: &str) -> bool {
        if self.mode != Mode::Text || !self.automatic_language {
            return false;
        }
        let Some(source) = dicktator_core::translation::text_language(text) else {
            return false;
        };
        let selected = usize::from(source == "en");
        let changed = self.languages[0] != selected;
        self.languages[0] = selected;
        changed
    }

    fn remember_languages(&self, mut write: impl FnMut(&str, &str)) {
        if self.mode.streams() {
            for (slot, input) in Self::INPUTS.into_iter().enumerate() {
                if self.source[slot].is_some() {
                    write(
                        &format!("Studio{:?}{input}", self.mode),
                        SPEECH_LANGUAGES[self.languages[slot]],
                    );
                }
            }
        } else if self.mode == Mode::Text {
            write("StudioText", SPEECH_LANGUAGES[self.languages[0]]);
        } else {
            // Old profiles used StudioFile for both media and subtitles.
            // Keep their text direction before saving an Auto speech choice.
            write("StudioSubtitle", SPEECH_LANGUAGES[self.subtitle_language]);
            if !self.subtitles() {
                write("StudioFile", SPEECH_LANGUAGES[self.languages[0]]);
            }
        }
    }

    pub fn start(
        &mut self,
        text: String,
        mics: &[super::audio::Device],
    ) -> Result<(), &'static str> {
        if self.busy() || self.editor.is_some() {
            return Ok(());
        }
        self.detect_language(&text);
        let mut sources = vec![];
        let mut tracks = vec![];
        if self.mode.streams() {
            for (i, source) in self.source.iter().enumerate() {
                let Some(source) = source else { continue };
                let name = match source {
                    Source::Mic(id) if id.is_empty() => {
                        tr("Системный микрофон", "System microphone").into()
                    }
                    Source::Mic(id) => mics
                        .iter()
                        .find(|mic| &mic.id == id)
                        .map(|mic| mic.name.clone())
                        .ok_or(tr(
                            "Микрофон недоступен. Обнови список устройств.",
                            "Microphone unavailable. Refresh devices.",
                        ))?,
                    Source::Speakers => tr("Звук Windows", "Windows audio").into(),
                    Source::Application(app) => app.name.clone(),
                };
                tracks.push(Track {
                    name,
                    language: SPEECH_LANGUAGES[self.languages[i]].into(),
                });
                sources.push(source.clone());
            }
            if self.mode == Mode::Record && self.folder.is_none() {
                return Err(tr("Выбери папку записи.", "Choose the recording folder."));
            }
        } else {
            if self.mode == Mode::Text && text.trim().is_empty() {
                return Err(tr("Введи текст для перевода.", "Enter text to translate."));
            }
            if self.mode == Mode::File && !self.can_import() {
                return Err(tr(
                    "Выбери файл и укажи дорожку, если их несколько.",
                    "Choose a file and select a track if it has several.",
                ));
            }
            let lang = SPEECH_LANGUAGES[self.import_language()];
            tracks.push(Track {
                name: if self.media.tracks.len() > 1
                    && let Some(stream) = self.media.chosen()
                {
                    &stream.label
                } else if self.subtitles() {
                    tr("Субтитры", "Captions")
                } else if self.mode == Mode::File {
                    tr("Файл", "File")
                } else {
                    tr("Текст", "Text")
                }
                .into(),
                language: lang.into(),
            });
        }
        self.remember_languages(settings::write);
        settings::write(
            &format!("StudioTranslate{:?}", self.mode),
            if self.translate { "on" } else { "off" },
        );
        let config = Config {
            mode: self.mode,
            fallback_language: self.fallback_language(&tracks),
            initial_gain: self.initial_gain(),
            tracks: tracks.clone(),
            translate: self.translate,
            input: self.file.clone(),
            audio_track: self.media.chosen().map(|t| t.id),
            output: self.folder.clone(),
            text,
        };
        let session = Session::open(config, sources)?;
        self.clear();
        self.tracks = tracks;
        self.session = Some(session);
        self.running = true;
        self.state.loading = true;
        Ok(())
    }

    pub fn pause(&mut self) {
        if self.running
            && !self.stopping
            && self.mode.streams()
            && let Some(studio) = self.session.as_ref().and_then(|s| s.studio.as_ref())
        {
            studio.pause(!self.state.paused);
            // A draft, translation or final cue may have arrived since the
            // last timer tick. Compare against the previous snapshot first.
            self.tick();
        }
    }
    pub fn stop(&mut self) {
        if self.running && !self.stopping {
            self.stopping = true;
            if let Some(session) = &self.session {
                session.stop(self.mode.streams());
            }
        }
    }
    pub fn suspend(&mut self) {
        self.waveform = None;
        self.pause_playback();
        if let Some(editor) = &mut self.editor
            && editor.pending()
        {
            editor.cancel_suggestions();
            return;
        }
        self.search = Search::default();
        self.editor = None;
        self.file = None;
        self.media = Media::default();
        if self.busy() {
            self.discard = true;
            self.result.clear();
            self.stop();
        } else {
            self.clear();
        }
    }
    pub fn clear(&mut self) {
        if self.busy() {
            return;
        }
        self.pause_playback();
        self.position = 0;
        self.solo = None;
        self.waveform = None;
        self.playback_error.clear();
        self.session = None;
        self.search = Search::default();
        self.editor = None;
        self.stopping = false;
        self.state = Snapshot::default();
        self.signal = Signal::default();
        self.tracks.clear();
        self.result.clear();
        self.notice.clear();
        self.copied = None;
        self.discard = false;
    }

    pub fn text(&self, translated: bool) -> Option<String> {
        let s = self.session.as_ref()?.studio.as_ref()?.text(translated);
        (!s.is_empty()).then(|| s.replace('\n', "\r\n"))
    }

    pub fn export(&mut self, dir: PathBuf) {
        if self.busy() || self.state.count == 0 {
            return;
        }
        if let Some(session) = self.session.as_ref().and_then(|s| s.studio.clone()) {
            let (tx, rx) = mpsc::channel();
            self.save = Some(rx);
            thread::spawn(move || {
                let _ = tx.send(session.export(&dir));
            });
        }
    }

    pub fn export_wav(&mut self, dir: PathBuf) {
        if self.busy() || !self.reviewable() || self.editor.is_some() {
            return;
        }
        let Some(studio) = self.session.as_ref().and_then(|s| s.studio.clone()) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let token = Arc::new(AudioExport::default());
        self.wav = Some(token.clone());
        self.save = Some(rx);
        self.notice.clear();
        self.playback_error.clear();
        let solo = self.solo;
        thread::spawn(move || {
            let _ = tx.send(token.run(&studio, &dir, solo));
        });
    }

    pub fn tick(&mut self) {
        if let Some(rx) = &self.save {
            let saved = match rx.try_recv() {
                Ok(saved) => saved,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err(tr(
                    "Не удалось сохранить результат.",
                    "Unable to save the result.",
                )),
            };
            self.save = None;
            self.notice.clear();
            let wav = self.wav.take().is_some();
            match saved {
                Ok(path) if wav => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.notice
                        .confirm(ui_format!("WAV сохранён · {name}", "WAV saved · {name}"));
                    self.notice.folder = Some(path);
                }
                Ok(_) if self.editor.is_some() => {
                    self.editor = None;
                    self.copied = None;
                    self.search = Search {
                        expanded: true,
                        ..Search::default()
                    };
                    if let Some(studio) = self.session.as_ref().and_then(|s| s.studio.as_ref()) {
                        self.state = studio.snapshot();
                        if let Some(name) = &self.state.revision {
                            self.notice.confirm(ui_format!(
                                "Копия сохранена · {name}",
                                "Copy saved · {name}"
                            ));
                        }
                    }
                    self.filter();
                }
                Ok(path) => self.state.folder = Some(path),
                Err(error) => self.notice = error.into(),
            }
            if self.discard {
                self.clear();
            }
        }
        if !self.running {
            return;
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let studio = match session.poll() {
            Ok(Some(studio)) => studio,
            Ok(None) => return,
            Err(error) => {
                self.state = Snapshot::default();
                if !self.stopping {
                    self.notice = error.into();
                }
                self.running = false;
                self.stopping = false;
                self.session = None;
                return;
            }
        };
        if self.stopping && !self.mode.streams() {
            studio.stop();
        }
        let next = studio.snapshot();
        let draft_changed = next.recent != self.state.recent
            || next.meters.len() != self.state.meters.len()
            || next
                .meters
                .iter()
                .zip(&self.state.meters)
                .any(|(a, b)| a.draft != b.draft || a.translated != b.translated);
        self.state = next;
        let state = &self.state;
        self.signal.paused = state.paused;
        self.signal.levels = [0; 3];
        if self.mode.streams() && !state.paused && !state.done {
            let mut meters = state.meters.iter();
            for (i, source) in self.source.iter().enumerate() {
                if source.is_some()
                    && let Some(m) = meters.next()
                {
                    self.signal.levels[i] = if self.muted[i] { 0 } else { m.level };
                }
            }
            self.signal.wave.rotate_left(1);
            self.signal.wave[79] = *self.signal.levels.iter().max().unwrap_or(&0);
        }
        if state.done {
            self.running = false;
            self.stopping = false;
            if self.discard {
                self.clear();
                return;
            }
            if let Some(info) = &state.restored {
                self.tracks.clone_from(&info.tracks);
                self.search.expanded = state.count > 0;
            }
            self.result = self
                .search
                .transcript(studio, self.mode, &self.tracks, state.count);
            if !state.error.is_empty() {
                if state.error != "Обработка отменена" {
                    self.notice = state.error.as_str().into();
                }
            } else if state.restored.as_ref().is_some_and(|r| r.recovery) {
                self.notice = tr(
                    "Запись восстановлена. Последние фразы могут отсутствовать.",
                    "Recording recovered. The last few phrases may be missing.",
                )
                .into();
            } else if let Some(notice) = self.completion_notice() {
                self.notice = notice.as_str().into();
            }
        } else if !self.discard && draft_changed {
            self.result =
                Transcript::from_cues(self.mode, &self.tracks, &state.recent, &state.meters);
        }
    }

    fn completion_notice(&self) -> Option<String> {
        let streams = self.mode.streams();
        let meters = &self.state.meters;
        if self.state.count == 0 {
            if streams
                && !meters.is_empty()
                && meters.iter().all(|m| m.issue == Some(TrackIssue::Muted))
            {
                return Some(tr("Все дорожки заглушены.", "All tracks were muted.").into());
            }
            if streams && meters.iter().all(|m| !m.active) {
                return Some(
                    tr(
                        "Нет звука. Проверь источник и разрешения.",
                        "No audio. Check the source and permissions.",
                    )
                    .into(),
                );
            }
            return Some(
                tr(
                    "Речь не распознана. Проверь язык и уровень звука.",
                    "No speech recognized. Check the language and input level.",
                )
                .into(),
            );
        }
        if !streams {
            return None;
        }
        let mut parts = Vec::new();
        for (issue, label) in [
            (
                TrackIssue::Unrecognized,
                tr("Речь не распознана", "No speech recognized"),
            ),
            (TrackIssue::Silent, tr("Без звука", "No audio")),
        ] {
            let names = self
                .tracks
                .iter()
                .zip(meters)
                .filter(|(_, m)| m.issue == Some(issue))
                .map(|(track, _)| track.name.as_str())
                .collect::<Vec<_>>();
            if !names.is_empty() {
                parts.push(format!("{label} · {}", names.join(", ")));
            }
        }
        (!parts.is_empty()).then(|| parts.join("  /  "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_file_direction_survives_an_auto_import_and_separate_subtitle_changes() {
        let mut saved =
            std::collections::HashMap::from([("StudioFile".to_owned(), "en".to_owned())]);
        let mut audio = Project::load(Mode::File, |key| saved.get(key).cloned());
        audio.file = Some("sample.wav".into());
        assert_eq!(audio.import_language(), 1);
        audio.choose_import_language(AUTO_INDEX);
        audio.remember_languages(|key, value| {
            saved.insert(key.to_owned(), value.to_owned());
        });

        for path in ["sample.srt", "sample.vtt"] {
            let mut subtitle = Project::load(Mode::File, |key| saved.get(key).cloned());
            subtitle.file = Some(path.into());
            assert_eq!(subtitle.import_language(), 1);
            subtitle.choose_import_language(AUTO_INDEX);
            assert_eq!(subtitle.import_language(), 1);
            subtitle.choose_import_language(0);
            let mut current = saved.clone();
            subtitle.remember_languages(|key, value| {
                current.insert(key.to_owned(), value.to_owned());
            });
            let mut reopened = Project::load(Mode::File, |key| current.get(key).cloned());
            assert_eq!(reopened.import_language(), AUTO_INDEX);
            reopened.file = Some(path.into());
            assert_eq!(reopened.import_language(), 0);
        }
    }

    #[test]
    fn recording_and_captions_keep_independent_languages_for_connected_sources() {
        let mut saved = std::collections::HashMap::from([
            ("StudioMic".to_owned(), "ru".to_owned()),
            ("StudioApp".to_owned(), "en".to_owned()),
        ]);
        let open = |mode, prefs: &std::collections::HashMap<String, String>| {
            Project::load(mode, |key| prefs.get(key).cloned())
        };
        let mut record = open(Mode::Record, &saved);
        let mut live = open(Mode::Live, &saved);
        assert_eq!(record.languages, [0, 1, AUTO_INDEX]);
        assert_eq!(record.languages, live.languages);
        record.choose_source(1, Some(Source::Speakers));
        record.languages[1] = AUTO_INDEX;
        live.languages[0] = 1;
        for project in [&record, &live] {
            project.remember_languages(|key, value| {
                saved.insert(key.to_owned(), value.to_owned());
            });
        }
        assert_eq!(
            open(Mode::Record, &saved).languages,
            [0, AUTO_INDEX, AUTO_INDEX]
        );
        assert_eq!(open(Mode::Live, &saved).languages, [1, 1, AUTO_INDEX]);
        assert!(!saved.contains_key("StudioLiveApp"));
        assert_eq!(saved["StudioMic"], "ru");
        assert_eq!(saved["StudioApp"], "en");
    }

    #[test]
    fn ranges_and_filtered_rows_keep_absolute_positions() {
        let mut search = Search::default();
        assert_eq!(search.pages(0), 0);
        assert_eq!(search.pages(200), 1);
        assert_eq!(search.pages(50_000), 250);
        assert_eq!(
            search.ranges(201),
            [
                tr("1–200 из 201", "1–200 of 201"),
                tr("201–201 из 201", "201–201 of 201")
            ]
        );
        search.page = 249;
        assert_eq!(search.original(199, 50_000), Some(49_999));
        search.page = 1;
        search.matches = Some((1..=401).step_by(2).collect());
        assert_eq!(search.count(430), 201);
        assert_eq!(search.pages(430), 2);
        assert_eq!(search.original(0, 430), Some(401));
        assert_eq!(search.original(1, 430), None);
    }

    #[test]
    fn initial_mix_follows_active_sources_and_resets_only_changed_lanes() {
        let mut job = Project::new(Mode::Record);
        job.mix(0, 50, true);
        assert!(!job.has_unmuted_source());
        assert_eq!(job.status(), tr("Всё заглушено", "All muted"));
        job.choose_source(1, Some(Source::Speakers));
        job.mix(1, 125, false);
        assert!(job.has_unmuted_source());
        assert_eq!(job.initial_gain(), [0, 125]);
        job.clear();
        assert_eq!(job.initial_gain(), [0, 125]);
        job.choose_source(0, None);
        assert_eq!(job.initial_gain(), [125]);
        job.choose_source(0, Some(Source::Mic(String::new())));
        assert_eq!(job.initial_gain(), [100, 125]);
        assert!(Project::new(Mode::File).initial_gain().is_empty());
    }

    #[test]
    fn microphone_power_restores_the_endpoint_without_changing_other_lanes() {
        let mut job = Project::new(Mode::Record);
        let usb = Some(Source::Mic("USB endpoint".into()));
        job.choose_source(0, usb.clone());
        job.choose_source(1, Some(Source::Speakers));
        job.mix(1, 120, false);
        job.toggle_microphone();
        assert_eq!(job.source[0], None);
        assert_eq!(job.initial_gain(), [120]);
        job.toggle_microphone();
        assert_eq!(job.source[0], usb);
        assert_eq!(job.initial_gain(), [100, 120]);

        // Off in the picker and the power button share one per-project choice.
        job.choose_source(0, None);
        job.clear();
        job.toggle_microphone();
        assert_eq!(job.source[0], usb);
        job.choose_source(0, Some(Source::Mic(String::new())));
        job.toggle_microphone();
        job.toggle_microphone();
        assert_eq!(job.source[0], Some(Source::Mic(String::new())));
    }

    #[test]
    fn tray_stop_is_only_available_for_stoppable_work() {
        let mut job = Project::new(Mode::File);
        let (_tx, rx) = mpsc::channel();
        job.save = Some(rx);
        assert!(job.busy());
        assert!(!job.can_stop());
        job.save = None;
        job.running = true;
        assert!(job.can_stop());
        job.stop();
        assert!(job.busy());
        assert!(!job.can_stop());
    }

    #[test]
    fn single_stream_keeps_manual_language_and_only_complete_imports_offer_playback() {
        let mut job = Project::new(Mode::File);
        let (tx, rx) = mpsc::channel();
        job.languages[0] = 0;
        job.media.pending = Some(rx);
        tx.send(Ok(vec![MediaTrack {
            id: 9,
            label: "Audio".into(),
            language: Some("en"),
        }]))
        .unwrap();
        assert!(job.poll_media());
        assert_eq!(job.media.chosen().unwrap().id, 9);
        assert_eq!(SPEECH_LANGUAGES[job.languages[0]], "ru");
        assert_eq!(
            job.fallback_language(&[Track {
                name: "A".into(),
                language: "ru".into()
            }]),
            None
        );
        job.state.duration_ms = 100;
        job.state.done = true;
        assert!(!job.reviewable());
        job.state.progress = Some(100);
        assert!(job.reviewable());
    }
    #[test]
    fn media_selection_keeps_container_ids_and_clears_after_lock() {
        let mut job = Project::new(Mode::File);
        job.languages[0] = AUTO_INDEX;
        job.file = Some("recording.mkv".into());
        job.media.tracks = vec![
            MediaTrack {
                id: 5,
                label: "A".into(),
                language: Some("ru"),
            },
            MediaTrack {
                id: 17,
                label: "B".into(),
                language: Some("en"),
            },
        ];
        assert!(!job.can_import());
        job.choose_track(Some(1));
        assert!(job.can_import());
        assert_eq!(job.media.chosen().unwrap().id, 17);
        let tracks = [Track {
            name: "A".into(),
            language: "auto".into(),
        }];
        assert_eq!(job.import_language(), AUTO_INDEX);
        assert_eq!(
            job.fallback_language(&tracks),
            Some(SpokenLanguage::English)
        );
        job.choose_track(Some(0));
        assert_eq!(job.import_language(), AUTO_INDEX);
        assert_eq!(
            job.fallback_language(&tracks),
            Some(SpokenLanguage::Russian)
        );
        job.suspend();
        assert!(job.media.tracks.is_empty());
        assert!(!job.can_import());
    }
    #[test]
    fn subtitle_choice_never_leaks_into_audio_imports() {
        let mut job = Project::new(Mode::File);
        job.choose_import_language(AUTO_INDEX);
        assert!(job.select_file("input.srt".into()));
        assert!(job.screen(FILE).subtitle);
        job.choose_import_language(1);
        job.choose_import_language(AUTO_INDEX);
        assert_eq!(job.import_language(), 1);
        assert!(job.select_file("input.dicktator".into()));
        assert_eq!(job.import_language(), AUTO_INDEX);
        assert!(job.select_file("input.vtt".into()));
        assert_eq!(job.import_language(), 1);
        job.suspend();
        assert_eq!(job.import_language(), AUTO_INDEX);
    }
    #[test]
    fn pausing_applies_a_pending_draft_change_and_clears_levels_immediately() {
        // Drive the real pause path without opening a device or writing audio.
        let mut job = Project::new(Mode::Live);
        job.tracks.push(Track {
            name: "Input".into(),
            language: "ru".into(),
        });
        let config = Config {
            mode: job.mode,
            tracks: job.tracks.clone(),
            translate: false,
            input: None,
            audio_track: None,
            fallback_language: None,
            initial_gain: vec![],
            output: None,
            text: String::new(),
        };
        let studio = Studio::start(config, crate::recognition::assets().unwrap()).unwrap();
        let (session, ready) = Session::pending();
        assert!(ready.send(Ok(Arc::new(studio))).is_ok());
        job.session = Some(session);
        job.running = true;
        job.tick();

        // The UI still has a draft that the core has already withdrawn.
        job.state.meters[0].draft = "old".into();
        job.state.meters[0].translated = "старый".into();
        job.result = Transcript::from_cues(job.mode, &job.tracks, &[], &job.state.meters);
        job.signal.levels[0] = 70;
        assert!(!job.result.plain.is_empty());
        job.pause();
        assert!(job.state.paused && job.signal.paused);
        assert_eq!(job.signal.levels, [0; 3]);
        assert!(job.result.plain.is_empty());
        job.pause();
        assert!(!job.state.paused && !job.signal.paused);
    }

    #[test]
    fn a_missing_translation_does_not_hide_audio_errors_or_interrupt_the_session() {
        for (page, mode) in [
            (LIVE, Mode::Live),
            (RECORD, Mode::Record),
            (FILE, Mode::File),
        ] {
            let mut job = Project::new(mode);
            job.running = true;
            job.state.count = 2;
            assert!(!job.screen(page).message);
            let status = job.status();
            job.state.translation_issue = Some("Проверь модели перевода.");
            let warning = tr(
                "Часть фраз без перевода. Проверь модели.",
                "Some phrases lack a translation. Check the models.",
            );
            assert!(job.screen(page).message);
            assert_eq!(job.message(), warning);
            assert_eq!(job.status(), status);
            job.running = false;
            job.state.done = true;
            assert!(job.screen(page).export);
            assert_eq!(job.status(), tr("Готово", "Done"));
            assert_eq!(job.message(), warning);
            job.notice = "Audio disconnected".into();
            assert_eq!(job.message(), "Audio disconnected");
            job.playback_error = "Playback stopped".into();
            assert_eq!(job.message(), "Playback stopped");
            job.clear();
            assert!(!job.screen(page).message);
        }
    }

    #[test]
    fn capture_notices_name_missing_tracks_and_respect_intentional_mute() {
        use dicktator_core::studio::Meter;
        let mut job = Project::new(Mode::Live);
        job.tracks = ["Mic", "Call", "Player"]
            .map(|name| Track {
                name: name.into(),
                language: "auto".into(),
            })
            .into();
        job.state.count = 1;
        job.state.meters = vec![Meter::default(); 3];
        job.state.meters[0].active = true;
        job.state.meters[1].active = true;
        job.state.meters[1].issue = Some(TrackIssue::Unrecognized);
        job.state.meters[2].issue = Some(TrackIssue::Silent);
        assert_eq!(
            job.completion_notice().as_deref(),
            Some(tr(
                "Речь не распознана · Call  /  Без звука · Player",
                "No speech recognized · Call  /  No audio · Player"
            ))
        );
        job.mode = Mode::File;
        assert_eq!(job.completion_notice(), None);
        job.mode = Mode::Record;
        job.state.meters[1].issue = None;
        job.state.meters[2].issue = Some(TrackIssue::Muted);
        assert_eq!(job.completion_notice(), None);
        job.state.count = 0;
        for meter in &mut job.state.meters {
            meter.active = false;
            meter.issue = Some(TrackIssue::Muted);
        }
        assert_eq!(
            job.completion_notice().as_deref(),
            Some(tr("Все дорожки заглушены.", "All tracks were muted."))
        );
        job.state.meters[0].issue = Some(TrackIssue::Silent);
        assert_eq!(
            job.completion_notice().as_deref(),
            Some(tr(
                "Нет звука. Проверь источник и разрешения.",
                "No audio. Check the source and permissions."
            ))
        );
    }

    #[test]
    fn detected_languages_follow_enabled_lanes_only() {
        let mut job = Project::new(Mode::Live);
        job.source = [None, Some(Source::Speakers), None];
        job.languages = [AUTO_INDEX; 3];
        job.running = true;
        job.state.meters = vec![dicktator_core::studio::Meter {
            language: Some(SpokenLanguage::English),
            ..Default::default()
        }];
        assert_eq!(job.lane_language(0), AUTO_INDEX);
        assert_eq!(job.lane_language(1), 1);
        job.state.meters[0].language = Some(SpokenLanguage::Russian);
        assert_eq!(job.lane_language(1), 0);
        job.running = false;
        assert_eq!(job.lane_language(1), AUTO_INDEX);
    }
    use dicktator_core::studio::Cue;
    #[test]
    fn elapsed_time_does_not_wrap_at_one_hour() {
        assert_eq!(timestamp(3_661_999), "01:01:01");
        assert_eq!(timestamp(360_000_001), "100:00:00");
    }
    #[test]
    fn transcript_preserves_timestamp_and_both_languages() {
        let cues = [Cue {
            language: None,
            start: 3020,
            end: 4999,
            track: 0,
            original: "Hi".into(),
            translated: "Привет".into(),
        }];
        let tracks = [
            Track {
                name: "One".into(),
                language: "en".into(),
            },
            Track {
                name: "Two".into(),
                language: "ru".into(),
            },
        ];
        assert_eq!(
            Transcript::from_cues(Mode::Live, &tracks, &cues, &[]).plain,
            "00:00:03\tOne\nHi\nПривет"
        );
        assert_eq!(
            Transcript::from_cues(Mode::Text, &tracks[..1], &cues, &[]).plain,
            "Привет"
        );
    }
}
