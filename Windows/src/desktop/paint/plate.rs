//! One precomposed background per window, shared by native child controls.
//! The cache has no text, waveform samples or other user content. Only the
//! small region under an active control is copied on hover or audio updates.
use super::{brush::*, *};
use std::cell::RefCell;
use tiny_skia::{FilterQuality, IntRect, Pixmap, PixmapPaint, Transform};

// Retain at most 8 MiB even on a large monitor. Only the decorative layer
// scales down. Controls, text and the live signal draw at the monitor DPI.
const PIXEL_LIMIT: u32 = 2 * 1024 * 1024;

struct Sheet {
    geometry: Geometry,
    theme: Colors,
    image: Brush,
    ratio: f32,
}
thread_local! {
    static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) };
}

pub fn clear() {
    SHEET.replace(None);
}

fn with_sheet<T>(visit: impl FnOnce(&Sheet) -> T) -> Option<T> {
    let g = layout::get();
    let p = colors();
    if g.dpi == 0 || g.width == 0 || g.height == 0 {
        return None;
    }
    SHEET.with_borrow_mut(|cache| {
        if !cache
            .as_ref()
            .is_some_and(|s| s.geometry == g && s.theme == p)
        {
            *cache = None;
            *cache = Sheet::render(g, p);
        }
        cache.as_ref().map(visit)
    })
}

fn shadows(brush: &mut Brush, f: Frame, r: f32, tint: u32, opacity: u8) {
    let mut rect = f;
    for (inset_by, y, alpha) in [
        (-9., 5., 0.13),
        (-6., 4., 0.2),
        (-3., 3., 0.24),
        (-1.5, 2., 0.43),
    ] {
        rect[1] = f[1] + y;
        brush.panel(
            inset(rect, inset_by),
            r - inset_by,
            &ink(tint, (opacity as f32 * alpha) as u8),
        );
    }
}

fn card(b: &mut Brush, frame: Frame, r: f32, p: Colors, layer: u32) {
    if p.glass {
        shadows(b, frame, r, PLUM, if p.dark { 26 } else { 9 });
        b.panel(
            frame,
            r,
            &ink(layer, if layer == p.rail { 158 } else { 242 }),
        );
        b.rim(frame, r, if p.dark { 68 } else { 251 });
    } else {
        b.panel(frame, r, &ink(layer, 255));
        b.stroke(&rounded(inset(frame, 0.5), r - 0.5), 1., &ink(p.line, 255));
    }
}

// Interpolate a small colour field once. No per-pixel blur or background
// sampling on ticks, and no separate full-window allocation for the gradient.
fn wash(b: &mut Brush, p: Colors) {
    b.pixels.fill(tone(p.surface, 255));
    if !p.glass {
        return;
    }
    let Some(mut mesh) = Pixmap::new(64, 48) else {
        return;
    };
    let points = [
        (0.05, 0.04, if p.dark { 0x56334f } else { 0xffdae7 }),
        (0.74, -0.08, if p.dark { 0x322c5d } else { 0xddd9ff }),
        (-0.04, 0.95, if p.dark { 0x123a44 } else { 0xc5f2f0 }),
        (1.07, 1.08, if p.dark { 0x382239 } else { 0xfbe2f1 }),
    ];
    for (i, pixel) in mesh.pixels_mut().iter_mut().enumerate() {
        let x = (i % 64) as f32 / 63.;
        let y = (i / 64) as f32 / 47.;
        let mut c = p.surface;
        for (cx, cy, tint) in points {
            let distance = ((x - cx) * (x - cx) + (y - cy) * (y - cy)).sqrt();
            c = mix(c, rgb(tint), 1. - distance / 0.63);
        }
        *pixel = tone(c, 255).premultiply().to_color_u8();
    }
    b.pixels.draw_pixmap(
        0,
        0,
        mesh.as_ref(),
        &smooth(),
        Transform::from_scale(
            b.pixels.width() as f32 / 64.,
            b.pixels.height() as f32 / 48.,
        ),
        None,
    );
}

fn smooth() -> PixmapPaint {
    PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..Default::default()
    }
}

fn rule(b: &mut Brush, x: f32, y: f32, w: f32, p: Colors) {
    b.line(
        &[(x, y + 0.5), (x + w, y + 0.5)],
        1.,
        p.ink,
        if p.contrast {
            255
        } else if p.dark {
            47
        } else {
            34
        },
    );
}

