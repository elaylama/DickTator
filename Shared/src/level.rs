//! A last-resort gain for the recognition branch only. Each lane owns its
//! state. Meters, saved samples, playback and waveform keep the original PCM.
use tinyasr::{Models, Vad, VadState};

const FRAME: usize = 512; // Silero, 32 ms at 16 kHz
const CONFIRM: usize = 6;
const WINDOW: usize = 12 * FRAME;
const HOLD: usize = 32 * FRAME;
const PAUSE: usize = 4 * FRAME;
const NORMAL: f32 = 0.001; // −60 dBFS
const FLOOR: f32 = 0.0001; // −80 dBFS
const BOOST: f32 = 16.;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Boundary {
    #[default]
    Continuous,
    QuietReply,
    Resumed,
}

pub(crate) struct Level<'a> {
    vad: &'a Vad,
    direct: usize,
    silence: usize,
    loud: usize,
    new_peak: bool,
    ordinary: bool,
    probe: Option<Box<Probe>>,
}

#[derive(Default)]
struct Probe {
    pending: Vec<f32>,
    original: VadState,
    louder: VadState,
    active: bool,
    after_loud: bool,
    reply: bool,
    quiet_edge: bool,
    forwarded: bool,
    strong: usize,
    clear: usize,
    quiet: usize,
}

impl Probe {
    fn confirmed(&self, after_peak: bool) -> bool {
        // Near a loud speaker the first syllable may have already
        // passed. Accept one fewer near-certain frame only with more
        // total evidence (at least 224 ms above 0.90).
        self.strong >= CONFIRM || (after_peak && self.strong == CONFIRM - 1 && self.clear > CONFIRM)
    }

    // Inspect the original samples. An ordinary fluctuation in a quiet
    // voice is not a reason to end a turn. Require a 16 ms gap below
    // −80 dBFS in the last frame or the pending partial frame.
    fn silent_edge(&self) -> bool {
        self.pending
            .rchunks_exact(FRAME / 2)
            .take(2)
            .any(|part| part.iter().all(|x| x.abs() < FLOOR))
    }

    fn amplify(&mut self) {
        // A low reply following a loud voice needs more headroom relative
        // to the previous turn. Latch one gain per confirmed quiet stretch.
        let gain = if self.after_loud { 128. } else { BOOST };
        self.pending.iter_mut().for_each(|x| *x *= gain);
    }
}

impl<'a> Level<'a> {
    pub(crate) fn new(models: &'a Models) -> Self {
        Self {
            vad: models.voice_activity(),
            direct: 0,
            silence: 0,
            loud: 0,
            new_peak: false,
            ordinary: false,
            probe: None,
        }
    }

    // Ordinary capture packets pass through in one call, without a buffer
    // or extra VAD. A shorter packet cannot contain a full faint onset.
    fn direct_prefix(&mut self, pcm: &[f32]) -> usize {
        if self.probe.is_some() {
            return 0;
        }
        let n = pcm.len().min(CONFIRM * FRAME);
        let mut start = 0;
        if let Some(i) = pcm[..n].iter().rposition(|s| s.abs() >= NORMAL) {
            // A much louder speaker may be followed by a very quiet reply.
            // Shorten the lock only if the previous second reached −30 dBFS.
            if let Some(j) = pcm[..=i].iter().rposition(|s| s.abs() >= 0.032) {
                self.loud = HOLD + j + 1;
                self.new_peak = true;
            }
            // Once ordinary speech has arrived, avoid buffering quiet background
            // except for the brief onset of a possible speaker change.
            self.ordinary = self.ordinary || pcm[..=i].iter().any(|s| s.abs() >= 2. * NORMAL);
            self.direct = if self.loud > i + 1 { 2 * FRAME } else { HOLD };
            self.silence = 0;
            start = i + 1;
        }
        if self.direct != 0 {
            // A pause releases the guard even after a moderately loud speaker.
            let end = n.min(start + self.direct);
            for (i, s) in pcm[start..end].iter().enumerate() {
                self.silence = if s.abs() < FLOOR { self.silence + 1 } else { 0 };
                if self.silence >= PAUSE {
                    self.direct = 0;
                    return start + i + 1;
                }
            }
            self.direct -= end - start;
            return end;
        }
        let n = pcm
            .iter()
            .position(|s| s.abs() >= FLOOR)
            .unwrap_or(pcm.len());
        self.silence = self.silence.saturating_add(n);
        n
    }

    pub(crate) fn push<E>(
        &mut self,
        pcm: &[f32],
        mut emit: impl FnMut(&[f32]) -> Result<(), E>,
    ) -> Result<(), E> {
        self.push_with_replies(pcm, |samples, _| emit(samples))
    }

