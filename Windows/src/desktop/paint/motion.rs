//! Animate only a changed control. There is no display link for the main
//! window. The native button performs its action before this paint pass.
use super::*;
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

const TIMER_ID: usize = 0x5a71;
const DURATION: Duration = Duration::from_millis(165);

#[derive(Clone, Copy, PartialEq)]
pub struct State {
    pub over: f32,
    pub down: f32,
    pub selected: f32,
}

impl State {
    pub fn new(over: bool, down: bool, selected: bool) -> Self {
        Self {
            over: over as u8 as f32,
            down: down as u8 as f32,
            selected: selected as u8 as f32,
        }
    }
    fn between(self, to: Self, elapsed: Duration) -> Self {
        let t = (elapsed.as_secs_f32() / DURATION.as_secs_f32()).min(1.);
        let ease = |x: f32| 1. - (1. - x.min(1.)).powi(3);
        Self {
            over: self.over + (to.over - self.over) * ease(t * 1.35),
            down: self.down + (to.down - self.down) * ease(t * 2.25),
            selected: self.selected + (to.selected - self.selected) * ease(t),
        }
    }
}

struct Effect {
    window: HWND,
    from: State,
    to: State,
    start: Option<Instant>,
}

impl Effect {
    fn finish(&mut self) {
        if self.start.take().is_some() {
            unsafe {
                KillTimer(self.window, TIMER_ID);
            }
        }
        self.from = self.to;
    }

    fn sample(&mut self, now: Instant) -> State {
        if let Some(start) = self.start {
            let elapsed = now.saturating_duration_since(start);
            if elapsed < DURATION {
                return self.from.between(self.to, elapsed);
            }
            self.finish();
        }
        self.to
    }
}

thread_local! {
    static EFFECTS:RefCell<Vec<Effect>> = const { RefCell::new(Vec::new()) };
}

pub fn stop_all() {
    EFFECTS.with_borrow_mut(|list| {
        for entry in list.iter_mut() {
            entry.finish();
        }
        list.clear();
    });
}
pub fn stop(hwnd: HWND) {
    EFFECTS.with_borrow_mut(|list| {
        if let Some(i) = list.iter().position(|e| e.window == hwnd) {
            list.swap_remove(i).finish();
        }
    });
}

pub fn animate(hwnd: HWND, target: State) -> State {
    if !colors().motion {
        return target;
    }
    let now = Instant::now();
    EFFECTS.with_borrow_mut(|list| {
        let Some(entry) = list.iter_mut().find(|e| e.window == hwnd) else {
            list.push(Effect {
                window: hwnd,
                from: target,
                to: target,
                start: None,
            });
            return target;
        };
        let current = entry.sample(now);
        if entry.to != target {
            entry.to = target;
            entry.from = current;
            if current == target
                || entry.start.is_none() && unsafe { SetTimer(hwnd, TIMER_ID, 16, None) } == 0
            {
                entry.finish();
                return target;
            }
            entry.start = Some(now);
        }
        current
    })
}

pub fn timer(hwnd: HWND, id: usize) -> bool {
    if id != TIMER_ID {
        return false;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(GetParent(hwnd)) != 0 {
            stop(hwnd);
            return true;
        }
        EFFECTS.with_borrow_mut(|list| {
            if let Some(e) = list.iter_mut().find(|e| e.window == hwnd) {
                e.sample(Instant::now());
            }
        });
        InvalidateRect(hwnd, null_mut(), 0);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_presses_finish_early_and_reverse_continuously() {
        let rest = State::new(false, false, false);
        let on = State::new(true, true, true);
        let middle = rest.between(on, DURATION / 2);
        assert_eq!(middle.down, 1.);
        assert!(middle.over > middle.selected && middle.selected > 0.);
        assert!(middle.between(rest, Duration::ZERO) == middle);
        assert!(middle.between(rest, DURATION) == rest);
        assert!(rest.between(on, 2 * DURATION) == on);
    }
}
