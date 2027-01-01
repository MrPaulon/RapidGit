//! Pull requests : menu de la barre du haut et fenêtre de création.

use eframe::egui::{
    Align, Atom, Button, Color32, FontId, Frame, Label, Layout, Margin, Panel, RichText, ScrollArea, TextEdit, Ui, containers::menu::MenuButton,
    vec2,
};

use super::dialogs::{Choice, Dialog, choices};
use super::icons::{Icon, icon};
use super::theme::{Palette, medium, palette, semibold};
use super::widgets::{Look, centered_message, count, dots_menu, header_button, icon_button, line_counts, menu_row, one_line, picker};
use super::{Action, Open, RapidGit};
use crate::forge::{Checks, LIMIT, NewPr, Pr, PrDetails, Site};
use crate::git::Operation;
use crate::worker::Target;

const MENU: f32 = 380.0;

fn checks_text(checks: Checks, p: &Palette) -> Option<(&'static str, Color32)> {
    match checks {
        Checks::None => None,
        Checks::Running => Some(("CI en cours", p.amber)),
        Checks::Failed => Some(("CI en échec", p.red)),
        Checks::Passed => Some(("CI réussie", p.green)),
    }
}

/// Pourquoi on ne peut pas créer de PR maintenant.
fn cannot_create(open: &Open, base: &str) -> Option<String> {
    let st = &open.status;
    let Some(branch) = &st.branch else { return Some("Passe d'abord sur une branche.".into()) };
    match st.ahead_behind {
        _ if st.operation != Operation::None => Some("Termine d'abord l'opération en cours.".into()),
        _ if branch == base => Some(format!("{base} est la branche visée : crée d'abord une branche à part.")),
        None => Some("Publie d'abord la branche.".into()),
        Some((n, _)) if n > 0 => Some(format!("Pousse d'abord {}.", count(n as usize, "commit"))),
        _ => None,
    }
}

impl RapidGit {
    pub(super) fn pr_menu(&mut self, ui: &mut Ui, (compact, max_width): (bool, f32), actions: &mut Vec<Action>) {
        let p = palette(ui);
        let idle = self.running.is_none();
        let Some(open) = &self.open else { return };
        let Some(host) = &open.host else { return };
        let (label, short) = if host.site == Site::GitLab { ("Merge request", "MR") } else { ("Pull request", "PR") };
        let (value, color) = match &open.prs {
            _ if host.site != Site::GitHub => ("Sur le site".to_owned(), p.dim),
            None => ("Lecture…".to_owned(), p.dim),
            Some(Err(_)) => ("Indisponible".to_owned(), p.dim),
            Some(Ok(prs)) => match (prs.current(), prs.open.len()) {
                (Some(pr), _) => match checks_text(pr.checks, p) {
                    Some((text, color)) => (format!("#{}, {text}", pr.number), color),
                    None => (format!("#{} ouverte", pr.number), p.text),
                },
                (None, 0) => ("Aucune".to_owned(), p.dim),
                (None, n) if n >= LIMIT => (format!("{n} ou plus"), p.dim),
                (None, n) => (count(n, "ouverte"), p.dim),
            },
        };
        let content = |ui: &mut Ui| {
            ui.set_min_width(MENU);
            ui.set_max_width(MENU);
            let on_site = |ui: &mut Ui| {
                let Some(branch) = &open.status.branch else { return };
                let published = open.status.ahead_behind.is_some();
                let button = ui.add_enabled(published, Button::new(format!("Créer une {short} dans le navigateur")));
                if button.on_disabled_hover_text("Publie d'abord la branche.").clicked() {
                    crate::system::open_url(&host.new_request(branch));
                    ui.close();
                }
            };
            let prs = match &open.prs {
                _ if host.site != Site::GitHub => return on_site(ui),
                None => {
                    ui.spinner();
                    return;
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(&e.message).color(p.dim));
                    ui.separator();
                    if ui.button("Réessayer").clicked() {
                        actions.push(Action::LoadPrs);
                    }
                    return on_site(ui);
                }
                Some(Ok(prs)) => prs,
            };
            if let Some(pr) = prs.current() {
                ui.label(RichText::new(&pr.title).font(semibold(14.0)));
                if ui.button(format!("Lire la #{}", pr.number)).clicked() {
                    actions.push(Action::ShowPr(pr.number));
                    ui.close();
                }
                if ui.button(format!("Ouvrir la #{} sur GitHub", pr.number)).clicked() {
                    crate::system::open_url(&pr.url);
                    ui.close();
                }
            } else {
                let reason = cannot_create(open, &prs.base);
                let button = ui.add_enabled(idle && reason.is_none(), Button::new("Créer une PR…"));
                if button.clicked() {
                    actions.push(Action::AskPr);
                    ui.close();
                }
                if let Some(reason) = reason {
                    ui.label(RichText::new(reason).small().color(p.dim));
                }
            }
            let others: Vec<&Pr> = prs.open.iter().filter(|pr| Some(pr.number) != prs.current).collect();
            if others.is_empty() {
                return;
            }
            ui.separator();
            let title = if prs.current.is_some() { "Autres PR ouvertes" } else { "PR ouvertes" };
            ui.label(RichText::new(title).small().color(p.dim));
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for pr in others {
                    pr_row(ui, pr, idle, actions);
                }
            });
        };
        let mark = icon(Icon::PullRequest, 18.0, Some(if compact { color } else { p.dim }));
        let response = if compact {
            let button = Button::new(mark).frame_when_inactive(false).min_size(vec2(36.0, 42.0));
            MenuButton::from_button(button).ui(ui, content).0.on_hover_text(format!("{label} : {value}"))
        } else {
            picker(ui, mark, label, (&value, color), max_width, content)
        };
        if response.clicked() {
            actions.push(Action::LoadPrs);
        }
    }
}

