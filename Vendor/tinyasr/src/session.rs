//! Live recognition: the logic of the web demo's worker (asr/tinyzipf/web/demo_template.html).
//!
//! One streaming pass (320 ms chunks) over all the audio gives the live text; the "open" region (after the last
//! frozen sentence) is re-decoded with full context at every short pause and every 0.32 s of new audio (less often on a
//! slow device), with left context before it. Speech / silence: Silero VAD. A sentence ends when the model's
//! end-of-turn head says the speaker has finished (read at 0.24 s of silence, from a second pass over the turn; a "no"
//! again at 0.48 s), after 3 s of silence anyway, or when the re-decode writes . ? ! and the next sentence has already
//! started; `finish` freezes everything (the last sentence's end: see `close_last`). The language is fixed for the
//! session: to change it, start another one.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::model::Token;

#[cfg(not(feature = "std"))]
use crate::compat::F64Ext;
use crate::text::{W, balance_quotes, cap, end_mark, is_end, norm, show_quotes, spans, trim_trail, units, words};
use crate::vad::{CHUNK, VadState};
use crate::{Event, Models, Options, Word};

pub(crate) const SR: i64 = 16000;
/// 40 ms frames: the unit of all cuts and of the VAD flags.
pub(crate) const FR: i64 = 640;
/// Left context of every re-decode.
const CTX: i64 = 4 * SR;
/// Frames of quiet that count as a pause (0.32 s).
const PAUSE: i64 = 8;
/// Silence the end-of-turn head is asked after (0.24 s).
pub(crate) const PAD: i64 = 6;
/// Re-decode at least this often (0.32 s) while there is new audio: the stream's words are often corrected by the
/// re-decode, so this is how soon the right word shows. A slow device re-decodes less often: the gap after each one is
/// twice its time (at most ~1/3 of real time).
const REFRESH: i64 = 5120;
/// Frames of speech (0.2 s) a re-decode waits for when a sound begins.
const ONSET: usize = 5;
/// Frames of speech (0.4 s) behind words that stay when the next re-decode writes nothing.
// DickTator modification: share the same voice threshold with file recovery.
pub(crate) const HEARD: usize = 10;
/// Audio a re-decode must have heard after a sentence end it writes before that sentence is frozen (s).
const SURE: f64 = 1.5;
/// Re-decoded length that forces a cut at the longest pause.
pub(crate) const CAP: i64 = 20 * SR;
/// Silence after the audio of a full pass (the model writes the last word only once it has heard some).
pub(crate) const TAIL: usize = 12800;

// DickTator: finalizing directly after a preview can request the exact
// same pass. Only tokens and absolute frame indices survive until the next
// input frame. No audio, model activations or cross-session state are cached.
struct LastPass {
    frames: Vec<i64>,
    tokens: Vec<Token>,
}

// DickTator: a muted input need never reach end_sentence or freeze.
// Keep every sample the longest end-of-turn probe can still request.
// compress() also keeps the first 20 frames until the first voiced one.
const EOU_WINDOW: i64 = 30 * SR;
const QUIET_HEAD: usize = 20;
#[derive(Default)]
struct QuietLead(Vec<f32>);

impl QuietLead {
    fn trim(&mut self, aud: &mut Vec<f32>, vf: &mut Vec<bool>, aud0: &mut i64, open0: i64) {
        // Move the window in 8 s steps, not once per 40 ms frame.
        let drop = aud.len() as i64 - EOU_WINDOW;
        if drop < 8 * SR {
            return;
        }
        if self.0.is_empty() {
            // The first shift can still include CTX from the previous turn.
            let Ok(start) = usize::try_from(open0 - *aud0) else { return };
            let Some(head) = aud.get(start..start + QUIET_HEAD * FR as usize) else { return };
            self.0.extend_from_slice(head);
        }
        aud.drain(..drop as usize);
        vf.drain(..(drop / FR) as usize);
        *aud0 += drop;
    }

    fn restore(&self, x: &mut [f32], map: &mut [i64], open0: i64) {
        if !self.0.is_empty() {
            x[..self.0.len()].copy_from_slice(&self.0);
            for (i, f) in map[..QUIET_HEAD].iter_mut().enumerate() {
                *f = open0 / FR + i as i64;
            }
        }
    }
}

pub struct Session<'m> {
    m: &'m Models,
    opt: Options,
    #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
    t_start: std::time::Instant,
    lang: usize, // its place among the model's languages
    stream: crate::model::Stream<'m>,
    stoks: Vec<Token>,
    last_pass: Option<LastPass>,
    last_eou: Option<(i64, i64, f32)>,
    pending: Vec<f32>, // input not making a whole frame yet
    aud: Vec<f32>,     // kept audio, whole frames
    vf: Vec<bool>,     // their voiced flags
    last_end: f64,     // end of the last committed word (s)
    aud0: i64,         // sample of aud[0]
    quiet_lead: QuietLead,
    pos: i64,          // samples received (whole frames)
    open0: i64,
    open: Vec<W>,
    ambiguous_repeat: bool, // the previous pass could not confirm both occurrences separately
    sure: Vec<W>, // the words of `open` that the re-decode before it wrote too
    heard: usize, // frames of speech the last re-decode that wrote words had
    full_at: i64,
    full_dirty: bool,
    quiet: i64,
    vbuf: Vec<f32>,
    vst: VadState,
    v_on: bool,
    spoke: bool,
    eou: bool,
    turn0: i64,
    gap: f64,
    ctx_len: i64,
    ended: bool,
    ntok: usize,
    dec_len: i64,
    last_shown: String,
    finished: bool,
    ev: Vec<Event>,
    unfinished: bool, // in a pause the end-of-turn head says the speaker goes on after
    skip_stream: bool, // second-pass only (enabled dynamically when falling behind)
    stream_secs: f64,  // cumulative wall time spent in stream.accept()
    stream_aud: i64,   // cumulative samples passed to stream.accept()
    open_ends: Vec<(f64, String)>, // sentence ends the last re-decode wrote (end s, word)
    prev_ends: Vec<(f64, String)>, // and the one before it
    last_frozen: Vec<(f64, String)>, // last few frozen words (end s, norm) to dedup late stream tail after freeze
    committed: Vec<Vec<Word>>, // kept only when tinypar is set, to format with full context at finish()
    ctx_graph: Option<crate::context::ContextGraph>, // context biasing for full-context re-decodes
}

