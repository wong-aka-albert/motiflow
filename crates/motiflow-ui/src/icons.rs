//! 15px 线性/填充图标，等价于 HTML 里那几个 `<symbol>`。
//! 坐标按 16×16 viewBox 写，绘制时缩放到传入的 rect。

use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Play,
    Pause,
    Stop,
    Record,
    Start,
    End,
    Loop,
    Metro,
    Undo,
    Redo,
    Magnet,
    Grid,
    ZoomH,
    ZoomV,
    Browser,
    Sliders,
    Gear,
    Close,
    Min,
    Max,
    Caret,
    Plus,
    ChevronRight,
    ChevronLeft,
}

struct M<'a> {
    p: &'a Painter,
    r: Rect,
}

impl<'a> M<'a> {
    fn new(p: &'a Painter, r: Rect) -> Self {
        Self { p, r }
    }

    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.r.min + eframe::egui::vec2(x / 16.0 * self.r.width(), y / 16.0 * self.r.height())
    }

    fn w(&self, v: f32) -> f32 {
        v / 16.0 * self.r.width().min(self.r.height())
    }

    fn poly(&self, pts: &[(f32, f32)], c: Color32) {
        self.p.add(Shape::convex_polygon(
            pts.iter().map(|&(x, y)| self.at(x, y)).collect(),
            c,
            Stroke::NONE,
        ));
    }

    fn line(&self, pts: &[(f32, f32)], w: f32, c: Color32) {
        self.p.add(Shape::line(
            pts.iter().map(|&(x, y)| self.at(x, y)).collect(),
            Stroke::new(self.w(w), c),
        ));
    }

    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, cr: f32, c: Color32) {
        self.p.rect_filled(
            Rect::from_min_max(self.at(x0, y0), self.at(x1, y1)),
            CornerRadius::same(cr as u8),
            c,
        );
    }

    fn rect_stroke(&self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: Color32) {
        self.p.rect_stroke(
            Rect::from_min_max(self.at(x0, y0), self.at(x1, y1)),
            CornerRadius::ZERO,
            Stroke::new(self.w(w), c),
            eframe::egui::StrokeKind::Inside,
        );
    }

    fn circle(&self, cx: f32, cy: f32, r: f32, c: Color32) {
        self.p.circle_filled(self.at(cx, cy), self.w(r), c);
    }

    fn circle_stroke(&self, cx: f32, cy: f32, r: f32, w: f32, c: Color32) {
        self.p
            .circle_stroke(self.at(cx, cy), self.w(r), Stroke::new(self.w(w), c));
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(&self, cx: f32, cy: f32, rx: f32, ry: f32, a0: f32, a1: f32, w: f32, c: Color32) {
        let n = 24;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let t = a0 + (a1 - a0) * i as f32 / n as f32;
                self.at(cx + rx * t.cos(), cy + ry * t.sin())
            })
            .collect();
        self.p.add(Shape::line(pts, Stroke::new(self.w(w), c)));
    }

    /// 箭头尖在 `tip`，`ang` 是箭头朝向（弧度，屏幕坐标，0 = 向右）。
    fn arrow(&self, tip: (f32, f32), ang: f32, size: f32, c: Color32) {
        let (x, y) = tip;
        let s = size;
        let bx = x - s * ang.cos();
        let by = y - s * ang.sin();
        let px = -ang.sin() * s * 0.52;
        let py = ang.cos() * s * 0.52;
        self.poly(&[(x, y), (bx + px, by + py), (bx - px, by - py)], c);
    }
}

