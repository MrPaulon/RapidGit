//! Affichage d'un diff : seules les lignes visibles sont dessinées.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2, pos2, vec2,
};

use super::theme::{Palette, semibold};
use super::widgets::{Check, Look, dots_menu, low_button, one_line, paint_check, relative_time, split_path, uneven_rows};
use crate::conflict::Side;
use crate::diff::{Diff, Kind, Line};
use crate::git::Blame;

const LINE: f32 = 21.0;
const HUNK: f32 = 28.0;
const FILE: f32 = 40.0;
const FILE_GAP: f32 = 16.0;
const SELECT: f32 = 28.0;
/// Marge du blame : auteur et date.
const BLAME: f32 = 230.0;

/// Haut de chaque ligne : les débuts de bloc et de fichier sont plus hauts.
fn row_tops(diff: &Diff) -> impl Fn(usize) -> f32 {
    let mut extra = 0.0;
    let heads: Vec<(usize, f32)> = diff
        .heads
        .iter()
        .map(|&i| {
            extra += match diff.lines[i].kind {
                Kind::File if i > 0 => FILE_GAP + FILE - LINE,
                Kind::File | Kind::Conflict => FILE - LINE,
                _ => HUNK - LINE,
            };
            (i, extra)
        })
        .collect();
    move |i| {
        let before = heads.partition_point(|&(head, _)| head < i);
        i as f32 * LINE + if before > 0 { heads[before - 1].1 } else { 0.0 }
    }
}

pub struct DiffOptions<'a> {
    pub reset_scroll: bool,
    /// Ligne à amener à l'écran (résultat de recherche).
    pub scroll_to: Option<usize>,
    /// Lignes écartées du commit, si l'on peut choisir des lignes.
    pub excluded: Option<&'a HashSet<usize>>,
    /// Texte recherché, déjà en minuscules ASCII.
    pub search: &'a str,
    pub current_match: Option<usize>,
    pub blame: Option<&'a Blame>,
    /// Un menu sur chaque en-tête de fichier.
    pub file_menu: bool,
}

pub enum DiffClick {
    Line(usize),
    Hunk(usize),
    /// Conflit à régler, par son rang dans le fichier.
    Resolve(usize, Side),
    /// Commit d'une ligne, par son rang dans le blame.
    Commit(usize),
    /// Historique du fichier dont l'en-tête est à cette ligne.
    FileHistory { line: usize, blame: bool },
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
    /// Longueur et couleur du dossier, dans un en-tête de fichier.
    dir: (usize, Color32),
    base: Color32,
    emph_bg: Color32,
    search_bg: Color32,
    tokens: &'a [crate::diff::Token],
}

/// Une ligne découpée en morceaux : couleur de syntaxe, mot changé, recherche.
fn line_job(text: &str, line: &Line, search: &str, s: &Style) -> egui::text::LayoutJob {
    let mut cuts = vec![0, s.dir.0, text.len()];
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
        let in_dir = a < s.dir.0;
        let base = if in_dir { s.dir.1 } else { s.base };
        let font_id = if in_dir { FontId::proportional(s.font.size) } else { s.font.clone() };
        let color = s.tokens.iter().find(|t| (t.start as usize) <= a && a < t.end as usize).map_or(base, |t| {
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
            egui::TextFormat { font_id, color, background, ..Default::default() },
        );
    }
    job
}

