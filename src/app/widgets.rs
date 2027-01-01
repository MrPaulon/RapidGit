//! Petits éléments d'interface partagés.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::containers::menu::{MenuButton, SubMenuButton};
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align, Atom, Button, Color32, FontId, Galley, IntoAtoms, Layout, Margin, Painter, Pos2, Rect, Response, RichText,
    Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, vec2,
};

use super::icons::{Icon, icon};
use super::theme::{Palette, palette, semibold};
use crate::git::{Change, Entry};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    Primary,
    /// Détruit quelque chose.
    Danger,
}

pub fn button<'a>(ui: &mut Ui, look: Look, enabled: bool, atoms: impl IntoAtoms<'a>) -> Response {
    sized_button(ui, look, enabled, vec2(0.0, 32.0), atoms)
}

/// Bouton plus bas, pour les en-têtes et les lignes de tableau.
pub fn low_button<'a>(ui: &mut Ui, look: Look, atoms: impl IntoAtoms<'a>) -> Response {
    sized_button(ui, look, true, vec2(0.0, 28.0), atoms)
}

/// Comme `low_button`, mais peut être désactivé.
pub fn header_button<'a>(ui: &mut Ui, look: Look, enabled: bool, atoms: impl IntoAtoms<'a>) -> Response {
    sized_button(ui, look, enabled, vec2(0.0, 28.0), atoms)
}

pub fn wide_button(ui: &mut Ui, look: Look, enabled: bool, text: &str) -> Response {
    let size = vec2(ui.available_width(), 36.0);
    sized_button(ui, look, enabled, size, (Atom::grow(), text, Atom::grow()))
}

fn sized_button<'a>(ui: &mut Ui, look: Look, enabled: bool, size: Vec2, atoms: impl IntoAtoms<'a>) -> Response {
    let p = palette(ui);
    let mut atoms = atoms.into_atoms();
    if look != Look::Plain {
        atoms.map_texts(|t| RichText::new(t.text()).font(semibold(14.0)).into());
    }
    let button = Button::new(atoms).min_size(size);
    let (fill, ink) = if look == Look::Danger { (p.red, p.bg) } else { (p.accent, p.on_accent) };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.y = 4.0;
        if look == Look::Plain || !enabled {
            return ui.add_enabled(enabled, button);
        }
        let w = &mut ui.visuals_mut().widgets;
        for (state, fill) in [
            (&mut w.inactive, fill),
            (&mut w.hovered, fill.gamma_multiply(0.9)),
            (&mut w.active, fill.gamma_multiply(0.8)),
            (&mut w.open, fill.gamma_multiply(0.8)),
        ] {
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, fill);
            state.fg_stroke.color = ink;
        }
        ui.add(button)
    })
    .inner
}

pub fn icon_button(ui: &mut Ui, kind: Icon, enabled: bool, label: &str) -> Response {
    let dim = palette(ui).dim;
    let button = Button::new(icon(kind, 16.0, Some(dim))).frame_when_inactive(false).min_size(vec2(32.0, 32.0));
    let response = ui.add_enabled(enabled, button);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    response.on_hover_text(label)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Off,
    Part,
    On,
}

impl Check {
    pub fn of(on: usize, total: usize) -> Check {
        match on {
            0 => Check::Off,
            _ if on == total => Check::On,
            _ => Check::Part,
        }
    }
}

pub fn paint_check(painter: &Painter, center: Pos2, check: Check, hovered: bool, p: &Palette) {
    let rect = Rect::from_center_size(center, vec2(16.0, 16.0));
    if check == Check::Off {
        let color = if hovered { p.text } else { p.edge };
        painter.rect_stroke(rect, 4.0, Stroke::new(1.0, color), StrokeKind::Inside);
        return;
    }
    painter.rect_filled(rect, 4.0, p.accent);
    let points: &[(f32, f32)] = match check {
        Check::Part => &[(-2.7, 0.0), (2.7, 0.0)],
        _ => &[(-3.0, 0.2), (-1.0, 2.3), (3.0, -1.9)],
    };
    let points = points.iter().map(|&(x, y)| center + vec2(x, y)).collect();
    painter.add(Shape::line(points, Stroke::new(1.8, p.on_accent)));
}

pub fn checkbox(ui: &mut Ui, check: Check, label: &str) -> Response {
    let p = palette(ui);
    let (rect, place) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    let response = ui.interact(rect.expand(5.0), place.id.with("case"), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), check != Check::Off, label));
    paint_check(ui.painter(), rect.center(), check, response.hovered(), p);
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 5.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
    }
    response
}

