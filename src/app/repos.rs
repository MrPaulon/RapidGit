//! Vue d'ensemble : l'état de chaque dépôt récent, et l'accueil.

use eframe::egui::{self, Align, Frame, Layout, Margin, RichText, ScrollArea, Ui};

use super::theme::palette;
use super::widgets::{action_button, repo_name};
use super::{Action, RapidGit};
use crate::git::Operation;

impl RapidGit {
    pub(super) fn repos_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let width = ui.available_width().min(820.0);
        let left = (ui.available_width() - width) / 2.0;
        // La liste descend jusqu'au bas de la fenêtre.
        let bottom = ui.max_rect().bottom();
        ui.add_space(28.0);
        ui.horizontal(|ui| {
            ui.add_space(left);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.heading(if self.recents.is_empty() { "Ouvre un dépôt Git" } else { "Tes dépôts" });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.opening {
                            ui.spinner();
                        } else if action_button(ui, "Ouvrir un dossier…", !self.picking, self.recents.is_empty()).clicked() {
                            actions.push(Action::Pick);
                        }
                        if !self.recents.is_empty() {
                            let idle = self.running.is_none();
                            if action_button(ui, "Fetch de tous", idle, false)
                                .on_hover_text("Récupère les nouveautés de chaque dépôt, sans rien modifier")
                                .clicked()
                            {
                                actions.push(Action::FetchAll);
                            }
                            if action_button(ui, "Rafraîchir", idle, false).clicked() {
                                actions.push(Action::RefreshOverview);
                            }
                        }
                        if self.open.is_some() && self.show_repos && ui.button("Retour").clicked() {
                            actions.push(Action::ShowRepos(false));
                        }
                    });
                });
                ui.label(RichText::new("Choisis un dossier, ou glisse-le dans la fenêtre.").color(p.dim));
                ui.add_space(14.0);
                let height = (bottom - ui.cursor().top() - 16.0).max(160.0);
                ScrollArea::vertical()
                    .id_salt("depots")
                    .auto_shrink(false)
                    .max_height(height)
                    .min_scrolled_height(height)
                    .show(ui, |ui| {
                    for path in &self.recents {
                        let current = self.open.as_ref().is_some_and(|o| &o.repo.root == path);
                        let fill = if current { p.select } else { p.panel };
                        Frame::new().fill(fill).corner_radius(8).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.label(RichText::new(repo_name(path)).strong().size(15.0));
                                    ui.add(
                                        egui::Label::new(RichText::new(path.display().to_string()).small().color(p.dim))
                                            .truncate(),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Oublier").on_hover_text("Retire de cette liste, sans toucher au dossier").clicked() {
                                        actions.push(Action::Forget(path.clone()));
                                    }
                                    if ui.button("Ouvrir").clicked() {
                                        actions.push(Action::Open(path.clone()));
                                    }
                                    ui.add_space(12.0);
                                    match self.overview.get(path) {
                                        None => {
                                            ui.spinner();
                                        }
                                        Some(Err(e)) => {
                                            let first = e.lines().next().unwrap_or_default().to_owned();
                                            ui.label(RichText::new("inaccessible").color(p.red)).on_hover_text(first);
                                        }
                                        Some(Ok(st)) => {
                                            let n = st.entries.len();
                                            let changes = match n {
                                                0 => "à jour".to_owned(),
                                                1 => "1 changement".to_owned(),
                                                n => format!("{n} changements"),
                                            };
                                            ui.label(RichText::new(changes).color(if n > 0 { p.amber } else { p.dim }));
                                            match st.ahead_behind {
                                                Some((a, b)) if a > 0 || b > 0 => {
                                                    if b > 0 {
                                                        ui.label(RichText::new(format!("{b} ↓")).color(p.accent))
                                                            .on_hover_text("Commits à récupérer (pull)");
                                                    }
                                                    if a > 0 {
                                                        ui.label(RichText::new(format!("{a} ↑")).color(p.accent))
                                                            .on_hover_text("Commits à pousser (push)");
                                                    }
                                                }
                                                Some(_) => {}
                                                None if st.branch.is_some() && !st.unborn => {
                                                    ui.label(RichText::new("non publiée").color(p.dim));
                                                }
                                                None => {}
                                            }
                                            if st.stashes > 0 {
                                                ui.label(RichText::new(format!("{} de côté", st.stashes)).color(p.dim));
                                            }
                                            if st.operation != Operation::None {
                                                ui.label(RichText::new("opération en cours").color(p.red));
                                            }
                                            let branch = st.branch.as_deref().unwrap_or("HEAD détachée");
                                            ui.label(RichText::new(branch).monospace());
                                        }
                                    }
                                });
                            });
                        });
                        ui.add_space(6.0);
                    }
                });
            });
        });
    }
}
