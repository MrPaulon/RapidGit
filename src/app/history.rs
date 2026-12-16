//! Onglet « Historique » : liste des commits et contenu du commit choisi.

use eframe::egui::{self, Align, Frame, Layout, Margin, Panel, RichText, ScrollArea, Sense, Ui, vec2};

use super::diff_view::{DiffOptions, show_diff};
use super::theme::palette;
use super::widgets::{centered_message, date_time, relative_time};
use super::{Action, RapidGit};

const COMMIT_ROW: f32 = 46.0;

impl RapidGit {
    pub(super) fn history_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        if open.history.is_empty() {
            let text = if open.status.unborn { "Aucun commit pour l'instant." } else { "Lecture de l'historique…" };
            ui.add_space(16.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(text).color(p.dim)));
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let selected = open.history.iter().position(|c| Some(&c.id) == open.commit_selected.as_ref());
        let mut area = ScrollArea::vertical().id_salt("historique").auto_shrink(false);
        if std::mem::take(&mut open.scroll_commit_to_selected)
            && let Some(row) = selected
        {
            area = area.vertical_scroll_offset((row as f32 * COMMIT_ROW - ui.available_height() / 2.0).max(0.0));
        }
        area.show_rows(ui, COMMIT_ROW, open.history.len(), |ui, rows| {
            for row in rows {
                let c = &open.history[row];
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), COMMIT_ROW), Sense::click());
                if selected == Some(row) {
                    ui.painter().rect_filled(rect, 0.0, p.select);
                } else if response.hovered() {
                    ui.painter().rect_filled(rect, 0.0, p.hover);
                }
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("commit", row))
                        .max_rect(rect.shrink2(vec2(12.0, 5.0)))
                        .layout(Layout::top_down(Align::Min)),
                );
                child.spacing_mut().item_spacing.y = 2.0;
                child.add(egui::Label::new(RichText::new(&c.summary).color(p.text)).truncate().selectable(false));
                child.horizontal(|ui| {
                    if c.local_only {
                        ui.label(RichText::new("↑").small().color(p.accent)).on_hover_text("Pas encore poussé");
                    }
                    let meta = format!("{} · {} · {}", c.author, relative_time(c.time), c.short);
                    ui.add(egui::Label::new(RichText::new(meta).small().color(p.dim)).truncate().selectable(false));
                });
                if response.clicked() {
                    actions.push(Action::SelectCommit(c.id.clone()));
                }
                let id = c.id.clone();
                response.context_menu(|ui| {
                    if ui.button("Copier l'identifiant").clicked() {
                        ui.ctx().copy_text(id);
                        ui.close();
                    }
                });
            }
        });
    }

    pub(super) fn commit_view(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        let Some((id, message, diff)) = &open.shown else {
            if open.commit_selected.is_some() {
                centered_message(ui, "Lecture du commit…", "");
            } else {
                centered_message(ui, "Aucun commit choisi", "Choisis un commit dans la liste.");
            }
            return;
        };
        let commit = open.history.iter().find(|c| &c.id == id);
        Panel::top("entete-commit").frame(Frame::new().inner_margin(Margin::symmetric(14, 10))).show(ui, |ui| {
            let (summary, body) = message.split_once('\n').unwrap_or((message, ""));
            ui.add(egui::Label::new(RichText::new(summary).strong().size(15.0)).wrap());
            if !body.trim().is_empty() {
                ScrollArea::vertical().id_salt("message-commit").max_height(140.0).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(body.trim()).color(p.text)).wrap().selectable(true));
                });
            }
            ui.horizontal(|ui| {
                if let Some(c) = commit {
                    ui.label(RichText::new(format!("{} · {}", c.author, date_time(c.time))).small().color(p.dim));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if diff.message.is_none() {
                        ui.label(RichText::new(format!("−{}", diff.removed)).monospace().color(p.red));
                        ui.label(RichText::new(format!("+{}", diff.added)).monospace().color(p.green));
                    }
                    if ui.small_button(&id[..id.len().min(10)]).on_hover_text("Copier l'identifiant complet").clicked() {
                        ui.ctx().copy_text(id.clone());
                    }
                });
            });
        });
        if let Some(m) = &diff.message {
            centered_message(ui, "", m);
            return;
        }
        let reset = std::mem::take(&mut open.scroll_diff_to_top);
        self.search_bar(ui);
        let Some(open) = &self.open else { return };
        let Some((_, _, diff)) = &open.shown else { return };
        let needle = if self.search.open { self.search.text.to_ascii_lowercase() } else { String::new() };
        let current = self.search.matches.get(self.search.current).copied();
        let opts = DiffOptions {
            reset_scroll: reset,
            scroll_to: if std::mem::take(&mut self.search.scroll) { current } else { None },
            excluded: None,
            search: &needle,
            current_match: current.filter(|_| self.search.open),
        };
        show_diff(ui, diff, &opts, p);
    }
}
