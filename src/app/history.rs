//! Onglet « Historique » : liste des commits et contenu du commit choisi.

use eframe::egui::{
    Align, Button, FontId, Frame, Label, Layout, Margin, Panel, Rect, RichText, Role, ScrollArea, Sense, Shape, Stroke, Ui,
    WidgetInfo, pos2, vec2,
};

use super::dialogs::Dialog;
use super::icons::Icon;
use super::theme::{medium, palette, semibold};
use super::widgets::{
    Look, centered_message, count, dots_menu, icon_button, line_counts, long_date, low_button, one_line, path_job, relative_time, split_path, uneven_rows,
};
use super::{Action, RapidGit};
use crate::git::{Commit, Operation, Scope};
use crate::worker::{LOG_LIMIT, Shown, Target};

const COMMIT_ROW: f32 = 52.0;
const TITLE_ROW: f32 = 32.0;
const RAIL: f32 = 22.0;
const TEXT_LEFT: f32 = 42.0;
const REVERT_HINT: &str = "Crée un commit qui défait celui-ci. L'historique n'est pas réécrit";
const PICK_HINT: &str = "Recopie les changements de ce commit dans la branche actuelle";
const UNDO_HINT: &str = "Les fichiers restent tels quels et le message redevient un brouillon";

/// Ce que l'on peut faire d'un commit maintenant.
struct Allowed {
    undo: bool,
    replay: bool,
    /// On ne voit qu'un fichier : défaire le commit entier surprendrait.
    one_file: bool,
    /// Branche actuelle, si le commit vient d'une autre.
    pick_into: Option<String>,
}

/// L'historique en deux groupes titrés : les commits à pousser, puis les autres.
struct Groups {
    local: usize,
    len: usize,
}

enum Row {
    Title { local: bool },
    Commit(usize),
}

impl Groups {
    fn new(history: &[Commit]) -> Self {
        Groups { local: history.partition_point(|c| c.local_only), len: history.len() }
    }

    fn titles_before(&self, commit: usize) -> usize {
        usize::from(self.local > 0) + usize::from(commit >= self.local)
    }

    fn rows(&self) -> usize {
        self.len + usize::from(self.local > 0) + usize::from(self.len > self.local)
    }

    fn row(&self, i: usize) -> Row {
        let first = usize::from(self.local > 0);
        match i {
            0 => Row::Title { local: self.local > 0 },
            _ if i < first + self.local => Row::Commit(i - first),
            _ if i == first + self.local => Row::Title { local: false },
            _ => Row::Commit(i - first - 1),
        }
    }

    fn top(&self, i: usize) -> f32 {
        let first = usize::from(self.local > 0);
        let titles = usize::from(i > 0) * first.max(1) + usize::from(first > 0 && i > first + self.local);
        (i - titles) as f32 * COMMIT_ROW + titles as f32 * TITLE_ROW
    }
}

impl RapidGit {
    fn allowed(&self, id: &str) -> Allowed {
        let Some(open) = &self.open else { return Allowed { undo: false, replay: false, one_file: false, pick_into: None } };
        let here = || open.status.branch.clone().unwrap_or_else(|| "HEAD".to_owned());
        Allowed {
            undo: self.undoable() == Some(id),
            replay: self.running.is_none() && open.status.operation == Operation::None,
            one_file: matches!(open.scope, Scope::File(_)),
            pick_into: matches!(open.scope, Scope::Branch { .. }).then(here),
        }
    }

