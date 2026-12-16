//! Zone centrale : diff du fichier choisi, ou du commit choisi.

use eframe::egui::{self, Align, Frame, Key, Layout, Margin, Panel, RichText, TextEdit, Ui};

use super::diff_view::{DiffClick, DiffOptions, find_matches, show_diff};
use super::theme::palette;
use super::widgets::{centered_message, hover_name};
use super::{Action, RapidGit, Tab};
use crate::git::Operation;

impl RapidGit {
    pub(super) fn main_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.update_search();
        match self.open.as_ref().map(|o| o.tab) {
            Some(Tab::History) => self.commit_view(ui),
            Some(Tab::Changes) => self.changes_view(ui, actions),
            None => {}
        }
    }

    /// Recalcule les résultats si le texte ou le diff ont changé.
    fn update_search(&mut self) {
        if !self.search.stale {
            return;
        }
        self.search.stale = false;
        let needle = self.search.text.to_ascii_lowercase();
        let matches = match self.open.as_ref().and_then(|o| o.current_diff()) {
            Some(diff) if self.search.open => find_matches(diff, &needle),
            _ => Vec::new(),
        };
        self.search.matches = matches;
        self.search.current = 0;
        self.search.scroll = !self.search.matches.is_empty();
    }

    pub(super) fn search_bar(&mut self, ui: &mut Ui) {
        if !self.search.open {
            return;
        }
        let p = palette(ui);
        Panel::top("recherche").frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(14, 6))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(
                    TextEdit::singleline(&mut self.search.text)
                        .hint_text("Rechercher dans le diff")
                        .desired_width(260.0),
                );
                if std::mem::take(&mut self.search.focus) {
                    field.request_focus();
                }
                if field.changed() {
                    self.search.stale = true;
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let back = ui.input(|i| i.modifiers.shift);
                    self.search.step(!back);
                    field.request_focus();
                }
                let n = self.search.matches.len();
                let count = match n {
                    0 if self.search.text.is_empty() => String::new(),
                    0 => "aucun résultat".into(),
                    n => format!("{} / {n}", self.search.current + 1),
                };
                ui.label(RichText::new(count).color(p.dim));
                if ui.add_enabled(n > 0, egui::Button::new("↑")).on_hover_text("Précédent (Maj+Entrée)").clicked() {
                    self.search.step(false);
                }
                if ui.add_enabled(n > 0, egui::Button::new("↓")).on_hover_text("Suivant (Entrée)").clicked() {
                    self.search.step(true);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("✕").on_hover_text("Fermer (Échap)").clicked() {
                        self.search.open = false;
                    }
                });
            });
        });
    }

    fn changes_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        let Some(entry) = open.selected_entry().cloned() else {
            let (title, detail) = if !open.loaded {
                ("Lecture du dépôt…", "")
            } else if open.status.operation == Operation::Merge {
                ("Fusion prête", "Tous les conflits sont réglés : committe pour la terminer.")
            } else {
                ("Tout est committé", "Les fichiers que tu modifies apparaîtront ici.")
            };
            centered_message(ui, title, detail);
            return;
        };
        let lines_ok = entry.supports_lines() && open.status.operation == Operation::None;
        let partial = open.partial.get(&entry.path).filter(|s| !s.excluded.is_empty());

        Panel::top("titre-diff").frame(Frame::new().inner_margin(Margin::symmetric(14, 9))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("🔍").on_hover_text("Rechercher (Ctrl+F)").clicked() {
                        self.search.open = !self.search.open;
                        self.search.focus = self.search.open;
                        self.search.stale = true;
                    }
                    if let Some((_, d)) = &open.diff
                        && d.message.is_none()
                    {
                        ui.label(RichText::new(format!("−{}", d.removed)).monospace().color(p.red));
                        ui.label(RichText::new(format!("+{}", d.added)).monospace().color(p.green));
                        if let Some(sel) = partial {
                            let total = d.added + d.removed;
                            let kept = total.saturating_sub(sel.excluded.len());
                            ui.label(RichText::new(format!("{kept} lignes sur {total} choisies")).small().color(p.accent));
                        } else if lines_ok {
                            ui.label(RichText::new("Coche des lignes pour n'en committer qu'une partie").small().color(p.dim));
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(hover_name(&entry)).strong()).truncate());
                    });
                });
            });
        });

        // Tant que le nouveau diff n'est pas prêt, on laisse l'ancien : pas de clignotement.
        let Some((_, diff)) = &open.diff else { return };
        if let Some(message) = &diff.message {
            centered_message(ui, "", message);
            return;
        }
        if diff.truncated {
            Panel::bottom("coupe").frame(Frame::new().inner_margin(Margin::symmetric(14, 6))).show(ui, |ui| {
                ui.colored_label(p.amber, format!("Seules les {} premières lignes sont affichées.", diff.lines.len()));
            });
        }
        let reset = std::mem::take(&mut open.scroll_diff_to_top);
        self.search_bar(ui);
        let Some(open) = &self.open else { return };
        let Some((_, diff)) = &open.diff else { return };

        let empty = Default::default();
        let excluded = if lines_ok && !diff.truncated {
            Some(open.partial.get(&entry.path).map_or(&empty, |s| &s.excluded))
        } else {
            None
        };
        // Fichier décoché : aucune ligne n'est prise.
        let all_lines;
        let excluded = match excluded {
            Some(_) if !open.selected_index().is_some_and(|i| open.checked[i]) => {
                all_lines = diff
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| matches!(l.kind, crate::diff::Kind::Added | crate::diff::Kind::Removed))
                    .map(|(i, _)| i)
                    .collect();
                Some(&all_lines)
            }
            other => other,
        };
        let needle = if self.search.open { self.search.text.to_ascii_lowercase() } else { String::new() };
        let current = self.search.matches.get(self.search.current).copied();
        let opts = DiffOptions {
            reset_scroll: reset,
            scroll_to: if std::mem::take(&mut self.search.scroll) { current } else { None },
            excluded,
            search: &needle,
            current_match: current.filter(|_| self.search.open),
        };
        match show_diff(ui, diff, &opts, p) {
            Some(DiffClick::Line(i)) => actions.push(Action::ToggleLines(vec![i])),
            Some(DiffClick::Hunk(i)) => actions.push(Action::ToggleLines(diff.hunk_changes(i).collect())),
            None => {}
        }
    }
}