/// Champ d'une ligne avec une loupe.
pub fn search_field<'t>(text: &'t mut String, hint: &'static str, p: &Palette) -> TextEdit<'t> {
    TextEdit::singleline(text)
        .prefix(icon(Icon::Search, 16.0, Some(p.dim)))
        .hint_text(hint)
        .margin(Margin::symmetric(10, 7))
        .desired_width(f32::INFINITY)
}

/// Liste défilante aux lignes de hauteurs différentes : `top` donne le haut de
/// chacune, et seules celles à l'écran sont dessinées.
pub fn uneven_rows(
    ui: &mut Ui,
    area: ScrollArea,
    (min_width, len): (f32, usize),
    top: impl Fn(usize) -> f32,
    mut row: impl FnMut(&mut Ui, usize, Rect),
) {
    area.show_viewport(ui, |ui, view| {
        let width = min_width.max(ui.available_width());
        ui.set_min_size(vec2(width, top(len)));
        let origin = ui.max_rect().min;
        let (mut first, mut end) = (0, len);
        while first < end {
            let middle = (first + end) / 2;
            if top(middle + 1) > view.top() { end = middle } else { first = middle + 1 }
        }
        for i in (first..len).take_while(|&i| top(i) < view.bottom()) {
            let rect = Rect::from_min_max(origin + vec2(0.0, top(i)), origin + vec2(width, top(i + 1)));
            row(ui, i, rect);
        }
    });
}

/// « 1 fichier », « 3 fichiers ».
pub fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n > 1 { "s" } else { "" })
}

/// Dossier et nom : `src/app/` et `mod.rs`.
pub fn split_path(path: &str) -> (&str, &str) {
    path.split_at(path.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1))
}

/// Chemin en titre : le nom ressort, le dossier s'efface.
pub fn path_job(path: &str, p: &Palette) -> LayoutJob {
    let (dir, name) = split_path(path);
    let mut job = LayoutJob::default();
    job.append(dir, 0.0, egui::TextFormat::simple(FontId::proportional(14.0), p.dim));
    job.append(name, 0.0, egui::TextFormat::simple(semibold(14.0), p.text));
    job
}

pub fn line_counts(ui: &mut Ui, added: usize, removed: usize) {
    let p = palette(ui);
    ui.label(RichText::new(format!("+{added}")).monospace().color(p.green));
    ui.label(RichText::new(format!("−{removed}")).monospace().color(p.red));
}

/// Texte sur une ligne, coupé au-delà de `width`.
pub fn one_line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width);
    ui.painter().layout_job(job)
}

/// Menu de la barre du haut : ce qu'on choisit, au-dessus du choix actuel.
pub fn picker(
    ui: &mut Ui,
    mark: Atom<'_>,
    label: &str,
    value: (&str, Color32),
    max_width: f32,
    content: impl FnOnce(&mut Ui),
) -> Response {
    let p = palette(ui);
    let label_line = one_line(ui, label, FontId::proportional(11.5), p.dim, max_width);
    let value_line = one_line(ui, value.0, semibold(14.0), value.1, max_width);
    let size = vec2(label_line.size().x.max(value_line.size().x), 34.0);
    let lines = Atom::paint(size, move |ui, args| {
        let r = args.rect;
        ui.painter().galley(r.min, label_line.clone(), Color32::PLACEHOLDER);
        ui.painter().galley(r.left_bottom() - vec2(0.0, value_line.size().y), value_line.clone(), Color32::PLACEHOLDER);
    });
    let button = Button::new((mark, lines, icon(Icon::Chevron, 16.0, Some(p.dim))))
        .frame_when_inactive(false)
        .min_size(vec2(0.0, 42.0));
    let (response, _) = MenuButton::from_button(button).ui(ui, |ui| {
        ui.spacing_mut().button_padding = vec2(10.0, 6.0);
        let selection = &mut ui.visuals_mut().selection;
        selection.bg_fill = p.select;
        selection.stroke.color = p.text;
        content(ui);
    });
    let name = format!("{label} : {}", value.0);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &name));
    response.on_hover_text(value.0)
}

pub fn dots_menu(ui: &mut Ui, label: &str, content: impl FnOnce(&mut Ui)) {
    let dim = palette(ui).dim;
    let button = Button::new(icon(Icon::Dots, 16.0, Some(dim))).frame_when_inactive(false).min_size(vec2(32.0, 32.0));
    let (response, _) = MenuButton::from_button(button).ui(ui, content);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    response.on_hover_text(label);
}

