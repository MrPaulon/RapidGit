//! Barre du haut : dépôt, branche, opérations réseau. Bandeaux d'erreur.

use eframe::egui::{self, Align, Frame, Layout, Margin, Panel, RichText, ScrollArea, TextEdit, Ui, vec2};

use super::dialogs::Dialog;
use super::theme::palette;
use super::widgets::{action_button, repo_name};
use super::{Action, RapidGit};
use crate::git::{ErrorKind, Operation};
use crate::worker::JobKind;

impl RapidGit {
    pub(super) fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        ui.horizontal_centered(|ui| {
            let name = match &self.open {
                Some(_) if self.show_repos => "Tous les dépôts".to_owned(),
                Some(o) => repo_name(&o.repo.root),
                None => "Ouvrir un dépôt".into(),
            };
            ui.menu_button(RichText::new(format!("{name}  ⏷")).strong().size(15.0), |ui| {
                ui.set_min_width(340.0);
                if ui.button("Ouvrir un dossier…").clicked() {
                    actions.push(Action::Pick);
                }
                if ui.button("Tous les dépôts").on_hover_text("État de chaque dépôt récent").clicked() {
                    actions.push(Action::ShowRepos(true));
                }
                ui.separator();
                for path in &self.recents {
                    let current = self.open.as_ref().is_some_and(|o| &o.repo.root == path) && !self.show_repos;
                    if ui.selectable_label(current, repo_name(path)).on_hover_text(path.display().to_string()).clicked() {
                        actions.push(Action::Open(path.clone()));
                    }
                }
            });

            // Opération en cours : compteur et annulation.
            if let Some(r) = self.running.as_ref().filter(|r| r.kind != JobKind::Commit) {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if r.kind.network() && ui.button("Annuler").clicked() {
                        actions.push(Action::Cancel);
                    }
                    let label = if r.kind == JobKind::AutoFetch { "Fetch automatique" } else { r.kind.label() };
                    ui.label(RichText::new(format!("{label} en cours, {} s", r.since.elapsed().as_secs())).color(p.dim));
                    ui.add(egui::Spinner::new().size(16.0).color(p.accent));
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                return;
            }

            if self.show_repos || self.open.is_none() {
                return;
            }
            self.branch_menu(ui, actions);

            let Some(open) = &self.open else { return };
            let st = &open.status;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let idle = self.running.is_none() && open.loaded;
                ui.menu_button(RichText::new("⋯").size(18.0), |ui| {
                    ui.set_min_width(260.0);
                    let changes = !st.entries.is_empty() && st.operation == Operation::None;
                    if ui
                        .add_enabled(idle && changes, egui::Button::new("Mettre de côté les changements"))
                        .on_hover_text("git stash : range tous les changements, y compris les nouveaux fichiers")
                        .clicked()
                    {
                        actions.push(Action::Stash);
                    }
                    let pop = match st.stashes {
                        0 => "Réappliquer les changements mis de côté".to_owned(),
                        n => format!("Réappliquer les changements mis de côté ({n})"),
                    };
                    if ui.add_enabled(idle && st.stashes > 0, egui::Button::new(pop)).on_hover_text("git stash pop").clicked() {
                        actions.push(Action::StashPop);
                    }
                    ui.separator();
                    if ui.checkbox(&mut self.settings.auto_fetch, "Fetch automatique (toutes les 10 min)").changed() {
                        actions.push(Action::SaveSettings);
                    }
                    if ui.checkbox(&mut self.settings.syntax_highlighting, "Coloration syntaxique").changed() {
                        actions.push(Action::SaveSettings);
                    }
                    ui.separator();
                    if ui.button("Ouvrir le dossier du dépôt").clicked() {
                        crate::system::open(&open.repo.root);
                        ui.close();
                    }
                });

                let (ahead, behind) = st.ahead_behind.unwrap_or((0, 0));
                let published = st.ahead_behind.is_some();
                let push = match (published, ahead) {
                    (false, _) => "Publier la branche".to_owned(),
                    (true, 0) => "Push".to_owned(),
                    (true, n) => format!("Push  {n} ↑"),
                };
                let can_push = idle && st.branch.is_some() && !st.unborn && (!published || ahead > 0);
                // Un seul bouton est mis en avant : la prochaine étape utile.
                let push_first = can_push && published && behind == 0;
                let response = action_button(ui, &push, can_push, push_first);
                if response.clicked() {
                    actions.push(Action::Push { force: false });
                }
                if published && idle && st.branch.is_some() {
                    response.context_menu(|ui| {
                        if ui.button("Push forcé…").clicked() {
                            actions.push(Action::Dialog(Dialog::ForcePush));
                            ui.close();
                        }
                    });
                }
                let pull = if behind > 0 { format!("Pull  {behind} ↓") } else { "Pull".into() };
                let can_pull = idle && published && st.operation == Operation::None;
                if action_button(ui, &pull, can_pull, can_pull && behind > 0).clicked() {
                    actions.push(Action::Pull);
                }
                if action_button(ui, "Fetch", idle, false).clicked() {
                    actions.push(Action::Fetch);
                }
            });
        });
    }

    fn branch_menu(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        if !open.loaded {
            return;
        }
        ui.label(RichText::new("sur").color(p.dim));
        let label = match &open.status.branch {
            Some(b) => RichText::new(format!("{b}  ⏷")).strong(),
            None => RichText::new("HEAD détachée  ⏷").color(p.amber),
        };
        let idle = self.running.is_none();
        let menu = ui.menu_button(label, |ui| {
            ui.set_min_width(320.0);
            ui.add(
                TextEdit::singleline(&mut open.branch_filter)
                    .hint_text("Filtrer les branches")
                    .desired_width(f32::INFINITY),
            );
            if ui.add_enabled(idle && !open.status.unborn, egui::Button::new("Nouvelle branche…")).clicked() {
                actions.push(Action::Dialog(Dialog::NewBranch { name: String::new(), focus: true }));
                ui.close();
            }
            ui.separator();
            let needle = open.branch_filter.trim().to_lowercase();
            let shown = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
            ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                ui.label(RichText::new("Branches locales").small().color(p.dim));
                for b in open.branches.iter().filter(|b| !b.remote && shown(&b.name)) {
                    let text = match &b.upstream {
                        Some(u) => format!("{}   → {u}", b.name),
                        None => b.name.clone(),
                    };
                    let r = ui.add_enabled(idle, egui::Button::selectable(b.current, text).min_size(vec2(ui.available_width(), 0.0)));
                    if r.clicked() && !b.current {
                        actions.push(Action::Switch { name: b.name.clone(), remote: false });
                        ui.close();
                    }
                    if !b.current {
                        r.context_menu(|ui| {
                            if ui.button("Supprimer…").clicked() {
                                actions.push(Action::Dialog(Dialog::DeleteBranch { name: b.name.clone(), force: false }));
                                ui.close();
                            }
                        });
                    }
                }
                // Les branches distantes qu'aucune branche locale ne suit encore.
                let remote: Vec<_> = open
                    .branches
                    .iter()
                    .filter(|b| b.remote && shown(&b.name))
                    .filter(|r| !open.branches.iter().any(|l| !l.remote && l.upstream.as_deref() == Some(&r.name)))
                    .collect();
                if !remote.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Branches distantes").small().color(p.dim));
                    for b in remote {
                        let r = ui
                            .add_enabled(idle, egui::Button::selectable(false, &b.name).min_size(vec2(ui.available_width(), 0.0)))
                            .on_hover_text("Crée une branche locale qui la suit");
                        if r.clicked() {
                            actions.push(Action::Switch { name: b.name.clone(), remote: true });
                            ui.close();
                        }
                    }
                }
                if open.branches.is_empty() {
                    ui.spinner();
                }
            });
        });
        if menu.response.clicked() {
            actions.push(Action::LoadBranches);
        }
    }

    pub(super) fn banners(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let frame = |fill| Frame::new().fill(fill).inner_margin(Margin::symmetric(14, 10));
        let persistent = self.open.as_ref().and_then(|o| o.status_error.clone());
        let text = self.error.as_ref().map(|(e, _)| e.message.clone()).or(persistent);
        if let Some(text) = text {
            let fix = self.error.as_ref().map(|(e, kind)| (e.kind, *kind));
            Panel::top("erreur").frame(frame(p.del_bg)).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if self.error.is_some() && ui.button("Fermer").clicked() {
                            self.error = None;
                        }
                        // La suite logique, à portée de clic.
                        match fix {
                            Some((ErrorKind::Rejected, Some(JobKind::Push))) => {
                                if ui.button("Push forcé…").clicked() {
                                    actions.push(Action::Dialog(Dialog::ForcePush));
                                }
                                if ui.button("Pull").clicked() {
                                    actions.push(Action::Pull);
                                }
                            }
                            Some((ErrorKind::WouldOverwrite, _)) => {
                                if ui.button("Mettre de côté").on_hover_text("git stash").clicked() {
                                    actions.push(Action::Stash);
                                }
                            }
                            Some((ErrorKind::NotMerged, _)) => {
                                if let Some(name) = &self.pending_delete
                                    && ui.button("Supprimer quand même…").clicked()
                                {
                                    actions.push(Action::Dialog(Dialog::DeleteBranch { name: name.clone(), force: true }));
                                }
                            }
                            _ => {}
                        }
                        ScrollArea::vertical().id_salt("texte-erreur").max_height(160.0).show(ui, |ui| {
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.add(egui::Label::new(text).wrap().selectable(true));
                            });
                        });
                    });
                });
            });
        }
        if self.show_repos {
            return;
        }
        let operation = self.open.as_ref().map(|o| o.status.operation).unwrap_or_default();
        let text = match operation {
            Operation::None => return,
            Operation::Merge => "Fusion en cours. Corrige les fichiers marqués « ! », puis committe. Pour abandonner : git merge --abort.",
            Operation::Other => "Rebase ou cherry-pick en cours. Termine-le dans le terminal.",
        };
        Panel::top("operation").frame(frame(p.hunk_bg)).show(ui, |ui| ui.colored_label(p.amber, text));
    }
}
