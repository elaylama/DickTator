//! The renderer works in logical pixels. Store B,G,R in tiny-skia's first
//! three channels so a finished opaque tile is already a top-down Win32 DIB.
use super::*;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, Shader, SpreadMode, Stroke, Transform,
};

pub type Frame = [f32; 4];
pub type Ink = Paint<'static>;

pub fn mix(from: u32, to: u32, progress: f32) -> u32 {
    let mut color = 0;
    for shift in [0, 8, 16] {
        let a = ((from >> shift) & 255) as f32;
        let b = ((to >> shift) & 255) as f32;
        color |= ((a + (b - a) * progress.clamp(0., 1.)).round() as u32) << shift;
    }
    color
}

pub fn tone(c: u32, alpha: u8) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, alpha)
}
pub fn ink(c: u32, alpha: u8) -> Ink {
    Ink {
        shader: Shader::SolidColor(tone(c, alpha)),
        ..Default::default()
    }
}
pub fn ramp(from: (f32, f32), to: (f32, f32), colors: &[(u32, u8)]) -> Ink {
    let stops = colors
        .iter()
        .enumerate()
        .map(|(i, &(c, a))| GradientStop::new(i as f32 / (colors.len() - 1) as f32, tone(c, a)))
        .collect();
    Ink {
        shader: LinearGradient::new(
            Point::from_xy(from.0, from.1),
            Point::from_xy(to.0, to.1),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap_or_else(|| Shader::SolidColor(tone(colors[0].0, colors[0].1))),
        ..Default::default()
    }
}

pub fn inset([x, y, w, h]: Frame, d: f32) -> Frame {
    [x + d, y + d, w - 2. * d, h - 2. * d]
}

pub fn rounded([x, y, w, h]: Frame, radius: f32) -> Path {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.);
    let k = r * 0.552_284_8;
    let (b, e) = (y + h, x + w);
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(e - r, y);
    p.cubic_to(e - r + k, y, e, y + r - k, e, y + r);
    p.line_to(e, b - r);
    p.cubic_to(e, b - r + k, e - r + k, b, e - r, b);
    p.line_to(x + r, b);
    p.cubic_to(x + r - k, b, x, b - r + k, x, b - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish().expect("closed finite outline")
}

pub struct Brush {
    pub pixels: Pixmap,
    pub transform: Transform,
    pub w: f32,
    pub h: f32,
}
impl Brush {
    pub fn new(pixels: Pixmap, scale: f32) -> Self {
        Self {
            w: pixels.width() as f32 / scale,
            h: pixels.height() as f32 / scale,
            transform: Transform::from_scale(scale, scale),
            pixels,
        }
    }

    pub fn bounds(&self) -> Frame {
        [0., 0., self.w, self.h]
    }

    pub fn fill(&mut self, path: &Path, paint: &Ink) {
        self.pixels
            .fill_path(path, paint, FillRule::Winding, self.transform, None);
    }
    pub fn stroke(&mut self, path: &Path, width: f32, paint: &Ink) {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        self.pixels
            .stroke_path(path, paint, &stroke, self.transform, None);
    }
    pub fn panel(&mut self, frame: Frame, r: f32, paint: &Ink) {
        self.fill(&rounded(frame, r), paint);
    }
    pub fn rim(&mut self, [x, y, w, h]: Frame, r: f32, strength: u8) {
        let tint = ramp(
            (x, y),
            (x + w, y + h),
            &[
                (WHITE, strength),
                (WHITE, strength / 4),
                (WHITE, strength - strength / 3),
            ],
        );
        self.stroke(&rounded(inset([x, y, w, h], 0.5), r - 0.5), 1., &tint);
    }
    pub fn dot(&mut self, x: f32, y: f32, r: f32, c: u32, a: u8) {
        if let Some(path) = PathBuilder::from_circle(x, y, r) {
            self.fill(&path, &ink(c, a));
        }
    }
    pub fn line(&mut self, points: &[(f32, f32)], width: f32, c: u32, a: u8) {
        let mut p = PathBuilder::new();
        p.move_to(points[0].0, points[0].1);
        for &(x, y) in &points[1..] {
            p.line_to(x, y);
        }
        if let Some(path) = p.finish() {
            self.stroke(&path, width, &ink(c, a));
        }
    }
    pub fn glint(&mut self, frame: Frame, r: f32, strength: u8) {
        let [x, y, _, h] = frame;
        self.panel(
            frame,
            r,
            &ramp((x, y), (x, y + h), &[(WHITE, strength), (WHITE, 0)]),
        );
        self.rim(frame, r, strength.saturating_mul(4));
    }

    pub fn blit(&self, dc: HDC, area: RECT) {
        let w = self.pixels.width() as i32;
        let h = self.pixels.height() as i32;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            StretchDIBits(
                dc,
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                0,
                0,
                w,
                h,
                self.pixels.data().as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
}