impl RapidGit {
    /// Une PR lue dans l'application, à la place du diff.
    pub(super) fn pr_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let idle = self.running.is_none();
        let Some(open) = &self.open else { return };
        let Some(number) = open.pr_view else { return };
        let shown = open.shown.as_ref().filter(|(t, _)| *t == Target::Pr(number)).map(|(_, s)| s);
        let current = matches!(&open.prs, Some(Ok(prs)) if prs.current == Some(number));
        let calm = idle && open.status.operation == Operation::None;
        Panel::top("entete-pr").frame(Frame::new().inner_margin(Margin::symmetric(20, 16))).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let pr = shown.and_then(|s| s.pr.as_deref());
            let blocked = pr.and_then(|pr| pr.blocked());
            let narrow = ui.available_width() < 620.0;
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if icon_button(ui, Icon::Close, true, "Fermer la PR").clicked() {
                    actions.push(Action::ClosePr);
                }
                if let Some(pr) = pr {
                    if header_button(ui, Look::Primary, idle && blocked.is_none(), "Fusionner…").clicked() {
                        actions.extend(ask_merge(pr));
                    }
                    if narrow {
                        dots_menu(ui, "Autres actions sur la PR", |ui| pr_items(ui, number, &pr.url, calm && !current, actions));
                    }
                    if !narrow && !current && header_button(ui, Look::Plain, calm, "Passer sur sa branche").clicked() {
                        actions.push(Action::CheckoutPr(number));
                    }
                    if !narrow && header_button(ui, Look::Plain, true, "GitHub").on_hover_text("Ouvrir la PR dans le navigateur").clicked() {
                        crate::system::open_url(&pr.url);
                    }
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    let title = pr.map_or_else(|| format!("PR #{number}"), |pr| pr.title.clone());
                    ui.add(Label::new(RichText::new(title).font(semibold(18.0))).wrap().selectable(true));
                });
            });
            let (Some(pr), Some(shown)) = (pr, shown) else { return };
            if !pr.body.is_empty() {
                ScrollArea::vertical().id_salt("description-pr").max_height(140.0).show(ui, |ui| {
                    ui.add(Label::new(&pr.body).wrap().selectable(true));
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                let dim = |text: String| RichText::new(text).size(13.0).color(p.dim);
                ui.label(dim(format!("#{number} par {}", pr.author)));
                ui.label(dim(format!("{} vers {}", pr.branch, pr.base)));
                if let Some((text, color)) = checks_text(pr.checks, p) {
                    ui.label(RichText::new(text).font(medium(13.0)).color(color));
                }
                if shown.diff.message.is_none() {
                    ui.label(dim(count(shown.diff.files.len(), "fichier")));
                    line_counts(ui, shown.diff.added, shown.diff.removed);
                }
            });
            if let Some(reason) = blocked {
                ui.label(RichText::new(reason).size(13.0).color(p.amber));
            }
        });
        if shown.is_none() {
            centered_message(ui, "Lecture de la PR…", "");
            return;
        }
        self.shown_diff(ui, actions);
    }
}

