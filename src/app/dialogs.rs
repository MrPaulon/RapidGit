//! Fenêtres de confirmation : rien de destructeur sans un second clic.

use eframe::egui::{self, Align, Button, Frame, Id, Key, Layout, Margin, Modal, RichText, ScrollArea, TextEdit, Ui, vec2};

use super::clone::clone_dialog;
use super::pulls::new_pr;
use super::theme::palette;
use super::widgets::{Look, button, search_field};
use super::{Action, RapidGit, op_name};
use crate::forge::{Checks, Method};
use crate::git::{Branch, Change, Entry, Take};

pub enum Dialog {
    Discard(Vec<Entry>),
    /// `at` : identifiant et identifiant court du commit de départ.
    NewBranch { name: String, focus: bool, at: Option<(String, String)> },
    NewTag { name: String, focus: bool, id: String, short: String },
    DeleteBranch { name: String, force: bool },
    ForcePush,
    /// Choix de la branche à fusionner dans l'actuelle.
    Merge { filter: String, name: Option<String> },
    Take { entry: Entry, take: Take },
    Abort,
    DropStash { id: String, title: String },
    MergePr { number: u32, title: String, base: String, head: String, methods: Vec<Method>, method: Method, checks: Checks },
    /// Son contenu est dans `RapidGit::clone`.
    Clone,
    /// Son contenu est dans `Open::pr_form`.
    NewPr,
}

