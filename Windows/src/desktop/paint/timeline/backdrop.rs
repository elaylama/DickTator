//! One native-resolution BGRX frame and one byte of coverage per waveform pixel.
//! Moving the playhead changes only the intervening columns and two small cursors.
use super::*;
use brush::Brush;
use tiny_skia::{Mask, Pixmap, PremultipliedColorU8 as Pixel};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
type Tints = [[Pixel; 256]; 2]; // past/future colors indexed by coverage

pub(super) struct Backdrop {
    pub(super) axis: Axis,
    image: Brush,
    coverage: Mask,
    colors: Vec<Tints>,
    previous: Option<Cursor>,
}

fn pixel(c: u32) -> Pixel {
    Pixel::from_rgba((c >> 16) as u8, (c >> 8) as u8, c as u8, 255).unwrap()
}

fn blend(bg: Pixel, fg: Pixel, alpha: u8) -> Pixel {
    let color = |p: Pixel| u32::from_be_bytes([0, p.red(), p.green(), p.blue()]);
    match alpha {
        0 => bg,
        255 => fg,
        _ => pixel(brush::mix(color(bg), color(fg), alpha as f32 / 255.)),
    }
}

fn edge(radius: f32, dx: f32, dy: f32) -> u8 {
    let coverage = radius + 0.5 - (dx * dx + dy * dy).sqrt();
    (coverage.clamp(0., 1.) * 255.).round() as u8
}

// Rasterize only the short rounded tips with subpixel coverage. The rectangular
// body and two-pixel quiet marks keep their exact track color and peak height.
fn bar(mask: &mut Mask, rect: RECT) {
    let width = mask.width() as usize;
    let w = (rect.right - rect.left) as usize;
    let h = (rect.bottom - rect.top) as usize;
    let radius = w.min(h) as f32 * 0.5;
    for y in 0..h {
        let start = (rect.top as usize + y) * width + rect.left as usize;
        let line = &mut mask.data_mut()[start..start + w];
        let dy = radius - y.min(h - 1 - y) as f32 - 0.5;
        if dy <= 0. || h <= 2 {
            line.fill(255);
        } else {
            for (x, a) in line.iter_mut().enumerate() {
                let dx = (radius - x.min(w - 1 - x) as f32 - 0.5).max(0.);
                *a = edge(radius, dx, dy);
            }
        }
    }
}

impl Backdrop {
    pub(super) fn new(
        dc: HDC,
        axis: Axis,
        rows: &Waveform,
        solo: Option<usize>,
        duration: u64,
    ) -> Option<Self> {
        let mut frame = Self::raster(axis, rows, solo)?;
        if axis.full && !labels(dc, axis, duration, frame.image.pixels.data_mut()) {
            return None;
        }
        Some(frame)
    }

    fn raster(axis: Axis, rows: &Waveform, solo: Option<usize>) -> Option<Self> {
        let (width, height) = (
            u32::try_from(axis.width).ok()?,
            u32::try_from(axis.height).ok()?,
        );
        if !(1..=4).contains(&rows.len())
            || width > 16_384
            || 5 * u64::from(width) * u64::from(height) + (rows.len() * size_of::<Tints>()) as u64
                > MAX_BYTES
            || axis.dpi < 60
            || axis.span() <= 0
            || axis.depth() < (axis.v(2) + axis.v(1)) * rows.len() as i32
            || axis.top() + axis.depth() < axis.top().max(axis.v(4)) + axis.v(3)
        {
            return None;
        }
        let mut image = Brush::new(Pixmap::new(width, height)?, 1.);
        // The first restore fills the body. Full views also get native labels below it.
        let bottom = axis.top() + axis.depth();
        if !axis.full {
            image.pixels.pixels_mut()[(bottom * axis.width) as usize..].fill(pixel(axis.bg()));
        }
        let mut coverage = Mask::new(width, bottom as u32)?;
        axis.bars(rows, |_, rect| bar(&mut coverage, rect));
        let colors = (0..rows.len())
            .map(|i| {
                axis.tints(i, solo).map(|tint| {
                    std::array::from_fn(|a| blend(pixel(axis.bg()), pixel(tint), a as u8))
                })
            })
            .collect();
        Some(Self {
            axis,
            image,
            coverage,
            colors,
            previous: None,
        })
    }