fn ask_merge(pr: &PrDetails) -> Option<Action> {
    Some(Action::Dialog(Dialog::MergePr {
        number: pr.number,
        title: pr.title.clone(),
        base: pr.base.clone(),
        head: pr.head.clone(),
        method: *pr.methods.first()?,
        methods: pr.methods.clone(),
        checks: pr.checks,
    }))
}

fn pr_items(ui: &mut Ui, number: u32, url: &str, can_switch: bool, actions: &mut Vec<Action>) {
    if ui.add_enabled(can_switch, Button::new("Passer sur sa branche")).clicked() {
        actions.push(Action::CheckoutPr(number));
        ui.close();
    }
    if ui.button("Ouvrir sur GitHub").clicked() {
        crate::system::open_url(url);
        ui.close();
    }
}

fn pr_row(ui: &mut Ui, pr: &Pr, idle: bool, actions: &mut Vec<Action>) {
    let p = palette(ui);
    let state = checks_text(pr.checks, p);
    let dot = state.map_or(p.edge, |(_, color)| color);
    let mark = Atom::paint(vec2(8.0, 8.0), move |ui, args| {
        ui.painter().circle_filled(args.rect.center(), 4.0, dot);
    });
    let title = one_line(ui, &pr.title, FontId::proportional(14.0), p.text, MENU - 144.0);
    let row = Button::selectable(false, (mark, RichText::new(format!("#{}", pr.number)).color(p.dim), title));
    let r = menu_row(ui, true, row, &format!("Actions sur la PR #{}", pr.number), |ui| {
        pr_items(ui, pr.number, &pr.url, idle, actions);
    });
    let draft = if pr.draft { ", brouillon" } else { "" };
    let state = state.map_or(String::new(), |(text, _)| format!("\n{text}"));
    let r = r.on_hover_text(format!("{}\n{} par {}{draft}{state}\nClic : la lire", pr.title, pr.branch, pr.author));
    if r.clicked() {
        actions.push(Action::ShowPr(pr.number));
        ui.close();
    }
}

/// Contenu de la fenêtre de création. `true` quand elle doit se fermer.
pub(super) fn new_pr(ui: &mut Ui, branch: &str, pr: &mut NewPr, actions: &mut Vec<Action>) -> bool {
    let p = palette(ui);
    ui.heading("Créer une PR");
    ui.label(RichText::new(format!("Depuis {branch}. Elle sera visible par tous ceux qui ont accès au dépôt.")).color(p.dim));
    ui.add_space(6.0);
    let field = |text| TextEdit::singleline(text).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY);
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        ui.label(RichText::new("Branche visée").small().color(p.dim));
        ui.add(field(&mut pr.base));
        ui.label(RichText::new("Titre").small().color(p.dim));
        ui.add(field(&mut pr.title).hint_text("Ce que la PR apporte"));
        ui.label(RichText::new("Description").small().color(p.dim));
        ScrollArea::vertical().id_salt("description-pr").max_height(200.0).show(ui, |ui| {
            let body = TextEdit::multiline(&mut pr.body).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY);
            ui.add(body.desired_rows(6));
        });
        ui.checkbox(&mut pr.draft, "Brouillon, pas encore prête à relire");
    });
    let ready = !pr.title.trim().is_empty() && !pr.base.trim().is_empty();
    match choices(ui, Look::Primary, ready, "Créer la PR", "Annuler") {
        Choice::Confirm => {
            actions.push(Action::CreatePr);
            true
        }
        choice => choice == Choice::Cancel,
    }
}
