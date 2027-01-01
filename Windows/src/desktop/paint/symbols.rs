//! Compact line symbols share a 20-point grid at any display scale.
//! The original application icon is always drawn by the Windows icon API.
use super::{brush::*, *};
use tiny_skia::{PathBuilder, Transform};

impl Brush {
    pub fn symbol(&mut self, id: i32, x: f32, y: f32, c: u32) {
        self.dot(x, y, 14.5, c, 28);
        self.glyph(id, x, y, c);
    }

    pub fn glyph(&mut self, id: i32, x: f32, y: f32, c: u32) {
        let saved = self.transform;
        self.transform = saved.pre_translate(x, y);
        let pen = ink(c, 255);
        let edge = 1.5;
        let line = |b: &mut Brush, points: &[(f32, f32)]| b.line(points, edge, c, 255);
        let outline = |b: &mut Brush, frame, r| b.stroke(&rounded(frame, r), edge, &pen);
        match id {
            RECORD | OPEN_STUDIO => {
                for (i, h) in [2., 5., 8., 4., 6., 2.].into_iter().enumerate() {
                    let x = (i as f32 - 2.5) * 3.;
                    line(self, &[(x, -h), (x, h)]);
                }
            }
            LIVE | TEXT => {
                let mut q = PathBuilder::new();
                q.move_to(-6., -6.5);
                q.line_to(6., -6.5);
                q.quad_to(8.5, -6.5, 8.5, -4.);
                q.line_to(8.5, 3.);
                q.quad_to(8.5, 5.5, 6., 5.5);
                q.line_to(0., 5.5);
                q.line_to(-4., 8.5);
                q.line_to(-4., 5.5);
                q.line_to(-6., 5.5);
                q.quad_to(-8.5, 5.5, -8.5, 3.);
                q.line_to(-8.5, -4.);
                q.quad_to(-8.5, -6.5, -6., -6.5);
                q.close();
                if let Some(path) = q.finish() {
                    self.stroke(&path, edge, &pen);
                }
                if id == LIVE {
                    for (a, b, y) in [
                        (-5., -1.5, -2.),
                        (1., 5., -2.),
                        (-5., 2., 1.5),
                        (4.5, 5., 1.5),
                    ] {
                        line(self, &[(a, y), (b, y)]);
                    }
                } else {
                    line(self, &[(-3., 2.5), (0., -4.), (3., 2.5)]);
                    line(self, &[(-2., 0.6), (2., 0.6)]);
                }
            }
            FILE => {
                line(
                    self,
                    &[
                        (-5., 0.),
                        (-5., -7.),
                        (-4., -8.),
                        (2., -8.),
                        (7., -3.),
                        (7., 7.),
                        (6., 8.),
                        (1., 8.),
                    ],
                );
                line(self, &[(2., -8.), (2., -3.), (7., -3.)]);
                outline(self, [-9., 1., 8., 8.], 4.);
                line(self, &[(-5., 3.5), (-5., 6.5)]);
                line(self, &[(-6.5, 5.), (-3.5, 5.)]);
            }
            DICTATION | 109 | INPUT => {
                outline(self, [-3., -8., 6., 10.], 3.);
                let mut q = PathBuilder::new();
                q.move_to(-5.8, -1.5);
                q.cubic_to(-5.8, 7., 5.8, 7., 5.8, -1.5);
                if let Some(path) = q.finish() {
                    self.stroke(&path, edge, &pen);
                }
                line(self, &[(0., 4.8), (0., 8.)]);
                line(self, &[(-3.3, 8.), (3.3, 8.)]);
            }
            FIRST_APP | SECOND_APP => {
                outline(self, [-7.5, -6., 15., 12.], 2.);
                for i in 0..3 {
                    self.dot(-5. + i as f32 * 2.2, -3.5, 0.72, c, 255);
                }
            }
            107 => {
                outline(self, [-8., -5., 16., 10.], 2.);
                for i in 0..5 {
                    for y in [-2.5, 0.] {
                        self.dot((i as f32 - 2.) * 2.6, y, 0.78, c, 255);
                    }
                }
                line(self, &[(-3., 2.5), (3., 2.5)]);
            }
            103 | 119 => {
                if id == 103 {
                    let mut q = PathBuilder::new();
                    q.move_to(0., -8.);
                    q.line_to(7., -5.5);
                    q.line_to(7., 0.);
                    q.quad_to(7., 5., 0., 8.5);
                    q.quad_to(-7., 5., -7., 0.);
                    q.line_to(-7., -5.5);
                    q.close();
                    if let Some(path) = q.finish() {
                        self.stroke(&path, edge, &pen);
                    }
                }
                let s = if id == 103 { 0.7 } else { 1. };
                self.transform = self.transform.pre_scale(s, s);
                outline(self, [-3., -5.5, 6., 8.], 3.);
                self.panel([-5., -1., 10., 7.], 1.6, &pen);
            }
            111 => {
                line(self, &[(-7., -5.), (1., -5.)]);
                line(self, &[(-3., -5.), (-3., 6.)]);
                line(self, &[(3., -7.), (5., -6.), (7., -7.)]);
                line(self, &[(5., -6.), (5., 6.)]);
                line(self, &[(3., 7.), (5., 6.), (7., 7.)]);
            }
            112 | REMOVE => {
                let mut q = PathBuilder::new();
                q.move_to(-4.5, -5.);
                q.cubic_to(-10., 0., -5.8, 7., 0., 7.);
                q.cubic_to(5.8, 7., 10., 0., 4.5, -5.);
                if let Some(path) = q.finish() {
                    self.stroke(&path, edge, &pen);
                }
                line(self, &[(0., -7.), (0., 0.)]);
            }
            OPEN_COMPACT => {
                outline(self, [-7., -1.5, 14., 3.], 1.);
                for f in [-1., 1.] {
                    line(self, &[(-3., f * 6.5), (0., f * 3.6), (3., f * 6.5)]);
                    line(self, &[(0., f * 8.8), (0., f * 4.)]);
                }
            }
            108 => line(self, &[(-3.5, -1.8), (0., 1.8), (3.5, -1.8)]),
            FOLDER => {
                line(
                    self,
                    &[
                        (-7., 0.),
                        (-7., -5.),
                        (-1.5, -5.),
                        (0.5, -3.),
                        (7., -3.),
                        (7., 0.),
                    ],
                );
                self.panel([-7.75, -1.8, 15.5, 8.], 1.8, &pen);
            }
            SWAP => {
                line(self, &[(-7., -2.5), (7., -2.5), (3.5, -6.)]);
                line(self, &[(7., 2.5), (-7., 2.5), (-3.5, 6.)]);
            }
            REFRESH => {
                let mut q = PathBuilder::new();
                q.move_to(2., -5.6);
                q.cubic_to(-3.5, -7., -7., -2., -5.5, 2.5);
                q.cubic_to(-3.5, 8., 5., 8., 6., 0.3);
                if let Some(path) = q.finish() {
                    self.stroke(&path, edge, &pen);
                }
                line(self, &[(0., -9.), (3.4, -5.6), (0., -2.5)]);
            }
            COPY_ORIGINAL | COPY_TRANSLATED => {
                outline(self, [-3., -3., 9., 11.], 1.8);
                line(
                    self,
                    &[
                        (-6., 4.),
                        (-7., 3.),
                        (-7., -6.),
                        (-6., -7.),
                        (1., -7.),
                        (2., -6.),
                    ],
                );
            }
            CLEAR_RESULT | CAP_CLOSE | LAST_REMOVE => {
                line(self, &[(-4.5, -4.5), (4.5, 4.5)]);
                line(self, &[(4.5, -4.5), (-4.5, 4.5)]);
            }
            EXPAND => {
                let a = if layout::get().screen.expanded {
                    6.
                } else {
                    2.
                };
                let b = 8. - a;
                for sx in [-1., 1.] {
                    for sy in [-1., 1.] {
                        line(
                            self,
                            &[(sx * a, sy * b), (sx * b, sy * b), (sx * b, sy * a)],
                        );
                    }
                }
            }
            CAP_STOP => self.panel([-6., -6., 12., 12.], 2., &pen),
            CAP_PAUSE | PAUSE => {
                for f in [-1., 1.] {
                    self.panel([f * 3.1 - 1.9, -6.6, 3.8, 13.2], 1.6, &pen);
                }
            }
            PLAY => {
                let mut q = PathBuilder::new();
                q.move_to(-4., -7.);
                q.line_to(6.7, 0.);
                q.line_to(-4., 7.);
                q.close();
                if let Some(path) = q.finish() {
                    self.fill(&path, &pen);
                }
            }
            EMPTY => {
                for (a, b, y) in [
                    (-9., 9., 2.),
                    (-9., 9., 6.5),
                    (1., 9., -6.5),
                    (1., 9., -2.5),
                ] {
                    self.line(&[(a, y), (b, y)], 1.9, c, 255);
                }
                for x in [-8., -4.] {
                    self.dot(x, -3.8, 1.75, c, 255);
                    line(self, &[(x - 0.9, -4.), (x - 0.9, -6.), (x + 0.8, -7.)]);
                }
            }
            _ => {}
        }
        self.transform = saved;
    }