    pub(super) fn draw(&mut self, dc: HDC, area: RECT, cursor: Cursor) {
        self.update(cursor);
        self.image.blit(dc, area);
    }

    fn update(&mut self, cursor: Cursor) {
        if self.previous == Some(cursor) {
            return;
        }
        let g = self.axis;
        let cut = g.cut(cursor.x);
        if let Some(old) = self.previous {
            // Restore both cursor footprints and any whole bars that changed side.
            let r = g.v(3) + 1;
            let left = (old.x.min(cursor.x) - r).max(0);
            let right = (old.x.max(cursor.x) + r)
                .max(cut)
                .max(g.cut(old.x))
                .min(g.width);
            self.restore(left, right, cut);
            if let Some(x) = old.hover
                && !(left..right).contains(&x)
            {
                self.restore(x, x + 1, cut);
            }
        } else {
            self.restore(0, g.width, cut);
        }
        let pixels = self.image.pixels.pixels_mut();
        let mut line = |left: i32, width: i32, tint: Pixel| {
            for y in g.top()..g.top() + g.depth() {
                let start = (y * g.width + left) as usize;
                pixels[start..start + width as usize].fill(tint);
            }
        };
        let ink = pixel(g.theme.ink);
        if let Some(x) = cursor.hover {
            line(x, 1, pixel(g.theme.dim));
        }
        line(cursor.x - g.v(1), g.v(2), ink);
        let r = g.v(3);
        let y = g.top().max(g.v(4));
        for dy in -r..r {
            let offset = ((y + dy) * g.width + cursor.x - r) as usize;
            for (dx, p) in (-r..r).zip(&mut pixels[offset..offset + 2 * r as usize]) {
                *p = blend(*p, ink, edge(r as f32, dx as f32 + 0.5, dy as f32 + 0.5));
            }
        }
        self.previous = Some(cursor);
    }

    fn restore(&mut self, left: i32, right: i32, cut: i32) {
        let g = self.axis;
        let ticks = [g.tick(0), g.tick(1), g.tick(2), g.tick(3), g.tick(4)];
        let n = self.colors.len();
        let split = (cut - left).clamp(0, right - left) as usize;
        let pixels = self.image.pixels.pixels_mut();
        let mask = self.coverage.data();
        for y in 0..g.top() + g.depth() {
            let offset = (y * g.width) as usize;
            let range = offset + left as usize..offset + right as usize;
            let dst = &mut pixels[range.clone()];
            if y < g.top() {
                dst.fill(pixel(g.bg()));
                continue;
            }
            // Invert floor(lane * depth / n) so fractional rows meet without gaps.
            let lane = (((y - g.top() + 1) as usize) * n - 1) / g.depth() as usize;
            let [past, future] = &self.colors[lane];
            let src = &mask[range];
            for (p, &a) in dst[..split].iter_mut().zip(&src[..split]) {
                *p = past[a as usize];
            }
            for (p, &a) in dst[split..].iter_mut().zip(&src[split..]) {
                *p = future[a as usize];
            }
            if g.full {
                for x in ticks {
                    if (left..right).contains(&x) {
                        let idx = (x - left) as usize;
                        let bar = if x < cut { past[255] } else { future[255] };
                        dst[idx] = blend(pixel(g.theme.line), bar, src[idx]);
                    }
                }
            }
        }
    }
}

