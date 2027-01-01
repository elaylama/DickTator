//! One bounded, local session. Platform audio adapters own their capture
//! objects. The writer owns WAV handles, the speech worker owns all ML state.
mod archive;
mod audio;
#[cfg(feature = "c-api")]
mod bridge;
mod capture_time;
mod document;
mod export;
mod gain;
mod models;
mod playback;
mod record;
mod recovery;
mod revision;
mod speech;
mod subtitles;
mod suggestions;
mod waveform;

pub use archive::{Restored, is_project};
pub use audio::stereo::StereoSpeech;
pub use audio::{MediaTrack, audio_tracks};
pub use export::AudioExport;
pub use models::SpeechModel;
pub(crate) use models::pinned;
pub use playback::Playback;
pub use revision::Correction;
pub use subtitles::is_subtitle;
pub use suggestions::{Suggestion, SuggestionJob, SuggestionStatus};
pub use waveform::Waveform;

use crate::LANGUAGES;
use gain::Gain;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;
pub const AUTO: &str = "auto";

/// The language of an automatically identified cue. An enum leaves the
/// 50,000-row editor free of per-row language strings and allocations.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum SpokenLanguage {
    #[serde(rename = "ru")]
    Russian,
    #[serde(rename = "en")]
    English,
}

impl SpokenLanguage {
    fn from_code(language: &str) -> Result<Self> {
        match language {
            "ru" => Ok(Self::Russian),
            "en" => Ok(Self::English),
            _ => Err("Выбери язык речи"),
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Russian => "ru",
            Self::English => "en",
        }
    }
}

const STOPPED: &str = "Обработка отменена";
pub(crate) const MODEL: &str = "Не удалось открыть модели распознавания";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Record,
    Live,
    File,
    Text,
}

