//! The idle ribbons are static. During recording all visible peaks come
//! from measured audio, including at narrow widths and with muted tracks.
use super::{brush::*, *};
use tiny_skia::{PathBuilder, Transform};

fn spectrum(w: f32, alpha: u8) -> Ink {
    if colors().contrast {
        return ink(colors().ink, 255);
    }
    ramp(
        (0., 0.),
        (w, 0.),
        &[
            (SEA, alpha),
            (rgb(0x81e6fa), alpha),
            (rgb(0xcab0ff), alpha),
            (PINK, alpha),
        ],
    )
}
fn ribbons(b: &mut Brush) {
    let (w, h) = (b.w, b.h);
    for strand in 0..14 {
        let f = strand as f32 / 13.;
        let mut q = PathBuilder::new();
        q.move_to(0., h * 0.52);
        q.cubic_to(
            w * 0.16,
            h * (0.56 + 0.27 * f),
            w * 0.22,
            h * (0.95 - 1.08 * f),
            w * 0.42,
            h * (0.38 + 0.30 * f),
        );
        q.cubic_to(
            w * 0.53,
            h * (-0.19 + 1.44 * f),
            w * 0.63,
            h * (0.03 + 0.72 * f),
            w * 0.72,
            h * 0.5,
        );
        q.cubic_to(
            w * 0.84,
            h * (1.21 - 1.06 * f),
            w * 0.9,
            h * (0.21 + 0.25 * f),
            w,
            h * 0.49,
        );
        if let Some(path) = q.finish() {
            b.stroke(
                &path,
                1.,
                &spectrum(w, (87. + 145. * (2. * f - 1.).abs()) as u8),
            );
        }
    }
}

pub(super) fn segments(level: u8) -> u8 {
    (u16::from(level.min(100)) * 16).div_ceil(100) as u8
}

fn peak(levels: &[u8], i: usize, count: usize) -> u8 {
    levels[i * levels.len() / count..(i + 1) * levels.len() / count]
        .iter()
        .copied()
        .max()
        .unwrap_or(0)
        .min(100)
}

pub(super) fn live(b: &mut Brush, levels: &[u8], paused: bool, light: bool) {
    let p = colors();
    let (w, h) = (b.w, b.h);
    let mid = h / 2.;
    if !p.motion {
        let amount = if paused {
            0.
        } else {
            levels.last().copied().unwrap_or(0).min(100) as f32 / 100.
        };
        let height = (h * 0.16).max(3.);
        b.panel(
            [0., mid - height / 2., w, height],
            height / 2.,
            &ink(if p.contrast { p.field } else { WHITE }, 48),
        );
        if amount > 0. {
            b.panel(
                [0., mid - height / 2., w * amount, height],
                height / 2.,
                &spectrum(w, 255),
            );
        }
        return;
    }
    let count = (w / 4.).floor().max(1.) as usize;
    let count = count.min(levels.len());
    let step = w / count as f32;
    let small = levels.len() < 10;
    let width = (step * if small { 0.63 } else { 0.58 }).min(4.);
    let strength = if paused { 0.55 } else { 1. };
    let paint = |a: f32| {
        let alpha = (a * strength * 255.) as u8;
        if small && light && !p.dark {
            ramp(
                (0., 0.),
                (w, 0.),
                &[(p.mint, alpha), (p.violet, alpha), (p.accent, alpha)],
            )
        } else {
            spectrum(w, alpha)
        }
    };
    let mut marks = PathBuilder::new();
    let mut silent = PathBuilder::new();
    let mut upper = PathBuilder::new();
    let mut prev = (0., mid);
    upper.move_to(0., mid);
    for i in 0..count {
        let level = peak(levels, i, count);
        let x = (i as f32 + 0.5) * step;
        let radius = level as f32 * h * 0.0045;
        if level == 0 {
            silent.push_circle(x, mid, width.min(2.) / 2.);
        } else {
            let half = (radius - width / 2.).max(0.01);
            marks.move_to(x, mid - half);
            marks.line_to(x, mid + half);
        }
        let y = mid - radius * 0.93;
        upper.quad_to(prev.0, prev.1, (prev.0 + x) / 2., (prev.1 + y) / 2.);
        prev = (x, y);
    }
    if let Some(path) = silent.finish() {
        b.fill(&path, &paint(0.46));
    }
    let Some(path) = marks.finish() else {
        return;
    };
    if !small {
        upper.quad_to(prev.0, prev.1, w, mid);
        if let Some(edge) = upper.finish() {
            let mirror = Transform::from_row(1., 0., 0., -1., 0., h);
            if let Some(lower) = edge.clone().transform(mirror) {
                for contour in [edge, lower] {
                    b.fill(&contour, &paint(0.18));
                    b.stroke(&contour, 1., &paint(0.2));
                }
            }
        }
        b.stroke(&path, width + 2., &paint(0.09));
    }
    b.stroke(&path, width, &paint(1.));
}

pub fn meter(draw: &DRAWITEMSTRUCT) {
    let id = draw.CtlID as i32;
    let g = layout::get();
    let p = colors();
    let signal = SIGNAL.get();
    let Some(mut b) = plate::tile(id, draw.rcItem) else {
        return;
    };
    if id == WAVE {
        if !g.screen.running && !g.screen.clear && !p.contrast {
            ribbons(&mut b);
        } else {
            live(&mut b, &signal.wave, signal.paused, false);
        }
    } else if (METER..=LAST_METER).contains(&id) {
        let index = (id - METER) as usize;
        let active = segments(signal.levels[index]);
        let track = if p.contrast {
            p.ink
        } else {
            timeline::color(g.track(index))
        };
        let step = b.w / 16.;
        for i in 0..16 {
            let c = if i < active {
                track
            } else if p.contrast {
                p.field
            } else {
                p.line
            };
            b.panel(
                [(i as f32 + 0.5) * step - 2., (b.h - 14.) / 2., 4., 14.],
                2.,
                &ink(c, 255),
            );
        }
    }
    b.blit(draw.hDC, draw.rcItem);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_peak_survives_resizing_and_silence_stays_flat() {
        for n in [1, 11, 33, 59, 80] {
            for i in 0..80 {
                let mut samples = [0; 80];
                samples[i] = 73;
                assert_eq!((0..n).map(|j| peak(&samples, j, n) as i32).sum::<i32>(), 73);
            }
        }
        assert_eq!(segments(0), 0);
        assert_eq!(segments(1), 1);
        assert_eq!(segments(50), 8);
        assert_eq!(segments(100), 16);
        assert_eq!(segments(255), 16);
    }
}