// Draw the timestamp strip once with the control's real font and native text layout.
// Copy only this initialized offscreen strip. No other control or screen is read.
fn labels(dc: HDC, axis: Axis, duration: u64, pixels: &mut [u8]) -> bool {
    let top = axis.top() + axis.depth();
    let height = axis.height - top;
    let bytes = &mut pixels[(top * axis.width * 4) as usize..];
    unsafe {
        let mem = CreateCompatibleDC(dc);
        if mem.is_null() {
            return false;
        }
        let bitmap = CreateCompatibleBitmap(dc, axis.width, height);
        if bitmap.is_null() {
            DeleteDC(mem);
            return false;
        }
        let old = SelectObject(mem, bitmap);
        let mut ok = false;
        if !old.is_null() {
            Canvas(mem).fill(
                RECT {
                    left: 0,
                    top: 0,
                    right: axis.width,
                    bottom: height,
                },
                axis.bg(),
            );
            axis.labels(mem, 0, duration);
            SelectObject(mem, old);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: axis.width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            ok = GetDIBits(
                mem,
                bitmap,
                0,
                height as u32,
                bytes.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            ) == height;
            for p in bytes.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        }
        DeleteObject(bitmap);
        DeleteDC(mem);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis(dpi: i32, full: bool) -> Axis {
        Axis {
            width: layout::scale(301, dpi),
            height: layout::scale(if full { 132 } else { 30 }, dpi),
            dpi,
            full,
            theme: colors(),
            font: 0,
        }
    }

    #[test]
    fn rounded_peaks_keep_their_full_height_and_whole_bar_threshold() {
        let mut peaks = vec![0; 2048];
        peaks[2047] = 255;
        for dpi in [60, 96, 120, 144, 168, 192, 288] {
            let g = axis(dpi, true);
            let mut bars = Vec::new();
            g.bars(&vec![peaks.clone()], |_, r| bars.push(r));
            for (i, r) in bars.iter().enumerate() {
                let last = i + 1 == bars.len();
                let h = if last { g.depth() - g.v(5) } else { g.v(2) };
                assert_eq!(r.bottom - r.top, h);
                assert_eq!(g.cut(r.left), r.left);
                assert_eq!(g.cut(r.left + 1), g.boundary(i as i32 + 1));
            }
        }
    }

    #[test]
    fn moving_back_and_forth_matches_a_clean_frame_even_with_hover_and_solo() {
        for (dpi, n, full) in [
            (60, 1, false),
            (96, 4, true),
            (120, 2, true),
            (144, 3, false),
            (144, 4, true),
            (192, 4, true),
        ] {
            let g = axis(dpi, full);
            let solo = (n > 1).then_some(1);
            let rows = vec![vec![0, 25, 255, 75, 180]; n];
            let mut frame = Backdrop::raster(g, &rows, solo).unwrap();
            let start = g.pad();
            let end = g.width - start;
            for (x, hover) in [
                (start, Some(end)),
                (start + 1, None),
                (g.tick(2), Some(start)),
                (end, Some(end)),
                (end - 1, Some(start)),
                (g.tick(1), None),
                (start, None),
            ] {
                let cursor = Cursor { x, hover };
                frame.update(cursor);
                let mut reference = Backdrop::raster(g, &rows, solo).unwrap();
                reference.update(cursor);
                assert!(
                    frame.image.pixels.data() == reference.image.pixels.data(),
                    "dpi={dpi}, x={x}"
                );
            }
        }
    }

    #[test]
    fn cache_is_bounded_and_released_when_the_trackbar_disappears() {
        let g = axis(192, true);
        let rows = vec![vec![75]; 4];
        assert!(Backdrop::raster(Axis { width: 12_000, ..g }, &rows, None).is_none());
        assert!(Backdrop::raster(Axis { height: 3, ..g }, &rows, None).is_none());
        BACKDROP.replace(Backdrop::raster(g, &rows, None));
        assert!(BACKDROP.with_borrow(Option::is_some));
        pointer(null_mut(), WM_SHOWWINDOW, 0);
        assert!(BACKDROP.with_borrow(Option::is_none));
    }
}