impl Mode {
    pub fn streams(self) -> bool {
        matches!(self, Self::Record | Self::Live)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Track {
    pub name: String,
    pub language: String,
}

impl Track {
    fn validate(&self) -> Result<()> {
        if self.language != AUTO && !LANGUAGES.contains(&self.language.as_str()) {
            return Err("Выбери язык речи");
        }
        if self.name.trim().is_empty() || self.name.chars().any(char::is_control) {
            return Err("Проверь название источника");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub mode: Mode,
    pub tracks: Vec<Track>,
    /// A weak hint for the first ambiguous utterance only. Never persisted
    /// as the language of a recording or used to choose the display locale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_language: Option<SpokenLanguage>,
    /// One value per active input, in track order. Zero starts muted.
    #[serde(default)]
    pub initial_gain: Vec<u16>,
    pub translate: bool,
    pub input: Option<PathBuf>,
    #[serde(default)]
    pub audio_track: Option<u32>,
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub text: String,
}

impl Config {
    /// Capture adapters can reject invalid settings before starting devices.
    /// Session startup still validates every caller, including file imports.
    pub fn validate(&self) -> Result<()> {
        if self.tracks.is_empty()
            || self.tracks.len() > 4
            || (!self.mode.streams() && self.tracks.len() != 1)
        {
            return Err("Выбери источник звука");
        }
        let speech = self.mode.streams()
            || self.mode == Mode::File && !self.input.as_deref().is_some_and(is_subtitle);
        for track in &self.tracks {
            track.validate()?;
            if track.language == AUTO && !speech {
                return Err("Выбери русский или английский язык");
            }
        }
        if !self.initial_gain.is_empty()
            && (!self.mode.streams()
                || self.initial_gain.len() != self.tracks.len()
                || self.initial_gain.iter().any(|&percent| percent > 200))
        {
            return Err("Проверь уровни записи.");
        }
        if self.audio_track.is_some()
            && (self.mode != Mode::File
                || self
                    .input
                    .as_deref()
                    .is_some_and(|p| is_subtitle(p) || is_project(p)))
        {
            return Err("Выбор дорожки доступен только для медиафайла.");
        }
        match self.mode {
            Mode::Record if self.output.as_deref().is_none_or(|p| !p.is_absolute()) => {
                Err("Выбери папку для записи")
            }
            Mode::File if self.input.as_deref().is_none_or(|p| !p.is_file()) => {
                Err("Выбери аудиофайл")
            }
            Mode::Text if self.text.trim().is_empty() => Err("Введи текст для перевода"),
            _ => Ok(()),
        }
    }
}

pub struct Assets {
    pub speech: SpeechModel,
    pub translations: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
pub struct Cue {
    pub track: usize,
    /// Only auto tracks include a language per cue. Manual projects keep
    /// their original JSON layout and use the explicit track language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<SpokenLanguage>,
    pub start: u64,
    pub end: u64,
    pub original: String,
    pub translated: String,
}

impl Cue {
    pub fn source_language<'a>(&self, track: &'a Track) -> &'a str {
        match self.language {
            Some(detected) => detected.code(),
            None => &track.language,
        }
    }
}

// The original row number is the identity, even for identical overlapping
// subtitles. Search must not merge them or reassign edits to the first one.
fn matching_indices(cues: &[Cue], query: &str) -> Vec<usize> {
    let normalize = |value: &str| value.to_lowercase().replace('ё', "е");
    let query = normalize(query.trim());
    if query.is_empty() {
        return (0..cues.len()).collect();
    }
    cues.iter()
        .enumerate()
        .filter(|(_, cue)| {
            normalize(&cue.original).contains(&query) || normalize(&cue.translated).contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

// A user-triggered jump returns a row in the current search results. There
// is no text cloning or per-playback-tick scan. Cues can overlap, start at
// the same time, or be imported out of order.
fn nearest_row(
    cues: &[Cue],
    at: u64,
    solo: Option<usize>,
    matches: Option<&[usize]>,
) -> Option<usize> {
    let count = matches.map_or(cues.len(), <[usize]>::len);
    (0..count)
        .filter_map(|row| {
            let cue = cues.get(matches.map_or(row, |indices| indices[row]))?;
            if solo.is_some_and(|track| track != cue.track) {
                return None;
            }
            // Prefer a voice still speaking over one that just ended. During
            // a gap, break equal distances in favour of the upcoming cue.
            let rank = if at < cue.start {
                (1, cue.start - at, false, 0)
            } else if at < cue.end {
                (0, at - cue.start, false, 0)
            } else {
                (1, at - cue.end, true, at - cue.start)
            };
            Some((rank, row))
        })
        .min()
        .map(|(_, row)| row)
}

fn filtered(cues: &[Cue], query: &str) -> Vec<Cue> {
    if query.trim().is_empty() {
        return cues.to_vec();
    }
    matching_indices(cues, query)
        .into_iter()
        .map(|i| cues[i].clone())
        .collect()
}

/// Final capture feedback. An input can carry audio but produce no words.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackIssue {
    Muted,
    Silent,
    Unrecognized,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Meter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<TrackIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<SpokenLanguage>,
    pub level: u8,
    pub active: bool,
    // A delayed final translation gets a short reading window on the
    // capture clock. It never moves the corresponding cue in a project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption_until_ms: Option<u64>,
    pub draft: String,
    pub translated: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub loading: bool,
    pub paused: bool,
    pub finishing: bool,
    pub done: bool,
    pub duration_ms: u64,
    pub progress: Option<u8>,
    pub meters: Vec<Meter>,
    pub recent: Vec<Cue>,
    pub count: usize,
    pub folder: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub has_translation: bool,
    /// First failed translation model for a committed Auto phrase. Recognition
    /// and the other direction continue independently of this warning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation_issue: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored: Option<Restored>,
    pub error: String,
}

#[derive(Default)]
struct State {
    view: Snapshot,
    cues: Vec<Cue>,
}

impl State {
    fn commit(&mut self, cue: Cue) {
        self.view.has_translation |= !cue.translated.is_empty();
        self.view.count += 1;
        if self.view.recent.len() == 12 {
            self.view.recent.remove(0);
        }
        self.view.recent.push(cue.clone());
        self.cues.push(cue);
    }

    // A final ASR replacement or a successful revision can fill all gaps.
    fn refresh_translation_status(&mut self) {
        self.view.has_translation = self.cues.iter().any(|c| !c.translated.is_empty());
        if self.view.translation_issue.is_some()
            && self.cues.iter().all(|c| !c.translated.is_empty())
        {
            self.view.translation_issue = None;
        }
    }

    // "recent" only holds the last 12 cues. Check the final transcript once,
    // after all draft replacements, including for a source that spoke early.
    fn report_empty_tracks(&mut self, muted: &[bool]) {
        for (index, meter) in self.view.meters.iter_mut().enumerate() {
            meter.issue = if self
                .cues
                .iter()
                .any(|c| c.track == index && !c.original.trim().is_empty())
            {
                None
            } else if muted.get(index) == Some(&true) {
                Some(TrackIssue::Muted)
            } else if meter.active {
                Some(TrackIssue::Unrecognized)
            } else {
                Some(TrackIssue::Silent)
            };
        }
    }
}

struct PacketTime {
    age: Option<Duration>,
    max_delay: Duration,
    estimated: bool,
}

struct Clock {
    start: Option<Instant>,
    end: Option<Arc<OnceLock<Instant>>>,
    before: Duration,
    history: capture_time::History,
    gains: Vec<Gain>,
}

impl Clock {
    fn muted_throughout(&self, initial: &[u16]) -> Vec<bool> {
        // Every transition out of mute sets audible_from, even if the
        // user mutes the same track again before pressing Stop.
        initial
            .iter()
            .zip(&self.gains)
            .map(|(&start, gain)| start == 0 && gain.last_unmute().is_none())
            .collect()
    }
    fn cutoff(&self) -> Option<Instant> {
        self.end.as_ref()?.get().copied()
    }
    fn duration(&self) -> Duration {
        self.before
            + self.start.map_or(Duration::ZERO, |start| {
                self.cutoff()
                    .unwrap_or_else(Instant::now)
                    .saturating_duration_since(start)
            })
    }
    // The device timestamp belongs to the first frame, not to the callback.
    // Reject buffered frames from before the current start/resume boundary.
    fn placement(
        &self,
        elapsed: Duration,
        age: Option<Duration>,
        rate: u32,
        frames: usize,
    ) -> (usize, Duration, Option<Duration>) {
        let now = self.before + elapsed;
        let span = Duration::from_secs_f64(frames as f64 / f64::from(rate));
        let first = Self::valid_age(age, span);
        // Some drivers occasionally omit timestamps. On resume only keep
        // complete frames that can fit after the pause, even in that case.
        // An untimed initial feed can also come from an offline PCM fixture.
        let age = match (first, self.before.is_zero()) {
            (None, true) => return (0, now, None),
            (Some(age), true) => age,
            (age, false) => age.unwrap_or(span).max(span),
        };
        let skip = (age.saturating_sub(elapsed).as_nanos() * u128::from(rate))
            .div_ceil(1_000_000_000)
            .min(frames as u128) as usize;
        // Keep the original device end for the mixer. Moving an early
        // packet back to the resume or stop boundary for file placement
        // must not make any of its muted frames audible again.
        let end = |age| (now + span).saturating_sub(age);
        (skip, end(age), first.map(end))
    }
}

struct Control {
    restore_waveform: std::sync::Once,
    waveform: OnceLock<Arc<Waveform>>,
    state: Mutex<State>,
    clock: Mutex<Clock>,
    stop: AtomicBool,
    media: OnceLock<audio::SeekIndex>,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn time(&self) -> MutexGuard<'_, Clock> {
        self.clock.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn stop(&self) {
        let mut clock = self.time();
        if !self.stop.swap(true, Ordering::AcqRel) {
            // No more input will be accepted. Freeze time without opening
            // a late-delivery window for an already stopped session.
            clock.before = clock.duration();
            clock.start = None;
        }
    }
}

pub struct Studio {
    control: Arc<Control>,
    revision_gate: Mutex<()>,
    tx: SyncSender<record::Input>,
    mode: Mode,
    tracks: Vec<Track>,
    input: Option<PathBuf>,
}

impl Studio {
    pub fn start(config: Config, assets: Assets) -> Result<Self> {
        Self::start_with_origin(config, assets, Instant::now())
    }

    /// For drivers that queue packets during startup, use the instant just
    /// before the first device started. This preserves the first frames while
    /// allowing all devices to start before any recording files are created.
    pub fn start_with_origin(config: Config, assets: Assets, origin: Instant) -> Result<Self> {
        Self::start_with_input_clock(config, assets, origin, None)
    }

    /// Freeze the recording timeline at the user's stop request, independently
    /// of device shutdown. The driver limits each packet to frames before
    /// this same instant, drains those frames, then calls stop() as usual.
    pub fn start_with_input_clock(
        config: Config,
        assets: Assets,
        origin: Instant,
        end: Option<Arc<OnceLock<Instant>>>,
    ) -> Result<Self> {
        config.validate()?;
        if config.mode == Mode::File
            && let Some(file) = config.input.as_deref().filter(|p| is_project(p))
        {
            return Self::open_project(file);
        }
        let state = State {
            view: Snapshot {
                loading: true,
                meters: vec![Meter::default(); config.tracks.len()],
                ..Default::default()
            },
            cues: Vec::new(),
        };
        let control = Arc::new(Control {
            restore_waveform: std::sync::Once::new(),
            waveform: OnceLock::new(),
            state: Mutex::new(state),
            media: OnceLock::new(),
            stop: AtomicBool::new(false),
            clock: Mutex::new(Clock {
                start: Some(origin),
                end,
                before: Duration::ZERO,
                history: Default::default(),
                gains: (0..config.tracks.len())
                    .map(|i| Gain::new(config.initial_gain.get(i).copied().unwrap_or(100)))
                    .collect(),
            }),
        });
        let (tx, rx) = mpsc::sync_channel(512);
        let mode = config.mode;
        let input = config.input.clone().filter(|path| !is_subtitle(path));
        let tracks = config.tracks.clone();
        let worker = control.clone();
        thread::Builder::new()
            .name("studio".into())
            .spawn(move || {
                let mut recovery = recovery::Recovery::default();
                let outcome = speech::run(&config, assets, &worker, rx, &mut recovery);
                worker.waveform.get_or_init(Arc::default);
                worker.stop();
                let muted = worker.time().muted_throughout(&config.initial_gain);
                let mut state = worker.lock();
                if let Err(error) = outcome
                    && state.view.error.is_empty()
                {
                    state.view.error = error.into();
                }
                state.cues.sort_by_key(|cue| (cue.start, cue.track));
                state.view.recent = state.cues[state.cues.len().saturating_sub(12)..].to_vec();
                state.refresh_translation_status();
                if mode == Mode::Record
                    && let Some(dir) = state.view.folder.clone()
                {
                    // A slow destination must not block status polls or the stop button.
                    let cues = state.cues.clone();
                    let duration_ms = state.view.duration_ms;
                    drop(state);
                    // A format change or a full disk can stop the writer before
                    // its final padding pass. Reopen the actual WAV headers even
                    // when this happened before the first checkpoint.
                    let interrupted = outcome.is_err();
                    let duration = if interrupted {
                        let elapsed = worker.time().duration().as_millis() as u64;
                        recovery::duration(&dir, config.tracks.len(), duration_ms.max(elapsed))
                    } else {
                        Some(duration_ms)
                    };
                    let duration_ms = duration.unwrap_or(duration_ms);
                    let result = export::save_result(
                        &dir,
                        mode,
                        &config.tracks,
                        &cues,
                        duration_ms,
                        interrupted,
                    );
                    if result.is_ok() && duration.is_some() {
                        recovery.clear();
                    }
                    state = worker.lock();
                    if interrupted {
                        state.view.duration_ms = duration_ms;
                        state.view.restored = Some(Restored {
                            audio: duration.is_some(),
                            recovery: true,
                            tracks: config.tracks.clone(),
                        });
                    }
                    if let Err(error) = result {
                        state.view.error = error.into();
                    }
                }
                if mode.streams() && state.view.error.is_empty() {
                    state.report_empty_tracks(&muted);
                }
                for m in &mut state.view.meters {
                    m.level = 0;
                    m.draft.clear();
                    m.translated.clear();
                }
                state.view.loading = false;
                state.view.done = true;
            })
            .map_err(|_| "Не удалось запустить обработку")?;
        Ok(Self {
            control,
            revision_gate: Mutex::new(()),
            tx,
            mode,
            tracks,
            input,
        })
    }

    /// Software gain for a single source, applied to both the recording and
    /// recognition. A mute keeps the timebase and queues only silence. We
    /// never change the microphone, speaker or other application's volume.
    pub fn set_gain(&self, track: usize, percent: u16) -> bool {
        let mut clock = self.control.time();
        if !self.mode.streams() || self.stopping() || clock.cutoff().is_some() || percent > 200 {
            return false;
        }
        let now = clock.duration();
        let Some(gain) = clock.gains.get_mut(track) else {
            return false;
        };
        gain.set(percent, now);
        true
    }

    /// Input is normalized interleaved float PCM. Never block the platform
    /// capture queue on inference or file writes. Dropped audio is an error.
    pub fn feed(&self, track: usize, rate: u32, channels: usize, samples: &[f32]) -> bool {
        self.feed_timed(track, rate, channels, samples, None)
    }

    /// Age of the first frame on the device's monotonic clock. When an
    /// endpoint has no trustworthy timestamp, retain the arrival-time path.
    pub fn feed_timed(
        &self,
        track: usize,
        rate: u32,
        channels: usize,
        samples: &[f32],
        age: Option<Duration>,
    ) -> bool {
        self.feed_device(track, rate, channels, samples, age, Duration::ZERO)
    }

    /// A driver can queue several packets without a timestamp. A positive
    /// delay bounds the age of the oldest possible frame of such a packet.
    /// Check it together with Pause and Mute under the same capture lock.
    /// Zero means a synchronous feed. MAX means there is no safe bound.
    pub fn feed_device(
        &self,
        track: usize,
        rate: u32,
        channels: usize,
        samples: &[f32],
        age: Option<Duration>,
        max_delay: Duration,
    ) -> bool {
        self.feed_input(
            track,
            rate,
            channels,
            samples,
            PacketTime {
                age,
                max_delay,
                estimated: false,
            },
        )
    }

    fn feed_input(
        &self,
        track: usize,
        rate: u32,
        channels: usize,
        samples: &[f32],
        time: PacketTime,
    ) -> bool {
        let PacketTime {
            age,
            max_delay,
            estimated,
        } = time;
        if self.stopping() {
            return false;
        }
        if track >= self.tracks.len()
            || !(1..=2).contains(&channels)
            || !(8000..=192000).contains(&rate)
            || !samples.len().is_multiple_of(channels)
            || samples.len() > 65536
        {
            self.fail(audio::FORMAT);
            return false;
        }
        // The supplied age was measured just before this call. Waiting on
        // another input's clock lock must not shift the buffer across Pause.
        let now = Instant::now();
        let clock = self.control.time();
        if self.stopping() {
            return false;
        }
        let current = clock.before
            + clock
                .start
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start));
        if !samples.is_empty() {
            if age.is_some_and(|age| age > capture_time::MAX_AGE) {
                drop(clock);
                self.fail("Не удалось записать звук вовремя");
                return false;
            }
            if estimated || (!max_delay.is_zero() && clock.start.is_some()) {
                let span =
                    Duration::from_secs_f64((samples.len() / channels) as f64 / f64::from(rate));
                let delay = if estimated {
                    // A callback time still positions the packet across FIFO
                    // delays, but does not include hardware queue delay. Keep
                    // two extra buffers (at least 400 ms) after resume/unmute.
                    age.unwrap_or(span).max(span) + (span * 2).max(Duration::from_millis(400))
                } else {
                    max_delay.max(span)
                };
                if (estimated || Clock::valid_age(age, span).is_none())
                    && !clock.allows_untimed(track, current, delay)
                {
                    drop(clock);
                    if delay == Duration::MAX {
                        self.fail("Не удалось записать звук вовремя");
                        return false;
                    }
                    // A later packet or the stop will pad this gap with silence.
                    return true;
                }
            }
        }
        let ok = clock.deliver(
            now,
            age,
            rate,
            samples.len() / channels,
            |range, end, device_end| {
                self.tx
                    .try_send(record::Input::Audio(record::Packet {
                        track,
                        rate,
                        channels,
                        end,
                        timed: device_end.is_some(),
                        samples: clock.gains[track].render(
                            &samples[range.start * channels..range.end * channels],
                            channels,
                            rate,
                            end.min(current),
                            device_end,
                        ),
                    }))
                    .is_ok()
            },
        );
        drop(clock);
        if !ok && !self.stopping() {
            self.fail("Не удалось записать звук вовремя");
        }
        ok
    }

    /// Advance an idle endpoint after its driver queue and all preceding PCM
    /// have drained. The caller accounts for any in-flight hardware buffer.
    /// A missed marker is harmless: the next packet or Stop closes the gap.
    pub fn confirm_idle(&self, track: usize, through: Instant) {
        if !self.mode.streams() || track >= self.tracks.len() {
            return;
        }
        let clock = self.control.time();
        let Some(start) = clock.start else { return };
        if self.stopping()
            || clock.cutoff().is_some()
            || through <= start
            || through > Instant::now()
        {
            return;
        }
        let through = clock.before + through.duration_since(start);
        let _ = self.tx.try_send(record::Input::Idle { track, through });
    }

    pub fn pause(&self, paused: bool) {
        if !self.mode.streams() {
            return;
        }
        let mut clock = self.control.time();
        if !self.stopping() && clock.cutoff().is_none() {
            clock.set_paused(paused);
        }
    }
    pub fn stopping(&self) -> bool {
        self.control.stopped()
    }
    pub fn stop(&self) {
        self.control.stop();
    }
    pub fn fail(&self, error: &str) {
        self.stop();
        let mut state = self.control.lock();
        if state.view.error.is_empty() {
            state.view.error = error.into();
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        let mut view = self.control.lock().view.clone();
        let clock = self.control.time();
        view.finishing = self.stopping() && !view.done;
        if self.mode.streams() && view.restored.is_none() {
            view.duration_ms = view.duration_ms.max(clock.duration().as_millis() as u64);
            view.paused = clock.start.is_none() && !self.stopping();
        }
        view
    }

    pub fn text(&self, translated: bool) -> String {
        let state = self.control.lock();
        if self.mode == Mode::Text {
            document::text(&state.cues, translated)
        } else {
            let language = if translated {
                export::Language::Translation
            } else {
                export::Language::Original
            };
            export::text(&state.cues, &self.tracks, language, false)
        }
    }
    pub fn cues(&self) -> Vec<Cue> {
        self.control.lock().cues.clone()
    }
    pub fn cues_matching(&self, query: &str) -> Vec<Cue> {
        filtered(&self.control.lock().cues, query)
    }
    pub fn cue_indices(&self, query: &str) -> Vec<usize> {
        matching_indices(&self.control.lock().cues, query)
    }
    /// Locate a row relative to the optional search result, before pagination.
    pub fn nearest_row(
        &self,
        at: u64,
        solo: Option<usize>,
        matches: Option<&[usize]>,
    ) -> Option<usize> {
        nearest_row(&self.control.lock().cues, at, solo, matches)
    }
    /// Read just the visible rows of a finished transcript.
    pub fn cues_at(&self, indices: impl IntoIterator<Item = usize>) -> Vec<Cue> {
        let state = self.control.lock();
        indices
            .into_iter()
            .filter_map(|i| state.cues.get(i).cloned())
            .collect()
    }
    pub fn export(&self, parent: &Path) -> Result<PathBuf> {
        let state = self.control.lock();
        if !state.view.done || state.cues.is_empty() {
            return Err("Нет готового текста");
        }
        let cues = state.cues.clone();
        let duration_ms = state.view.duration_ms;
        drop(state);
        let folder = export::create_folder(parent)?;
        let mode = if self.mode == Mode::Record {
            Mode::File
        } else {
            self.mode
        };
        export::save(&folder, mode, &self.tracks, &cues, duration_ms)?;
        if self.mode != Mode::Record {
            self.control.lock().view.folder = Some(folder.clone());
        }
        Ok(folder)
    }
}
impl Drop for Studio {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_track_feedback_uses_final_words_and_distinguishes_mute_from_silence() {
        let mut state = State::default();
        state.view.meters = vec![Meter::default(); 4];
        state.view.meters[0].active = true;
        state.view.meters[1].active = true;
        state.commit(Cue {
            track: 0,
            original: "First.".into(),
            ..Cue::default()
        });
        for _ in 0..13 {
            state.commit(Cue {
                track: 1,
                original: "Next.".into(),
                ..Cue::default()
            });
        }
        assert!(state.view.recent.iter().all(|c| c.track == 1));
        let mut clock = Clock {
            start: None,
            end: None,
            before: Duration::ZERO,
            history: Default::default(),
            gains: [100, 100, 0, 0].map(Gain::new).into(),
        };
        clock.gains[2].set(100, Duration::from_secs(1));
        clock.gains[2].set(0, Duration::from_secs(2));
        let muted = clock.muted_throughout(&[100, 100, 0, 0]);
        state.report_empty_tracks(&muted);
        let issues = |s: &State| s.view.meters.iter().map(|m| m.issue).collect::<Vec<_>>();
        assert_eq!(
            issues(&state),
            [
                None,
                None,
                Some(TrackIssue::Silent),
                Some(TrackIssue::Muted)
            ]
        );

        // Simulate a decoder retracting its only cue during the last pass.
        state.cues.retain(|c| c.track != 0);
        state.report_empty_tracks(&muted);
        assert_eq!(state.view.meters[0].issue, Some(TrackIssue::Unrecognized));
        let json = serde_json::to_value(&state.view).unwrap();
        assert_eq!(json["meters"][0]["issue"], "unrecognized");
        assert!(json["meters"][1].get("issue").is_none());
    }

    #[test]
    fn locate_respects_overlaps_boundaries_silences_tracks_and_filtered_row_numbers() {
        let cue = |track, start, end| Cue {
            track,
            start,
            end,
            ..Cue::default()
        };
        let cues = [
            cue(0, 5_000, 12_000),
            cue(1, 7_000, 8_000),
            cue(1, 7_000, 8_000),
            cue(1, 16_000, 17_000),
            cue(0, 1_000, 2_000),
        ];
        let row = |ms, solo, matches: Option<&[usize]>| nearest_row(&cues, ms, solo, matches);
        assert_eq!(row(0, None, None), Some(4));
        assert_eq!(row(7_000, None, None), Some(1));
        assert_eq!(row(7_200, Some(0), None), Some(0));
        assert_eq!(row(8_000, None, None), Some(0));
        assert_eq!(row(12_300, None, None), Some(0));
        assert_eq!(row(14_000, None, None), Some(3));
        assert_eq!(row(u64::MAX, None, None), Some(3));
        assert_eq!(row(7_500, Some(1), Some(&[0, 2, 4])), Some(1));
        assert_eq!(row(16_300, None, Some(&[0, 1, 3])), Some(2));
        assert_eq!(row(16_300, Some(1), Some(&[0, 4])), None);
        assert_eq!(row(7_300, None, Some(&[])), None);
        assert_eq!(row(7_300, None, Some(&[usize::MAX])), None);
        assert_eq!(nearest_row(&[], 0, None, None), None);
    }

    #[test]
    fn only_speech_sources_accept_acoustic_detection() {
        let mut config = Config {
            mode: Mode::Text,
            tracks: vec![Track {
                name: "Input".into(),
                language: AUTO.into(),
            }],
            fallback_language: Some(SpokenLanguage::Russian),
            initial_gain: vec![],
            translate: true,
            input: None,
            output: None,
            audio_track: None,
            text: "Good morning!".into(),
        };
        assert!(config.validate().is_err());
        config.mode = Mode::Live;
        assert!(config.validate().is_ok());
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        config.mode = Mode::File;
        for file in ["test.srt", "test.VTT", "test.wav", "test.mkv"] {
            let path = dir.join(file);
            std::fs::write(&path, "").unwrap();
            let speech = !is_subtitle(&path);
            config.input = Some(path);
            config.tracks[0].language = AUTO.into();
            assert_eq!(config.validate().is_ok(), speech, "{file}");
            config.tracks[0].language = "en".into();
            assert!(config.validate().is_ok());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn search_keeps_original_timeline_and_accepts_both_languages() {
        let cues = [
            Cue {
                language: None,
                track: 0,
                start: 500,
                end: 1_900,
                original: "Как дела?".into(),
                translated: "How are you?".into(),
            },
            Cue {
                language: None,
                track: 1,
                start: 8_000,
                end: 11_000,
                original: "Everything is fine.".into(),
                translated: "Всё хорошо.".into(),
            },
        ];
        assert_eq!(filtered(&cues, "  "), cues);
        for query in ["все", " ВСЁ ", "thing IS"] {
            assert_eq!(filtered(&cues, query), cues[1..]);
        }
        assert!(filtered(&cues, "missing").is_empty());
        let repeats = [cues[0].clone(), cues[1].clone(), cues[1].clone()];
        assert_eq!(matching_indices(&repeats, "все"), [1, 2]);
        assert_eq!(matching_indices(&repeats, "THING"), [1, 2]);
        assert_eq!(matching_indices(&repeats, " "), [0, 1, 2]);
    }

    fn recording(dir: &Path) -> (Config, Assets) {
        (
            Config {
                mode: Mode::Record,
                tracks: vec![Track {
                    name: "Test".into(),
                    language: "en".into(),
                }],
                translate: false,
                text: String::new(),
                input: None,
                output: Some(dir.to_owned()),
                audio_track: None,
                fallback_language: None,
                initial_gain: vec![],
            },
            Assets {
                speech: SpeechModel::Files("../.build/Models".into()),
                translations: "unused".into(),
            },
        )
    }

    #[test]
    #[ignore = "requires the pinned speech models"]
    fn a_live_worker_startup_error_cannot_leave_other_inputs_waiting() {
        let (mut config, mut assets) = recording(Path::new("unused"));
        config.mode = Mode::Live;
        config.output = None;
        config.translate = true;
        config.tracks[0].language = AUTO.into();
        config.tracks.push(Track {
            name: "Second".into(),
            language: "ru".into(),
        });
        assets.translations = "missing-live-translations".into();
        let job = Studio::start(config, assets).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        // No packet or stop call to wake the receiver. A worker that fails
        // during setup must stop collection and propagate its own error.
        while !job.snapshot().done {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        let state = job.snapshot();
        assert!(!state.loading);
        assert!(job.stopping());
        assert!(state.error.contains("модели перевода"));
        assert!(job.cues().is_empty());
    }

    #[test]
    #[ignore = "requires the pinned speech models"]
    fn a_late_driver_drains_the_last_packet_without_extending_the_saved_wave() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let (config, assets) = recording(&dir);
        let stop = Arc::new(OnceLock::new());
        let at = Instant::now() - Duration::from_secs(1);
        let origin = at - Duration::from_millis(100);
        let job =
            Studio::start_with_input_clock(config, assets, origin, Some(stop.clone())).unwrap();
        stop.set(at).unwrap();
        // The already-captured packet returns after Stop. Neither late controls
        // nor device teardown may shift its time or extend the WAV with silence.
        job.pause(true);
        assert!(!job.set_gain(0, 0));
        assert!(job.feed_timed(0, 48_000, 1, &[0.5; 4800], Some(origin.elapsed())));
        job.stop();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !job.snapshot().done {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        let view = job.snapshot();
        assert_eq!(view.error, "");
        assert_eq!(view.duration_ms, 100);
        let path = view.folder.unwrap().join(export::wave_name(0, 1));
        let wav = hound::WavReader::open(path).unwrap();
        assert_eq!(wav.duration(), 4800);
        assert!(wav.into_samples::<i16>().all(|s| s.unwrap() == 16_384));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned speech models"]
    fn format_change_keeps_the_previous_audio_playable_without_a_checkpoint() {
        check_interrupted_inputs(&[("en", 0.2)]);
    }

    #[test]
    #[ignore = "requires the pinned speech models"]
    fn an_interrupted_multitrack_recording_recovers_each_source_separately() {
        check_interrupted_inputs(&[(AUTO, 0.25), ("ru", -0.5), ("en", 0.125)]);
    }

    fn check_interrupted_inputs(inputs: &[(&str, f32)]) {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let (mut config, assets) = recording(&dir);
        config.tracks = inputs
            .iter()
            .map(|&(language, _)| Track {
                name: language.into(),
                language: language.into(),
            })
            .collect();
        let job = Studio::start(config, assets).unwrap();
        for (track, &(_, level)) in inputs.iter().enumerate() {
            assert!(job.feed(track, 16000, 1, &[level; 8000]));
        }
        assert!(job.feed(inputs.len() / 2, 44100, 1, &[0.2; 441]));
        let deadline = Instant::now() + Duration::from_secs(30);
        while !job.snapshot().done {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        let view = job.snapshot();
        assert!(view.error.contains("Формат источника"));
        let file = view.folder.unwrap().join(archive::NAME);
        let restored = Studio::open_project(&file).unwrap();
        let flags = restored.snapshot().restored.unwrap();
        assert!(flags.recovery && flags.audio);
        assert_eq!(restored.cues(), job.cues());
        for session in [&job, &restored] {
            assert_eq!(session.snapshot().duration_ms, 500);
            for (track, &(_, level)) in inputs.iter().enumerate() {
                let solo = (inputs.len() > 1).then_some(track);
                let mut playback = session.playback(250, solo).unwrap();
                let mut pcm = [0.; 1024];
                assert_eq!(playback.read(&mut pcm).unwrap(), 512);
                assert!((pcm[200] - level).abs() < 0.001);
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned speech models"]
    fn initial_mute_includes_packets_delivered_after_unmuting() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let mut config = Config {
            mode: Mode::Record,
            tracks: ["ru", "en"]
                .map(|lang| Track {
                    name: lang.into(),
                    language: lang.into(),
                })
                .to_vec(),
            translate: false,
            text: String::new(),
            input: None,
            output: Some(dir.clone()),
            audio_track: None,
            fallback_language: None,
            initial_gain: vec![0],
        };
        assert!(config.validate().is_err());
        config.initial_gain.push(201);
        assert!(config.validate().is_err());
        config.initial_gain[1] = 25;
        // The first device queued audio while the second was starting.
        // Its packet predates Studio creation but belongs to this capture.
        let origin = Instant::now() - Duration::from_millis(250);
        let job = Studio::start_with_origin(
            config,
            Assets {
                speech: SpeechModel::Files("../.build/Models".into()),
                translations: "unused".into(),
            },
            origin,
        )
        .unwrap();
        for track in 0..2 {
            assert!(job.feed(track, 48000, 1, &[]));
            let age = origin.elapsed() - Duration::from_millis(10);
            assert!(job.feed_timed(track, 48000, 1, &[0.5; 9600], Some(age)));
        }
        // Simulate a backlogged device. This packet was entirely captured
        // while muted, even though it arrives after the user enables sound.
        job.control.time().start = Some(Instant::now() - Duration::from_secs(2));
        assert!(job.set_gain(0, 100));
        assert!(job.feed_timed(0, 48000, 1, &[0.5; 9600], Some(Duration::from_secs(1)),));
        job.stop();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !job.snapshot().done {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        let view = job.snapshot();
        assert_eq!(view.error, "");
        assert!(!view.meters[0].active);
        let saved = view.folder.unwrap();
        for (i, expected) in [(0, 0i16), (1, 4096)] {
            let wave = hound::WavReader::open(saved.join(export::wave_name(i, 1))).unwrap();
            let pcm = wave
                .into_samples::<i16>()
                .map(|s| s.unwrap())
                .collect::<Vec<_>>();
            assert!(pcm.len() >= 9600);
            assert!(pcm.iter().all(|&s| s == 0 || s == expected));
            assert!(pcm.iter().filter(|&&s| s == expected).count() >= 9600);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopping_a_buffered_device_freezes_the_clock_before_it_returns() {
        let stop = Arc::new(OnceLock::new());
        let at = Instant::now() - Duration::from_secs(3);
        let mut clock = Clock {
            start: Some(at - Duration::from_millis(650)),
            before: Duration::from_secs(2),
            history: Default::default(),
            end: Some(stop.clone()),
            gains: vec![],
        };
        assert!(clock.duration() >= Duration::from_millis(5650));
        assert!(stop.set(at).is_ok());
        assert_eq!(clock.duration(), Duration::from_millis(2650));
        assert!(stop.set(Instant::now()).is_err());
        clock.set_paused(true);
        assert_eq!(clock.duration(), Duration::from_millis(2650));
    }

    #[test]
    fn resume_cuts_pre_boundary_samples_out_of_a_delayed_device_buffer() {
        let paused = Clock {
            start: None,
            end: None,
            before: Duration::from_secs(8),
            history: Default::default(),
            gains: vec![],
        };
        let elapsed = Duration::from_millis(50);
        let (skip, end, device_end) =
            paused.placement(elapsed, Some(Duration::from_millis(75)), 48000, 2400);
        assert_eq!(device_end, Some(end));
        assert_eq!(skip, 1200);
        assert_eq!(end, Duration::from_millis(8025));
        assert_eq!(
            paused
                .placement(elapsed, Some(Duration::from_millis(110)), 48000, 2400)
                .0,
            2400
        );
        assert_eq!(
            paused.placement(elapsed, None, 48000, 2400),
            (0, Duration::from_millis(8050), None)
        );
        for missing in [None, Some(Duration::from_secs(31)), Some(Duration::ZERO)] {
            assert_eq!(
                paused.placement(elapsed, missing, 48000, 4800),
                (2400, Duration::from_millis(8050), None)
            );
        }
    }
}
