//! Petits éléments d'interface partagés.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Align, Atom, Button, Color32, FontId, Layout, Rect, RichText, Sense, Shape, Stroke, Ui, pos2, vec2};

use super::theme::{Palette, palette};
use crate::git::{Change, Entry};

pub fn action_button(ui: &mut Ui, text: &str, enabled: bool, primary: bool) -> egui::Response {
    let p = palette(ui);
    let mut label = RichText::new(text);
    let mut button_fill = None;
    if primary {
        label = label.strong().color(p.on_accent);
        button_fill = Some(p.accent);
    }
    let mut button = Button::new(label).min_size(vec2(0.0, 32.0));
    if let Some(fill) = button_fill {
        button = button.fill(fill);
    }
    ui.add_enabled(enabled, button)
}

/// Chevron des menus déroulants, dessiné : il ne dépend d'aucune police.
pub fn chevron() -> Atom<'static> {
    Atom::paint(vec2(10.0, 10.0), |ui, args| {
        let r = Rect::from_center_size(args.rect.center(), vec2(8.0, 4.5));
        let points = vec![r.left_top(), pos2(r.center().x, r.bottom()), r.right_top()];
        ui.painter().add(Shape::line(points, Stroke::new(1.5, args.fallback_text_color)));
    })
}

/// Les trois points d'un menu « plus d'actions », dessinés eux aussi.
pub fn dots() -> Atom<'static> {
    Atom::paint(vec2(16.0, 16.0), |ui, args| {
        let c = args.rect.center();
        for dx in [-5.0, 0.0, 5.0] {
            ui.painter().circle_filled(pos2(c.x + dx, c.y), 1.6, args.fallback_text_color);
        }
    })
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
