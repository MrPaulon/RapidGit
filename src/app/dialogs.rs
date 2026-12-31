//! Fenêtres de confirmation : rien de destructeur sans un second clic.

use eframe::egui::{self, Id, Key, Modal, RichText, ScrollArea, TextEdit};

use super::theme::palette;
use super::widgets::{Look, button};
use super::{Action, RapidGit};
use crate::git::{Change, Entry};

pub enum Dialog {
    Discard(Vec<Entry>),
    NewBranch { name: String, focus: bool },
    DeleteBranch { name: String, force: bool },
    ForcePush,
}

impl RapidGit {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(dialog) = &mut self.dialog else { return };
        let mut close = false;
        let branch = self.open.as_ref().and_then(|o| o.status.branch.clone()).unwrap_or_default();
        let response = Modal::new(Id::unique("dialogue")).show(ctx, |ui| {
            let p = palette(ui);
            ui.set_width(440.0);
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
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if button(ui, Look::Primary, true, "Annuler les changements").clicked() {
                            actions.push(Action::Discard(std::mem::take(entries)));
                            close = true;
                        }
                        if ui.button("Garder").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::NewBranch { name, focus } => {
                    ui.heading("Nouvelle branche");
                    ui.label(RichText::new(format!("Elle part de {branch}, et tes changements te suivent.")).color(p.dim));
                    ui.add_space(6.0);
                    let field = ui.add(TextEdit::singleline(name).hint_text("nom-de-la-branche").desired_width(f32::INFINITY));
                    if std::mem::take(focus) {
                        field.request_focus();
                    }
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let ok = !name.trim().is_empty();
                        if (button(ui, Look::Primary, ok, "Créer et y passer").clicked() || enter) && ok {
                            actions.push(Action::CreateBranch(name.trim().to_owned()));
                            close = true;
                        }
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                    });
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
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let label = if *force { "Supprimer quand même" } else { "Supprimer" };
                        if button(ui, Look::Primary, true, label).clicked() {
                            actions.push(Action::DeleteBranch { name: name.clone(), force: *force });
                            close = true;
                        }
                        if ui.button("Garder").clicked() {
                            close = true;
                        }
                    });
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
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if button(ui, Look::Primary, true, "Forcer le push").clicked() {
                            actions.push(Action::Push { force: true });
                            close = true;
                        }
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
        if close || response.should_close() {
            self.dialog = None;
        }
    }
}