impl RapidGit {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(dialog) = &mut self.dialog else { return };
        let mut close = false;
        let branch = self.open.as_ref().and_then(|o| o.status.branch.clone()).unwrap_or_default();
        let conflicts = self.open.as_ref().map_or(0, |o| {
            o.status.entries.iter().filter(|e| e.change == Change::Conflicted).count()
        });
        let operation = self.open.as_ref().map(|o| o.status.operation).unwrap_or_default();
        let form = self.open.as_mut().and_then(|o| o.pr_form.take());
        let (form_branch, mut form) = form.unzip();
        let (branches, dirty) = match (&self.open, &*dialog) {
            (Some(o), Dialog::Merge { .. }) => (&o.branches[..], !o.status.entries.is_empty()),
            _ => (&[][..], false),
        };
        let frame = Frame::popup(&ctx.global_style()).inner_margin(24.0).corner_radius(10.0);
        let response = Modal::new(Id::unique("dialogue")).frame(frame).show(ctx, |ui| {
            let p = palette(ui);
            ui.set_width(412.0);
            match dialog {
                Dialog::Discard(entries) => {
                    let n = entries.len();
                    ui.heading(if n == 1 { "Annuler les changements ?" } else { "Annuler ces changements ?" });
                    ui.add_space(6.0);
                    ui.label(if n == 1 {
                        format!("{} reviendra à son état du dernier commit.", entries[0].name)
                    } else {
                        format!("Ces {n} fichiers reviendront à leur état du dernier commit.")
                    });
                    let new: Vec<&Entry> = entries.iter().filter(|e| e.untracked || e.change == Change::Added).collect();
                    if !new.is_empty() {
                        ui.colored_label(p.red, "Les fichiers nouveaux seront supprimés du disque.");
                    }
                    if n > 1 {
                        ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                            for e in entries.iter() {
                                ui.label(RichText::new(&e.name).small().color(p.dim));
                            }
                        });
                    }
                    ui.label(RichText::new("C'est définitif : git ne garde aucune copie.").color(p.dim));
                    match choices(ui, Look::Danger, true, "Annuler les changements", "Garder") {
                        Choice::Confirm => {
                            actions.push(Action::Discard(std::mem::take(entries)));
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::NewBranch { name, focus, at } => {
                    ui.heading("Nouvelle branche");
                    let from = at.as_ref().map_or(branch, |(_, short)| format!("du commit {short}"));
                    let from = if at.is_some() { from } else { format!("de {from}") };
                    ui.label(RichText::new(format!("Elle part {from}, et tes changements te suivent.")).color(p.dim));
                    match name_field(ui, name, focus, "nom-de-la-branche", "Créer et y passer") {
                        Choice::Confirm => {
                            let at = at.take().map(|(id, _)| id);
                            actions.push(Action::CreateBranch { name: name.trim().to_owned(), at });
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::NewTag { name, focus, id, short } => {
                    ui.heading("Nouveau tag");
                    let text = format!("Sur le commit {short}. Il reste sur ta machine : « git push origin nom-du-tag » le publie.");
                    ui.label(RichText::new(text).color(p.dim));
                    match name_field(ui, name, focus, "v1.0.0", "Créer le tag") {
                        Choice::Confirm => {
                            actions.push(Action::CreateTag { name: name.trim().to_owned(), id: id.clone() });
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::DeleteBranch { name, force } => {
                    ui.heading(format!("Supprimer {name} ?"));
                    ui.add_space(6.0);
                    if *force {
                        ui.colored_label(
                            p.red,
                            "Cette branche contient des commits qui ne sont dans aucune autre. Ils seront perdus (sauf à les retrouver avec git reflog).",
                        );
                    } else {
                        ui.label("La branche locale est supprimée. La branche distante, si elle existe, n'est pas touchée.");
                    }
                    let label = if *force { "Supprimer quand même" } else { "Supprimer" };
                    match choices(ui, Look::Danger, true, label, "Garder") {
                        Choice::Confirm => {
                            actions.push(Action::DeleteBranch { name: name.clone(), force: *force });
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::ForcePush => {
                    ui.heading("Push forcé ?");
                    ui.add_space(6.0);
                    ui.label(format!(
                        "La branche distante {branch} sera remplacée par la tienne. Les commits que tu as réécrits ou retirés y disparaîtront."
                    ));
                    ui.label(
                        RichText::new("Par sécurité, le push est refusé si la branche distante contient des commits que tu n'as jamais intégrés.")
                            .color(p.dim),
                    );
                    match choices(ui, Look::Danger, true, "Forcer le push", "Annuler") {
                        Choice::Confirm => {
                            actions.push(Action::Push { force: true });
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::Merge { filter, name } => {
                    ui.heading(format!("Fusionner dans {branch}"));
                    ui.label(RichText::new(format!("Les commits de la branche choisie arrivent dans {branch}. Elle-même ne change pas.")).color(p.dim));
                    ui.add_space(6.0);
                    ui.add(search_field(filter, "Filtrer les branches", p));
                    let needle = filter.trim().to_lowercase();
                    ScrollArea::vertical().max_height(220.0).min_scrolled_height(220.0).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().button_padding = vec2(10.0, 6.0);
                        let shown = |b: &&Branch| !b.current && b.name.to_lowercase().contains(&needle);
                        for b in branches.iter().filter(shown) {
                            let chosen = name.as_ref() == Some(&b.name);
                            let row = Button::selectable(chosen, &b.name).min_size(vec2(ui.available_width(), 0.0));
                            if ui.add(row).clicked() {
                                *name = Some(b.name.clone());
                            }
                        }
                        if branches.is_empty() {
                            ui.spinner();
                        } else if !branches.iter().any(|b| shown(&b)) {
                            ui.label(RichText::new("Aucune autre branche ne correspond.").color(p.dim));
                        }
                    });
                    if dirty {
                        ui.label(RichText::new("Tes changements non committés restent en place. Si la fusion touche les mêmes fichiers, git la refuse sans rien changer.").small().color(p.dim));
                    }
                    let label = name.as_ref().map_or("Fusionner".to_owned(), |n| format!("Fusionner {n}"));
                    match choices(ui, Look::Primary, name.is_some(), &label, "Annuler") {
                        Choice::Confirm => {
                            actions.extend(name.take().map(Action::Merge));
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::Clone => close = clone_dialog(ui, &mut self.clone, self.running.is_none(), actions),
                Dialog::NewPr => match &mut form {
                    Some(form) => close = new_pr(ui, &branch, form, actions),
                    None => close = true,
                },
                Dialog::Take { entry, take } => {
                    let (title, detail, label) = match take {
                        Take::Ours => ("Garder la version actuelle ?", "Tout ce que l'autre version change dans ce fichier est écarté.", "Garder l'actuelle"),
                        Take::Theirs => ("Garder la version entrante ?", "Tout ce que la version actuelle change dans ce fichier est écarté.", "Garder l'entrante"),
                        Take::Restart => ("Recommencer ce fichier ?", "Les conflits d'origine reviennent.", "Recommencer"),
                    };
                    ui.heading(title);
                    ui.label(RichText::new(&entry.name).color(p.dim));
                    ui.add_space(6.0);
                    ui.label(detail);
                    ui.label(RichText::new("Les corrections déjà faites dans ce fichier seront perdues.").color(p.dim));
                    match choices(ui, Look::Danger, true, label, "Annuler") {
                        Choice::Confirm => {
                            actions.push(Action::Take { entry: entry.clone(), take: *take });
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::MergePr { number, title, base, head, methods, method, checks } => {
                    ui.heading(format!("Fusionner la PR #{number} ?"));
                    ui.label(RichText::new(title.as_str()).color(p.dim));
                    ui.add_space(6.0);
                    ui.label(format!("Ses commits arrivent dans {base} sur GitHub, pour tous ceux qui utilisent le dépôt."));
                    for choice in methods.iter() {
                        let (label, hint) = match choice {
                            Method::Merge => ("Commit de fusion", "Garde tous les commits et en ajoute un qui les réunit"),
                            Method::Squash => ("Un seul commit", "Squash : réunit tous les commits de la PR en un seul"),
                            Method::Rebase => ("Commits à la suite", "Rebase : rejoue chaque commit, sans commit de fusion"),
                        };
                        ui.radio_value(method, *choice, label).on_hover_text(hint);
                    }
                    match checks {
                        Checks::Failed => {
                            ui.colored_label(p.red, "La CI de cette PR est en échec.");
                        }
                        Checks::Running => {
                            ui.colored_label(p.amber, "La CI de cette PR n'est pas terminée.");
                        }
                        Checks::None | Checks::Passed => {}
                    }
                    match choices(ui, Look::Primary, true, "Fusionner la PR", "Annuler") {
                        Choice::Confirm => {
                            actions.push(Action::MergePr { number: *number, method: *method, head: std::mem::take(head) });
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::DropStash { id, title } => {
                    ui.heading("Supprimer ces changements ?");
                    ui.label(RichText::new(title.as_str()).color(p.dim));
                    ui.add_space(6.0);
                    ui.label("Ils ne seront pas réappliqués, et tu ne pourras plus les retrouver ici.");
                    match choices(ui, Look::Danger, true, "Supprimer", "Garder") {
                        Choice::Confirm => {
                            actions.push(Action::StashDrop(std::mem::take(id)));
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
                Dialog::Abort => {
                    let the = op_name(operation);
                    ui.heading(format!("Abandonner {the} ?"));
                    ui.add_space(6.0);
                    ui.label(match conflicts {
                        0 => format!("RapidGit revient à l'état d'avant {the}. Les corrections déjà faites seront perdues."),
                        1 => format!("RapidGit revient à l'état d'avant {the}. Les corrections déjà faites dans le fichier en conflit seront perdues."),
                        n => format!("RapidGit revient à l'état d'avant {the}. Les corrections déjà faites dans les {n} fichiers en conflit seront perdues."),
                    });
                    ui.label(RichText::new("Tes commits ne sont pas touchés.").color(p.dim));
                    match choices(ui, Look::Danger, true, &format!("Abandonner {the}"), &format!("Continuer {the}")) {
                        Choice::Confirm => {
                            actions.push(Action::Abort);
                            close = true;
                        }
                        Choice::Cancel => close = true,
                        Choice::Wait => {}
                    }
                }
            }
        });
        if let Some(open) = &mut self.open {
            open.pr_form = form_branch.zip(form);
        }
        if close || response.should_close() {
            self.dialog = None;
        }
    }
}

/// Champ d'un nom à créer, validé par le bouton ou par Entrée.
fn name_field(ui: &mut Ui, name: &mut String, focus: &mut bool, hint: &str, confirm: &str) -> Choice {
    ui.add_space(6.0);
    let field = TextEdit::singleline(name).hint_text(hint).margin(Margin::symmetric(10, 7));
    let field = ui.add(field.desired_width(f32::INFINITY));
    if std::mem::take(focus) {
        field.request_focus();
    }
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let ok = !name.trim().is_empty();
    match choices(ui, Look::Primary, ok, confirm, "Annuler") {
        Choice::Wait if enter && ok => Choice::Confirm,
        choice => choice,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Wait,
    Confirm,
    Cancel,
}

pub(super) fn choices(ui: &mut Ui, look: Look, enabled: bool, confirm: &str, cancel: &str) -> Choice {
    ui.add_space(12.0);
    let size = vec2(ui.available_width(), 32.0);
    let row = ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        let confirmed = button(ui, look, enabled, confirm).clicked();
        let cancelled = button(ui, Look::Plain, true, cancel).clicked();
        if confirmed {
            Choice::Confirm
        } else if cancelled {
            Choice::Cancel
        } else {
            Choice::Wait
        }
    });
    row.inner
}
