//! Icônes dessinées par le code, sur une grille de 16 : aucune police requise.

use eframe::egui::{Atom, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, epaint::CubicBezierShape, vec2};

use super::theme::DARK;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Branch,
    Chevron,
    Close,
    Dots,
    Down,
    PullRequest,
    Refresh,
    Search,
    Up,
    Warning,
}

pub fn paint_icon(painter: &Painter, center: Pos2, size: f32, icon: Icon, color: Color32) {
    let k = size / 16.0;
    let at = |x: f32, y: f32| center + vec2(x - 8.0, y - 8.0) * k;
    let stroke = Stroke::new(1.6 * k, color);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    };
    let ring = |x, y, r: f32| {
        painter.circle_stroke(at(x, y), r * k, stroke);
    };
    match icon {
        Icon::Branch => {
            ring(4.5, 3.5, 1.7);
            ring(4.5, 12.5, 1.7);
            ring(11.5, 5.5, 1.7);
            line(&[(4.5, 5.2), (4.5, 10.8)]);
            let curve = [at(11.5, 7.2), at(11.5, 10.2), at(8.0, 9.8), at(5.9, 11.2)];
            painter.add(CubicBezierShape::from_points_stroke(curve, false, Color32::TRANSPARENT, stroke));
        }
        Icon::Chevron => line(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)]),
        Icon::Close => {
            line(&[(4.5, 4.5), (11.5, 11.5)]);
            line(&[(11.5, 4.5), (4.5, 11.5)]);
        }
        Icon::Dots => {
            for x in [3.5, 8.0, 12.5] {
                painter.circle_filled(at(x, 8.0), 1.2 * k, color);
            }
        }
        Icon::Down => {
            line(&[(8.0, 3.0), (8.0, 12.5)]);
            line(&[(4.5, 9.0), (8.0, 12.5), (11.5, 9.0)]);
        }
        Icon::PullRequest => {
            ring(4.0, 3.5, 1.7);
            ring(4.0, 12.5, 1.7);
            ring(12.0, 12.5, 1.7);
            line(&[(4.0, 5.2), (4.0, 10.8)]);
            line(&[(12.0, 10.8), (12.0, 5.0), (10.8, 3.8), (8.0, 3.8)]);
            line(&[(9.8, 1.8), (7.8, 3.8), (9.8, 5.8)]);
        }
        Icon::Refresh => {
            let arc: Vec<(f32, f32)> = (0..=24)
                .map(|i| (i as f32 / 24.0 * 312.0).to_radians())
                .map(|a| (8.0 + 5.0 * a.cos(), 8.0 + 5.0 * a.sin()))
                .collect();
            line(&arc);
            line(&[(13.0, 2.5), (13.0, 5.5), (10.0, 5.5)]);
        }
        Icon::Search => {
            ring(7.0, 7.0, 4.0);
            line(&[(10.0, 10.0), (13.5, 13.5)]);
        }
        Icon::Up => {
            line(&[(8.0, 13.0), (8.0, 3.5)]);
            line(&[(4.5, 7.0), (8.0, 3.5), (11.5, 7.0)]);
        }
        Icon::Warning => {
            line(&[(8.0, 2.5), (14.0, 13.0), (2.0, 13.0), (8.0, 2.5)]);
            line(&[(8.0, 6.5), (8.0, 9.2)]);
            painter.circle_filled(at(8.0, 11.2), 0.9 * k, color);
        }
    }
}

/// Icône de la couleur du texte voisin, ou de `color`.
pub fn icon(icon: Icon, size: f32, color: Option<Color32>) -> Atom<'static> {
    Atom::paint(vec2(size, size), move |ui, args| {
        paint_icon(ui.painter(), args.rect.center(), size, icon, color.unwrap_or(args.fallback_text_color));
    })
}

/// Le logo de l'application, tel que `crate::icon` le dessine.
pub fn logo(size: f32) -> Atom<'static> {
    Atom::paint(vec2(size, size), move |ui, args| {
        let (bg, ink) = (DARK.accent, DARK.on_accent);
        let rect = Rect::from_center_size(args.rect.center(), vec2(size, size));
        let at = |x: f32, y: f32| rect.min + vec2(x, y) * size;
        let stroke = Stroke::new(0.09 * size, ink);
        let painter = ui.painter();
        painter.rect(rect, 0.22 * size, bg, Stroke::NONE, StrokeKind::Inside);
        painter.line_segment([at(0.36, 0.26), at(0.36, 0.74)], stroke);
        let curve = [at(0.66, 0.40), at(0.66, 0.60), at(0.54, 0.64), at(0.36, 0.74)];
        painter.add(CubicBezierShape::from_points_stroke(curve, false, Color32::TRANSPARENT, stroke));
        for (x, y) in [(0.36, 0.26), (0.36, 0.74), (0.66, 0.40)] {
            painter.circle_filled(at(x, y), 0.085 * size, ink);
        }
    })
}
