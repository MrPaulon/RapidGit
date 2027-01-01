//! Vue d'ensemble : l'état de chaque dépôt récent, et l'accueil.

use std::path::{Path, PathBuf};

use eframe::egui::{
    Align, CornerRadius, FontId, Layout, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use super::icons::{Icon, icon, paint_icon};
use super::theme::{medium, palette, semibold};
use super::widgets::{Look, button, count, low_button, one_line, repo_name, search_field, short_path};
use super::{Action, RapidGit};
use crate::git::{ErrorKind, GitError, Operation, Status};
use crate::worker::Pick;

const HEADER: f32 = 38.0;
const ROW: f32 = 60.0;
/// Bord gauche de chaque colonne, en fraction de la largeur.
const COLUMNS: [f32; 4] = [0.0, 0.34, 0.51, 0.68];
const TITLES: [&str; 4] = ["Dépôt", "Branche", "Synchronisation", "Fichiers"];

type Overview = Option<Result<Status, GitError>>;

impl RapidGit {
    pub(super) fn repos_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let page = ui.max_rect();
        let width = (page.width() - 48.0).min(1040.0);
        let area = Rect::from_min_max(
            pos2(page.center().x - width / 2.0, page.top() + 36.0),
            pos2(page.center().x + width / 2.0, page.bottom() - 16.0),
        );
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            let empty = self.recents.is_empty();
            let header = vec2(ui.available_width(), 56.0);
            ui.allocate_ui_with_layout(header, Layout::right_to_left(Align::Center), |ui| {
                if self.opening {
                    ui.spinner();
                } else if button(ui, Look::Primary, !self.picking, "Ouvrir un dossier…").clicked() {
                    actions.push(Action::Pick(Pick::Open));
                }
                if !self.opening && button(ui, Look::Plain, true, "Cloner…").clicked() {
                    actions.push(Action::AskClone);
                }
                if !empty {
                    let idle = self.running.is_none();
                    if button(ui, Look::Plain, idle, (icon(Icon::Refresh, 16.0, None), "Fetch de tous"))
                        .on_hover_text("Récupère les nouveautés de chaque dépôt, sans rien modifier")
                        .clicked()
                    {
                        actions.push(Action::FetchAll);
                    }
                    if button(ui, Look::Plain, idle, "Rafraîchir").clicked() {
                        actions.push(Action::RefreshOverview);
                    }
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    let title = if empty { "Ouvre un dépôt Git" } else { "Tes dépôts" };
                    ui.label(RichText::new(title).font(semibold(24.0)));
                    let detail = if empty {
                        "Choisis un dossier, glisse-le dans la fenêtre ou clone un dépôt.".to_owned()
                    } else {
                        summary(self.recents.iter().filter_map(|path| self.overview.get(path)?.as_ref().ok()))
                    };
                    ui.label(RichText::new(detail).color(p.dim));
                });
            });
            if empty {
                return;
            }
            ui.add_space(12.0);
            ui.add(search_field(&mut self.repos_filter, "Filtrer les dépôts", p).desired_width(300.0));
            ui.add_space(12.0);

            let needle = self.repos_filter.trim().to_lowercase();
            let shown: Vec<&PathBuf> =
                self.recents.iter().filter(|path| short_path(path).to_lowercase().contains(&needle)).collect();
            if shown.is_empty() {
                ui.label(RichText::new("Aucun dépôt ne correspond à ce filtre.").color(p.dim));
                return;
            }
            ScrollArea::vertical().id_salt("depots").auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let size = vec2(ui.available_width(), HEADER + ROW * shown.len() as f32);
                let (table, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect(table, 8.0, p.panel, Stroke::new(1.0, p.line), StrokeKind::Inside);
                for (title, column) in TITLES.into_iter().zip(COLUMNS) {
                    let text = one_line(ui, title, medium(12.5), p.dim, table.width());
                    let y = table.top() + (HEADER - text.size().y) / 2.0;
                    ui.painter().galley(pos2(cell_left(table, column), y), text, p.dim);
                }
                let last = shown.len() - 1;
                for (i, path) in shown.into_iter().enumerate() {
                    let top = table.top() + HEADER + ROW * i as f32;
                    let row = Rect::from_x_y_ranges(table.x_range(), top..=top + ROW);
                    ui.painter().hline(row.x_range().shrink(1.0), top, Stroke::new(1.0, p.line));
                    let bottom = if i == last { 7 } else { 0 };
                    let radius = CornerRadius { sw: bottom, se: bottom, ..CornerRadius::ZERO };
                    let response = ui.interact(row, ui.scope_id().with(path), Sense::click());
                    if response.hovered() {
                        ui.painter().rect_filled(row.shrink(1.0), radius, p.hover);
                    }
                    repo_row(ui, response, path, &self.overview.get(path).cloned(), actions);
                }
                ui.add_space(16.0);
                ui.label(RichText::new("Glisse un dossier dans la fenêtre pour l'ajouter.").size(13.0).color(p.dim));
            });
        });
    }
}

fn cell_left(table: Rect, column: f32) -> f32 {
    table.left() + 18.0 + column * (table.width() - 18.0)
}