fn nav(b: &mut Brush, g: Geometry, p: Colors) {
    let h = g.height as f32;
    card(b, [12., 12., 190., h - 24.], 28., p, p.rail);
    rule(b, 23., 289., 158., p);
    rule(b, 29., h - 76., 147., p);
    b.symbol(103, 43., h - 95., p.mint);
}

fn dictation(b: &mut Brush, g: Geometry, p: Colors) {
    let compact = g.screen.compact;
    let (x, w, top, step) = if compact {
        (26., (g.width - 52) as f32, 88., 44.)
    } else {
        (LEFT as f32, g.width() as f32, 93., 54.)
    };
    card(b, [x, top, w, step * 4.], 20., p, p.field);
    for i in 1..4 {
        rule(b, x + 49., top + step * i as f32, w - 50., p);
    }
    for (i, id) in [107, 109].into_iter().enumerate() {
        b.symbol(id, x + 26., top + (i as f32 + 0.5) * step, p.accent);
    }
    if compact {
        b.glyph(119, 36., g.height as f32 - 99., p.mint);
    }
    if let Some((x, y, w, h)) = g.position(115) {
        let f = [
            x as f32 - 14.,
            y as f32 - 12.,
            w as f32 + 28.,
            h as f32 + 24.,
        ];
        b.panel(f, 16., &ink(p.field, 255));
        b.stroke(&rounded(inset(f, 0.5), 15.5), 1., &ink(p.dim, 125));
    }
}

fn transport(b: &mut Brush, g: Geometry, p: Colors) {
    let x = LEFT as f32;
    let w = g.width() as f32;
    let frame = [x, 79., w, 100.];
    if p.glass {
        shadows(b, frame, 24., PLUM, 37);
        let fill = ramp(
            (x, 125.),
            (x + w, 125.),
            &[
                (rgb(0x211d3c), 255),
                (rgb(0x18243d), 255),
                (rgb(0x34203f), 255),
            ],
        );
        b.panel(frame, 24., &fill);
        b.panel(
            frame,
            24.,
            &ramp(
                (x, 79.),
                (x, 179.),
                &[(rgb(0xa390fc), 61), (PLUM, 0), (SEA, 29)],
            ),
        );
        b.panel(
            frame,
            24.,
            &ramp(
                (x + 0.55 * w, 80.),
                (x + w, 173.),
                &[(PINK, 0), (rgb(0xe96199), 51)],
            ),
        );
        b.rim(frame, 24., 94);
    } else {
        b.panel(
            frame,
            24.,
            &ink(if p.contrast { p.field } else { PLUM }, 255),
        );
        b.stroke(&rounded(inset(frame, 0.5), 23.5), 1., &ink(p.line, 255));
    }
    if g.rows() > 0 {
        card(b, [x, 225., w, (g.rows() * 48 + 2) as f32], 20., p, p.field);
    }
    for i in 0..g.sources() {
        if let Some((_, y, _, _)) = g.position(INPUT + i as i32) {
            if y > 235 {
                rule(b, x + 49., (y - 10) as f32, w - 50., p);
            }
            let c = if g.screen.lanes[i] {
                timeline::color(g.track(i))
            } else {
                p.dim
            };
            b.symbol(INPUT + i as i32, x + 26., y as f32 + 15., c);
        }
    }
}

fn result(b: &mut Brush, g: Geometry, p: Colors) {
    let t = g.screen;
    let (x, y, w, h) = (
        LEFT as f32,
        g.result_y() as f32,
        g.width() as f32,
        g.height as f32,
    );
    let line = |b: &mut Brush, yy: f32| rule(b, x + 14., yy, w - 28., p);
    card(b, [x, y, w, h - y - 24.], 20., p, p.field);
    if g.show_header() {
        line(b, y + 46.);
    }
    if t.editing {
        for id in [ORIGINAL, TRANS] {
            if let Some((l, top, width, height)) = g.position(id) {
                let f = [
                    l as f32 - 11.,
                    top as f32 - 8.,
                    width as f32 + 22.,
                    height as f32 + 16.,
                ];
                b.panel(f, 11., &ink(p.surface, 255));
                b.stroke(&rounded(inset(f, 0.5), 10.5), 1., &ink(p.line, 255));
            }
        }
    } else if t.expanded {
        let f = [x + 80., y + 52., w - 389., 30.];
        b.panel(f, 11., &ink(p.field, 255));
        b.stroke(&rounded(inset(f, 0.5), 10.5), 1., &ink(p.line, 255));
        line(b, y + 88.);
    }
    if t.review {
        let offset = if t.expanded && !t.editing { 130. } else { 88. };
        if t.overview() > 0 {
            b.panel(
                [x + 16., y + 130., w - 32., (t.overview() - 11) as f32],
                11.,
                &ink(p.surface, 255),
            );
        }
        line(b, y + offset + t.overview() as f32);
    }
}

