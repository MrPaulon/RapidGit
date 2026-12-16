//! Affichage d'un diff : seules les lignes visibles sont dessinées.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2,
    pos2, vec2,
};

use super::theme::Palette;
use crate::diff::{Diff, Kind, Line};

pub const DIFF_ROW: f32 = 18.0;

pub struct DiffOptions<'a> {
    pub reset_scroll: bool,
    /// Ligne à amener à l'écran (résultat de recherche).
    pub scroll_to: Option<usize>,
    /// Lignes écartées du commit, si l'on peut choisir des lignes.
    pub excluded: Option<&'a HashSet<usize>>,
    /// Texte recherché, déjà en minuscules ASCII.
    pub search: &'a str,
    pub current_match: Option<usize>,
}

pub enum DiffClick {
    Line(usize),
    Hunk(usize),
}

/// Positions de `needle` (minuscules ASCII) dans `hay`, sans tenir compte de la casse ASCII.
pub fn find_all(hay: &str, needle: &str) -> Vec<(usize, usize)> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    let mut out = Vec::new();
    if n.is_empty() || n.len() > h.len() {
        return out;
    }
    let mut i = 0;
    while i + n.len() <= h.len() {
        if h[i..i + n.len()].iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b) {
            out.push((i, i + n.len()));
            i += n.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Lignes du diff qui contiennent `needle`.
pub fn find_matches(diff: &Diff, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    diff.lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !find_all(diff.line_text(l).0, needle).is_empty())
        .map(|(i, _)| i)
        .collect()
}

/// Recule `i` jusqu'à une frontière de caractère.
fn boundary(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

struct Style<'a> {
    font: FontId,
    base: Color32,
    emph_bg: Color32,
    search_bg: Color32,
    tokens: &'a [crate::diff::Token],
}

/// Une ligne découpée en morceaux : couleur de syntaxe, mot changé, recherche.
fn line_job(text: &str, line: &Line, search: &str, s: &Style) -> egui::text::LayoutJob {
    let mut cuts = vec![0, text.len()];
    for t in s.tokens {
        cuts.extend([t.start as usize, t.end as usize]);
    }
    let emph = (line.emph.1 > line.emph.0).then_some((line.emph.0 as usize, line.emph.1 as usize));
    if let Some((a, b)) = emph {
        cuts.extend([a, b]);
    }
    let found = find_all(text, search);
    for &(a, b) in &found {
        cuts.extend([a, b]);
    }
    let mut cuts: Vec<usize> = cuts.into_iter().map(|c| boundary(text, c)).collect();
    cuts.sort_unstable();
    cuts.dedup();

    let mut job = egui::text::LayoutJob::default();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let color = s.tokens.iter().find(|t| (t.start as usize) <= a && a < t.end as usize).map_or(s.base, |t| {
            let [r, g, b] = t.rgb;
            Color32::from_rgb(r, g, b)
        });
        let background = if found.iter().any(|&(x, y)| x <= a && a < y) {
            s.search_bg
        } else if emph.is_some_and(|(x, y)| x <= a && a < y) {
            s.emph_bg
        } else {
            Color32::TRANSPARENT
        };
        job.append(
            &text[a..b],
            0.0,
            egui::TextFormat { font_id: s.font.clone(), color, background, ..Default::default() },
        );
    }
    job
}