pub fn draw(p: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let m = M::new(p, rect);
    use std::f32::consts::{FRAC_PI_2, PI};
    match icon {
        Icon::Play => m.poly(&[(4.0, 2.5), (4.0, 13.5), (13.0, 8.0)], color),
        Icon::Pause => {
            m.rect(4.2, 3.0, 7.0, 13.0, 1.0, color);
            m.rect(9.0, 3.0, 11.8, 13.0, 1.0, color);
        }
        Icon::Stop => m.rect(3.5, 3.5, 12.5, 12.5, 1.2, color),
        Icon::Record => m.circle(8.0, 8.0, 4.6, color),
        Icon::Start => {
            m.rect(4.0, 2.5, 5.6, 13.5, 0.4, color);
            m.poly(&[(13.0, 2.5), (13.0, 13.5), (6.0, 8.0)], color);
        }
        Icon::End => {
            m.poly(&[(3.0, 2.5), (3.0, 13.5), (10.0, 8.0)], color);
            m.rect(10.4, 2.5, 12.0, 13.5, 0.4, color);
        }
        Icon::Loop => {
            m.line(&[(4.0, 4.6), (11.6, 4.6)], 1.5, color);
            m.arrow((13.2, 4.6), 0.0, 2.8, color);
            m.line(&[(12.4, 4.6), (12.4, 8.2)], 1.5, color);
            m.line(&[(12.0, 11.4), (4.4, 11.4)], 1.5, color);
            m.arrow((2.8, 11.4), PI, 2.8, color);
            m.line(&[(3.6, 11.4), (3.6, 7.8)], 1.5, color);
        }
        Icon::Metro => {
            m.line(
                &[
                    (6.6, 1.8),
                    (9.4, 1.8),
                    (12.6, 14.2),
                    (3.4, 14.2),
                    (6.6, 1.8),
                ],
                1.4,
                color,
            );
            m.line(&[(8.0, 4.4), (6.4, 14.2)], 1.2, color);
        }
        Icon::Undo => {
            m.poly(&[(2.0, 4.8), (6.2, 1.7), (6.2, 7.9)], color);
            m.line(&[(6.0, 3.1), (9.0, 3.1)], 1.5, color);
            m.arc(9.0, 7.9, 4.8, 4.8, -FRAC_PI_2, FRAC_PI_2, 1.5, color);
            m.line(&[(9.0, 12.7), (4.0, 12.7)], 1.5, color);
        }
        Icon::Redo => {
            m.poly(&[(14.0, 4.8), (9.8, 1.7), (9.8, 7.9)], color);
            m.line(&[(10.0, 3.1), (7.0, 3.1)], 1.5, color);
            m.arc(7.0, 7.9, 4.8, 4.8, FRAC_PI_2, PI + FRAC_PI_2, 1.5, color);
            m.line(&[(7.0, 12.7), (12.0, 12.7)], 1.5, color);
        }
        Icon::Magnet => {
            m.rect(2.7, 1.4, 6.1, 4.2, 0.4, color);
            m.rect(9.9, 1.4, 13.3, 4.2, 0.4, color);
            m.line(&[(4.4, 4.0), (4.4, 7.4)], 2.2, color);
            m.line(&[(11.6, 4.0), (11.6, 7.4)], 2.2, color);
            m.arc(8.0, 7.4, 3.6, 3.6, 0.0, PI, 2.2, color);
        }
        Icon::Grid => {
            m.rect(1.5, 1.5, 6.5, 6.5, 0.6, color);
            m.rect(9.5, 1.5, 14.5, 6.5, 0.6, color);
            m.rect(1.5, 9.5, 6.5, 14.5, 0.6, color);
            m.rect(9.5, 9.5, 14.5, 14.5, 0.6, color);
        }
        Icon::ZoomH => {
            m.line(&[(2.5, 8.0), (13.5, 8.0)], 1.4, color);
            m.arrow((14.2, 8.0), 0.0, 2.4, color);
            m.arrow((1.8, 8.0), PI, 2.4, color);
            m.line(&[(3.2, 5.0), (3.2, 11.0)], 1.4, color);
            m.line(&[(12.8, 5.0), (12.8, 11.0)], 1.4, color);
        }
        Icon::ZoomV => {
            m.line(&[(8.0, 2.5), (8.0, 13.5)], 1.4, color);
            m.arrow((8.0, 14.2), FRAC_PI_2, 2.4, color);
            m.arrow((8.0, 1.8), -FRAC_PI_2, 2.4, color);
            m.line(&[(5.0, 3.2), (11.0, 3.2)], 1.4, color);
            m.line(&[(5.0, 12.8), (11.0, 12.8)], 1.4, color);
        }
        Icon::Browser => m.poly(
            &[
                (1.5, 3.2),
                (5.8, 3.2),
                (7.2, 4.9),
                (14.5, 4.9),
                (14.5, 13.8),
                (1.5, 13.8),
            ],
            color,
        ),
        Icon::Sliders => {
            m.line(&[(2.0, 4.5), (14.0, 4.5)], 1.4, color);
            m.rect(9.6, 2.3, 12.4, 6.7, 1.0, color);
            m.line(&[(2.0, 8.0), (14.0, 8.0)], 1.4, color);
            m.rect(4.6, 5.8, 7.4, 10.2, 1.0, color);
            m.line(&[(2.0, 11.5), (14.0, 11.5)], 1.4, color);
            m.rect(7.0, 9.3, 9.8, 13.7, 1.0, color);
        }
        Icon::Gear => {
            m.circle_stroke(8.0, 8.0, 2.5, 1.4, color);
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                let (s, c) = a.sin_cos();
                m.line(
                    &[
                        (8.0 + s * 4.0, 8.0 + c * 4.0),
                        (8.0 + s * 5.6, 8.0 + c * 5.6),
                    ],
                    2.1,
                    color,
                );
            }
        }
        Icon::Close => {
            m.line(&[(4.0, 4.0), (12.0, 12.0)], 1.4, color);
            m.line(&[(12.0, 4.0), (4.0, 12.0)], 1.4, color);
        }
        Icon::Min => m.rect(3.0, 7.3, 13.0, 8.7, 0.2, color),
        Icon::Max => m.rect_stroke(3.6, 3.6, 12.4, 12.4, 1.3, color),
        Icon::Caret => m.poly(&[(5.6, 6.4), (10.4, 6.4), (8.0, 10.0)], color),
        Icon::Plus => {
            m.line(&[(8.0, 4.0), (8.0, 12.0)], 1.3, color);
            m.line(&[(4.0, 8.0), (12.0, 8.0)], 1.3, color);
        }
        Icon::ChevronRight => m.line(&[(6.0, 4.0), (10.0, 8.0), (6.0, 12.0)], 1.4, color),
        Icon::ChevronLeft => m.line(&[(10.0, 4.0), (6.0, 8.0), (10.0, 12.0)], 1.4, color),
    }
}