    pub(super) fn history_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let first = self.open.as_ref().and_then(|o| o.history.first()).map(|c| c.id.clone()).unwrap_or_default();
        let mut allowed = self.allowed(&first);
        let can_undo = allowed.undo;
        let Some(open) = &mut self.open else { return };
        let here = open.status.branch.as_deref().unwrap_or("HEAD");
        let (title, other) = match &open.scope {
            Scope::Head => (None, None),
            Scope::Branch { name, .. } => (Some(format!("Commits de {name}")), Some(name.clone())),
            Scope::File(path) => (Some(split_path(&path.display()).1.to_owned()), None),
        };
        if let Some(title) = &title {
            Panel::top("portee").exact_size(40.0).frame(Frame::new().inner_margin(Margin::symmetric(14, 0))).show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, Icon::Close, true, &format!("Revenir à l'historique de {here}")).clicked() {
                        actions.push(Action::History(Scope::Head));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(RichText::new(title).font(semibold(14.0))).truncate());
                    });
                });
            });
        }
        if let Scope::File(path) = &open.scope {
            ui.add_space(4.0);
            let size = vec2(ui.available_width(), 32.0);
            let selection = &mut ui.visuals_mut().selection;
            selection.bg_fill = p.select;
            selection.stroke.color = p.text;
            let row = Button::selectable(open.blame, "   Qui a écrit chaque ligne").min_size(size).corner_radius(0.0);
            if ui.add(row).clicked() {
                actions.push(Action::FileHistory { path: path.clone(), blame: true });
            }
            ui.add_space(4.0);
        }
        if open.history.is_empty() {
            let text = match &other {
                _ if open.status.unborn => "Aucun commit pour l'instant.".to_owned(),
                _ if !open.history_read => "Lecture de l'historique…".to_owned(),
                Some(name) => format!("{here} contient déjà tous les commits de {name}."),
                None => "Aucun commit.".to_owned(),
            };
            ui.add_space(16.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(text).color(p.dim)));
            return;
        }
        let groups = Groups::new(&open.history);
        let selected = open.history.iter().position(|c| !open.blame && Some(&c.id) == open.commit_selected.as_ref());
        let mut area = ScrollArea::vertical().id_salt("historique").auto_shrink(false);
        if std::mem::take(&mut open.scroll_commit_to_selected)
            && let Some(i) = selected
        {
            let top = groups.top(i + groups.titles_before(i));
            area = area.vertical_scroll_offset((top - ui.available_height() / 2.0).max(0.0));
        }
        let upstream = open.status.upstream.as_deref().filter(|_| {
            open.status.ahead_behind.is_some_and(|(ahead, _)| ahead as usize == groups.local)
        });
        uneven_rows(ui, area, (0.0, groups.rows()), |i| groups.top(i), |ui, row, rect| match groups.row(row) {
            Row::Title { local } => {
                let (title, n) = match (local, upstream) {
                    _ if other.is_some() => (format!("Absents de {here}"), groups.len),
                    (true, _) => ("À pousser".to_owned(), groups.local),
                    (false, Some(name)) => (format!("Sur {name}"), groups.len - groups.local),
                    (false, None) => ("Déjà poussés".to_owned(), groups.len - groups.local),
                };
                let n = if !local && groups.len == LOG_LIMIT { format!("{n} derniers") } else { count(n, "commit") };
                let n = one_line(ui, &n, medium(12.5), p.dim, rect.width());
                let right = pos2(rect.right() - 14.0 - n.size().x, rect.center().y - n.size().y / 2.0);
                let title = one_line(ui, &title, medium(12.5), p.dim, right.x - rect.left() - TEXT_LEFT - 8.0);
                ui.painter().galley(pos2(rect.left() + TEXT_LEFT, right.y), title, p.dim);
                ui.painter().galley(right, n, p.dim);
            }
            Row::Commit(i) => {
                let c = &open.history[i];
                allowed.undo = can_undo && i == 0;
                commit_row(ui, c, rect, (selected == Some(i), &allowed), actions);
            }
        });
    }

    pub(super) fn commit_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let id = match self.open.as_ref().and_then(|o| o.shown.as_ref()) {
            Some((Target::Commit { id, .. }, _)) => Some(id.clone()),
            _ => None,
        };
        let allowed = self.allowed(id.as_deref().unwrap_or_default());
        let Some(open) = &mut self.open else { return };
        let (Some(id), Some((_, Shown { message, diff, .. }))) = (&id, &open.shown) else {
            if open.commit_selected.is_some() {
                centered_message(ui, "Lecture du commit…", "");
            } else {
                centered_message(ui, "Aucun commit choisi", "Choisis un commit dans la liste.");
            }
            return;
        };
        let commit = open.history.iter().find(|c| &c.id == id);
        Panel::top("entete-commit").frame(Frame::new().inner_margin(Margin::symmetric(20, 16))).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let (summary, body) = message.split_once('\n').unwrap_or((message, ""));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if let Some(c) = commit {
                    dots_menu(ui, "Actions sur le commit", |ui| commit_menu(ui, c, &allowed, actions));
                }
                let short = commit.map_or(&id[..id.len().min(7)], |c| &c.short);
                let copy = low_button(ui, Look::Plain, format!("Copier {short}"));
                if copy.on_hover_text("Copier l'identifiant complet").clicked() {
                    ui.ctx().copy_text(id.clone());
                }
                if let Some(branch) = &allowed.pick_into
                    && ui
                        .add_enabled_ui(allowed.replay, |ui| {
                            low_button(ui, Look::Primary, format!("Cherry-pick dans {branch}")).on_hover_text(PICK_HINT)
                        })
                        .inner
                        .clicked()
                {
                    actions.push(Action::CherryPick(id.clone()));
                }
                if allowed.one_file && low_button(ui, Look::Plain, "Voir le commit entier").clicked() {
                    actions.push(Action::WholeCommit(id.clone()));
                }
                if allowed.undo
                    && low_button(ui, Look::Plain, "Annuler ce commit").on_hover_text(UNDO_HINT).clicked()
                {
                    actions.push(Action::UndoCommit(id.clone()));
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(Label::new(RichText::new(summary).font(semibold(18.0))).wrap().selectable(true));
                });
            });
            if !body.trim().is_empty() {
                ScrollArea::vertical().id_salt("message-commit").max_height(140.0).show(ui, |ui| {
                    ui.add(Label::new(body.trim()).wrap().selectable(true));
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                let dim = |text: String| RichText::new(text).size(13.0).color(p.dim);
                if let Some(c) = commit {
                    ui.label(dim(c.author.clone()));
                    ui.label(dim(long_date(&c.date))).on_hover_text(relative_time(c.time));
                }
                if diff.message.is_none() {
                    ui.label(dim(count(diff.files.len(), "fichier")));
                    line_counts(ui, diff.added, diff.removed);
                }
                for tag in commit.iter().flat_map(|c| &c.tags) {
                    ui.label(RichText::new(format!("Tag {tag}")).font(medium(13.0)).color(p.text));
                }
                if commit.is_some_and(|c| c.local_only) {
                    ui.label(RichText::new("Pas encore poussé").font(medium(13.0)).color(p.accent));
                }
            });
        });
        self.shown_diff(ui, actions);
    }
}

