//! Colonne de gauche : onglets, fichiers changés et zone de commit.

use eframe::egui::{
    self, Align, Align2, Button, Frame, Galley, Label, Layout, Margin, Panel, Rect, Response, RichText, Role, ScrollArea,
    Sense, TextEdit, Ui, WidgetInfo, pos2, vec2,
};

use super::dialogs::Dialog;
use super::theme::{medium, palette, semibold};
use super::widgets::{
    Check, Look, change_mark, checkbox, count, dots_menu, file_label, hover_name, one_line,
    search_field, wide_button,
};
use super::{Action, MANY_UNTRACKED, Open, ROW, RapidGit, Row, Tab, op_name};
use crate::git::{Change, Entry, IgnoreKind, Operation, Take, ignore_pattern};
use crate::worker::JobKind;

const FILTER_MARGIN: Margin = Margin { left: 14, right: 14, top: 12, bottom: 4 };

impl RapidGit {
    pub(super) fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(open) = &self.open else { return };
        let tab = open.tab;
        let changes = open.status.entries.len();
        let stashes = open.status.stashes;
        Panel::top("onglets").exact_size(42.0).frame(Frame::new()).show(ui, |ui| {
            let mut tabs = vec![(Tab::Changes, "Changements", changes), (Tab::History, "Historique", 0)];
            if stashes > 0 {
                tabs.push((Tab::Stash, "De côté", stashes));
            }
            // À la largeur minimale, trois parts égales couperaient « Changements ».
            let weight = |text: &str, n: usize| (text.chars().count() + if n > 0 { 3 } else { 0 }) as f32;
            let total: f32 = if stashes > 0 { tabs.iter().map(|t| weight(t.1, t.2)).sum() } else { 2.0 };
            let mut rest = ui.max_rect();
            let full = rest.width();
            for (target, text, n) in tabs {
                let share = if stashes > 0 { weight(text, n) } else { 1.0 };
                let (rect, next) = rest.split_left_right_at_x(rest.left() + full * share / total);
                rest = next;
                if tab_button(ui, rect, text, n, tab == target).clicked() {
                    actions.push(Action::Tab(target));
                }
            }
        });
        match tab {
            Tab::Changes => self.changes_list(ui, actions),
            Tab::History => self.history_list(ui, actions),
            Tab::Stash => self.stash_list(ui, actions),
        }
    }

    fn changes_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let can_commit = self.can_commit();
        let committing = self.running.as_ref().is_some_and(|r| r.kind == JobKind::Commit);
        let idle = self.running.is_none();
        let Some(open) = &mut self.open else { return };
        let draft = self.drafts.entry(open.repo.root.clone()).or_default();
        let p = palette(ui);

        Panel::bottom("commit").frame(Frame::new().fill(p.panel).inner_margin(Margin::same(14))).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            let merge = open.status.operation.finishable();
            ui.add_enabled_ui(!committing, |ui| {
                let prepared = open.status.merge_summary.as_deref();
                let hint = if merge { prepared.unwrap_or("Résumé (facultatif)") } else { "Résumé du commit" };
                let hint = RichText::new(hint);
                let summary = ui.add(
                    TextEdit::singleline(&mut draft.summary)
                        .hint_text(hint)
                        .margin(Margin::symmetric(10, 7))
                        .desired_width(f32::INFINITY),
                );
                let body = ScrollArea::vertical().id_salt("corps").max_height(120.0).show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut draft.body)
                            .hint_text("Description")
                            .margin(Margin::symmetric(10, 8))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                });
                if summary.changed() || body.inner.changed() {
                    self.drafts_changed = Some(std::time::Instant::now());
                }
            });
            if !merge {
                let can_amend = !open.status.unborn && open.status.operation == Operation::None;
                ui.add_enabled_ui(can_amend && !committing, |ui| {
                    ui.horizontal(|ui| {
                        let label = "Modifier le dernier commit";
                        let check = if open.amend { Check::On } else { Check::Off };
                        let hit = checkbox(ui, check, label)
                            | ui.add(Label::new(RichText::new(label).size(13.0)).selectable(false).sense(Sense::click()));
                        if hit.on_hover_text("git commit --amend : remplace le dernier commit par celui-ci").clicked() {
                            actions.push(Action::Amend(!open.amend));
                        }
                    });
                });
                if open.amend && open.status.ahead_behind.is_some_and(|(ahead, _)| ahead == 0) {
                    ui.colored_label(p.amber, "Ce commit est déjà poussé : il faudra ensuite un push forcé.");
                }
            }
            let n = open.checked_count;
            let label = match open.status.operation {
                _ if committing => "Commit en cours…".to_owned(),
                op if op.finishable() => format!("Terminer {}", op_name(op)),
                _ if open.amend && n == 0 => "Modifier le message".to_owned(),
                _ if open.amend => "Modifier le dernier commit".to_owned(),
                _ if n == 0 => "Committer".to_owned(),
                _ => format!("Committer {}", count(n, "fichier")),
            };
            if wide_button(ui, Look::Primary, can_commit, &label).clicked() {
                actions.push(Action::Commit);
            }
            let hint = commit_hint(open, can_commit, draft.summary.trim().is_empty());
            ui.label(RichText::new(hint).small().color(p.dim));
        });

        Panel::top("filtre").show_separator_line(false).frame(Frame::new().inner_margin(FILTER_MARGIN)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if ui.add(search_field(&mut open.filter, "Filtrer les fichiers", p)).changed() {
                open.refilter();
            }
            if open.status.operation.finishable() {
                return;
            }
            let shown = open.visible.len();
            let on = open.visible.iter().filter(|&&i| open.checked[i]).count();
            let any_partial = open.visible.iter().any(|&i| open.checked[i] && open.is_partial(&open.status.entries[i].path));
            let check = if any_partial { Check::Part } else { Check::of(on, shown) };
            let label = match shown {
                0 if open.status.entries.is_empty() => "Aucun changement".to_owned(),
                0 => "Aucun fichier ne correspond".to_owned(),
                _ => format!("{} sur {shown} inclus", count(on, "fichier")),
            };
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                ui.add_enabled_ui(!committing, |ui| {
                    if shown > 0
                        && checkbox(ui, check, "Tout inclure").on_hover_text("Tout inclure ou tout exclure").clicked()
                    {
                        for &i in &open.visible.clone() {
                            open.set_checked(i, check != Check::On);
                        }
                        open.recount();
                    }
                });
                ui.label(RichText::new(label).size(13.0).color(p.dim));
                let can = idle && open.checked_count > 0 && open.status.operation != Operation::Other;
                if can {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        dots_menu(ui, "Actions sur les fichiers inclus", |ui| {
                            let text = format!("Annuler les changements de {}…", count(open.checked_count, "fichier"));
                            if ui.button(text).clicked() {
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
                }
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

        let merging = open.status.operation.finishable();
        let selected = open.selected_index();
        let mut toggled: Option<(usize, bool)> = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = ScrollArea::vertical().id_salt("fichiers").auto_shrink(false);
        if std::mem::take(&mut open.scroll_to_selected)
            && let Some(row) = selected.and_then(|i| open.rows.iter().position(|&r| r == Row::File(i)))
        {
            // Garde la ligne choisie au milieu de la liste.
            area = area.vertical_scroll_offset((row as f32 * ROW - ui.available_height() / 2.0).max(0.0));
        }
        area.show_rows(ui, ROW, open.rows.len(), |ui, rows| {
            for row in rows {
                let i = match open.rows[row] {
                    Row::File(i) => i,
                    Row::Title(group, n) => {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                        let text = format!("{}, {}", group.title(open.status.operation), count(n, "fichier"));
                        let text = one_line(ui, &text, medium(12.5), p.dim, rect.width() - 28.0);
                        let at = rect.left_bottom() + vec2(14.0, -6.0 - text.size().y);
                        ui.painter().galley(at, text, p.dim);
                        continue;
                    }
                };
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
                        .max_rect(rect.shrink2(vec2(14.0, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                child.spacing_mut().item_spacing.x = 10.0;
                let partial = open.checked[i] && open.is_partial(&entry.path);
                // Un conflit entre dans la fusion dès qu'il est corrigé.
                let blocked = merging && entry.unresolved;
                let check = match open.checked[i] && !blocked {
                    false => Check::Off,
                    true if partial => Check::Part,
                    true => Check::On,
                };
                child.add_enabled_ui(!committing && !blocked, |ui| {
                    let r = checkbox(ui, check, &format!("Inclure {}", entry.name));
                    if r.clicked() {
                        toggled = Some((i, check != Check::On));
                    }
                    if partial {
                        r.on_hover_text("Seules certaines lignes seront committées");
                    } else if blocked {
                        r.on_disabled_hover_text("Retire d'abord les marqueurs de conflit (<<<<<<<)");
                    }
                });
                child.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (letter, color, meaning) = change_mark(entry.change, p);
                    let (mark, mark_response) = ui.allocate_exact_size(vec2(12.0, ROW), Sense::hover());
                    ui.painter().text(mark.center(), Align2::CENTER_CENTER, letter, semibold(12.0), color);
                    mark_response.on_hover_text(meaning);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        file_label(ui, &entry.name, selected == Some(i), p);
                    });
                });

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

fn tab_button(ui: &mut Ui, rect: Rect, text: &str, n: usize, selected: bool) -> Response {
    let p = palette(ui);
    let response = ui.interact(rect, ui.scope_id().with(text), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, text));
    let (font, color) = if selected { (semibold(14.0), p.text) } else { (medium(14.0), p.dim) };
    let color = if response.hovered() { p.text } else { color };
    let title = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let badge = if n > 0 { n.to_string() } else { String::new() };
    let badge = ui.painter().layout_no_wrap(badge, medium(12.0), p.dim);
    let gap = if n > 0 { 8.0 } else { 0.0 };
    let start = rect.center() - vec2(title.size().x + gap + badge.size().x, 0.0) / 2.0;
    let place = |galley: &Galley, x: f32| pos2(x, rect.center().y - galley.size().y / 2.0);
    let badge_x = start.x + title.size().x + gap;
    ui.painter().galley(place(&title, start.x), title, color);
    ui.painter().galley(place(&badge, badge_x), badge, color);
    if selected || response.has_focus() {
        ui.painter().rect_filled(rect.with_min_y(rect.bottom() - 2.0), 0.0, if selected { p.accent } else { p.dim });
    }
    response
}

/// Ce que fera le bouton de commit, ou ce qui manque pour l'activer.
fn commit_hint(open: &Open, ready: bool, no_summary: bool) -> String {
    let n = open.checked_count;
    let amend_files = open.amend && n > 0;
    if open.status.operation == Operation::Other {
        return "Termine d'abord l'opération en cours dans le terminal.".into();
    }
    match open.status.unresolved() {
        0 => {}
        _ if !open.status.operation.finishable() => {}
        1 => return "Possible quand le dernier fichier sera corrigé.".into(),
        n => return format!("Possible quand les {n} fichiers seront corrigés."),
    }
    if !ready && open.status.operation == Operation::None {
        if n == 0 && !open.amend {
            let empty = open.status.entries.is_empty();
            return if empty { "Aucun fichier à committer." } else { "Inclus au moins un fichier." }.into();
        }
        if no_summary {
            return "Écris un résumé pour committer.".into();
        }
    }
    let branch = open.status.branch.as_deref().unwrap_or("HEAD détachée");
    let files = if amend_files { format!(", avec {}", count(n, "fichier")) } else { String::new() };
    let part = match open.partial.values().filter(|s| !s.excluded.is_empty()).count() {
        0 => String::new(),
        n => format!(", dont {} en partie", count(n, "fichier")),
    };
    let keys = if cfg!(target_os = "macos") { "⌘ Entrée" } else { "Ctrl + Entrée" };
    format!("Sur {branch}{files}{part}. {keys}")
}

/// Menu contextuel d'un fichier changé.
pub(super) fn file_menu(ui: &mut Ui, open: &Open, entry: &Entry, idle: bool, actions: &mut Vec<Action>) {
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
    // Un fichier nouveau n'a pas de passé ; un renommé a celui de son ancien nom.
    let known = !open.status.unborn && entry.change != Change::Added;
    for (blame, label) in [(false, "Historique du fichier"), (true, "Qui a écrit chaque ligne (blame)")] {
        if ui.add_enabled(known, Button::new(label)).clicked() {
            let path = entry.orig.as_ref().unwrap_or(&entry.path).clone();
            actions.push(Action::FileHistory { path, blame });
            ui.close();
        }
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
    if entry.change == Change::Conflicted {
        ui.separator();
        for (take, label) in [
            (Take::Ours, "Garder tout le fichier actuel…"),
            (Take::Theirs, "Garder tout le fichier entrant…"),
            (Take::Restart, "Remettre les conflits d'origine…"),
        ] {
            if ui.add_enabled(idle, Button::new(label)).clicked() {
                actions.push(Action::Dialog(Dialog::Take { entry: entry.clone(), take }));
                ui.close();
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