    // Mark the first confirmed quiet reply after a new loud peak and
    // a return to normal level after a gap. The detector still decides
    // which language is spoken on either side of each boundary.
    pub(crate) fn push_with_replies<E>(
        &mut self,
        mut pcm: &[f32],
        mut emit: impl FnMut(&[f32], Boundary) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut boundary = Boundary::Continuous;
        while !pcm.is_empty() {
            let n = self.direct_prefix(pcm);
            if n > 0 {
                self.loud = self.loud.saturating_sub(n);
                emit(&pcm[..n], std::mem::take(&mut boundary))?;
                pcm = &pcm[n..];
                continue;
            }

            let held = self.probe.as_ref().map_or(0, |p| p.pending.len());
            let (part, rest) = pcm.split_at((FRAME - held % FRAME).min(pcm.len()));
            // Let a confirmed quiet speaker fluctuate by 6 dB. A normal
            // level cancels the probe immediately, including mid-frame.
            let limit = if self.probe.as_ref().is_some_and(|p| p.active) {
                2. * NORMAL
            } else {
                NORMAL
            };
            if let Some(edge) = part.iter().position(|s| s.abs() >= limit) {
                if let Some(mut probe) = self.probe.take()
                    && !probe.forwarded
                {
                    if probe.reply {
                        // Attach the marker to the first actual sample at
                        // the new level, even if it is mid-packet. Keep the
                        // incomplete prefix raw just as at an ordinary stop.
                        probe.pending.extend_from_slice(&part[..edge]);
                        pcm = &pcm[edge..];
                        self.loud = self.loud.saturating_sub(edge);
                        if probe.quiet_edge || probe.silent_edge() {
                            boundary = Boundary::Resumed;
                        }
                    }
                    if !probe.pending.is_empty() {
                        emit(&probe.pending, Boundary::Continuous)?;
                    }
                }
                self.direct = HOLD;
                self.silence = 0;
                continue;
            }
            let probe = self.probe.get_or_insert_with(|| {
                Box::new(Probe {
                    after_loud: self.loud != 0,
                    forwarded: self.ordinary && self.silence < PAUSE,
                    ..Probe::default()
                })
            });
            self.silence = 0;
            self.loud = self.loud.saturating_sub(part.len());
            probe.pending.extend_from_slice(part);
            if probe.forwarded {
                emit(part, Boundary::Continuous)?;
            }
            pcm = rest;
            if !probe.pending.len().is_multiple_of(FRAME) {
                continue;
            }

            let frame = &probe.pending[probe.pending.len() - FRAME..];
            if !probe.active && self.vad.chunk(&mut probe.original, frame) > 0.90 {
                if !probe.forwarded {
                    emit(&probe.pending, Boundary::Continuous)?;
                }
                self.probe = None;
                self.direct = HOLD;
                self.silence = 0;
                continue;
            }
            let louder: [f32; FRAME] = std::array::from_fn(|i| frame[i] * BOOST);
            let p = self.vad.chunk(&mut probe.louder, &louder);
            probe.quiet = if p > 0.35 { 0 } else { probe.quiet + 1 };
            let first = !probe.active;
            if first {
                let after_peak = probe.after_loud && self.new_peak;
                probe.strong += usize::from(p > 0.95);
                probe.clear += usize::from(p > 0.90);
                if probe.forwarded || (probe.strong == 0 && p < 0.35) {
                    // Preserve at most a frame of a faint onset. Once two
                    // frames sound like background following a pause,
                    // pass them through until Silero hears a possible voice.
                    let immediate = self.ordinary && (probe.forwarded || probe.quiet >= 2);
                    let keep = if immediate || probe.quiet >= 12 {
                        0
                    } else {
                        FRAME
                    };
                    let n = probe.pending.len() - keep;
                    if !probe.forwarded && n != 0 {
                        emit(&probe.pending[..n], Boundary::Continuous)?;
                    }
                    probe.pending.drain(..n);
                    // A reply can rise out of the preceding voice without
                    // a full pause. Retain the next frame at the same VAD
                    // threshold used to keep a speech turn open.
                    let threshold = if after_peak { 0.35 } else { 0.5 };
                    probe.forwarded = immediate && p <= threshold;
                    if probe.quiet >= 12 {
                        self.probe = None;
                    }
                    continue;
                }
                // A weak initial consonant can be followed immediately by
                // normal speech. Confirm the level for at least 256 ms.
                probe.active = probe.confirmed(after_peak) && probe.pending.len() >= 8 * FRAME;
                if !probe.active && probe.pending.len() < WINDOW {
                    continue;
                }
            }

            if !probe.active {
                emit(&probe.pending, Boundary::Continuous)?;
                self.probe = None;
            } else {
                if first {
                    probe.reply = probe.after_loud && std::mem::take(&mut self.new_peak);
                }
                if probe.reply {
                    probe.quiet_edge = probe.silent_edge();
                }
                probe.amplify();
                let start = if first && probe.reply {
                    Boundary::QuietReply
                } else {
                    Boundary::Continuous
                };
                emit(&probe.pending, start)?;
                probe.pending.clear();
                if probe.quiet >= 10 {
                    self.probe = None;
                }
            }
        }
        Ok(())
    }

