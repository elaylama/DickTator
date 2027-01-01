//! Refine a collapsed final word at a segment boundary. TinyASR dates
//! tokens with a 320 ms latency correction. At the end of a short voice
//! turn this can leave no more than one frame for an entire word.
use super::super::State;
use super::{Control, Cue, ms};
use crate::{SAMPLE_RATE, language::SpeechChunk};

const GAP: usize = SAMPLE_RATE as usize * 128 / 1000;
const MODEL_LAG_MS: u64 = 320;

/// Last uninterrupted audible stretch, in absolute sample positions.
/// No PCM history, additional VAD or change to the recording.
#[derive(Default)]
pub(super) struct VoiceTail {
    audible: Option<(u64, u64)>,
}

impl VoiceTail {
    pub(super) fn observe(&mut self, piece: &SpeechChunk<'_>) {
        let audible = |x: &f32| x.abs() >= 0.002;
        // One block is too short to hide a full 128 ms gap. Use exact
        // positions at its edges so packet size cannot move the boundary.
        for (i, block) in piece.pcm.chunks(GAP).enumerate() {
            let Some(first) = block.iter().position(audible) else {
                continue;
            };
            let base = piece.start_sample + (i * GAP) as u64;
            let first = base + first as u64;
            let end = base + block.iter().rposition(audible).unwrap() as u64 + 1;
            let start = match self.audible {
                Some((start, previous)) if first < previous + GAP as u64 => start,
                _ => first,
            };
            self.audible = Some((start, end));
        }
    }

    pub(super) fn finish(
        self,
        control: &Control,
        track: usize,
        offset: u64,
        confirmed: Option<(u64, u64)>,
    ) {
        if self.audible.is_none() && confirmed.is_none() {
            return;
        }
        self.adjust(&mut control.lock(), track, offset, confirmed);
    }

    fn adjust(self, state: &mut State, track: usize, offset: u64, confirmed: Option<(u64, u64)>) {
        let mut lane = state.cues.iter_mut().rev().filter(|cue| cue.track == track);
        let Some(cue) = lane.next() else { return };
        let previous = lane.next().map(|cue| cue.end);
        let Some((start, end)) = self.interval(cue, previous, offset, confirmed) else {
            return;
        };
        (cue.start, cue.end) = (start, end);
        // The last 12 cues can omit the preceding phrase on this track.
        // Use the decision from the full transcript for both views.
        if let Some(recent) = state.view.recent.iter_mut().rfind(|cue| cue.track == track) {
            (recent.start, recent.end) = (start, end);
        }
    }

    fn interval(
        &self,
        cue: &Cue,
        previous: Option<u64>,
        offset: u64,
        confirmed: Option<(u64, u64)>,
    ) -> Option<(u64, u64)> {
        if cue.start < offset
            || cue.end.saturating_sub(cue.start) > 40
            || cue.original.split_whitespace().count() != 1
        {
            return None;
        }
        let Some((start, end)) = confirmed else {
            return Self::by_level(cue, previous, offset, self.audible_ms()?);
        };
        if cue.end >= end {
            return None;
        }
        // A resumed voice can leave a partial VAD frame after the end
        // of the word. Prefer the measured edge inside the voice span.
        if let Some((first, last)) = self.audible_ms() {
            if first.saturating_sub(cue.end) >= ms(GAP as u64) {
                return None;
            }
            // If the level probe started after the token, only use the
            // original signal evidence. It must end within this reply.
            if cue.start < start {
                if last > end {
                    return None;
                }
                return Self::by_level(cue, previous, offset, (first, last));
            }
            let within = (first.max(start), last.min(end));
            if let Some(bounds) = Self::by_level(cue, previous, offset, within) {
                return Some(bounds);
            }
        }
        // Quiet speech may never cross the audible threshold.
        ((start..=start + 160).contains(&cue.start) && end - cue.end >= 80)
            .then_some((cue.start, end))
    }

    fn audible_ms(&self) -> Option<(u64, u64)> {
        self.audible.map(|(a, b)| (ms(a), ms(b)))
    }