pub fn show_diff(ui: &mut Ui, diff: &Diff, opts: &DiffOptions, p: &Palette) -> Option<DiffClick> {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let font = TextStyle::Monospace.resolve(ui.style());
    let char_width = ui.painter().layout_no_wrap("0".repeat(50), font.clone(), p.text).size().x / 50.0;
    let digits = diff.lines.iter().rev().take(200).map(|l| l.old.max(l.new)).max().unwrap_or(0).max(999).ilog10() as f32 + 1.0;
    let select_w = if opts.excluded.is_some() { 22.0 } else { 0.0 };
    let number_width = digits * char_width + 14.0;
    let gutter = select_w + number_width * 2.0;
    let text_x = gutter + 22.0;
    let content_width = text_x + (diff.widest as f32 + 4.0) * char_width;
    let mut clicked = None;

    let mut area = ScrollArea::both().id_salt("diff").auto_shrink(false);
    if opts.reset_scroll {
        area = area.scroll_offset(Vec2::ZERO);
    }
    if let Some(row) = opts.scroll_to {
        area = area.vertical_scroll_offset((row as f32 * DIFF_ROW - ui.available_height() / 3.0).max(0.0));
    }
    area.show_rows(ui, DIFF_ROW, diff.lines.len(), |ui, rows| {
        let clip = ui.clip_rect();
        let left = ui.max_rect().left();
        ui.set_min_width(content_width);
        for idx in rows {
            let line = &diff.lines[idx];
            let (rect, response) =
                ui.allocate_exact_size(vec2(content_width.max(ui.available_width()), DIFF_ROW), Sense::click());
            let y = rect.center().y;
            let excluded = opts.excluded.is_some_and(|e| e.contains(&idx));
            let (mut bg, sign, color) = match line.kind {
                Kind::Added => (p.add_bg, "+", p.green),
                Kind::Removed => (p.del_bg, "−", p.red),
                Kind::Hunk => (p.hunk_bg, "", p.dim),
                Kind::File => (p.panel, "", p.text),
                Kind::Note | Kind::Context => (p.bg, "", p.dim),
            };
            if excluded {
                bg = p.bg;
            }
            let row = Rect::from_x_y_ranges(clip.x_range(), rect.y_range());
            ui.painter().rect_filled(row, 0.0, bg);
            if opts.current_match == Some(idx) {
                ui.painter().rect_stroke(row.shrink(0.5), 0.0, Stroke::new(1.0, p.accent), StrokeKind::Inside);
            }

            let (text, cut) = diff.line_text(line);
            let base = match line.kind {
                _ if excluded => p.dim,
                Kind::Hunk | Kind::Note => p.dim,
                _ => p.text,
            };
            let (emph_bg, tokens) = match line.kind {
                Kind::Added if !excluded => (p.add_emph, diff.tokens(idx)),
                Kind::Removed if !excluded => (p.del_emph, diff.tokens(idx)),
                Kind::Context => (Color32::TRANSPARENT, diff.tokens(idx)),
                _ => (Color32::TRANSPARENT, &[][..]),
            };
            let font_line = if line.kind == Kind::File { FontId::proportional(14.0) } else { font.clone() };
            let style = Style { font: font_line, base, emph_bg, search_bg: p.search, tokens };
            let job = line_job(text, line, opts.search, &style);
            let galley = ui.painter().layout_job(job);
            let x = if line.kind == Kind::File { left + 12.0 } else { left + text_x };
            let text_clip = if line.kind == Kind::File { clip } else { clip.with_min_x(clip.left() + gutter + 20.0) };
            let width = galley.size().x;
            ui.painter().with_clip_rect(text_clip).galley(pos2(x, y - galley.size().y / 2.0), galley, base);
            if cut {
                ui.painter().text(pos2(x + width, y), Align2::LEFT_CENTER, " … ligne coupée", font.clone(), p.amber);
            }
            if line.kind == Kind::File {
                ui.painter().hline(clip.x_range(), rect.top() + 0.5, Stroke::new(1.0, p.line));
                continue;
            }
            // La marge des numéros reste en place pendant le défilement horizontal.
            for (n, right) in [(line.old, select_w + number_width), (line.new, gutter)] {
                if n > 0 {
                    ui.painter().text(pos2(clip.left() + right - 6.0, y), Align2::RIGHT_CENTER, n, font.clone(), p.dim);
                }
            }
            if !sign.is_empty() {
                ui.painter().text(pos2(clip.left() + gutter + 12.0, y), Align2::CENTER_CENTER, sign, font.clone(), color);
            }

            if let Some(ex) = opts.excluded {
                let state = match line.kind {
                    Kind::Added | Kind::Removed => Some(if excluded { 0 } else { 2 }),
                    Kind::Hunk => {
                        let (mut on, mut total) = (0, 0);
                        for i in diff.hunk_changes(idx) {
                            total += 1;
                            on += usize::from(!ex.contains(&i));
                        }
                        (total > 0).then_some(if on == 0 { 0 } else if on == total { 2 } else { 1 })
                    }
                    _ => None,
                };
                if let Some(state) = state {
                    let bx = Rect::from_center_size(pos2(clip.left() + 11.0, y), vec2(12.0, 12.0));
                    let hit = ui.interact(bx.expand(3.0), ui.scope_id().with(("ligne", idx)), Sense::click());
                    let stroke = Stroke::new(1.0, if hit.hovered() { p.text } else { p.dim });
                    match state {
                        2 => {
                            ui.painter().rect_filled(bx, CornerRadius::same(3), p.accent);
                            ui.painter().text(bx.center(), Align2::CENTER_CENTER, "✔", FontId::proportional(10.0), p.on_accent);
                        }
                        1 => {
                            ui.painter().rect_stroke(bx, CornerRadius::same(3), stroke, StrokeKind::Inside);
                            ui.painter().rect_filled(bx.shrink(3.0), CornerRadius::same(1), p.accent);
                        }
                        _ => {
                            ui.painter().rect_stroke(bx, CornerRadius::same(3), stroke, StrokeKind::Inside);
                        }
                    }
                    let tip = if line.kind == Kind::Hunk { "Inclure ou exclure ce bloc du commit" } else { "Inclure ou exclure cette ligne du commit" };
                    if hit.on_hover_text(tip).clicked() {
                        clicked = Some(if line.kind == Kind::Hunk { DiffClick::Hunk(idx) } else { DiffClick::Line(idx) });
                    }
                }
            }

            response.context_menu(|ui| {
                if ui.button("Copier la ligne").clicked() {
                    ui.ctx().copy_text(diff.full_text(line).to_owned());
                    ui.close();
                }
            });
        }
    });
    clicked
}