impl RapidGit {
    pub(super) fn blame_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let Some(open) = &self.open else { return };
        let Scope::File(path) = &open.scope else { return };
        Panel::top("entete-blame").exact_size(48.0).frame(Frame::new().inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.add(Label::new(path_job(&path.display(), p)).truncate());
                let hint = "Clique sur un auteur pour voir ce que son commit a changé.";
                ui.add(Label::new(RichText::new(hint).size(13.0).color(p.dim)).truncate());
            });
        });
        if !matches!(&open.shown, Some((Target::Blame(_), _))) {
            centered_message(ui, "Lecture du fichier…", "");
            return;
        }
        self.shown_diff(ui, actions);
    }
}

fn commit_row(ui: &mut Ui, c: &Commit, rect: Rect, (selected, allowed): (bool, &Allowed), actions: &mut Vec<Action>) {
    let p = palette(ui);
    let response = ui.interact(rect, ui.scope_id().with(&c.id), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &c.summary));
    if selected {
        ui.painter().rect_filled(rect, 0.0, p.select);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, p.hover);
    }

    let dot = pos2(rect.left() + RAIL, rect.center().y);
    let ends = [pos2(dot.x, rect.top()), pos2(dot.x, rect.bottom())];
    if c.local_only {
        let stroke = Stroke::new(2.0, p.accent);
        ui.painter().extend(Shape::dashed_line(&ends, stroke, 3.0, 4.0));
        ui.painter().circle(dot, 4.5, if selected { p.select } else { p.panel }, stroke);
    } else {
        ui.painter().line_segment(ends, Stroke::new(2.0, p.edge));
        ui.painter().circle_filled(dot, 5.0, p.edge);
    }

    let (left, right) = (rect.left() + TEXT_LEFT, rect.right() - 14.0);
    let font = if selected { semibold(14.0) } else { FontId::proportional(14.0) };
    let summary = one_line(ui, &c.summary, font, p.text, right - left);
    ui.painter().galley(pos2(left, dot.y - 1.0 - summary.size().y), summary, p.text);
    let id = one_line(ui, &c.short, FontId::monospace(12.0), p.dim, right - left);
    let id_left = right - id.size().x;
    let tags: String = c.tags.iter().map(|t| format!("{t}   ")).collect();
    let meta = format!("{tags}{}   {}", c.author, relative_time(c.time));
    let meta = one_line(ui, &meta, FontId::proportional(12.0), p.dim, id_left - left - 10.0);
    ui.painter().galley(pos2(left, dot.y + 3.0), meta, p.dim);
    ui.painter().galley(pos2(id_left, dot.y + 3.0), id, p.dim);

    if response.clicked() {
        actions.push(Action::SelectCommit(c.id.clone()));
    }
    response.context_menu(|ui| commit_menu(ui, c, allowed, actions));
}