    fn by_level(
        cue: &Cue,
        previous: Option<u64>,
        offset: u64,
        (first, end): (u64, u64),
    ) -> Option<(u64, u64)> {
        let earliest = offset.max(first.saturating_sub(16));
        if first < offset || end < first + 192 || cue.start < earliest || cue.end >= end {
            return None;
        }
        if end <= first + 768 && previous.is_none_or(|v| v <= offset) {
            // A single word in its own short segment may have been
            // stamped entirely at the end. Never cross a previous cue.
            if cue.start > first + 160 && first <= offset + 160 {
                return Some((first, end));
            }
            return (cue.start <= earliest + 160 && end - cue.end >= 80)
                .then_some((cue.start, end));
        }
        // In a longer segment only extend the end, at most by the
        // model's timing correction, within the same audible stretch.
        (previous.is_some_and(|v| v > offset) && (80..=MODEL_LAG_MS).contains(&(end - cue.end)))
            .then_some((cue.start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observe(samples: &[f32], packet: usize) -> VoiceTail {
        let mut tail = VoiceTail::default();
        for (index, pcm) in samples.chunks(packet).enumerate() {
            tail.observe(&SpeechChunk {
                language: "en",
                start_sample: (index * packet) as u64,
                restart: false,
                pcm,
            });
        }
        tail
    }

    fn word(start: u64, end: u64) -> Cue {
        Cue {
            start,
            end,
            original: "Да.".into(),
            ..Cue::default()
        }
    }

    #[test]
    fn exact_gaps_are_independent_of_packet_size() {
        for gap in [GAP - 1, GAP, GAP + 1] {
            let mut pcm = vec![0.0005; 367];
            pcm.extend_from_slice(&[-0.002; 1600]);
            pcm.resize(pcm.len() + gap, 0.);
            let second = pcm.len();
            pcm.extend_from_slice(&[0.1; 3327]);
            let last = pcm.len();
            pcm.resize(last + 928, 0.);
            let first = if gap < GAP { 367 } else { second };
            for step in [1, 127, 512, GAP, pcm.len()] {
                assert_eq!(
                    observe(&pcm, step).audible,
                    Some((first as u64, last as u64))
                );
            }
        }
        assert!(observe(&[0.001; 16000], 800).audible.is_none());
    }

    #[test]
    fn short_segment_can_recover_an_isolated_late_onset() {
        let tail = VoiceTail {
            audible: Some((2394 * 16, 2719 * 16)),
        };
        let late = word(2634, 2674);
        assert_eq!(
            tail.interval(&late, Some(2040), 2394, None),
            Some((2394, 2719))
        );
        assert_eq!(tail.interval(&late, Some(2600), 2394, None), None);
        assert_eq!(tail.interval(&late, None, 2400, None), None);
        assert_eq!(tail.interval(&word(2389, 2429), None, 2394, None), None);
        assert_eq!(
            tail.interval(&word(2434, 2474), None, 2394, None),
            Some((2434, 2719))
        );
        assert_eq!(tail.interval(&word(2434, 2674), None, 2394, None), None);
    }

    #[test]
    fn a_continuous_tail_is_bounded_by_the_model_delay() {
        let tail = VoiceTail {
            audible: Some((160, 2445 * 16)),
        };
        let cue = word(2120, 2160);
        assert_eq!(tail.interval(&cue, Some(1880), 0, None), Some((2120, 2445)));
        assert_eq!(tail.interval(&cue, None, 0, None), None);
        assert_eq!(tail.interval(&word(2080, 2120), Some(1880), 0, None), None);
        let separated = VoiceTail {
            audible: Some((2220 * 16, 2445 * 16)),
        };
        assert_eq!(separated.interval(&cue, Some(1880), 0, None), None);
    }

    #[test]
    fn recent_captions_use_full_track_history_and_leave_other_lanes_alone() {
        let mut state = State::default();
        state.commit(word(0, 1880));
        let other = Cue {
            track: 1,
            ..word(2120, 2160)
        };
        for _ in 0..12 {
            state.commit(other.clone());
        }
        state.commit(word(2120, 2160));
        state.commit(other.clone());
        let tail = VoiceTail {
            audible: Some((160, 2445 * 16)),
        };
        tail.adjust(&mut state, 0, 0, None);
        assert_eq!(state.cues[13], word(2120, 2445));
        assert_eq!(state.view.recent[10], state.cues[13]);
        assert_eq!(state.view.recent[11], other);
        assert_eq!(state.cues[0], word(0, 1880));
    }

    #[test]
    fn measured_end_beats_a_trailing_partial_vad_frame() {
        let isolated = VoiceTail {
            audible: Some((2138 * 16, 2603 * 16)),
        };
        assert_eq!(
            isolated.interval(&word(2138, 2178), Some(1840), 2138, Some((2138, 2642))),
            Some((2138, 2603))
        );
        let continuous = VoiceTail {
            audible: Some((128 * 16, 2430 * 16)),
        };
        assert_eq!(
            continuous.interval(&word(2120, 2160), Some(1960), 0, Some((2169, 2465))),
            Some((2120, 2430))
        );
    }

    #[test]
    fn a_late_token_uses_only_the_audible_part_of_a_confirmed_reply() {
        let tail = VoiceTail {
            audible: Some((2394 * 16, 2719 * 16)),
        };
        assert_eq!(
            tail.interval(&word(2634, 2674), Some(2040), 2394, Some((2394, 2719))),
            Some((2394, 2719))
        );
        let shared = VoiceTail {
            audible: Some((2100 * 16, 2900 * 16)),
        };
        let interval = |cue: &Cue| shared.interval(cue, Some(1880), 0, Some((2100, 2560)));
        assert_eq!(interval(&word(2320, 2360)), Some((2320, 2560)));
        assert_eq!(interval(&word(2080, 2120)), None);
        assert_eq!(interval(&word(2560, 2600)), None);
    }

    #[test]
    fn a_later_sound_cannot_move_a_previous_same_language_cue() {
        // The gain stage can stop tracking the reply during a 320 ms
        // pause. A later sound may reach VAD before the capture ends.
        let mut audio = vec![0.; 2100 * 16];
        audio.extend_from_slice(&[0.025; 256 * 16]);
        audio.resize(audio.len() + 320 * 16, 0.);
        audio.extend_from_slice(&[0.04; 96 * 16]);
        let later = observe(&audio, 512);
        assert_eq!(later.audible, Some((2676 * 16, 2772 * 16)));
        assert_eq!(
            later.interval(&word(2160, 2200), Some(1880), 0, Some((2100, 2772))),
            None
        );

        let mut state = State::default();
        state.commit(word(0, 1880));
        state.commit(word(2160, 2200));
        VoiceTail::default().adjust(&mut state, 0, 0, Some((2100, 2612)));
        let resumed = VoiceTail {
            audible: Some((2670 * 16, 3100 * 16)),
        };
        assert_eq!(
            resumed.interval(&word(2320, 2360), Some(1880), 0, Some((2100, 2612))),
            None
        );
        resumed.adjust(&mut state, 0, 2630, None);
        assert_eq!(state.cues, [word(0, 1880), word(2160, 2612)]);
        assert_eq!(state.view.recent, state.cues);
    }

    #[test]
    fn confirmed_quiet_reply_needs_one_collapsed_word_near_its_onset() {
        let tail = VoiceTail::default();
        let short = word(2138, 2139);
        let check = |cue: &Cue, from, to| tail.interval(cue, None, 0, Some((from, to)));
        assert_eq!(check(&short, 2010, 2639), Some((2138, 2639)));
        assert_eq!(check(&short, 2139, 2639), None);
        assert_eq!(check(&short, 1977, 2639), None);
        assert_eq!(check(&short, 2138, 2218), None);
        assert_eq!(check(&word(2138, 2220), 2138, 2639), None);
        assert_eq!(
            check(
                &Cue {
                    original: "Всё понятно".into(),
                    ..short
                },
                2138,
                2639
            ),
            None
        );
    }
}
