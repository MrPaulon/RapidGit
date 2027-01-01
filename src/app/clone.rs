//! Fenêtre de clonage : une adresse ou un dépôt GitHub, et un dossier.

use std::path::{Path, PathBuf};

use eframe::egui::{Align, Button, Layout, Margin, RichText, ScrollArea, TextEdit, Ui, vec2};

use super::Action;
use super::dialogs::{Choice, choices};
use super::theme::palette;
use super::widgets::{Look, low_button, search_field, short_path};
use crate::forge::RemoteRepo;
use crate::git::{GitError, clone_name, folder_name};
use crate::worker::Pick;

#[derive(Default)]
pub(super) struct CloneForm {
    pub url: String,
    pub name: String,
    /// Le nom a été choisi à la main : il ne suit plus l'adresse.
    named: bool,
    pub parent: PathBuf,
    filter: String,
    pub repos: Option<Result<Vec<RemoteRepo>, GitError>>,
}

impl CloneForm {
    pub fn dest(&self) -> PathBuf {
        self.parent.join(self.name.trim())
    }

    pub fn set_url(&mut self, url: String) {
        self.url = url;
        if !self.named {
            self.name = clone_name(&self.url).unwrap_or_default();
        }
    }
}

/// À côté du dernier dépôt ouvert, sinon dans le dossier personnel.
pub(super) fn default_parent(recents: &[PathBuf]) -> PathBuf {
    let beside = recents.iter().filter_map(|p| p.parent()).find(|p| p.is_dir()).map(Path::to_path_buf);
    let home = || std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    beside.or_else(home).unwrap_or_default()
}

/// `true` quand la fenêtre doit se fermer.
pub(super) fn clone_dialog(ui: &mut Ui, form: &mut CloneForm, idle: bool, actions: &mut Vec<Action>) -> bool {
    let p = palette(ui);
    let small = |text: &str| RichText::new(text).small().color(p.dim);
    ui.heading("Cloner un dépôt");
    ui.add_space(6.0);
    ui.label(small("Adresse HTTPS ou SSH"));
    let mut url = form.url.clone();
    let field = TextEdit::singleline(&mut url).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY);
    if ui.add(field.hint_text("https://github.com/compte/projet.git")).changed() {
        form.set_url(url);
    }

    ui.add_space(6.0);
    let mut chosen = None;
    match &form.repos {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(small("Lecture de tes dépôts GitHub…"));
            });
        }
        Some(Err(e)) => {
            let first = e.lines().next().unwrap_or_default();
            ui.label(small(&format!("Tes dépôts GitHub ne sont pas disponibles. {first}")));
        }
        Some(Ok(repos)) => {
            ui.label(small("Ou un de tes dépôts GitHub"));
            ui.add(search_field(&mut form.filter, "Filtrer tes dépôts", p));
            let needle = form.filter.trim().to_lowercase();
            ScrollArea::vertical().id_salt("depots-github").max_height(170.0).min_scrolled_height(170.0).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().button_padding = vec2(10.0, 6.0);
                let shown: Vec<&RemoteRepo> =
                    repos.iter().filter(|r| r.name.to_lowercase().contains(&needle)).collect();
                for repo in &shown {
                    let private = if repo.private { "privé" } else { "" };
                    let row = Button::selectable(form.url == repo.url, (&repo.name, small(private)))
                        .min_size(vec2(ui.available_width(), 0.0));
                    if ui.add(row).clicked() {
                        chosen = Some(repo.url.clone());
                    }
                }
                if shown.is_empty() {
                    ui.label(small("Aucun dépôt ne correspond."));
                }
            });
        }
    }
    if let Some(url) = chosen {
        form.set_url(url);
    }

    ui.add_space(6.0);
    ui.label(small("Dans le dossier"));
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
            if low_button(ui, Look::Plain, "Choisir…").clicked() {
                actions.push(Action::Pick(Pick::CloneInto));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(eframe::egui::Label::new(short_path(&form.parent)).truncate());
            });
        });
    });
    ui.label(small("Nom du nouveau dossier"));
    let name = TextEdit::singleline(&mut form.name).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY);
    if ui.add(name).changed() {
        form.named = !form.name.trim().is_empty();
    }

    let named = folder_name(form.name.trim());
    let taken = named && form.dest().exists();
    if taken {
        ui.colored_label(p.red, format!("{} existe déjà à cet endroit.", form.name.trim()));
    }
    let ready = idle && named && !taken && !form.url.trim().is_empty();
    match choices(ui, Look::Primary, ready, "Cloner", "Annuler") {
        Choice::Confirm => {
            actions.push(Action::Clone);
            true
        }
        choice => choice == Choice::Cancel,
    }
}