pub fn show_diff(ui: &mut Ui, diff: &Diff, opts: &DiffOptions, p: &Palette) -> Option<DiffClick> {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let font = TextStyle::Monospace.resolve(ui.style());
    let char_width = ui.painter().layout_no_wrap("0".repeat(50), font.clone(), p.text).size().x / 50.0;
    let digits = diff.lines.iter().rev().take(200).map(|l| l.old.max(l.new)).max().unwrap_or(0).max(999).ilog10() as f32 + 1.0;
    let select_w = match opts.blame {
        Some(_) => BLAME,
        None if opts.excluded.is_some() => SELECT,
        None => 6.0,
    };
    let number_width = digits * char_width + 14.0;
    let gutter = select_w + number_width * if opts.blame.is_some() { 1.0 } else { 2.0 };
    let text_x = gutter + 22.0;
    let content_width = text_x + (diff.widest as f32 + 4.0) * char_width;
    let mut clicked = None;

    let mut area = ScrollArea::both().id_salt("diff").auto_shrink(false);
    if opts.reset_scroll {
        area = area.scroll_offset(Vec2::ZERO);
    }
    let top = row_tops(diff);
    if let Some(row) = opts.scroll_to {
        area = area.vertical_scroll_offset((top(row) - ui.available_height() / 3.0).max(0.0));
    }
    uneven_rows(ui, area, (content_width, diff.lines.len()), top, |ui, idx, rect| {
        let clip = ui.clip_rect();
        let left = rect.left();
        let line = &diff.lines[idx];
        let response = ui.interact(rect, ui.scope_id().with(("rangée", idx)), Sense::click());
        let rect = if line.kind == Kind::File { rect.with_min_y(rect.bottom() - FILE) } else { rect };
        let y = rect.center().y;
        let excluded = opts.excluded.is_some_and(|e| e.contains(&idx));
        let (mut bg, sign, color) = match line.kind {
            Kind::Added => (p.add_bg, "+", p.green),
            Kind::Removed => (p.del_bg, "−", p.red),
            Kind::Hunk => (p.hunk_bg, "", p.dim),
            Kind::File => (p.panel, "", p.text),
            Kind::Conflict => (p.hunk_bg, "", p.text),
            Kind::Ours => (p.select, "", p.text),
            Kind::Theirs => (p.add_bg, "", p.text),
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
            Kind::Context | Kind::Ours | Kind::Theirs => (Color32::TRANSPARENT, diff.tokens(idx)),
            _ => (Color32::TRANSPARENT, &[][..]),
        };
        let head = line.kind == Kind::File;
        let dir = if head { split_path(text).0.len() } else { 0 };
        let line_font = if head || line.kind == Kind::Conflict { semibold(14.0) } else { font.clone() };
        let style = Style { font: line_font, dir: (dir, p.dim), base, emph_bg, search_bg: p.search, tokens };
        let galley = ui.painter().layout_job(line_job(text, line, opts.search, &style));
        let (x, from) = match line.kind {
            Kind::File => (clip.left() + 16.0, 0.0),
            Kind::Conflict => (clip.left() + 16.0, 0.0),
            Kind::Hunk => (clip.left() + if opts.excluded.is_some() { SELECT + 14.0 } else { 16.0 }, 0.0),
            _ => (left + text_x, gutter + 20.0),
        };
        let width = galley.size().x;
        let text_clip = clip.with_min_x(clip.left() + from);
        ui.painter().with_clip_rect(text_clip).galley(pos2(x, y - galley.size().y / 2.0), galley, base);
        if cut {
            ui.painter().text(pos2(x + width, y), Align2::LEFT_CENTER, " … ligne coupée", font.clone(), p.amber);
        }
        if head {
            for edge in [rect.top() + 0.5, rect.bottom() - 0.5] {
                ui.painter().hline(clip.x_range(), edge, Stroke::new(1.0, p.line));
            }
            if let Some(file) = diff.files.iter().find(|f| f.line == idx) {
                let mut x = x + width + 12.0;
                for (sign, n, color) in [("+", file.added, p.green), ("−", file.removed, p.red)] {
                    let at = pos2(x, y);
                    x = ui.painter().text(at, Align2::LEFT_CENTER, format!("{sign}{n}"), font.clone(), color).right() + 10.0;
                }
            }
            if opts.file_menu {
                let zone = Rect::from_x_y_ranges(clip.right() - 44.0..=clip.right() - 10.0, rect.y_range());
                let builder = egui::UiBuilder::new().id_salt(("fichier", idx)).max_rect(zone);
                ui.scope_builder(builder.layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                    dots_menu(ui, "Actions sur le fichier", |ui| {
                        for (blame, label) in [(false, "Historique du fichier"), (true, "Qui a écrit chaque ligne (blame)")] {
                            if ui.button(label).clicked() {
                                clicked = Some(DiffClick::FileHistory { line: idx, blame });
                                ui.close();
                            }
                        }
                    });
                });
            }
            return;
        }
        if line.kind == Kind::Conflict {
            let index = diff.lines[..idx].iter().filter(|l| l.kind == Kind::Conflict).count();
            let zone = Rect::from_x_y_ranges(clip.left() + 16.0 + width + 12.0..=clip.right() - 12.0, rect.y_range());
            let builder = egui::UiBuilder::new().id_salt(("conflit", idx)).max_rect(zone);
            ui.scope_builder(builder.layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (side, label) in [
                    (Side::Both, "Garder les deux"),
                    (Side::Theirs, "Garder l'entrante"),
                    (Side::Ours, "Garder l'actuelle"),
                ] {
                    if low_button(ui, Look::Plain, label).clicked() {
                        clicked = Some(DiffClick::Resolve(index, side));
                    }
                }
            });
            return;
        }
        if let Some(blame) = opts.blame
            && let Some(&n) = blame.lines.get(idx)
        {
            let commit = &blame.commits[n];
            let starts = idx == 0 || blame.lines[idx - 1] != n;
            let zone = Rect::from_x_y_ranges(clip.left()..=clip.left() + BLAME - 8.0, rect.y_range());
            let hit = ui.interact(zone, ui.scope_id().with(("blame", idx)), Sense::click());
            if hit.hovered() && !commit.id.is_empty() {
                ui.painter().rect_filled(zone, 0.0, p.hover);
            }
            if starts {
                ui.painter().hline(clip.x_range(), rect.top(), Stroke::new(1.0, p.line));
            }
            // Repris en haut de l'écran quand son début a défilé.
            if starts || rect.top() < clip.top() {
                let small = FontId::proportional(12.5);
                let (author, time) = if commit.id.is_empty() {
                    ("Pas encore committé", String::new())
                } else {
                    (commit.author.as_str(), relative_time(commit.time))
                };
                let time = one_line(ui, &time, small.clone(), p.dim, BLAME);
                let author = one_line(ui, author, small, p.text, BLAME - time.size().x - 40.0);
                let at = |x: f32, h: f32| pos2(x, y - h / 2.0);
                ui.painter().galley(at(zone.right() - 8.0 - time.size().x, time.size().y), time, p.dim);
                ui.painter().galley(at(zone.left() + 14.0, author.size().y), author, p.text);
            }
            if !commit.id.is_empty() {
                let short = &commit.id[..7];
                if hit.on_hover_text(format!("{}\n{short} par {}", commit.summary, commit.author)).clicked() {
                    clicked = Some(DiffClick::Commit(n));
                }
            }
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
            let check = match line.kind {
                Kind::Added | Kind::Removed => Some(if excluded { Check::Off } else { Check::On }),
                Kind::Hunk => {
                    let (mut on, mut total) = (0, 0);
                    for i in diff.hunk_changes(idx) {
                        total += 1;
                        on += usize::from(!ex.contains(&i));
                    }
                    (total > 0).then_some(Check::of(on, total))
                }
                _ => None,
            };
            if let Some(check) = check {
                let center = pos2(clip.left() + 18.0, y);
                let zone = Rect::from_center_size(center, vec2(28.0, LINE));
                let hit = ui.interact(zone, ui.scope_id().with(("ligne", idx)), Sense::click());
                paint_check(ui.painter(), center, check, hit.hovered(), p);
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
    });
    clicked
}
