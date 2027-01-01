//! Zone centrale : diff du fichier choisi, ou du commit choisi.

use eframe::egui::{Align, Frame, Key, Label, Layout, Margin, Panel, RichText, Ui};

use super::diff_view::{DiffClick, DiffOptions, find_matches, show_diff};
use super::icons::Icon;
use super::sidebar::file_menu;
use super::theme::{medium, palette};
use super::widgets::{
    Look, centered_message, count, dots_menu, hover_name, icon_button, line_counts, low_button, path_job, search_field,
};
use super::{Action, RapidGit, Tab, op_name};
use crate::diff::Diff;
use crate::git::{Change, Operation, RepoPath};

const HEADER_MARGIN: Margin = Margin { left: 16, right: 10, top: 0, bottom: 0 };

impl RapidGit {
    pub(super) fn main_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.update_search();
        match self.open.as_ref().map(|o| o.tab) {
            _ if self.open.as_ref().is_some_and(|o| o.pr_view.is_some()) => self.pr_view(ui, actions),
            Some(Tab::History) if self.open.as_ref().is_some_and(|o| o.blame) => self.blame_view(ui, actions),
            Some(Tab::History) => self.commit_view(ui, actions),
            Some(Tab::Stash) => self.stash_view(ui, actions),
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
        Panel::top("recherche").frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(10, 6))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(
                    search_field(&mut self.search.text, "Rechercher dans le diff", p).desired_width(280.0),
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
                if icon_button(ui, Icon::Up, n > 0, "Précédent (Maj + Entrée)").clicked() {
                    self.search.step(false);
                }
                if icon_button(ui, Icon::Down, n > 0, "Suivant (Entrée)").clicked() {
                    self.search.step(true);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, Icon::Close, true, "Fermer (Échap)").clicked() {
                        self.search.open = false;
                    }
                });
            });
        });
    }

    /// Le diff lu en entier (commit, stash), une fois son en-tête dessiné.
    pub(super) fn shown_diff(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        let Some((_, shown)) = &open.shown else { return };
        if let Some(m) = &shown.diff.message {
            centered_message(ui, "", m);
            return;
        }
        cut_notice(ui, &shown.diff);
        let reset = std::mem::take(&mut open.scroll_diff_to_top);
        self.search_bar(ui);
        let Some((_, shown)) = self.open.as_ref().and_then(|o| o.shown.as_ref()) else { return };
        let needle = if self.search.open { self.search.text.to_ascii_lowercase() } else { String::new() };
        let current = self.search.matches.get(self.search.current).copied();
        let opts = DiffOptions {
            reset_scroll: reset,
            scroll_to: if std::mem::take(&mut self.search.scroll) { current } else { None },
            excluded: None,
            search: &needle,
            current_match: current.filter(|_| self.search.open),
            blame: shown.blame.as_ref(),
            // Les fichiers d'une PR ne sont pas forcément dans la branche actuelle.
            file_menu: shown.pr.is_none(),
        };
        match show_diff(ui, &shown.diff, &opts, p) {
            Some(DiffClick::FileHistory { line, blame }) => {
                let name = shown.diff.full_text(&shown.diff.lines[line]);
                actions.push(Action::FileHistory { path: RepoPath(name.as_bytes().to_vec()), blame });
            }
            Some(DiffClick::Commit(n)) => {
                actions.extend(shown.blame.as_ref().map(|b| Action::SelectCommit(b.commits[n].id.clone())));
            }
            _ => {}
        }
    }

    fn changes_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        let Some(entry) = open.selected_entry().cloned() else {
            let op = open.status.operation;
            let (title, detail) = if !open.loaded {
                ("Lecture du dépôt…", String::new())
            } else if op.finishable() {
                ("Tous les conflits sont réglés", format!("Committe pour terminer {}.", op_name(op)))
            } else {
                ("Tout est committé", "Les fichiers que tu modifies apparaîtront ici.".to_owned())
            };
            centered_message(ui, title, &detail);
            return;
        };
        let lines_ok = entry.supports_lines() && open.status.operation == Operation::None;
        let partial = open.partial.get(&entry.path).filter(|s| !s.excluded.is_empty());

        let idle = self.running.is_none();
        Panel::top("titre-diff").exact_size(48.0).frame(Frame::new().inner_margin(HEADER_MARGIN)).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                dots_menu(ui, "Actions sur le fichier", |ui| file_menu(ui, open, &entry, idle, actions));
                if icon_button(ui, Icon::Search, true, "Rechercher dans le diff").clicked() {
                    self.search.open = !self.search.open;
                    self.search.focus = self.search.open;
                    self.search.stale = true;
                }
                if entry.change == Change::Conflicted && low_button(ui, Look::Plain, "Ouvrir dans l'éditeur").clicked() {
                    crate::system::open(&open.repo.root.join(entry.path.to_os()));
                }
                let stats = open.diff.as_ref().map(|(_, d)| d).filter(|d| d.message.is_none() && d.conflicts.is_empty());
                if let Some(n) = open.diff.as_ref().map(|(_, d)| d.conflicts.len()).filter(|&n| n > 0) {
                    ui.label(RichText::new(count(n, "conflit")).font(medium(13.0)).color(p.red));
                }
                if let (Some(sel), Some(d)) = (partial, stats) {
                    if low_button(ui, Look::Plain, "Tout inclure").clicked() {
                        actions.push(Action::IncludeWhole(entry.path.clone()));
                    }
                    let total = d.added + d.removed;
                    let kept = total.saturating_sub(sel.excluded.len());
                    let text = format!("{} sur {total} incluse{}", count(kept, "ligne"), if kept > 1 { "s" } else { "" });
                    ui.label(RichText::new(text).font(medium(13.0)).color(p.accent));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let numbers = if stats.is_some() { 100.0 } else { 0.0 };
                    ui.scope(|ui| {
                        ui.set_max_width((ui.available_width() - numbers).max(60.0));
                        let title = Label::new(path_job(&entry.name, p)).truncate();
                        ui.add(title).on_hover_text(hover_name(&entry));
                    });
                    if let Some(d) = stats {
                        line_counts(ui, d.added, d.removed);
                    }
                });
            });
        });

        // Tant que le nouveau diff n'est pas prêt, on laisse l'ancien : pas de clignotement.
        let Some((_, diff)) = &open.diff else { return };
        if let Some(message) = &diff.message {
            centered_message(ui, "", message);
            return;
        }
        cut_notice(ui, diff);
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
            blame: None,
            file_menu: false,
        };
        match show_diff(ui, diff, &opts, p) {
            Some(DiffClick::Resolve(index, side)) if idle => actions.push(Action::Resolve { index, side }),
            Some(DiffClick::Resolve(..) | DiffClick::Commit(_) | DiffClick::FileHistory { .. }) => {}
            Some(DiffClick::Line(i)) => actions.push(Action::ToggleLines(vec![i])),
            Some(DiffClick::Hunk(i)) => actions.push(Action::ToggleLines(diff.hunk_changes(i).collect())),
            None => {}
        }
    }
}

fn cut_notice(ui: &mut Ui, diff: &Diff) {
    if !diff.truncated {
        return;
    }
    Panel::bottom("coupe").frame(Frame::new().inner_margin(Margin::symmetric(14, 6))).show(ui, |ui| {
        let text = format!("Seules les {} premières lignes sont affichées : la suite n'est pas visible ici.", diff.lines.len());
        ui.colored_label(palette(ui).amber, text);
    });
}