impl Sheet {
    fn render(g: Geometry, p: Colors) -> Option<Self> {
        let width = g.v(g.width) as u32 + 2;
        let height = g.v(g.height) as u32 + 2;
        let ratio = (PIXEL_LIMIT as f64 / (width as f64 * height as f64))
            .sqrt()
            .min(1.) as f32;
        let pixels = Pixmap::new(
            (width as f32 * ratio) as u32,
            (height as f32 * ratio) as u32,
        )?;
        let mut b = Brush::new(pixels, g.dpi as f32 / 96. * ratio);
        wash(&mut b, p);
        if !g.screen.compact {
            nav(&mut b, g, p);
        }
        match g.screen.page {
            DICTATION => dictation(&mut b, g, p),
            RECORD | LIVE if !g.screen.expanded => transport(&mut b, g, p),
            TEXT => card(
                &mut b,
                [LEFT as f32, 127., g.width() as f32, g.typed_height() as f32],
                20.,
                p,
                p.field,
            ),
            _ => {}
        }
        if g.screen.page != DICTATION {
            result(&mut b, g, p);
        }
        for (id, auto) in [
            (302, SPEECH_AUTO),
            (FIRST_LANG, AUTO_LANE),
            (FIRST_LANG + 2, AUTO_LANE + 1),
            (FIRST_LANG + 4, LAST_AUTO_LANE),
            (SOURCE_RU, SOURCE_AUTO),
            (CUE_RU, CUE_RU),
        ] {
            if let Some((x, y, _, h)) = g.position(auto).or_else(|| g.position(id))
                && let Some((last, _, width, _)) = g.position(id + 1)
            {
                let f = [
                    x as f32 - 2.,
                    y as f32 - 2.,
                    (last + width - x + 4) as f32,
                    (h + 4) as f32,
                ];
                b.panel(f, 19., &ink(p.ink, if p.dark { 30 } else { 17 }));
                b.stroke(&rounded(inset(f, 0.5), 18.), 1., &ink(p.ink, 18));
            }
        }
        Some(Self {
            geometry: g,
            theme: p,
            image: b,
            ratio,
        })
    }

    fn region(&self, id: i32, w: u32, h: u32) -> Option<Pixmap> {
        let g = self.geometry;
        let (x, y, _, _) = g.position(id)?;
        self.region_at(id, g.v(x), g.v(y), w, h)
    }

    fn region_at(&self, id: i32, left: i32, top: i32, w: u32, h: u32) -> Option<Pixmap> {
        if self.ratio == 1. {
            let r = IntRect::from_xywh(left, top, w, h)?;
            if let Some(map) = self.image.pixels.clone_rect(r)
                && map.width() == w
                && map.height() == h
            {
                return Some(map);
            }
        }
        let mut tile = Pixmap::new(w, h)?;
        tile.fill(tone(self.theme.background(id), 255));
        let transform = Transform::from_translate(-(left as f32), -(top as f32))
            .pre_scale(1. / self.ratio, 1. / self.ratio);
        tile.draw_pixmap(0, 0, self.image.pixels.as_ref(), &smooth(), transform, None);
        Some(tile)
    }
}

pub fn tile(id: i32, area: RECT) -> Option<Brush> {
    let w = u32::try_from(area.right - area.left).ok()?;
    let h = u32::try_from(area.bottom - area.top).ok()?;
    if w.saturating_mul(h) > PIXEL_LIMIT {
        return None;
    }
    let g = layout::get();
    let region = if g.position(id).is_some() {
        with_sheet(|s| s.region(id, w, h)).flatten()
    } else {
        None
    };
    let pixmap = region.or_else(|| {
        let mut pixels = Pixmap::new(w, h)?;
        pixels.fill(tone(colors().background(id), 255));
        Some(pixels)
    })?;
    Some(Brush::new(
        pixmap,
        (if g.dpi == 0 { 96 } else { g.dpi }) as f32 / 96.,
    ))
}