fn commit_menu(ui: &mut Ui, c: &Commit, allowed: &Allowed, actions: &mut Vec<Action>) {
    if ui.button("Copier l'identifiant").clicked() {
        ui.ctx().copy_text(c.id.clone());
        ui.close();
    }
    ui.separator();
    if allowed.undo && ui.button("Annuler ce commit").on_hover_text(UNDO_HINT).clicked() {
        actions.push(Action::UndoCommit(c.id.clone()));
        ui.close();
    }
    let (label, hint) = match &allowed.pick_into {
        Some(branch) => (format!("Cherry-pick dans {branch}"), PICK_HINT),
        None => ("Défaire par un nouveau commit (revert)".to_owned(), REVERT_HINT),
    };
    if allowed.one_file {
        if ui.button("Voir le commit entier").clicked() {
            actions.push(Action::WholeCommit(c.id.clone()));
            ui.close();
        }
    } else if ui.add_enabled(allowed.replay, Button::new(label)).on_hover_text(hint).clicked() {
        let id = c.id.clone();
        actions.push(if allowed.pick_into.is_some() { Action::CherryPick(id) } else { Action::Revert(id) });
        ui.close();
    }
    ui.separator();
    if ui.add_enabled(allowed.replay, Button::new("Nouvelle branche ici…")).clicked() {
        let at = Some((c.id.clone(), c.short.clone()));
        actions.push(Action::Dialog(Dialog::NewBranch { name: String::new(), focus: true, at }));
        ui.close();
    }
    if ui.add_enabled(allowed.replay, Button::new("Nouveau tag ici…")).clicked() {
        let (id, short) = (c.id.clone(), c.short.clone());
        actions.push(Action::Dialog(Dialog::NewTag { name: String::new(), focus: true, id, short }));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(local: usize, len: usize) -> Vec<String> {
        let g = Groups { local, len };
        (0..g.rows())
            .map(|i| match g.row(i) {
                Row::Title { local } => format!("{} {local}", g.top(i)),
                Row::Commit(c) => {
                    assert_eq!(c + g.titles_before(c), i);
                    format!("{} {c}", g.top(i))
                }
            })
            .collect()
    }

    #[test]
    fn groupes_de_l_historique() {
        assert_eq!(layout(1, 2), ["0 true", "32 0", "84 false", "116 1"]);
        assert_eq!(layout(0, 2), ["0 false", "32 0", "84 1"]);
        assert_eq!(layout(2, 2), ["0 true", "32 0", "84 1"]);
        assert_eq!(Groups { local: 1, len: 2 }.top(4), 168.0);
    }
}
