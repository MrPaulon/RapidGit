//! Petits éléments d'interface partagés.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::containers::menu::MenuButton;
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align, Atom, Button, Color32, FontId, Galley, IntoAtoms, Layout, Rect, Response, RichText, Role, Sense, Stroke,
    TextStyle, Ui, WidgetInfo, vec2,
};

use super::icons::{Icon, icon};
use super::theme::{Palette, palette, semibold};
use crate::git::{Change, Entry};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    Primary,
}

pub fn button<'a>(ui: &mut Ui, look: Look, enabled: bool, atoms: impl IntoAtoms<'a>) -> Response {
    let p = palette(ui);
    let button = Button::new(atoms).min_size(vec2(0.0, 32.0));
    if look == Look::Plain || !enabled {
        return ui.add_enabled(enabled, button);
    }
    let (fill, ink) = (p.accent, p.on_accent);
    ui.scope(|ui| {
        ui.style_mut().text_styles.insert(TextStyle::Button, semibold(14.0));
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
    let (response, _) = MenuButton::from_button(button).ui(ui, content);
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
pub fn file_label(ui: &mut Ui, path: &str, p: &Palette) {
    let split = path.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
    let (dir, name) = path.split_at(split);
    let mut job = egui::text::LayoutJob::default();
    let format = |size, color| egui::TextFormat { font_id: FontId::proportional(size), color, valign: Align::Center, ..Default::default() };
    job.append(name, 0.0, format(14.0, p.text));
    if !dir.is_empty() {
        job.append(dir.trim_end_matches('/'), 8.0, format(12.0, p.dim));
    }
    ui.add(egui::Label::new(job).truncate().selectable(false).sense(Sense::empty()));
}

pub fn change_mark(change: Change, p: &Palette) -> (&'static str, Color32, &'static str) {
    match change {
        Change::Added => ("+", p.green, "Nouveau"),
        Change::Modified => ("~", p.amber, "Modifié"),
        Change::Deleted => ("−", p.red, "Supprimé"),
        Change::Renamed => ("→", p.amber, "Renommé"),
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

/// Date lisible (UTC), sans dépendance : AAAA-MM-JJ HH:MM.
pub fn date_time(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Algorithme de Howard Hinnant, jours → date civile.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn date() {
        assert_eq!(super::date_time(0), "1970-01-01 00:00 UTC");
        assert_eq!(super::date_time(1_700_000_000), "2023-11-14 22:13 UTC");
    }
}