/// Une ligne de menu et ses autres actions, derrière « … ». Un menu contextuel
/// ne convient pas ici : egui n'ouvre qu'un menu à la fois, il fermerait celui-ci.
pub fn menu_row<'a>(ui: &mut Ui, enabled: bool, row: Button<'a>, label: &str, more: impl FnOnce(&mut Ui)) -> Response {
    let dim = palette(ui).dim;
    let height = ui.spacing().interact_size.y.max(30.0);
    let layout = Layout::right_to_left(Align::Center);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), height), layout, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let dots = Button::new(icon(Icon::Dots, 16.0, Some(dim))).frame_when_inactive(false).min_size(vec2(32.0, height));
        let (response, _) = SubMenuButton::from_button(dots).ui(ui, more);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
        let row = row.min_size(vec2(ui.available_width(), height));
        ui.with_layout(Layout::top_down(Align::Min), |ui| ui.add_enabled(enabled, row)).inner
    })
    .inner
}

pub fn centered_message(ui: &mut Ui, title: &str, detail: &str) {
    let p = palette(ui);
    let area = Rect::from_center_size(ui.max_rect().center(), vec2(ui.available_width().min(520.0), 80.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Center)), |ui| {
        if !title.is_empty() {
            ui.label(RichText::new(title).size(18.0));
        }
        ui.label(RichText::new(detail).color(p.dim));
    });
}

/// Nom du fichier d'abord, dossier en retrait : c'est le nom qu'on cherche.
pub fn file_label(ui: &mut Ui, path: &str, selected: bool, p: &Palette) {
    let (dir, name) = split_path(path);
    let mut job = LayoutJob::default();
    let format = |font_id, color| egui::TextFormat { font_id, color, valign: Align::Center, ..Default::default() };
    let font = if selected { semibold(14.0) } else { FontId::proportional(14.0) };
    job.append(name, 0.0, format(font, p.text));
    if !dir.is_empty() {
        job.append(dir.trim_end_matches('/'), 8.0, format(FontId::proportional(12.0), p.dim));
    }
    ui.add(egui::Label::new(job).truncate().selectable(false).sense(Sense::empty()));
}

pub fn change_mark(change: Change, p: &Palette) -> (&'static str, Color32, &'static str) {
    match change {
        Change::Added => ("A", p.green, "Nouveau"),
        Change::Modified => ("M", p.amber, "Modifié"),
        Change::Deleted => ("S", p.red, "Supprimé"),
        Change::Renamed => ("R", p.amber, "Renommé"),
        Change::Conflicted => ("!", p.red, "En conflit"),
    }
}

pub fn hover_name(entry: &Entry) -> String {
    match &entry.orig {
        Some(orig) => format!("{} → {}", orig.display(), entry.name),
        None => entry.name.clone(),
    }
}

pub fn repo_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Le dossier personnel s'écrit `~`.
pub fn short_path(path: &Path) -> String {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match home.filter(|h| !h.is_empty()).and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

pub fn ms(d: Duration) -> String {
    if d.as_millis() < 1 { "< 1 ms".into() } else { format!("{} ms", d.as_millis()) }
}

/// « il y a 5 min », « il y a 3 j »…
pub fn relative_time(secs: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let d = (now - secs).max(0);
    match d {
        0..60 => "à l'instant".into(),
        60..3600 => format!("il y a {} min", d / 60),
        3600..86_400 => format!("il y a {} h", d / 3600),
        86_400..2_592_000 => format!("il y a {} j", d / 86_400),
        2_592_000..31_536_000 => format!("il y a {} mois", d / 2_592_000),
        _ => format!("il y a {} an{}", d / 31_536_000, if d >= 63_072_000 { "s" } else { "" }),
    }
}

/// `2026-12-31 23:52` devient « 31 décembre 2026, 23:52 ».
pub fn long_date(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre",
        "décembre",
    ];
    let parts = || {
        let (day, time) = date.split_once(' ')?;
        let [year, month, day] = day.split('-').collect::<Vec<_>>()[..] else { return None };
        let month = MONTHS.get(month.parse::<usize>().ok()?.checked_sub(1)?)?;
        let day = if day == "01" { "1er" } else { day.trim_start_matches('0') };
        Some(format!("{day} {month} {year}, {time}"))
    };
    parts().unwrap_or_else(|| date.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn date() {
        assert_eq!(super::long_date("2026-12-31 23:52"), "31 décembre 2026, 23:52");
        assert_eq!(super::long_date("2027-08-01 07:05"), "1er août 2027, 07:05");
        assert_eq!(super::long_date("?"), "?");
    }
}