    // Stop never waits for the rest of a frame. Unconfirmed samples are raw.
    pub(crate) fn finish(&mut self) -> Vec<f32> {
        self.finish_with_reply().0
    }

    pub(crate) fn finish_with_reply(&mut self) -> (Vec<f32>, Boundary) {
        let Some(mut probe) = self.probe.take() else {
            return (Vec::new(), Boundary::Continuous);
        };
        if probe.forwarded {
            return (Vec::new(), Boundary::Continuous);
        }
        if !probe.active && probe.strong < CONFIRM {
            return (probe.pending, Boundary::Continuous);
        }
        let reply = if !probe.active && probe.after_loud && std::mem::take(&mut self.new_peak) {
            Boundary::QuietReply
        } else {
            Boundary::Continuous
        };
        probe.amplify();
        (probe.pending, reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weaker_onset_needs_more_evidence_and_a_fresh_peak() {
        let mut probe = Probe {
            strong: CONFIRM - 1,
            clear: CONFIRM,
            ..Probe::default()
        };
        assert!(!probe.confirmed(true));
        probe.clear += 1;
        assert!(probe.confirmed(true));
        assert!(!probe.confirmed(false));
        probe.strong -= 1;
        assert!(!probe.confirmed(true));
        probe.strong = CONFIRM;
        assert!(probe.confirmed(false));
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn one_hint_per_loud_peak_including_an_early_stop() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let mut level = Level::new(&models);
        let confirmed = |frames| {
            Box::new(Probe {
                pending: vec![0.0003; frames * FRAME],
                strong: CONFIRM,
                after_loud: true,
                ..Probe::default()
            })
        };
        level.push(&[0.08], |_| Ok::<_, ()>(())).unwrap();
        level.probe = Some(confirmed(7));
        let mut turns = Vec::new();
        level
            .push_with_replies(&[0.; 2 * FRAME], |pcm, reply| {
                turns.push((pcm.len(), reply));
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(
            turns,
            [
                (8 * FRAME, Boundary::QuietReply),
                (FRAME, Boundary::Continuous)
            ]
        );
        // A second probe during the same quiet stretch is a continuation.
        level.probe = Some(confirmed(6));
        assert_eq!(level.finish_with_reply().1, Boundary::Continuous);
        level.push(&[-0.06], |_| Ok::<_, ()>(())).unwrap();
        level.probe = Some(confirmed(6));
        let (soft, reply) = level.finish_with_reply();
        assert_eq!(reply, Boundary::QuietReply);
        assert_eq!(soft, vec![0.0003 * 128.; 6 * FRAME]);
        assert_eq!(level.finish_with_reply(), (vec![], Boundary::Continuous));

        // A partial last frame must keep the gain of a confirmed reply.
        let mut active = confirmed(0);
        active.strong = CONFIRM - 1;
        active.clear = CONFIRM + 1;
        active.active = true;
        active.pending = vec![0.0003; 37];
        level.probe = Some(active);
        assert_eq!(
            level.finish_with_reply(),
            (vec![0.0003 * 128.; 37], Boundary::Continuous)
        );
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn a_return_after_a_verified_quiet_reply_starts_at_the_same_sample_in_every_packet() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        for (reply, prior_gap, silence, expected) in [
            (true, true, 0, true),
            (true, false, FRAME / 2, true),
            (true, false, FRAME / 2 - 1, false),
            (false, true, FRAME / 2, false),
        ] {
            let mut pcm = vec![0.0003; 23];
            pcm.resize(pcm.len() + silence, 0.);
            let start = pcm.len();
            pcm.extend_from_slice(&[0.02; FRAME + 7]);
            for count in [1, 127, 320, 512, pcm.len()] {
                let mut level = Level::new(&models);
                level.probe = Some(Box::new(Probe {
                    active: true,
                    after_loud: true,
                    reply,
                    quiet_edge: prior_gap,
                    ..Probe::default()
                }));
                let mut out = Vec::new();
                let mut changes = Vec::new();
                for packet in pcm.chunks(count) {
                    level
                        .push_with_replies(packet, |samples, boundary| {
                            assert!(!samples.is_empty());
                            if boundary != Boundary::Continuous {
                                changes.push((out.len(), boundary));
                            }
                            out.extend_from_slice(samples);
                            Ok::<_, ()>(())
                        })
                        .unwrap();
                }
                assert!(level.finish().is_empty());
                assert_eq!(out, pcm);
                if expected {
                    assert_eq!(changes, [(start, Boundary::Resumed)]);
                } else {
                    assert!(changes.is_empty());
                }
            }
        }
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn stop_drains_short_confirmed_replies_and_rejects_unconfirmed_gain() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let soft = -0.0004;
        for strong in [CONFIRM - 1, CONFIRM] {
            // Simulate a decision just before Stop, while the initial
            // 256 ms buffer is still waiting for a possible loud onset.
            let mut level = Level::new(&models);
            level.probe = Some(Box::new(Probe {
                pending: vec![soft; CONFIRM * FRAME],
                strong,
                ..Probe::default()
            }));
            level.push::<()>(&[soft; 19], |_| unreachable!()).unwrap();
            let expected = if strong == CONFIRM {
                soft * BOOST
            } else {
                soft
            };
            assert_eq!(level.finish(), vec![expected; CONFIRM * FRAME + 19]);
            assert!(level.finish().is_empty());
        }
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn ordinary_silent_and_unconfirmed_samples_keep_their_offsets() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let mut level = Level::new(&models);
        for x in [0., 0.03] {
            let block = [x; 800];
            let mut calls = 0;
            level
                .push(&block, |out| {
                    assert_eq!(out, &block);
                    calls += 1;
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(calls, 1);
            assert!(level.probe.is_none());
        }

        // Normal speech mid-frame must release the quiet pre-roll at once.
        let mut onset = Level::new(&models);
        let soft = vec![0.0003; FRAME - 7];
        let mut output = Vec::new();
        onset.push::<()>(&soft, |_| unreachable!()).unwrap();
        onset
            .push(&[-0.0001, 0.06], |chunk| {
                output.extend_from_slice(chunk);
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(output, [soft, vec![-0.0001, 0.06]].concat());
        assert!(onset.finish().is_empty());

        // Include two level transitions, weak noise, and a partial last frame.
        let quiet: Vec<_> = (0..37 * FRAME + 13)
            .map(|i| (std::f32::consts::TAU * i as f32 * 250. / 16000.).sin() * 0.0004)
            .collect();
        let input = [&quiet[..], &[0.03; 800], &quiet].concat();
        for n in [1, 397, 800, 1024, input.len()] {
            let mut level = Level::new(&models);
            let mut output = Vec::new();
            for part in input.chunks(n) {
                level
                    .push(part, |out| {
                        output.extend_from_slice(out);
                        Ok::<_, ()>(())
                    })
                    .unwrap();
            }
            output.extend_from_slice(&level.finish());
            assert_eq!(output, input);
            assert!(level.finish().is_empty());
        }
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn pause_reopens_a_quiet_reply_without_replaying_the_background() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let soft = [0.0003; 17];
        for silence in [PAUSE - 1, PAUSE] {
            let mut level = Level::new(&models);
            let mut forwarded = vec![];
            let mut write = |pcm: &[f32]| {
                forwarded.extend_from_slice(pcm);
                Ok::<_, ()>(())
            };
            level.push(&[0.02], &mut write).unwrap();
            level.push(&[0.; FRAME], &mut write).unwrap();
            level.push(&vec![0.; silence - FRAME], &mut write).unwrap();
            level.push(&soft, &mut write).unwrap();
            let mut expected = vec![0.02];
            expected.resize(1 + silence, 0.);
            if silence < PAUSE {
                expected.extend_from_slice(&soft);
                assert!(level.finish().is_empty());
            } else {
                assert_eq!(level.finish(), soft);
            }
            assert_eq!(forwarded, expected);
            assert!(level.finish().is_empty());
        }
        // A louder previous speaker shortens the hold. A weak tail without
        // a pause goes straight through and cannot be delivered twice.
        let mut level = Level::new(&models);
        let mut forwarded = vec![];
        let pcm = [&[0.08][..], &[0.; 2 * FRAME], &soft].concat();
        level
            .push(&pcm, |samples| {
                forwarded.extend_from_slice(samples);
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(forwarded, pcm);
        assert!(level.finish().is_empty());
    }
}