pub fn base(dc: HDC, id: i32, area: RECT) {
    if let Some(b) = tile(id, area) {
        b.blit(dc, area);
    } else {
        Canvas(dc).fill(area, colors().background(id));
    }
}

// Draw only four tiny antialiased corners on top of the existing sheet.
// Even a maximized editor needs no full-size copy to display keyboard focus.
fn focus_ring(dc: HDC, id: i32, frame: RECT, radius: i32, stroke: i32) {
    let RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    } = frame;
    let radius = radius.min((r - l) / 2).min((b - t) / 2);
    if radius <= stroke {
        return;
    }
    let p = colors();
    let tint = if p.contrast { p.ink } else { p.accent };
    let strip = |left, top, right, bottom| {
        Canvas(dc).fill(
            RECT {
                left,
                top,
                right,
                bottom,
            },
            tint,
        )
    };
    strip(l + radius, t, r - radius, t + stroke);
    strip(l + radius, b - stroke, r - radius, b);
    strip(l, t + radius, l + stroke, b - radius);
    strip(r - stroke, t + radius, r, b - radius);
    let edge = radius as f32;
    let half = stroke as f32 / 2.;
    with_sheet(|sheet| {
        for (left, x) in [(l, 0.), (r - radius, -edge)] {
            for (top, y) in [(t, 0.), (b - radius, -edge)] {
                let area = RECT {
                    left,
                    top,
                    right: left + radius,
                    bottom: top + radius,
                };
                if unsafe { RectVisible(dc, &area) } == 0 {
                    continue;
                }
                if let Some(pixels) = sheet.region_at(id, left, top, radius as u32, radius as u32) {
                    let mut corner = Brush::new(pixels, 1.);
                    let path = rounded(inset([x, y, 2. * edge, 2. * edge], half), edge - half);
                    corner.stroke(&path, stroke as f32, &ink(tint, 255));
                    corner.blit(dc, area);
                }
            }
        }
    });
}

pub fn background(dc: HDC, area: RECT) {
    if with_sheet(|s| {
        let g = s.geometry;
        s.image.blit(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: g.v(g.width) + 2,
                bottom: g.v(g.height) + 2,
            },
        );
    })
    .is_none()
    {
        Canvas(dc).fill(area, colors().surface);
    }
    // Focus never invalidates the full background cache.
    let id = unsafe { GetDlgCtrlID(GetFocus()) };
    let g = layout::get();
    if let Some((x, y, w, h)) = g.position(id) {
        let (dx, dy, r) = match id {
            115 => (14, 12, 16),
            TYPED => (15, 15, 20),
            ORIGINAL | TRANS => (11, 8, 11),
            QUERY => (12, 5, 11),
            _ => return,
        };
        let frame = g.rect(x - dx, y - dy, w + 2 * dx, h + 2 * dy);
        focus_ring(dc, id, frame, g.v(r), g.v(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_backdrop_remains_opaque_and_tiles_stay_at_display_resolution() {
        let mut theme = Colors::load(null_mut());
        for (width, height, dpi, page) in [
            (526, 550, 96, DICTATION),
            (990, 704, 120, RECORD),
            (1920, 1080, 192, LIVE),
            (3840, 2160, 192, TEXT),
        ] {
            let screen = Screen {
                compact: page == DICTATION,
                page,
                ..Screen::default()
            };
            let g = Geometry {
                width,
                height,
                dpi,
                screen,
            };
            for glass in [false, true] {
                theme.glass = glass;
                theme.contrast = false;
                let sheet = Sheet::render(g, theme).unwrap();
                let data = sheet.image.pixels.data();
                assert!(data.len() <= 8 * 1024 * 1024);
                assert!(
                    sheet
                        .image
                        .pixels
                        .pixels()
                        .iter()
                        .all(|px| px.alpha() == 255)
                );
                let id = if screen.compact { 108 } else { HEADER };
                let id = if g.position(id).is_some() { id } else { TITLE };
                let (_, _, w, h) = g.position(id).unwrap();
                let (w, h) = (g.v(w) as u32, g.v(h.min(32)) as u32);
                let tile = sheet.region(id, w, h).unwrap();
                assert_eq!((tile.width(), tile.height()), (w, h));
                assert!(tile.pixels().iter().all(|px| px.alpha() == 255));
                SHEET.replace(Some(sheet));
                release();
                assert!(SHEET.with_borrow(Option::is_none));
            }
        }
    }
}