    pub fn speaker(&mut self, x: f32, y: f32, c: u32, muted: bool) {
        let saved = self.transform;
        self.transform = saved.pre_translate(x, y);
        let mut p = PathBuilder::new();
        p.move_to(-7., -2.6);
        p.line_to(-4., -2.6);
        p.line_to(0., -6.);
        p.line_to(0., 6.);
        p.line_to(-4., 2.6);
        p.line_to(-7., 2.6);
        p.close();
        if let Some(path) = p.finish() {
            self.fill(&path, &ink(c, 255));
        }
        if muted {
            self.line(&[(3., -2.), (7., 2.)], 1.6, c, 255);
            self.line(&[(3., 2.), (7., -2.)], 1.6, c, 255);
        } else {
            for (x, y) in [(2.5, 2.5), (5.4, 4.3)] {
                let mut arc = PathBuilder::new();
                arc.move_to(x, -y);
                arc.quad_to(x + y * 0.7, 0., x, y);
                if let Some(path) = arc.finish() {
                    self.stroke(&path, 1.4, &ink(c, 255));
                }
            }
        }
        self.transform = saved;
    }

    pub fn documents(&mut self, p: Colors, hover: f32) {
        let x = self.w / 2.;
        let y = 44.;
        for (f, c) in [(-1., p.violet), (1., p.mint)] {
            let cx = x + f * (9. + hover * 5.);
            let path = rounded([cx - 15.5, y - 15., 31., 36.], 8.)
                .transform(Transform::from_rotate_at(f * (13. + 10. * hover), cx, y));
            if let Some(paper) = path {
                self.fill(&paper, &ink(c, 45));
                self.stroke(&paper, 1., &ink(c, 82));
            }
        }
        let y = y - 1. - hover * 4.;
        let f = [x - 17., y - 19.5, 34., 39.];
        self.panel(f, 8., &ink(p.accent, 255));
        if p.glass {
            self.glint(f, 8., 40);
        }
        self.line(&[(x, y - 6.), (x, y + 6.)], 2.1, p.on_accent, 255);
        self.line(
            &[(x - 5.5, y + 1.), (x, y + 6.), (x + 5.5, y + 1.)],
            2.1,
            p.on_accent,
            255,
        );
    }
}