/// « 2 ont des fichiers modifiés, 1 est à synchroniser. »
fn summary<'a>(statuses: impl Iterator<Item = &'a Status>) -> String {
    let (mut changed, mut behind) = (0, 0);
    for st in statuses {
        changed += usize::from(!st.entries.is_empty());
        behind += usize::from(st.ahead_behind.is_some_and(|counts| counts != (0, 0)));
    }
    let changed = match changed {
        0 => None,
        1 => Some("1 a des fichiers modifiés".to_owned()),
        n => Some(format!("{n} ont des fichiers modifiés")),
    };
    let behind = match behind {
        0 => None,
        1 => Some("1 est à synchroniser".to_owned()),
        n => Some(format!("{n} sont à synchroniser")),
    };
    match (changed, behind) {
        (None, None) => "Rien à committer ni à synchroniser.".to_owned(),
        (Some(a), Some(b)) => format!("{a}, {b}."),
        (Some(a), None) | (None, Some(a)) => format!("{a}."),
    }
}

fn repo_row(ui: &mut Ui, response: Response, path: &Path, overview: &Overview, actions: &mut Vec<Action>) {
    let p = palette(ui);
    let row = response.rect;
    response.context_menu(|ui| {
        if ui.button("Ouvrir le dossier du dépôt").clicked() {
            crate::system::open(path);
            ui.close();
        }
        if ui.button("Oublier").on_hover_text("Retire de cette liste, sans toucher au dossier").clicked() {
            actions.push(Action::Forget(path.to_path_buf()));
            ui.close();
        }
    });

    let cell = |i: usize| {
        let right = COLUMNS.get(i + 1).map_or(row.right() - 104.0, |&next| cell_left(row, next) - 12.0);
        Rect::from_x_y_ranges(cell_left(row, COLUMNS[i])..=right, row.y_range())
    };
    let lines = |i: usize, first: (&str, FontId, _), second: &str, indent: f32| {
        let cell = cell(i).with_min_x(cell(i).left() + indent);
        let first_line = one_line(ui, first.0, first.1, first.2, cell.width());
        if second.is_empty() {
            let y = cell.center().y - first_line.size().y / 2.0;
            ui.painter().galley(pos2(cell.left(), y), first_line, p.text);
            return;
        }
        let second_line = one_line(ui, second, FontId::proportional(12.0), p.dim, cell.width());
        ui.painter().galley(pos2(cell.left(), cell.center().y - first_line.size().y), first_line, p.text);
        ui.painter().galley(pos2(cell.left(), cell.center().y + 2.0), second_line, p.dim);
    };
    let regular = || FontId::proportional(14.0);
    lines(0, (&repo_name(path), semibold(14.0), p.text), &short_path(path), 0.0);

    let mut problem = None;
    match overview {
        None => {}
        Some(Err(e)) => {
            let text = if e.kind == ErrorKind::Missing { "Dossier introuvable" } else { "Inaccessible" };
            lines(3, (text, regular(), p.red), "", 0.0);
            problem = Some(e);
        }
        Some(Ok(st)) => {
            let center = pos2(cell(1).left() + 7.0, row.center().y);
            paint_icon(ui.painter(), center, 14.0, Icon::Branch, p.dim);
            lines(1, (st.branch.as_deref().unwrap_or("HEAD détachée"), regular(), p.text), "", 21.0);

            let sync = match st.ahead_behind {
                Some((0, 0)) => ("Synchronisé".to_owned(), regular(), p.dim),
                Some((ahead, 0)) => (format!("{ahead} à pousser"), medium(14.0), p.accent),
                Some((0, behind)) => (format!("{behind} à tirer"), medium(14.0), p.accent),
                Some((_, behind)) => (format!("{behind} à tirer"), medium(14.0), p.accent),
                None if st.unborn => ("Aucun commit".to_owned(), regular(), p.dim),
                None if st.branch.is_some() => ("Non publiée".to_owned(), regular(), p.dim),
                None => (String::new(), regular(), p.dim),
            };
            let also = match st.ahead_behind {
                Some((ahead, behind)) if ahead > 0 && behind > 0 => format!("{ahead} à pousser"),
                _ => String::new(),
            };
            lines(2, (&sync.0, sync.1, sync.2), &also, 0.0);

            let files = match st.entries.len() {
                _ if st.operation != Operation::None => ("Opération en cours".to_owned(), p.red),
                0 => ("À jour".to_owned(), p.dim),
                n => (count(n, "changement"), p.amber),
            };
            let stashes = if st.stashes > 0 { format!("{} mis de côté", st.stashes) } else { String::new() };
            lines(3, (&files.0, regular(), files.1), &stashes, 0.0);
        }
    }

    let right = row.shrink2(vec2(14.0, 0.0));
    ui.scope_builder(UiBuilder::new().id_salt(path).max_rect(right).layout(Layout::right_to_left(Align::Center)), |ui| {
        match problem {
            Some(_) if low_button(ui, Look::Plain, "Oublier").on_hover_text("Retire de cette liste, sans toucher au dossier").clicked() => {
                actions.push(Action::Forget(path.to_path_buf()));
            }
            Some(_) => {}
            None if low_button(ui, Look::Plain, "Ouvrir").clicked() => actions.push(Action::Open(path.to_path_buf())),
            None if overview.is_none() => {
                ui.spinner();
            }
            None => {}
        }
    });
    if let Some(e) = problem {
        response.on_hover_text(e.lines().next().unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_des_depots() {
        let ahead = Status { ahead_behind: Some((1, 0)), ..Status::default() };
        let calm = Status { ahead_behind: Some((0, 0)), ..Status::default() };
        assert_eq!(summary([&calm].into_iter()), "Rien à committer ni à synchroniser.");
        assert_eq!(summary([&calm, &ahead].into_iter()), "1 est à synchroniser.");
        assert_eq!(summary([&ahead, &ahead].into_iter()), "2 sont à synchroniser.");
    }
}
