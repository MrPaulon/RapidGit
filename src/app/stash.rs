//! Onglet « De côté » : chaque stash et son contenu.

use eframe::egui::{
    Align, Button, FontId, Frame, Label, Layout, Margin, Panel, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2,
};

use super::dialogs::Dialog;
use super::theme::{palette, semibold};
use super::widgets::{Look, centered_message, count, header_button, line_counts, long_date, one_line, relative_time};
use super::{Action, RapidGit};
use crate::git::Stash;
use crate::worker::Target;

const STASH_ROW: f32 = 52.0;

impl RapidGit {
    pub(super) fn stash_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let idle = self.running.is_none();
        let Some(open) = &self.open else { return };
        if open.stashes.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Lecture…").color(p.dim)));
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ScrollArea::vertical().id_salt("stash").auto_shrink(false);
        area.show_rows(ui, STASH_ROW, open.stashes.len(), |ui, rows| {
            for stash in &open.stashes[rows] {
                let selected = open.stash_selected.as_ref() == Some(&stash.id);
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), STASH_ROW), Sense::click());
                response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &stash.title));
                if selected || response.hovered() {
                    ui.painter().rect_filled(rect, 0.0, if selected { p.select } else { p.hover });
                }
                let (left, width) = (rect.left() + 14.0, rect.width() - 28.0);
                let font = if selected { semibold(14.0) } else { FontId::proportional(14.0) };
                let title = one_line(ui, &stash.title, font, p.text, width);
                let time = one_line(ui, &relative_time(stash.time), FontId::proportional(12.0), p.dim, width);
                let middle = rect.center().y;
                ui.painter().galley(pos2(left, middle - 1.0 - title.size().y), title, p.text);
                ui.painter().galley(pos2(left, middle + 3.0), time, p.dim);
                if response.clicked() {
                    actions.push(Action::SelectStash(stash.id.clone()));
                }
                response.context_menu(|ui| {
                    if ui.add_enabled(idle, Button::new("Réappliquer")).clicked() {
                        actions.push(Action::StashPop(Some(stash.id.clone())));
                        ui.close();
                    }
                    if ui.add_enabled(idle, Button::new("Supprimer…")).clicked() {
                        actions.push(ask_drop(stash));
                        ui.close();
                    }
                });
            }
        });
    }

    pub(super) fn stash_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let idle = self.running.is_none();
        let Some(open) = &self.open else { return };
        let Some((Target::Stash(id), shown)) = &open.shown else {
            centered_message(ui, "Lecture des changements mis de côté…", "");
            return;
        };
        let Some(stash) = open.stashes.iter().find(|s| &s.id == id) else { return };
        Panel::top("entete-stash").frame(Frame::new().inner_margin(Margin::symmetric(20, 16))).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                let apply = header_button(ui, Look::Primary, idle, "Réappliquer");
                if apply.on_hover_text("git stash pop : les remet dans les fichiers et les retire de cette liste").clicked() {
                    actions.push(Action::StashPop(Some(stash.id.clone())));
                }
                if header_button(ui, Look::Plain, idle, "Supprimer…").clicked() {
                    actions.push(ask_drop(stash));
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(Label::new(RichText::new(&stash.title).font(semibold(18.0))).wrap().selectable(true));
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                let dim = |text: String| RichText::new(text).size(13.0).color(p.dim);
                ui.label(dim(format!("Mis de côté le {}", long_date(&stash.date)))).on_hover_text(relative_time(stash.time));
                if shown.diff.message.is_none() {
                    ui.label(dim(count(shown.diff.files.len(), "fichier")));
                    line_counts(ui, shown.diff.added, shown.diff.removed);
                }
            });
        });
        self.shown_diff(ui, actions);
    }
}

fn ask_drop(stash: &Stash) -> Action {
    Action::Dialog(Dialog::DropStash { id: stash.id.clone(), title: stash.title.clone() })
}
