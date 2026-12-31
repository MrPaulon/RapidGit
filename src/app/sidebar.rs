//! Colonne de gauche : onglets, fichiers changés et zone de commit.

use eframe::egui::{
    self, Align, Align2, Button, FontId, Frame, Layout, Margin, Panel, RichText, ScrollArea, Sense, TextEdit, Ui, vec2,
};

use super::theme::palette;
use super::widgets::{change_mark, dots_menu, file_label, hover_name};
use super::{Action, MANY_UNTRACKED, Open, ROW, RapidGit, Tab};
use crate::git::{Entry, IgnoreKind, Operation, ignore_pattern};
use crate::worker::JobKind;

impl RapidGit {
    pub(super) fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(open) = &self.open else { return };
        let tab = open.tab;
        let n_changes = open.status.entries.len();
        Panel::top("onglets").show_separator_line(true).frame(Frame::new().inner_margin(Margin::symmetric(12, 8))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let changes = if n_changes > 0 { format!("Changements ({n_changes})") } else { "Changements".into() };
                if ui.selectable_label(tab == Tab::Changes, changes).clicked() {
                    actions.push(Action::Tab(Tab::Changes));
                }
                if ui.selectable_label(tab == Tab::History, "Historique").clicked() {
                    actions.push(Action::Tab(Tab::History));
                }
            });
        });
        match tab {
            Tab::Changes => self.changes_list(ui, actions),
            Tab::History => self.history_list(ui, actions),
        }
    }

    fn changes_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let can_commit = self.can_commit();
        let committing = self.running.as_ref().is_some_and(|r| r.kind == JobKind::Commit);
        let idle = self.running.is_none();
        let Some(open) = &mut self.open else { return };
        let draft = self.drafts.entry(open.repo.root.clone()).or_default();
        let p = palette(ui);

        Panel::bottom("commit").frame(Frame::new().fill(p.panel).inner_margin(Margin::same(12))).show(ui, |ui| {
            let merge = open.status.operation == Operation::Merge;
            let can_amend = !open.status.unborn && open.status.operation == Operation::None;
            let mut amend = open.amend;
            if ui
                .add_enabled(can_amend && !committing, egui::Checkbox::new(&mut amend, "Modifier le dernier commit"))
                .on_hover_text("git commit --amend : remplace le dernier commit par celui-ci")
                .changed()
            {
                actions.push(Action::Amend(amend));
            }
            if open.amend && open.status.ahead_behind.is_some_and(|(ahead, _)| ahead == 0) {
                ui.colored_label(p.amber, "Ce commit est déjà poussé : il faudra ensuite un push forcé.");
            }
            ui.add_enabled_ui(!committing, |ui| {
                let hint = if merge { "Résumé (facultatif pour une fusion)" } else { "Résumé du commit" };
                let summary = ui.add(
                    TextEdit::singleline(&mut draft.summary)
                        .hint_text(hint)
                        .margin(vec2(8.0, 6.0))
                        .desired_width(f32::INFINITY),
                );
                let body = ScrollArea::vertical().id_salt("corps").max_height(120.0).show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut draft.body)
                            .hint_text("Description")
                            .margin(vec2(8.0, 6.0))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                });
                if summary.changed() || body.inner.changed() {
                    self.drafts_changed = Some(std::time::Instant::now());
                }
            });
            let n = open.checked_count;
            let partial = open.partial.values().filter(|s| !s.excluded.is_empty()).count();
            let label = if committing {
                "Commit en cours…".to_owned()
            } else {
                let files = if n > 1 { "fichiers" } else { "fichier" };
                let branch = open.status.branch.as_deref().unwrap_or("HEAD détachée");
                let part = if partial > 0 { format!(" (dont {partial} en partie)") } else { String::new() };
                match open.status.operation {
                    Operation::Merge => format!("Terminer la fusion sur {branch}"),
                    _ if open.amend && n == 0 => "Modifier le message du dernier commit".to_owned(),
                    _ if open.amend => format!("Modifier le dernier commit avec {n} {files}{part}"),
                    _ => format!("Committer {n} {files}{part} sur {branch}"),
                }
            };
            let text = RichText::new(label).strong().color(if can_commit { p.on_accent } else { p.dim });
            let button = Button::new(text)
                .truncate()
                .fill(if can_commit { p.accent } else { p.hover })
                .min_size(vec2(ui.available_width(), 34.0));
            if ui.add_enabled(can_commit, button).on_hover_text("Ctrl+Entrée (⌘+Entrée sur Mac)").clicked() {
                actions.push(Action::Commit);
            }
        });

        // Filtre et « tout cocher »
        Panel::top("filtre").show_separator_line(false).frame(Frame::new().inner_margin(Margin::same(12))).show(ui, |ui| {
            let filter = TextEdit::singleline(&mut open.filter)
                .hint_text("Filtrer les fichiers")
                .margin(vec2(8.0, 5.0))
                .desired_width(f32::INFINITY);
            if ui.add(filter).changed() {
                open.refilter();
            }
            let shown = open.visible.len();
            let on = open.visible.iter().filter(|&&i| open.checked[i]).count();
            let any_partial = open.visible.iter().any(|&i| open.checked[i] && open.is_partial(&open.status.entries[i].path));
            let mut all = shown > 0 && on == shown;
            let label = match shown {
                0 => "Aucun changement".to_owned(),
                1 => "1 fichier changé".to_owned(),
                n => format!("{n} fichiers changés"),
            };
            ui.horizontal(|ui| {
                let toggle = egui::Checkbox::new(&mut all, RichText::new(label).color(p.dim))
                    .indeterminate((on > 0 && on < shown) || any_partial);
                if ui.add_enabled(shown > 0 && !committing, toggle).changed() {
                    for &i in &open.visible.clone() {
                        open.set_checked(i, all);
                    }
                    open.recount();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can = idle && open.checked_count > 0 && open.status.operation != Operation::Other;
                    ui.add_enabled_ui(can, |ui| {
                        dots_menu(ui, "Actions sur les fichiers cochés", |ui| {
                            let n = open.checked_count;
                            if ui.button(format!("Annuler les changements des {n} fichiers cochés…")).clicked() {
                                let checked: Vec<Entry> = open
                                    .status
                                    .entries
                                    .iter()
                                    .zip(&open.checked)
                                    .filter(|(_, c)| **c)
                                    .map(|(e, _)| e.clone())
                                    .collect();
                                actions.push(Action::AskDiscard(checked));
                                ui.close();
                            }
                        });
                    });
                });
            });
            if open.status.untracked > MANY_UNTRACKED {
                ui.colored_label(
                    p.amber,
                    format!(
                        "{} fichiers non suivis : un dossier (build, dépendances…) manque sans doute dans le .gitignore. Clic droit sur un fichier pour l'y ajouter.",
                        open.status.untracked
                    ),
                );
            }
        });

        // Cases à cocher lisibles même décochées sur la ligne choisie.
        ui.visuals_mut().widgets.inactive.bg_stroke.color = p.dim;
        let selected = open.selected_index();
        let mut toggled: Option<(usize, bool)> = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = ScrollArea::vertical().id_salt("fichiers").auto_shrink(false);
        if std::mem::take(&mut open.scroll_to_selected)
            && let Some(row) = selected.and_then(|i| open.visible.binary_search(&i).ok())
        {
            // Garde la ligne choisie au milieu de la liste.
            area = area.vertical_scroll_offset((row as f32 * ROW - ui.available_height() / 2.0).max(0.0));
        }
        area.show_rows(ui, ROW, open.visible.len(), |ui, rows| {
            for row in rows {
                let i = open.visible[row];
                let entry = &open.status.entries[i];
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                if selected == Some(i) {
                    ui.painter().rect_filled(rect, 0.0, p.select);
                } else if response.hovered() {
                    ui.painter().rect_filled(rect, 0.0, p.hover);
                }
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(i)
                        .max_rect(rect.shrink2(vec2(12.0, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let mut on = open.checked[i];
                let partial = on && open.is_partial(&entry.path);
                let checkbox = egui::Checkbox::without_text(&mut on).indeterminate(partial);
                let r = child.add_enabled(!committing, checkbox);
                if partial {
                    r.clone().on_hover_text("Seules certaines lignes seront committées");
                }
                if r.changed() {
                    toggled = Some((i, if partial { true } else { on }));
                }
                let (letter, color, meaning) = change_mark(entry.change, p);
                let (mark, mark_response) = child.allocate_exact_size(vec2(14.0, ROW), Sense::hover());
                child.painter().text(mark.center(), Align2::CENTER_CENTER, letter, FontId::monospace(13.0), color);
                mark_response.on_hover_text(meaning);
                file_label(&mut child, &entry.name, p);

                let response = response.on_hover_text_at_pointer(hover_name(entry));
                if response.clicked() {
                    actions.push(Action::Select(entry.path.clone()));
                }
                response.context_menu(|ui| file_menu(ui, open, entry, idle, actions));
            }
        });
        if let Some((i, on)) = toggled {
            // Clic sur un fichier pris en partie : il est pris en entier.
            open.set_checked(i, on);
            open.recount();
        }
    }
}

/// Menu contextuel d'un fichier changé.
fn file_menu(ui: &mut Ui, open: &Open, entry: &Entry, idle: bool, actions: &mut Vec<Action>) {
    let disk = open.repo.root.join(entry.path.to_os());
    let exists = disk.exists();
    if ui.add_enabled(exists, Button::new("Ouvrir")).clicked() {
        crate::system::open(&disk);
        ui.close();
    }
    let reveal = if cfg!(target_os = "macos") {
        "Afficher dans le Finder"
    } else if cfg!(windows) {
        "Afficher dans l'Explorateur"
    } else {
        "Ouvrir le dossier"
    };
    if ui.button(reveal).clicked() {
        crate::system::reveal(if exists { &disk } else { &open.repo.root });
        ui.close();
    }
    if ui.button("Copier le chemin").clicked() {
        ui.ctx().copy_text(entry.name.clone());
        ui.close();
    }
    if entry.untracked {
        ui.separator();
        let choices = [
            (IgnoreKind::File, "Ignorer ce fichier"),
            (IgnoreKind::Extension, "Ignorer tous les"),
            (IgnoreKind::Folder, "Ignorer le dossier"),
        ];
        for (kind, label) in choices {
            if let Some(pattern) = ignore_pattern(&entry.path, kind) {
                let text = match kind {
                    IgnoreKind::File => label.to_owned(),
                    _ => format!("{label} {pattern}"),
                };
                if ui.add_enabled(idle, Button::new(text)).on_hover_text(format!("Ajoute « {pattern} » au .gitignore")).clicked() {
                    actions.push(Action::Ignore(pattern));
                    ui.close();
                }
            }
        }
    }
    ui.separator();
    let can_discard = idle && !entry.nested_repo() && open.status.operation != Operation::Other;
    if ui.add_enabled(can_discard, Button::new("Annuler les changements…")).clicked() {
        actions.push(Action::AskDiscard(vec![entry.clone()]));
        ui.close();
    }
}
