//! Barre du haut : dépôt, branche, opérations réseau. Bandeaux d'erreur.

use eframe::egui::{
    self, Align, Atoms, Button, CornerRadius, Frame, Layout, Margin, Panel, RichText, ScrollArea, Sense, Stroke, Ui, vec2,
};

use super::dialogs::Dialog;
use super::icons::{Icon, icon, logo, paint_icon};
use super::theme::{medium, palette, semibold};
use super::widgets::{Look, button, dots_menu, picker, relative_time, repo_name, search_field};
use super::{Action, RapidGit, op_name};
use crate::git::{Branch, ErrorKind, Operation, Scope};
use crate::worker::{JobKind, Pick};

impl RapidGit {
    pub(super) fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        ui.horizontal_centered(|ui| {
            let repos_view = self.show_repos || self.open.is_none();
            let has_prs = self.open.as_ref().is_some_and(|o| o.host.is_some());
            let compact = ui.available_width() < 1000.0;
            let taken = match (has_prs, compact) {
                (false, _) => 420.0,
                (true, true) => 465.0,
                (true, false) => 620.0,
            };
            let room = if repos_view { 260.0 } else { (ui.available_width() - taken) / 2.0 - 70.0 };
            let max_width = room.clamp(80.0, 260.0);
            let (label, value) = match &self.open {
                Some(o) if !self.show_repos => ("Dépôt", repo_name(&o.repo.root)),
                _ if self.recents.is_empty() => ("Dépôt", "Ouvrir un dépôt".to_owned()),
                _ => ("Vue", "Tous les dépôts".to_owned()),
            };
            picker(ui, logo(26.0), label, (&value, p.text), max_width, |ui| {
                ui.set_min_width(340.0);
                if ui.button("Ouvrir un dossier…").clicked() {
                    actions.push(Action::Pick(Pick::Open));
                }
                if ui.button("Cloner un dépôt…").clicked() {
                    actions.push(Action::AskClone);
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
            if !repos_view {
                let (rect, _) = ui.allocate_exact_size(vec2(1.0, 24.0), Sense::hover());
                ui.painter().rect_filled(rect, 0.0, p.line);
                self.branch_menu(ui, max_width, actions);
                if has_prs {
                    self.pr_menu(ui, (compact, max_width), actions);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(r) = self.running.as_ref().filter(|r| r.kind != JobKind::Commit) {
                    if r.kind.network() && button(ui, Look::Plain, true, "Annuler").clicked() {
                        actions.push(Action::Cancel);
                    }
                    let label = if r.kind == JobKind::AutoFetch { "Fetch automatique" } else { r.kind.label() };
                    ui.label(RichText::new(format!("{label} en cours, {} s", r.since.elapsed().as_secs())).color(p.dim));
                    ui.add(egui::Spinner::new().size(16.0).color(p.accent));
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                } else if !repos_view {
                    self.sync_buttons(ui, actions);
                } else if let Some(open) = &self.open
                    && button(ui, Look::Plain, true, format!("Retour à {}", repo_name(&open.repo.root))).clicked()
                {
                    actions.push(Action::ShowRepos(false));
                }
            });
        });
    }

    /// Fetch, Pull et Push, dessinés de droite à gauche. Un seul est mis en
    /// avant : la prochaine étape utile.
    fn sync_buttons(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &self.open else { return };
        let st = &open.status;
        let idle = self.running.is_none() && open.loaded;
        dots_menu(ui, "Plus d'actions", |ui| {
            ui.set_min_width(260.0);
            let changes = !st.entries.is_empty() && st.operation == Operation::None;
            if ui
                .add_enabled(idle && changes, Button::new("Mettre de côté les changements"))
                .on_hover_text("git stash : range tous les changements, y compris les nouveaux fichiers")
                .clicked()
            {
                actions.push(Action::Stash);
            }
            let pop = match st.stashes {
                0 | 1 => "Réappliquer les changements mis de côté".to_owned(),
                _ => "Réappliquer les derniers changements mis de côté".to_owned(),
            };
            if ui.add_enabled(idle && st.stashes > 0, Button::new(pop)).on_hover_text("git stash pop").clicked() {
                actions.push(Action::StashPop(None));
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
        let calm = idle && st.operation == Operation::None;
        let can_push = calm && st.branch.is_some() && !st.unborn && (!published || ahead > 0);
        let can_pull = calm && published;
        ui.spacing_mut().item_spacing.x = -1.0;
        let mut segment = |icon_kind, text: &str, n: u32, enabled: bool, main: bool, radius: CornerRadius| {
            let ink = if main { p.on_accent } else { p.text };
            let font = if main { semibold(14.0) } else { medium(14.0) };
            let mut atoms = Atoms::new((icon(icon_kind, 16.0, Some(ink)), RichText::new(text).font(font).color(ink)));
            if n > 0 {
                atoms.push_right(RichText::new(n.to_string()).monospace().color(ink));
            }
            let mut b = Button::new(atoms).min_size(vec2(0.0, 32.0)).corner_radius(radius);
            if main {
                b = b.fill(p.accent).stroke(Stroke::new(1.0, p.accent));
            }
            ui.add_enabled(enabled, b)
        };
        let (left, right) = (CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }, CornerRadius { ne: 7, se: 7, nw: 0, sw: 0 });
        // Publier crée une branche distante : jamais mis en avant.
        let push_text = if published { "Push" } else { "Publier la branche" };
        let push = segment(Icon::Up, push_text, ahead, can_push, can_push && published && behind == 0, right);
        if push.clicked() {
            actions.push(Action::Push { force: false });
        }
        if published && idle && st.branch.is_some() {
            push.context_menu(|ui| {
                if ui.button("Push forcé…").clicked() {
                    actions.push(Action::Dialog(Dialog::ForcePush));
                    ui.close();
                }
            });
        }
        if segment(Icon::Down, "Pull", behind, can_pull, can_pull && behind > 0, CornerRadius::ZERO).clicked() {
            actions.push(Action::Pull);
        }
        if segment(Icon::Refresh, "Fetch", 0, idle, false, left).clicked() {
            actions.push(Action::Fetch);
        }
        ui.add_space(12.0);
        if let Some(t) = st.fetched
            && ui.available_width() > 140.0
        {
            ui.label(RichText::new(format!("Fetch {}", relative_time(t))).size(12.5).color(p.dim));
        }
    }

    fn branch_menu(&mut self, ui: &mut Ui, max_width: f32, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        if !open.loaded {
            return;
        }
        let (value, color) = match &open.status.branch {
            Some(b) => (b.clone(), p.text),
            None => ("HEAD détachée".to_owned(), p.amber),
        };
        let idle = self.running.is_none();
        let mark = icon(Icon::Branch, 18.0, Some(p.dim));
        let menu = picker(ui, mark, "Branche", (&value, color), max_width, |ui| {
            ui.set_min_width(320.0);
            ui.add(search_field(&mut open.branch_filter, "Filtrer les branches", p));
            if ui.add_enabled(idle && !open.status.unborn, Button::new("Nouvelle branche…")).clicked() {
                actions.push(Action::Dialog(Dialog::NewBranch { name: String::new(), focus: true, at: None }));
                ui.close();
            }
            let can_merge = idle && !open.status.unborn && open.status.operation == Operation::None;
            let can_merge = can_merge && open.status.branch.is_some();
            if ui.add_enabled(can_merge, Button::new("Fusionner une branche…")).clicked() {
                actions.push(Action::Dialog(Dialog::Merge { filter: String::new(), name: None }));
                ui.close();
            }
            ui.separator();
            let needle = open.branch_filter.trim().to_lowercase();
            let shown = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
            ScrollArea::vertical().max_height(380.0).min_scrolled_height(380.0).show(ui, |ui| {
                ui.label(RichText::new("Branches locales").small().color(p.dim));
                for b in open.branches.iter().filter(|b| !b.remote && shown(&b.name)) {
                    let text = match &b.upstream {
                        Some(u) => format!("{}   → {u}", b.name),
                        None => b.name.clone(),
                    };
                    let r = ui.add_enabled(idle, Button::selectable(b.current, text).min_size(vec2(ui.available_width(), 0.0)));
                    if r.clicked() && !b.current {
                        actions.push(Action::Switch { name: b.name.clone(), remote: false });
                        ui.close();
                    }
                    if !b.current {
                        let r = r.on_hover_text("Clic droit : voir ses commits, fusionner, supprimer");
                        r.context_menu(|ui| {
                            other_branch_menu(ui, can_merge, b, actions);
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
                            .add_enabled(idle, Button::selectable(false, &b.name).min_size(vec2(ui.available_width(), 0.0)))
                            .on_hover_text("Crée une branche locale qui la suit. Clic droit : voir ses commits, fusionner");
                        if r.clicked() {
                            actions.push(Action::Switch { name: b.name.clone(), remote: true });
                            ui.close();
                        }
                        r.context_menu(|ui| other_branch_menu(ui, can_merge, b, actions));
                    }
                }
                if open.branches.is_empty() {
                    ui.spinner();
                }
            });
        });
        if menu.clicked() {
            actions.push(Action::LoadBranches);
        }
    }

    pub(super) fn banners(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let frame = |fill| Frame::new().fill(fill).inner_margin(Margin::symmetric(14, 8));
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
                        ScrollArea::vertical().id_salt("texte-erreur").max_height(160.0).min_scrolled_height(160.0).show(ui, |ui| {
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
        let Some(status) = self.open.as_ref().map(|o| &o.status) else { return };
        let title = match (status.operation, status.merge_source()) {
            (Operation::None, _) => return,
            (Operation::Merge, Some(name)) => format!("Fusion de {name} en cours."),
            (Operation::Merge, None) => "Fusion en cours.".to_owned(),
            (Operation::CherryPick, _) => "Cherry-pick en cours.".to_owned(),
            (Operation::Revert, _) => "Revert en cours.".to_owned(),
            (Operation::Other, _) => "Rebase ou série de commits en cours.".to_owned(),
        };
        let merging = status.operation.finishable();
        let the = op_name(status.operation);
        let detail = match status.unresolved() {
            _ if !merging => "Termine-le dans le terminal.".to_owned(),
            0 => format!("Tu peux terminer {the}."),
            1 => "1 fichier reste à corriger.".to_owned(),
            n => format!("{n} fichiers restent à corriger."),
        };
        let idle = self.running.is_none();
        Panel::top("operation").frame(frame(p.hunk_bg)).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if merging && button(ui, Look::Plain, idle, format!("Abandonner {the}…")).clicked() {
                    actions.push(Action::Dialog(Dialog::Abort));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (mark, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    paint_icon(ui.painter(), mark.center(), 18.0, Icon::Warning, p.amber);
                    ui.label(RichText::new(title).font(semibold(14.0)));
                    ui.add(egui::Label::new(RichText::new(detail).color(p.dim)).truncate());
                });
            });
        });
    }
}

fn other_branch_menu(ui: &mut Ui, can_merge: bool, branch: &Branch, actions: &mut Vec<Action>) {
    let commits = ui.button("Voir ses commits").on_hover_text("Ceux que la branche actuelle n'a pas, pour en reprendre un");
    if commits.clicked() {
        actions.push(Action::History(Scope::Branch { name: branch.name.clone(), remote: branch.remote }));
        ui.close();
    }
    if ui.add_enabled(can_merge, Button::new("Fusionner dans la branche actuelle…")).clicked() {
        actions.push(Action::Dialog(Dialog::Merge { filter: String::new(), name: Some(branch.name.clone()) }));
        ui.close();
    }
}