impl<'m> Session<'m> {
    /// `lang`: the one language to recognize in: a code of [`Models::langs`], or a plain language the model has variants
    /// of ("uz": its first, "uz-Latn"). No language (""), a list, or a language the model does not have is an
    /// error: to choose among several, run [`crate::lid::Model::detect`] first and pass its answer.
    pub fn new(m: &'m Models, lang: &str, opt: Options) -> Result<Session<'m>, String> {
        let lang = m.one_lang(lang)?;
        Ok(Session {
            m,
            #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
            t_start: std::time::Instant::now(),
            opt,
            lang,
            stream: m.asr.stream(lang),
            stoks: Vec::new(),
            last_pass: None,
            last_eou: None,
            pending: Vec::new(),
            aud: Vec::new(),
            vf: Vec::new(),
            last_end: 0.0,
            aud0: 0,
            quiet_lead: QuietLead::default(),
            pos: 0,
            open0: 0,
            open: Vec::new(),
            ambiguous_repeat: false,
            sure: Vec::new(),
            heard: 0,
            full_at: 0,
            full_dirty: false,
            quiet: 0,
            vbuf: Vec::new(),
            vst: VadState::new(),
            v_on: false,
            spoke: false,
            eou: false,
            turn0: 0,
            gap: 0.0,
            ctx_len: 0,
            ended: true,
            ntok: 0,
            dec_len: 0,
            last_shown: String::new(),
            finished: false,
            ev: Vec::new(),
            unfinished: false,
            skip_stream: false,
            stream_secs: 0.0,
            stream_aud: 0,
            open_ends: Vec::new(),
            prev_ends: Vec::new(),
            last_frozen: Vec::new(),
            committed: Vec::new(),
            ctx_graph: None,
        })
    }

    /// Bias full-context re-decodes toward rare / OOV words automatically extracted from prioritized raw text sources
    /// `(text, weight)`. Pass `score <= 0.0` for [`crate::DEFAULT_CONTEXT_SCORE`], or empty `sources` to clear.
    pub fn set_context(&mut self, sources: &[(&str, f32)], score: f32) {
        self.last_pass = None;
        if sources.is_empty() || sources.iter().all(|(s, w)| s.trim().is_empty() || *w <= 0.0) {
            self.ctx_graph = None;
            return;
        }
        self.ctx_graph = self.m.asr.build_context(self.lang, sources, score);
    }

    /// Bias full-context re-decodes toward explicit hotword phrases. Pass empty `phrases` to clear.
    pub fn set_context_phrases(&mut self, phrases: &[&str], score: f32) {
        self.last_pass = None;
        if phrases.is_empty() {
            self.ctx_graph = None;
            return;
        }
        self.ctx_graph = self.m.asr.build_context_phrases(self.lang, phrases, score);
    }

    /// The session's language: the model's own code for the one given.
    pub fn lang(&self) -> &str {
        self.m.code(self.lang)
    }

    /// Feed 16 kHz audio (any length); returns what changed.
    pub fn push(&mut self, x: &[f32]) -> Vec<Event> {
        self.push_with_backlog(x, false)
    }

    /// DickTator: when other tracks have left this one behind, keep the
    /// streaming pass and every sample. Space out speculative full passes.
    /// Pauses and finalization still use the original decoder and beam.
    pub fn push_with_backlog(&mut self, x: &[f32], catching_up: bool) -> Vec<Event> {
        let m = self.m;
        m.with_threads(|| self.push_here(x, catching_up))
    }

    fn push_here(&mut self, x: &[f32], catching_up: bool) -> Vec<Event> {
        if self.finished {
            return Vec::new();
        }
        self.pending.extend_from_slice(x);
        let n = self.pending.len() / FR as usize * FR as usize;
        let frames: Vec<f32> = self.pending.drain(..n).collect();
        for f in frames.chunks_exact(FR as usize) {
            self.frame(f, catching_up);
        }
        core::mem::take(&mut self.ev)
    }

    /// End of audio: everything is frozen (the last `Commit`), then nothing more happens.
    #[cold]
    pub fn finish(&mut self) -> Vec<Event> {
        let m = self.m;
        m.with_threads(|| self.finish_here())
    }

    fn finish_here(&mut self) -> Vec<Event> {
        if self.finished {
            return Vec::new();
        }
        if !self.pending.is_empty() {
            let rest = core::mem::take(&mut self.pending);
            self.frame(&rest, false);
        }
        self.finished = true;
        // The speculative decoder's padded tail was discarded. The full
        // pass below still sees the last partial frame and its own padding.
        self.redecode(true);
        // DickTator: on continuous repeated speech the full pass can
        // stall while the stream keeps writing. Retain that visible
        // suffix at explicit stop, only beyond CAP with a confirmed
        // prefix and at least 4 s of voice in the last 6 s.
        if self.dec_len > CAP && self.sure.len() >= 2 && !self.stoks.is_empty() {
            let now = self.pos as f64 / SR as f64;
            if self.open.last().is_some_and(|w| now - w.te >= 6.0)
                && self.vf.iter().rev().take(150).filter(|v| **v).count() >= 100
            {
                let tail = self.visible_tail();
                if sustained_tail(&tail, now) {
                    self.open.extend(tail);
                }
            }
        }
        self.close_last();
        self.last_pass = None;
        self.last_eou = None;
        self.commit(true);
        self.stoks.clear();
        self.display();
        if let Some(ref para) = self.m.para {
            let pieces = core::mem::take(&mut self.committed);
            let total_chars: usize = pieces.iter().map(|ws| crate::tinypar::ParaState::split_texts(ws).iter().map(|s| s.chars().count()).sum::<usize>()).sum();
            if pieces.len() >= 2 && total_chars >= crate::tinypar::MIN_PARA_CHARS {
                let formatted = para.format_all(pieces, self.m.code(self.lang));
                self.ev.push(Event::Replace(formatted));
            }
        }
        core::mem::take(&mut self.ev)
    }

    fn now(&self) -> Option<f64> {
        if let Some(c) = &self.opt.clock {
            return Some(c());
        }
        // std::time::Instant panics on wasm32-unknown-unknown: the browser passes its clock
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        return Some(self.t_start.elapsed().as_secs_f64());
        #[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
        None
    }

    /// Words out with the given texts, timed by [`spans`] from `from` (s).
    fn out(&self, ws: &[W], texts: impl Iterator<Item = String>, from: f64) -> Vec<Word> {
        let f0 = self.aud0 / FR;
        // the given texts (capitals) on the words; Khmer words cut into timed syllables, Chinese into characters
        let mut ws: Vec<W> = ws.iter().zip(texts).map(|(w, text)| W { w: text, ..w.clone() }).collect();
        ws = units(ws, self.m.asr.langs[self.lang].units);
        let sp = spans(&ws, from, |f| {
            // The removed part of an open turn was entirely unvoiced.
            if (self.open0 / FR..f0).contains(&f) { return Some(false); }
            usize::try_from(f - f0).ok().and_then(|i| self.vf.get(i).copied())
        });
        ws.into_iter().zip(sp).map(|(w, (start, end))| Word { text: show_quotes(w.w, &self.m.asr.langs[self.lang]), start, end, join: w.join }).collect()
    }

    fn stream_words(&self) -> Vec<W> {
        words(&self.m.asr.pieces, &self.stoks, 0.0)
    }

    /// Frames [a, b) of the kept buffer, with their voiced flags. Clamped: at a sentence end the current frame's
    /// flag is not stored yet (it then counts as unvoiced).
    fn frames(&self, a: i64, b: i64) -> (&[f32], &[bool]) {
        let f0 = self.aud0 / FR;
        let (na, nv) = (self.aud.len() / FR as usize, self.vf.len());
        let (i, j) = ((a - f0) as usize, ((b - f0) as usize).min(na));
        (&self.aud[i * FR as usize..j * FR as usize], &self.vf[i.min(nv)..j.min(nv)])
    }

    /// Samples [a, b) from the kept buffer.
    fn audio(&self, a: i64, b: i64) -> &[f32] {
        let lo = (a - self.aud0).clamp(0, self.aud.len() as i64) as usize;
        let hi = (b - self.aud0).clamp(lo as i64, self.aud.len() as i64) as usize;
        &self.aud[lo..hi]
    }

    /// Keep only the audio a re-decode can still need (open region + left context).
    fn trim(&mut self) {
        self.quiet_lead.0.clear();
        let keep = (self.open0 - CTX).max(0);
        let k = ((keep - self.aud0) / FR).max(0) as usize;
        let k = k.min(self.aud.len() / FR as usize);
        self.aud.drain(..k * FR as usize);
        self.vf.drain(..k.min(self.vf.len()));
        self.aud0 += k as i64 * FR;
        // stream tokens before that too, up to a word start (the words after it come out the same)
        let first = |t: &Token| t.frame as i64 * FR >= keep;
        let word = |t: &Token| self.m.asr.pieces.get(t.id as usize).is_some_and(|p| p.starts_with('▁'));
        if let Some(j) = self.stoks.iter().position(first).and_then(|i| (1..=i).rev().find(|&j| word(&self.stoks[j]))) {
            self.stoks.drain(..j);
            self.ntok = self.ntok.saturating_sub(j);
        }
    }

    /// Capital after . ? ! (the re-decode sees the frozen sentence as left context and often continues it in
    /// lowercase).
    fn cap_first(&self, ws: &[W]) -> Vec<Word> {
        self.out(ws, ws.iter().enumerate().map(|(i, w)| if i == 0 && self.ended { cap(&w.w) } else { w.w.clone() }), self.last_end)
    }

    // Share the exact same timestamp and delayed-copy filtering between
    // the live preview and recovery of a stalled full-context pass.
    fn visible_tail(&self) -> Vec<W> {
        // stream words after the last word the re-decode wrote (not after the audio it saw: if it wrote nothing for
        // the end, the stream's words stay)
        let o0 = self.open0 as f64 / SR as f64;
        let after = self.open.last().map_or(o0, |w| w.te + 0.04);
        let mut tw: Vec<W> = self.stream_words().into_iter().filter(|w| w.t >= after && w.t >= o0).collect();
        // the full pass times a word earlier than the stream: the stream's copy of the re-decode's last words (or
        // a partial word piece like "дума" after "думаешь?") can pass the time filter and show twice. Stream words
        // that repeat or prefix-match the last open (or just-frozen) words within 0.8 s go
        let (lw_te, last): (Option<f64>, Vec<String>) = if let Some(lw) = self.open.last() {
            (Some(lw.te), self.open[self.open.len().saturating_sub(3)..].iter().map(|w| norm(&w.w)).collect())
        } else if let Some((te, _)) = self.last_frozen.last() {
            (Some(*te), self.last_frozen.iter().map(|(_, w)| w.clone()).collect())
        } else {
            (None, Vec::new())
        };
        if let Some(lw_te) = lw_te {
            let (mut k, mut j) = (0, 0);
            while k < tw.len() && tw[k].t < lw_te + 0.8 {
                let nt = norm(&tw[k].w);
                let Some(i) = last[j.min(last.len())..].iter().position(|w| {
                    *w == nt || (!w.is_empty() && nt.chars().count() >= 2 && (w.starts_with(&nt) || nt.starts_with(w.as_str())))
                }) else {
                    break;
                };
                j += i + 1;
                k += 1;
            }
            tw.drain(..k);
        }
        tw
    }

    /// Frozen words go out once (commit); the open region and the live tail on every change.
    #[cold]
    fn display(&mut self) {
        let tw = self.visible_tail();
        // the tail's first letter is capitalized as one string (the first word with a letter)
        let mut open = self.cap_first(&self.open);
        let from = open.last().map_or(self.last_end, |w| w.end as f64); // the tail goes on after the open words
        let mut tail: Vec<Word> = self.out(&tw, tw.iter().map(|w| w.w.clone()), from);
        if self.open.is_empty() && self.ended {
            if let Some(w) = tail.iter_mut().find(|w| w.text.chars().any(|c| c.is_alphanumeric())) {
                w.text = cap(&w.text);
            }
        }
        // a pause the end-of-turn head says the speaker goes on after: "..." on the last word shown (no mark or a
        // plain full stop) until speech comes back; shown only, never committed
        let lang = &self.m.asr.langs[self.lang];
        if let Some(w) = if tail.is_empty() { open.last_mut() } else { tail.last_mut() }.filter(|w| self.unfinished && open_end(&w.text, lang)) {
            w.text = close(&w.text, false, lang);
        }
        let mut key = String::new();
        for w in open.iter().chain([Word { text: "\0".into(), start: 0.0, end: 0.0, join: false }].iter()).chain(&tail) {
            key.push_str(&w.text);
            key.push(' ');
        }
        if key != self.last_shown {
            self.last_shown = key;
            self.ev.push(Event::Partial { open, tail });
        }
    }

    fn redecode(&mut self, final_pass: bool) {
        // left context, by how the last sentence was cut: none after an end of utterance, 1 s after a dot inside a
        // re-decode, 4 s after a forced cut mid-sentence
        let a = self.aud0.max(self.open0 - self.ctx_len) / FR;
        let b = self.pos / FR; // frames (cuts and the buffer are frame aligned)
        if b * FR - self.open0 < SR / 5 {
            return;
        }
        let (mut x, mut map) = {
            let (fr, v) = self.frames(a, b);
            compress(fr, v, a)
        };
        self.quiet_lead.restore(&mut x, &mut map, self.open0);
        self.dec_len = map.len() as i64 * FR;
        if map.is_empty() {
            return;
        }
        let t0 = self.now();
        // the search on this thread: other threads sleep through its small steps (fewer cycles, a few ms later);
        // in low_cpu mode, mid-sentence live refreshes use greedy (beam 1), while sentence-end / finish use opt.beam
        let beam = if self.opt.low_cpu && !final_pass { 1 } else { self.opt.beam };
        // The immutable samples at these indices plus the constant tail
        // uniquely determine x. The beam, language and context must agree.
        // Always run word alignment and commit bookkeeping, even on a hit.
        let cached = self.last_pass.take().filter(|p| self.finished && p.frames == map);
        let tk = match cached {
            Some(pass) => pass.tokens,
            None => self.m.asr.full(&x, self.lang, beam, true, self.ctx_graph.as_ref()),
        };
        let secs = match (t0, self.now()) {
            (Some(a), Some(b)) => b - a,
            _ => x.len() as f64 / SR as f64 * self.opt.decode_rtf as f64,
        };
        if !self.skip_stream && x.len() >= SR as usize {
            let rtf = secs / (x.len() as f64 / SR as f64);
            if rtf > 0.45 {
                self.skip_stream = true;
                self.stoks.clear();
            }
        }
        let mult = if self.skip_stream { 1.5 } else if self.opt.low_cpu { 3.0 } else { 2.0 };
        self.gap = mult * secs * SR as f64;
        // output frames are 40 ms = one input frame: back to the original timeline
        let aligned: Vec<Token> = tk.iter().map(|t| Token { frame: map[(t.frame as usize).min(map.len() - 1)] as u32, ..*t }).collect();
        if !final_pass && beam == self.opt.beam {
            self.last_pass = Some(LastPass { frames: map, tokens: tk });
        }
        let all = words(&self.m.asr.pieces, &aligned, 0.0);
        let prev = core::mem::take(&mut self.open);
        // the left context's own words are dropped
        let o0 = self.open0 as f64 / SR as f64 - 0.02;
        let mut open: Vec<W> = all.into_iter().filter(|w| w.t >= o0).collect();
        // a re-decode never takes away words that two in a row wrote: if it wrote fewer words than the last one, those
        // before its first word stay. A word only one of them wrote goes: over the first moments of a sound the model
        // often guesses words nobody said, and the next re-decode, hearing more, writes others. One that writes nothing at
        // all says nothing about them (the model goes blank on some short sentences): they stay, if they came from
        // enough speech
        let decoded = open.len();
        let wrote = decoded != 0;
        let near = |w: &W, l: &[W]| l.iter().any(|o| (o.te - w.te).abs() < 0.5 && norm(&o.w) == norm(&w.w));
        let matched = self.ctx_len == SR && lost_prefix(&prev, &open, &self.sure);
        if open.len() < prev.len() || (matched && !self.ambiguous_repeat) {
            let t1 = open.first().map_or(f64::INFINITY, |w| w.t - 0.1);
            let mut keep: Vec<W> = prev.iter().filter(|w| w.te < t1 && (near(w, &self.sure) || (open.is_empty() && self.heard >= HEARD))).cloned().collect();
            // Later passes may be shorter than the restored result. Keep
            // the same continuation spelling on those passes as well.
            if matched {
                restore_pronoun_case(self.lang(), &keep, &prev, &mut open);
            }
            keep.extend(open);
            open = keep;
        }
        if final_pass && open.is_empty() && self.ctx_len == 0 {
            let (fr, v) = self.frames(a, b);
            let decode = |padded: &[f32]| self.m.asr.full(padded, self.lang, beam, true, self.ctx_graph.as_ref());
            let recovered = retry_short(fr, v, a, decode);
            open = words(&self.m.asr.pieces, &recovered, 0.0);
            // A long pause can hide a single word. If a prior full pass
            // already showed that word, recheck it without the trailing
            // silence. Keep its original spelling and time only on agreement.
            if open.is_empty() && self.open0 == 0 && self.stoks.is_empty()
                && let [draft] = prev.as_slice()
                && draft.w.chars().filter(|c| c.is_alphabetic()).count() >= 2
                && norm(&draft.w) == norm(&self.last_shown)
                && let Some(short) = before_silent_tail(fr, self.quiet)
            {
                let check = retry_short(short, v, a, decode);
                let confirmed = words(&self.m.asr.pieces, &check, 0.0);
                if confirmed.len() == 1 && near(draft, &confirmed) {
                    open.push(draft.clone());
                }
            }
        }
        if wrote {
            self.heard = self.frames(a, b).1.iter().filter(|v| **v).count();
        }
        self.sure = open.iter().filter(|w| near(w, &prev)).cloned().collect();
        let ends = open.iter().filter(|w| is_end(&w.w, &self.m.asr.langs[self.lang])).map(|w| (w.te, norm(&w.w))).collect();
        self.prev_ends = core::mem::replace(&mut self.open_ends, ends);
        self.open = open;
        self.full_at = b * FR;
        self.full_dirty = false;
        self.ntok = self.stoks.len();
        self.commit(false);
        // A freeze can expose a different prefix. Check that one while
        // the older words are still available, then retain just one bit.
        self.ambiguous_repeat = self.ctx_len == SR && ambiguous_repeat(&prev, &self.open, decoded);
    }

    /// The first n open words are final; the open region restarts at sample `cut`, with `ctx` samples of left context.
    fn freeze(&mut self, n: usize, cut: i64, ctx: i64) {
        if n == 0 {
            return;
        }
        let mut ws = self.open[..n].to_vec();
        if self.ended {
            ws[0].w = cap(&ws[0].w);
        }
        let ws = balance_quotes(ws);
        let words = self.out(&ws, ws.iter().map(|w| w.w.clone()), self.last_end);
        if let Some(w) = words.last() {
            self.last_end = w.end as f64;
        }
        if self.m.para.is_some() {
            self.committed.push(words.clone());
        }
        self.ev.push(Event::Commit(words));
        self.ended = is_end(&self.open[n - 1].w, &self.m.asr.langs[self.lang]);
        let start = n.saturating_sub(3);
        self.last_frozen = self.open[start..n].iter().map(|w| (w.te, norm(&w.w))).collect();
        let b = (cut as f64 / FR as f64).round() as i64 * FR;
        self.open.drain(..n);
        self.open0 = b;
        self.ctx_len = ctx;
        self.trim();
    }

    fn commit(&mut self, all: bool) {
        let ws = &self.open;
        if all {
            self.freeze(ws.len(), self.pos, 0);
            return;
        }
        let at = |j: usize| ((ws[j].te + ws[j + 1].t) / 2.0 * SR as f64).round() as i64;
        // a sentence end that the next sentence has already followed, once the re-decode heard SURE of audio after it
        // and the one before wrote it there too (one over a short stretch can end a sentence at a pause that more
        // audio shows to go on; the open text is on screen either way)
        if let Some(j) = (0..ws.len().saturating_sub(1)).rev().find(|&j| is_end(&ws[j].w, &self.m.asr.langs[self.lang])) {
            let heard = (self.full_at as f64 / SR as f64 - ws[j].te) >= SURE;
            if !heard || !self.prev_ends.iter().any(|(te, w)| (te - ws[j].te).abs() < 0.12 && *w == norm(&ws[j].w)) {
                return;
            }
            let cut = at(j);
            self.freeze(j + 1, cut, SR);
            return;
        }
        // no dot: when the re-decoded audio passes CAP, cut at the longest pause between words
        if self.dec_len > CAP && ws.len() > 1 {
            if let Some(j) = longest_pause(ws) {
                let cut = at(j);
                self.freeze(j + 1, cut, CTX);
            }
        }
    }

    /// The sentence is over (end of utterance): freeze the open text, words the re-decode did not give taken from the
    /// stream; a dot is added if the model wrote none.
    fn end_sentence(&mut self) {
        let p0 = self.pos - self.quiet * FR; // where the pause began
        if self.full_dirty || self.full_at < self.pos - FR {
            self.redecode(true);
        }
        let o0 = self.open0 as f64 / SR as f64;
        let after = self.open.last().map_or(o0, |w| w.te + 0.04);
        let lim = p0 as f64 / SR as f64 + 0.5;
        let stream = self.stream_words();
        if !late_stream_copy(&self.open, &stream, after.max(o0), lim) {
            self.open.extend(stream.into_iter().filter(|w| w.t >= after && w.t >= o0 && w.t < lim));
        }
        self.spoke = false;
        self.unfinished = false;
        self.turn0 = self.pos;
        let Some(last) = self.open.last_mut() else {
            // nothing said (a noise the VAD took for speech): done with this audio, as in file mode; left in the open
            // region, it would be decoded again with the next sentence, and the model writes words on it
            self.open0 = self.pos - FR;
            self.ctx_len = 0;
            self.trim();
            return;
        };
        if !is_end(&last.w, &self.m.asr.langs[self.lang]) {
            last.w = crate::compat::cat_char(trim_trail(&last.w, &self.m.asr.langs[self.lang]), end_mark(&self.m.asr.langs[self.lang]));
        }
        self.freeze(self.open.len(), self.pos - FR, 0);
    }

    /// End of audio with the last sentence open: if it ends with no mark or a plain full stop, the end-of-turn head
    /// (on the turn with at least 0.24 s of silence after it, as it hears a pause) decides: the speaker had finished,
    /// a full stop (kept, or added); they were cut off mid-thought, "..." (the model writes a full stop on cut-off
    /// speech too: the audio it decodes ends in silence). ? ! and "..." stay. Without the head the text stays.
    fn close_last(&mut self) {
        let lang = &self.m.asr.langs[self.lang];
        if self.open.last().is_none_or(|w| !open_end(&w.w, lang)) {
            return;
        }
        let eou_win = if self.opt.low_cpu { 10 * SR } else { EOU_WINDOW };
        let from = self.aud0.max(self.turn0).max(self.pos - eou_win);
        // A pause ending exactly on a head probe needs the same score.
        // Preserve both EOU events and the original punctuation decision.
        let cached = self.last_eou.filter(|&(start, end, _)| {
            self.quiet >= PAD && from == start && self.pos == end
        });
        let p = if let Some((_, _, p)) = cached {
            p
        } else {
            let mut turn = self.audio(from, self.pos).to_vec();
            turn.resize(turn.len() + (PAD - self.quiet.min(PAD)) as usize * FR as usize, 0.0);
            let Some(p) = self.m.eou(&turn, self.lang) else { return };
            p
        };
        self.ev.push(Event::Eou { at: self.pos as f32 / SR as f32, p });
        if let Some(last) = self.open.last_mut() {
            last.w = close(&last.w, p > 0.5, &self.m.asr.langs[self.lang]);
        }
    }

    /// One 40 ms frame (the last one of the audio may be shorter; it is zero padded).
    fn frame(&mut self, fr: &[f32], catching_up: bool) {
        self.last_pass = None;
        self.last_eou = None;
        let mut f = vec![0.0; FR as usize];
        f[..fr.len()].copy_from_slice(fr);
        self.aud.extend_from_slice(&f);
        self.pos += FR;
        if !self.skip_stream {
            let t0 = self.now();
            let new = self.stream.accept(fr);
            self.stoks.extend(new);
            if let (Some(a), Some(b)) = (t0, self.now()) {
                self.stream_secs += b - a;
                self.stream_aud += FR;
                // if streaming alone takes >55% of real time over >= 1 s of audio, we can't keep up running both
                // passes: drop streaming and rely on the full-context second pass directly
                if self.stream_aud >= SR && self.stream_secs / (self.stream_aud as f64 / SR as f64) > 0.55 {
                    self.skip_stream = true;
                    self.stoks.clear();
                }
            }
        }
        // Silero, 32 ms chunks; speech from p > vad_on until p <= vad_off
        let (vad_on, vad_off) = (self.m.asr.vad_on, self.m.asr.vad_off);
        self.vbuf.extend_from_slice(&f);
        while self.vbuf.len() >= CHUNK {
            let p = self.m.vad.chunk(&mut self.vst, &self.vbuf[..CHUNK]);
            self.vbuf.drain(..CHUNK);
            self.v_on = p > vad_on || (self.v_on && p > vad_off);
        }
        let voiced = self.v_on;
        // end of utterance: the end-of-turn head at 0.24 s of silence (it was trained on 0-0.5 s of silence after the
        // speech), from a second pass over the turn so far (<= 30 s); ended at P > 0.5, frozen at 0.48 s of silence so
        // the re-decode hears the word's end (speech before that cancels it); a "no" is asked again at 0.48 s; or
        // after 3 s of silence anyway (without the head: 1.6 s)
        if voiced {
            self.spoke = true;
            self.eou = false;
            self.unfinished = false;
        } else if self.spoke {
            let q = self.quiet + 1;
            self.quiet = q; // end_sentence reads where the pause began
            let head = self.m.asr.has_head();
            let eou_win = if self.opt.low_cpu { 10 * SR } else { EOU_WINDOW };
            if head && !self.opt.low_cpu && q == 6 {
                let from = self.aud0.max(self.turn0).max(self.pos - eou_win);
                if let Some(p) = self.m.eou(self.audio(from, self.pos), self.lang) {
                    self.last_eou = Some((from, self.pos, p));
                    self.ev.push(Event::Eou { at: self.pos as f32 / SR as f32, p });
                    if p > 0.5 {
                        self.eou = true;
                    } else {
                        self.unfinished = true;
                    }
                }
            } else if head && q == 12 {
                // a "not done" at 0.24 s is asked again on the longer silence (still inside the head's 0-0.5 s);
                // in low_cpu mode this is the single EOU check per pause, and its time counts toward `self.gap`
                let mut end = self.eou;
                if !end {
                    let from = self.aud0.max(self.turn0).max(self.pos - eou_win);
                    let t0 = if self.opt.low_cpu { self.now() } else { None };
                    let x = self.audio(from, self.pos);
                    if let Some(p) = self.m.eou(x, self.lang) {
                        if self.opt.low_cpu {
                            let secs = match (t0, self.now()) {
                                (Some(a), Some(b)) => b - a,
                                _ => x.len() as f64 / SR as f64 * self.opt.decode_rtf as f64,
                            };
                            self.gap += 3.0 * secs * SR as f64;
                        }
                        self.last_eou = Some((from, self.pos, p));
                        self.ev.push(Event::Eou { at: self.pos as f32 / SR as f32, p });
                        end = p > 0.5;
                        self.unfinished = !end;
                    }
                }
                self.eou = false;
                if end {
                    self.end_sentence();
                }
            } else if q == if head { 75 } else { 40 } {
                self.end_sentence();
            }
            self.quiet = q - 1;
        }
        self.quiet = if voiced { 0 } else { self.quiet + 1 };
        self.vf.push(voiced);
        if voiced {
            // Once speech starts, compress() keeps only its last second of lead.
            self.quiet_lead.0.clear();
            self.full_dirty = true;
        } else if !self.spoke && self.ctx_len == 0 && self.open.is_empty()
            && self.quiet * FR >= self.pos - self.open0
        {
            self.quiet_lead.trim(&mut self.aud, &mut self.vf, &mut self.aud0, self.open0);
        }
        if self.stoks.len() > self.ntok {
            self.full_dirty = true; // the stream heard something even if the VAD did not say so
        }
        // at most ~1/3 of real time on re-decodes (1/4 in low_cpu): the next one waits for 2x (3x) the audio the last one took
        let refresh = live_refresh(self.opt.low_cpu, catching_up, self.skip_stream);
        // not on the first moments of a sound: the model guesses whole words from 40 ms of it
        let onset = voiced && self.vf.iter().rev().take(ONSET).any(|v| !v);
        if self.full_dirty
            && !onset
            && (self.pos - self.full_at) as f64 >= self.gap
            && (self.quiet >= PAUSE || self.pos - self.full_at >= refresh)
        {
            self.redecode(false);
        }
        self.display();
    }
}

// A late lane keeps streaming words. Refresh its full hypothesis every
// three seconds of speech or at a pause, whichever comes first. On a slow
// device with no streaming pass the full decoder is the only source of text.
fn live_refresh(low_cpu: bool, catching_up: bool, skip_stream: bool) -> i64 {
    if catching_up && !skip_stream { 3 * SR } else if low_cpu { REFRESH * 2 } else { REFRESH }
}

// `sure` uses a nearby match, so one old "yes" can count for two new
// ones. A repeated reply needs two separate, ordered matches. Words
// carried over instead of decoded on this pass cannot confirm a repeat.
fn ambiguous_repeat(prev: &[W], open: &[W], decoded: usize) -> bool {
    let [a, b, _, _, ..] = open else { return false; };
    let word = norm(&a.w);
    if word != norm(&b.w) { return false; }
    word.is_empty() || open.len() > decoded || a.t >= b.t || !prev.windows(2).any(|pair| {
        pair[0].t < pair[1].t && pair.iter().zip(open).all(|(p, w)| {
            (p.t - w.t).abs() < 0.12 && (p.te - w.te).abs() < 0.12 && norm(&p.w) == word
        })
    })
}

// New words at the end can hide the loss of a short reply just after
// a sentence cut. Require two matching words at the same times after
// the gap, and two full passes agreeing on the reply and both anchors.
// `sure` contains exact clones of those words from the previous pass.
fn lost_prefix(prev: &[W], open: &[W], sure: &[W]) -> bool {
    let [first, second, ..] = open else { return false; };
    let n = prev.iter().take(3).take_while(|w| w.te < first.t - 0.1).count();
    if !(1..=2).contains(&n) || prev.len() < n + 2 { return false; }
    let aligned = |a: &W, b: &W| (a.t - b.t).abs() < 0.12 && norm(&a.w) == norm(&b.w);
    aligned(&prev[n], first) && aligned(&prev[n + 1], second)
        && !prev[..n].iter().any(|w| norm(&w.w) == norm(&first.w))
        && sure.windows(n + 2).any(|s| s.iter().zip(prev).all(|(a, b)| a.te == b.te && a.w == b.w))
}

// The full pass can capitalize its new first word even though the
// restored reply ended in a comma. Use only an attested lowercase
// pronoun, never a general lowercasing rule for names or initials.
fn restore_pronoun_case(lang: &str, kept: &[W], prev: &[W], open: &mut [W]) {
    if !kept.last().is_some_and(|w| w.w.ends_with(',')) { return; }
    let Some((old, first)) = prev.get(kept.len()).zip(open.first_mut()) else { return; };
    let pronoun = match lang {
        "en" => matches!(old.w.as_str(), "you" | "he" | "she" | "it" | "we" | "they"),
        "ru" => matches!(old.w.as_str(), "я" | "ты" | "он" | "она" | "оно" | "мы" | "вы" | "они"),
        _ => false,
    };
    // These initials have equal UTF-8 widths. Keep the new timings and token offsets.
    if pronoun && !old.join && !first.join && cap(&old.w) == first.w {
        first.w.clone_from(&old.w);
    }
}

// Require at least eight streamed words spread over four seconds.
fn sustained_tail(tail: &[W], now: f64) -> bool {
    tail.len() >= 8 && tail.last().is_some_and(|w| w.tw - tail[0].t >= 4.0 && now - w.tw <= SURE)
}

// For 1–3 s pauses, keep one streaming block (320 ms) after the last
// voiced frame. Only omit samples below -80 dBFS from the verification.
fn before_silent_tail(audio: &[f32], quiet: i64) -> Option<&[f32]> {
    if !(25..=75).contains(&quiet) { return None; }
    let end = audio.len().checked_sub(((quiet - 8) * FR) as usize)?;
    audio[end..].iter().all(|x| x.abs() < 0.0001).then_some(&audio[..end])
}

// TinyASR may emit no words for a short, clearly voiced reply at one
// frame alignment. Retry an empty final pass once with 160 ms before
// and 120 ms after, instead of a long trailing pause. The recorded audio,
// word positions and the start of the next turn keep the original clock.
pub(crate) fn retry_short(
    audio: &[f32], voice: &[bool], first: i64, decode: impl FnOnce(&[f32]) -> Vec<Token>,
) -> Vec<Token> {
    const PREFIX: usize = 4;
    const SUFFIX: usize = 3;
    const MIN_VOICE: usize = 8;
    let frames = audio.len() / FR as usize;
    let voice = &voice[..voice.len().min(frames)];
    if !(MIN_VOICE..=50).contains(&frames) || !voice.windows(MIN_VOICE).any(|w| w.iter().all(|&v| v)) {
        return Vec::new();
    }
    let mut input = Vec::with_capacity((PREFIX + SUFFIX) * FR as usize + audio.len());
    input.resize(PREFIX * FR as usize, 0.);
    input.extend_from_slice(audio);
    input.resize(input.len() + SUFFIX * FR as usize, 0.);
    let mut tokens = decode(&input);
    for token in &mut tokens {
        let frame = token.frame.saturating_sub(PREFIX as u32).min((frames - 1) as u32);
        token.frame = first.saturating_add(i64::from(frame)).clamp(0, i64::from(u32::MAX)) as u32;
    }
    tokens
}

/// What a full pass sees of frames starting at frame `a`: silence before the first speech cut to 1 s, pauses over
/// 1.6 s to 0.8 + 0.8 s (Silero can mark speech ~0.5 s late; ~2 s of leading silence made the model write nothing for a
/// whole sentence), and 0.8 s of silence after. Returns the audio and the original frame of each kept frame.
pub(crate) fn compress(fr: &[f32], v: &[bool], a: i64) -> (Vec<f32>, Vec<i64>) {
    let n = fr.len() / FR as usize;
    let voiced = |i: usize| v.get(i).copied().unwrap_or(false);
    let first = (0..n).find(|&i| voiced(i));
    let mut keep = Vec::new();
    let mut i = 0;
    while i < n {
        if voiced(i) {
            keep.push(i);
            i += 1;
            continue;
        }
        let mut j = i;
        while j < n && !voiced(j) {
            j += 1;
        }
        let lead = first.is_none_or(|f| i < f);
        for k in i..j {
            let ok = if lead { j - k <= 25 } else { j - i <= 40 || k - i < 20 || j - k <= 20 };
            if ok || (j == n && k - i < QUIET_HEAD) {
                keep.push(k);
            }
        }
        i = j;
    }
    let mut x = Vec::with_capacity(keep.len() * FR as usize + TAIL);
    for &k in &keep {
        x.extend_from_slice(&fr[k * FR as usize..(k + 1) * FR as usize]);
    }
    x.resize(x.len() + TAIL, 0.0);
    (x, keep.into_iter().map(|k| a + k as i64).collect())
}

/// Index j of the longest gap between word j and j + 1.
pub(crate) fn longest_pause(ws: &[W]) -> Option<usize> {
    let mut best = None;
    let mut g = 0.0;
    for j in 0..ws.len().saturating_sub(1) {
        let d = ws[j + 1].t - ws[j].te;
        if d > g {
            g = d;
            best = Some(j);
        }
    }
    best
}

// A full pass can already have ended a sentence when the stream emits
// the very same word one or two 40 ms frames later. At commit, accept a
// narrower match than the fuzzy preview rule: a single unpunctuated
// one-frame word, identical spelling and no second copy in the stream.
// Never remove a word written by the full pass.
fn late_stream_copy(open: &[W], stream: &[W], after: f64, limit: f64) -> bool {
    let ([.., _, last], [prior @ .., tail]) = (open, stream) else { return false };
    if last.join || tail.join || tail.t < after || tail.t >= limit || tail.te != tail.t {
        return false;
    }
    let frames = ((tail.t - last.tw) * SR as f64 / FR as f64).round() as i64;
    if !(1..=2).contains(&frames)
        || last.w.strip_suffix(['.', '?', '!']) != Some(tail.w.as_str())
        || tail.w.chars().count() < 4 || !tail.w.chars().all(char::is_lowercase)
    {
        return false;
    }
    !prior.last().is_some_and(|w| w.t >= after || norm(&w.w) == tail.w)
}

/// A last word the end-of-turn head may still close: no . ? ! or a plain full stop (not "..."). Not Khmer: its chat
/// style has no mark at the end of a message (and no "...").
pub(crate) fn open_end(w: &str, lang: &crate::model::LangInfo) -> bool {
    lang.code != "km" && (!is_end(w, lang) || (w.ends_with(end_mark(lang)) && !w.ends_with("...")))
}

/// The last word of the audio closed: a full stop if the speaker had finished, else "..." (a full stop taken off).
pub(crate) fn close(w: &str, finished: bool, lang: &crate::model::LangInfo) -> String {
    let base = trim_trail(w.trim_end_matches(end_mark(lang)), lang);
    if finished { crate::compat::cat_char(base, end_mark(lang)) } else { crate::compat::cat2(base, "...") }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LangInfo;

    #[test]
    fn restored_comma_preserves_pronoun_case_across_shorter_passes() {
        let word = |s: &str, t| W { w: s.into(), t, te: t, ..W::default() };
        for (lang, reply, old, new, verb) in [
            ("en", "right,", "we", "We", "start"), ("ru", "хорошо,", "мы", "Мы", "начнём"),
        ] {
            let mut prev = vec![word(reply, 1.00), word(old, 1.40), word(verb, 1.80)];
            for len in [3, 2] {
                let mut next = vec![word(new, 1.44), word(verb, 1.84), word("…", 2.00)];
                next.truncate(len);
                next[0].ts.push((0, 1.44));
                assert!(lost_prefix(&prev, &next, &prev));
                restore_pronoun_case(lang, &prev[..1], &prev, &mut next);
                assert_eq!(next[0].w, old);
                assert_eq!((next[0].t, next[0].te), (1.44, 1.44));
                assert_eq!(next[0].ts, [(0, 1.44)]);
                prev.truncate(1);
                prev.extend(next);
            }
        }
    }

    #[test]
    fn restored_case_protects_names_initials_and_sentence_boundaries() {
        let word = |s: &str| W { w: s.into(), ..W::default() };
        for (lang, before, old, new) in [
            ("en", "Yes,", "i", "I"), ("en", "Yes,", "it", "IT"), ("en", "Yes,", "may", "May"),
            ("en", "Yes.", "we", "We"), ("en", "Yes,", "We", "We"), ("ru", "Да,", "роман", "Роман"),
            ("ru", "Да,", "вы", "ВЫ"), ("en", "Yes,", "мы", "Мы"), ("en", "Yes,", "we", "We,"),
        ] {
            let prev = [word(before), word(old)];
            let mut next = [word(new)];
            restore_pronoun_case(lang, &prev[..1], &prev, &mut next);
            assert_eq!(next[0].w, new);
        }
    }

    #[test]
    fn one_earlier_word_cannot_confirm_two_copies_of_a_reply() {
        let word = |s: &str, t| W { w: s.into(), t, te: t, ..W::default() };
        let one = [word("Yes,", 1.08), word("we", 1.60), word("need", 1.92)];
        let two = [word("Yes,", 1.00), word("yes,", 1.16), word("we", 1.60), word("need", 1.92)];
        let next = [word("We", 1.60), word("need", 1.92), word("more", 2.32), word("time.", 2.52)];
        // The old per-word proximity check alone would accept the pair.
        assert!(lost_prefix(&two, &next, &two));
        assert!(ambiguous_repeat(&one, &two, 4));
        assert!(ambiguous_repeat(&two, &two, 3));
        assert!(!ambiguous_repeat(&two, &two, 4));
        assert!(!ambiguous_repeat(&[word("да", 0.80), word("yes", 1.04), word("Yes!", 1.20)], &two, 4));
        assert!(ambiguous_repeat(&[word("yes", 1.08), word("yes", 1.08)], &two, 4));
        assert!(ambiguous_repeat(&[word("yes", 0.52), word("yes", 1.16)], &two, 4));
        assert!(ambiguous_repeat(&[word("yes", 1.00), word("no", 1.08), word("yes", 1.16)], &two, 4));
        assert!(!ambiguous_repeat(&one, &next, 4));
    }

    #[test]
    fn missing_reply_needs_two_confirmed_anchors_and_no_duplicate() {
        let word = |s: &str, t| W { w: s.into(), t, te: t, ..W::default() };
        let old = [word("Not", 1.0), word("yet,", 1.2), word("we", 1.6), word("need", 1.9)];
        let mut next = [word("We", 1.68), word("need", 1.98), word("more", 2.1), word("time.", 2.3)];
        assert!(lost_prefix(&old, &next, &old));
        assert!(lost_prefix(&old[1..], &next, &old));
        assert!(!lost_prefix(&old, &next, &old[1..]));
        assert!(!lost_prefix(&old, &next, &old[..3]));
        assert!(!lost_prefix(&old, &next[..1], &old));
        let duplicate = [word("We", 1.0), word("we", 1.6), word("need", 1.9)];
        assert!(!lost_prefix(&duplicate, &next, &duplicate));
        next[1] = word("want", 1.98);
        assert!(!lost_prefix(&old, &next, &old));
        next[1] = word("need", 2.08);
        assert!(!lost_prefix(&old, &next, &old));
    }

    #[test]
    fn idle_audio_keeps_exact_compression_and_absolute_frames_before_and_after_speech() {
        let frame = FR as usize;
        let mut head = QuietLead::default();
        let mut aud = Vec::new();
        let mut flags = Vec::new();
        // Include a finished phrase in left context, then two window shifts.
        let mut origin = 10 * SR;
        let open = origin + CTX;
        let mut full = Vec::new();
        for i in 0..1251 {
            let chunk = [i as f32 / 2048.; FR as usize];
            aud.extend_from_slice(&chunk);
            flags.push(i < 100);
            if i >= 100 {
                full.extend_from_slice(&chunk);
                head.trim(&mut aud, &mut flags, &mut origin, open);
            }
            assert_eq!(origin + aud.len() as i64, 10 * SR + (i + 1) * FR);
            assert_eq!(flags.len() * frame, aud.len());
            assert!(aud.len() < (EOU_WINDOW + 8 * SR) as usize);
        }
        assert_eq!(origin, 26 * SR);
        assert_eq!(&aud[aud.len() - EOU_WINDOW as usize..], &full[full.len() - EOU_WINDOW as usize..]);
        let mut original_flags = vec![false; full.len() / frame];
        let (mut x, mut map) = compress(&aud, &flags, origin / FR);
        head.restore(&mut x, &mut map, open);
        assert_eq!((x, map), compress(&full, &original_flags, open / FR));
        // The first voiced frame makes the old head irrelevant.
        *original_flags.last_mut().unwrap() = true;
        *flags.last_mut().unwrap() = true;
        assert_eq!(compress(&aud, &flags, origin / FR), compress(&full, &original_flags, open / FR));
    }

    #[test]
    fn catch_up_only_spaces_out_speculative_passes_with_a_live_stream() {
        assert_eq!(live_refresh(false, false, false), REFRESH);
        assert_eq!(live_refresh(true, false, false), 2 * REFRESH);
        assert_eq!(live_refresh(false, true, false), 3 * SR);
        assert_eq!(live_refresh(false, true, true), REFRESH);
        assert_eq!(live_refresh(true, true, true), 2 * REFRESH);
    }

    #[test]
    fn stale_full_pass_requires_a_sustained_recent_preview() {
        let preview = |step: f64| (0..8).map(|i| {
            let t = 22.0 - (7 - i) as f64 * step;
            W { w: "word".into(), t, tw: t, te: t, ..Default::default() }
        }).collect::<Vec<_>>();
        let words = preview(1.0);
        assert!(sustained_tail(&words, 23.0));
        assert!(!sustained_tail(&[], 23.0));
        assert!(!sustained_tail(&words[1..], 23.0));
        assert!(!sustained_tail(&words, 24.0));
        assert!(!sustained_tail(&preview(0.25), 23.0));
    }

    #[test]
    fn a_long_trailing_pause_must_be_silent_to_verify_a_short_word() {
        let mut pcm = vec![0.; 65 * FR as usize];
        let keep = 23 * FR as usize;
        pcm[keep - 1] = 0.1;
        assert_eq!(before_silent_tail(&pcm, 50), Some(&pcm[..keep]));
        assert_eq!(before_silent_tail(&pcm, 24), None);
        assert_eq!(before_silent_tail(&pcm, 75), None); // shorter than the reported pause
        let long = vec![0.; 90 * FR as usize];
        assert_eq!(before_silent_tail(&long, 75), Some(&long[..keep]));
        assert_eq!(before_silent_tail(&long, 76), None);
        pcm[keep] = -0.0001;
        assert_eq!(before_silent_tail(&pcm, 50), None);
    }

    #[test]
    fn short_recovery_requires_continuous_voice_and_a_bounded_window() {
        let check = |frames: usize, voice: &[bool]| {
            let samples = vec![0.0; frames * FR as usize];
            let skipped = retry_short(&samples, voice, 0, |_| panic!("unexpected second pass"));
            assert!(skipped.is_empty());
        };
        check(0, &[]);
        check(7, &[true; 8]);
        check(51, &[true; 51]);
        check(48, &[]);
        check(24, &[false; 24]);
        let mut split = [true; 15];
        split[7] = false;
        check(15, &split);
    }

    #[test]
    fn short_recovery_maps_padded_frames_back_to_the_original_audio() {
        let frame = FR as usize;
        let samples = vec![0.75; 12 * frame];
        let voice = [true; 8]; // some trailing flags may not have arrived yet
        let tokens = retry_short(&samples, &voice, 81, |pcm| {
            assert_eq!(pcm.len(), (4 + 12 + 3) * frame);
            assert!(pcm[..4 * frame].iter().all(|&s| s == 0.));
            assert_eq!(&pcm[4 * frame..16 * frame], samples.as_slice());
            assert!(pcm[16 * frame..].iter().all(|&s| s == 0.));
            [1, 4, 9, 15, 18].map(|frame| Token { id: 22, frame, logp: -0.25 }).to_vec()
        });
        assert_eq!(tokens.iter().map(|t| t.frame).collect::<Vec<_>>(), [81, 81, 86, 92, 92]);
        assert!(tokens.iter().all(|t| t.id == 22 && t.logp == -0.25));
    }

    #[test]
    fn a_late_copy_from_the_stream_is_not_an_extra_spoken_word() {
        let word = |s: &str, t| W { w: s.into(), t, tw: t, te: t, ..W::default() };
        for (left, end, tail) in [("nice", "today.", "today"), ("до", "завтра!", "завтра")] {
            let open = [word(left, 10.36), word(end, 10.44)];
            let test = |stream: &[W]| late_stream_copy(&open, stream, 10.48, 10.96);
            for t in [10.48, 10.52] {
                assert!(test(&[word(left, 10.36), word(tail, t)]));
            }
            assert!(!test(&[word(tail, 10.56)]));
            assert!(!test(&[word(tail, 10.40), word(tail, 10.52)]));
            assert!(!test(&[word("more", 10.48), word(tail, 10.52)]));
            assert!(!test(&[word(end, 10.48)]));
            assert!(!test(&[W { te: 10.52, ..word(tail, 10.48) }]));
            assert!(!test(&[word("toda", 10.48)]));
        }
        for reply in ["да", "нет", "no", "yes"] {
            let open = [word("...", 10.), word(&crate::compat::cat_char(reply, '.'), 10.44)];
            assert!(!late_stream_copy(&open, &[word(reply, 10.48)], 10.48, 10.96));
        }
    }

    /// The end-of-turn rules' marks: no mark or a plain full stop is closed ("..." or the full stop); ? ! "..." stay;
    /// Khmer is never closed.
    #[test]
    fn closing_marks() {
        let (ru, km) = (LangInfo::new("ru"), LangInfo { full_stop: '។', ..LangInfo::new("km") });
        for w in ["идея", "идея.", "идея,", "идея;"] {
            assert!(open_end(w, &ru), "{w}");
            assert_eq!(close(w, false, &ru), "идея...", "{w}");
            assert_eq!(close(w, true, &ru), "идея.", "{w}");
        }
        for w in ["идея?", "идея!", "идея...", "идея…", "«идея?»"] {
            assert!(!open_end(w, &ru), "{w}");
        }
        for w in ["ទៅ", "ទៅ។"] {
            assert!(!open_end(w, &km), "{w}");
        }
    }
}
