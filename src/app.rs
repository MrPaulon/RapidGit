//! Interface. Règle : rien ici ne bloque, tout passe par `Worker`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Panel, Rect, RichText,
    ScrollArea, Sense, Stroke, TextEdit, TextStyle, Ui, Vec2, pos2, vec2,
};

use crate::config;
use crate::diff::{Diff, Kind};
use crate::git::{Canceller, Change, Entry, Operation, Repo, RepoPath, Status, missing_from_merge};
use crate::worker::{CommitRequest, Event, Job, JobKind, Worker};

const ROW: f32 = 26.0;
const DIFF_ROW: f32 = 18.0;
const MIN_POLL: Duration = Duration::from_secs(3);

struct Palette {
    bg: Color32,
    panel: Color32,
    line: Color32,
    text: Color32,
    dim: Color32,
    accent: Color32,
    on_accent: Color32,
    select: Color32,
    hover: Color32,
    field: Color32,
    green: Color32,
    red: Color32,
    amber: Color32,
    add_bg: Color32,
    del_bg: Color32,
    hunk_bg: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const DARK: Palette = Palette {
    bg: rgb(0x15191c),
    panel: rgb(0x1c2125),
    line: rgb(0x2e353a),
    text: rgb(0xdfe4e6),
    dim: rgb(0x8e999f),
    accent: rgb(0xf0a04b),
    on_accent: rgb(0x23160a),
    select: rgb(0x343a3c),
    hover: rgb(0x262c30),
    field: rgb(0x121518),
    green: rgb(0x6cc58b),
    red: rgb(0xec7f78),
    amber: rgb(0xe3b65c),
    add_bg: rgb(0x1a3226),
    del_bg: rgb(0x3d2224),
    hunk_bg: rgb(0x20282d),
};

const LIGHT: Palette = Palette {
    bg: rgb(0xffffff),
    panel: rgb(0xf3f5f5),
    line: rgb(0xd6dcde),
    text: rgb(0x1d2529),
    dim: rgb(0x5f6c73),
    accent: rgb(0xa9560b),
    on_accent: rgb(0xffffff),
    select: rgb(0xdfe5e6),
    hover: rgb(0xe9eded),
    field: rgb(0xffffff),
    green: rgb(0x1d7a41),
    red: rgb(0xb93831),
    amber: rgb(0x8a6100),
    add_bg: rgb(0xdff3e5),
    del_bg: rgb(0xfbe3e1),
    hunk_bg: rgb(0xeaf0f2),
};

fn palette(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

fn apply_theme(ctx: &egui::Context) {
    for (theme, p) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |s| {
            s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
            s.text_styles.insert(TextStyle::Heading, FontId::proportional(24.0));
            s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.item_spacing = vec2(8.0, 6.0);
            let v = &mut s.visuals;
            v.panel_fill = p.bg;
            v.window_fill = p.panel;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.extreme_bg_color = p.field;
            v.text_edit_bg_color = Some(p.field);
            v.selection.bg_fill = p.accent.gamma_multiply(0.45);
            v.selection.stroke = Stroke::new(1.0, p.accent);
            v.hyperlink_color = p.accent;
            let w = &mut v.widgets;
            w.noninteractive.fg_stroke.color = p.text;
            w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
            for (state, fill) in [(&mut w.inactive, p.panel), (&mut w.hovered, p.hover), (&mut w.active, p.select), (&mut w.open, p.select)] {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::new(1.0, p.line);
                state.fg_stroke.color = p.text;
                state.corner_radius = CornerRadius::same(6);
                state.expansion = 0.0;
            }
        });
    }
}

/// Dépôt ouvert et tout ce que l'écran en montre.
struct Open {
    repo: Repo,
    status: Status,
    loaded: bool,
    /// En parallèle de `status.entries`.
    checked: Vec<bool>,
    checked_count: usize,
    /// Indices des entrées qui passent le filtre.
    visible: Vec<usize>,
    filter: String,
    selected: Option<RepoPath>,
    diff: Option<(RepoPath, Diff)>,
    scroll_diff_to_top: bool,
    scroll_to_selected: bool,
    status_error: Option<String>,
    status_time: Duration,
    diff_time: Duration,
}

impl Open {
    fn new(repo: Repo) -> Self {
        Open {
            repo,
            status: Status::default(),
            loaded: false,
            checked: Vec::new(),
            checked_count: 0,
            visible: Vec::new(),
            filter: String::new(),
            selected: None,
            diff: None,
            scroll_diff_to_top: false,
            scroll_to_selected: false,
            status_error: None,
            status_time: Duration::ZERO,
            diff_time: Duration::ZERO,
        }
    }

    fn set_status(&mut self, status: Status) {
        self.loaded = true;
        if status == self.status {
            return;
        }
        // Les choix de l'utilisateur survivent au rafraîchissement.
        let before: HashMap<&RepoPath, bool> =
            self.status.entries.iter().map(|e| &e.path).zip(self.checked.iter().copied()).collect();
        self.checked =
            status.entries.iter().map(|e| before.get(&e.path).copied().unwrap_or(!e.nested_repo())).collect();
        if status.operation == Operation::Merge && self.status.operation != Operation::Merge {
            // Une fusion commence : on ne coche que ce qui en fait partie.
            let part_of_merge = |e: &Entry| e.staged || e.change == Change::Conflicted;
            self.checked = status.entries.iter().map(part_of_merge).collect();
            if let Some(e) = status.entries.iter().find(|e| e.change == Change::Conflicted) {
                self.selected = Some(e.path.clone());
                self.scroll_to_selected = true;
                self.scroll_diff_to_top = true;
            }
        }
        self.status = status;
        self.recount();
        self.refilter();
        if self.selected.is_none() || self.selected_entry().is_none() {
            self.selected = self.visible.first().map(|&i| self.status.entries[i].path.clone());
            self.scroll_diff_to_top = true;
        }
        if self.selected.is_none() {
            self.diff = None;
        }
    }

    fn recount(&mut self) {
        self.checked_count = self.checked.iter().filter(|c| **c).count();
    }

    fn refilter(&mut self) {
        let needle = self.filter.trim().to_lowercase();
        self.visible = (0..self.status.entries.len())
            .filter(|&i| needle.is_empty() || self.status.entries[i].name.to_lowercase().contains(&needle))
            .collect();
    }

    /// `entries` est trié par chemin.
    fn selected_index(&self) -> Option<usize> {
        let path = self.selected.as_ref()?;
        self.status.entries.binary_search_by(|e| e.path.cmp(path)).ok()
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.selected_index().map(|i| &self.status.entries[i])
    }
}

#[derive(Default, Clone)]
struct Draft {
    summary: String,
    body: String,
}

struct Running {
    kind: JobKind,
    cancel: Canceller,
    since: Instant,
}

/// Ce que l'utilisateur a demandé pendant le dessin, appliqué ensuite.
enum Action {
    Open(PathBuf),
    Pick,
    Forget(PathBuf),
    Fetch,
    Pull,
    Push,
    Commit,
    Cancel,
    Select(RepoPath),
}

pub struct RapidGit {
    worker: Worker,
    session: u64,
    opening: bool,
    picking: bool,
    open: Option<Open>,
    recents: Vec<PathBuf>,
    drafts: HashMap<PathBuf, Draft>,
    running: Option<Running>,
    error: Option<String>,
    notice: Option<String>,
    status_pending: bool,
    last_status: Instant,
    had_focus: bool,
    title: String,
}

impl RapidGit {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        apply_theme(&cc.egui_ctx);
        let recents = config::load_recents();
        let mut app = RapidGit {
            worker: Worker::new(cc.egui_ctx.clone()),
            session: 0,
            opening: false,
            picking: false,
            open: None,
            recents,
            drafts: HashMap::new(),
            running: None,
            error: None,
            notice: None,
            status_pending: false,
            last_status: Instant::now(),
            had_focus: true,
            title: String::new(),
        };
        // Sans argument, on rouvre le dernier dépôt s'il existe encore.
        if let Some(path) = initial.or_else(|| app.recents.first().filter(|p| p.is_dir()).cloned()) {
            app.open_repo(path);
        }
        app
    }

    fn open_repo(&mut self, path: PathBuf) {
        if self.running.is_some() {
            self.error = Some("Attends la fin de l'opération en cours avant de changer de dépôt.".into());
            return;
        }
        self.session += 1;
        self.opening = true;
        self.error = None;
        self.notice = None;
        self.worker.open(self.session, path);
    }

    fn refresh(&mut self, write_index: bool) {
        if let Some(open) = &self.open {
            self.status_pending = true;
            self.worker.status(self.session, &open.repo, write_index);
        }
    }

    fn request_diff(&self) {
        if let Some(open) = &self.open
            && let Some(entry) = open.selected_entry()
        {
            self.worker.diff(self.session, &open.repo, entry, open.status.unborn);
        }
    }

    fn start(&mut self, job: Job) {
        let Some(open) = &self.open else { return };
        if self.running.is_some() {
            return;
        }
        let cancel = Canceller::default();
        self.error = None;
        self.notice = None;
        self.running = Some(Running { kind: job.kind(), cancel: cancel.clone(), since: Instant::now() });
        self.worker.job(self.session, &open.repo, job, cancel);
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.worker.events.try_recv() {
            match event {
                Event::FolderPicked(path) => {
                    self.picking = false;
                    if let Some(path) = path {
                        self.open_repo(path);
                    }
                }
                Event::Opened { session, result } if session == self.session => {
                    self.opening = false;
                    match result {
                        Ok(repo) => {
                            config::remember(&mut self.recents, &repo.root);
                            self.open = Some(Open::new(repo));
                            self.refresh(true);
                        }
                        Err(e) => {
                            self.error = Some(e);
                            // L'ancien dépôt reste affiché : on relance sa lecture
                            // sous la nouvelle session.
                            self.refresh(false);
                        }
                    }
                }
                Event::Status { session, result, took } if session == self.session => {
                    self.status_pending = false;
                    self.last_status = Instant::now();
                    if let Some(open) = &mut self.open {
                        open.status_time = took;
                        match result {
                            Ok(status) => {
                                open.status_error = None;
                                open.set_status(status);
                            }
                            Err(e) => open.status_error = Some(e),
                        }
                    }
                    // Le contenu peut changer sans que le statut change.
                    self.request_diff();
                }
                Event::Diff { session, entry, result, took } if session == self.session => {
                    if let Some(open) = &mut self.open
                        && open.selected.as_ref() == Some(&entry.path)
                    {
                        open.diff_time = took;
                        let diff = result.unwrap_or_else(Diff::message);
                        open.diff = Some((entry.path, diff));
                    }
                }
                Event::JobDone { session, kind, result } if session == self.session => {
                    self.running = None;
                    match result {
                        Ok(()) => {
                            self.notice = Some(
                                match kind {
                                    JobKind::Fetch => "Fetch terminé",
                                    JobKind::Pull => "Pull terminé",
                                    JobKind::Push => "Push terminé",
                                    JobKind::Commit => "Commit créé",
                                }
                                .into(),
                            );
                            if kind == JobKind::Commit
                                && let Some(open) = &self.open
                            {
                                self.drafts.remove(&open.repo.root);
                            }
                        }
                        Err(e) => self.error = Some(e),
                    }
                    self.refresh(true);
                }
                _ => {}
            }
        }
    }

    /// Relit le statut au retour dans la fenêtre, puis régulièrement tant
    /// qu'elle est active. En arrière-plan, l'application ne fait rien.
    fn poll(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(i.focused));
        let gained = focused && !self.had_focus;
        self.had_focus = focused;
        if !focused || self.status_pending || self.running.is_some() || self.opening {
            return;
        }
        let Some(open) = &self.open else { return };
        // Sur un dépôt lent, git n'occupe jamais plus d'un dixième du temps.
        let interval = MIN_POLL.max(open.status_time * 10);
        let elapsed = self.last_status.elapsed();
        if gained || elapsed >= interval {
            self.refresh(false);
        } else {
            ctx.request_repaint_after(interval - elapsed);
        }
    }

    fn can_commit(&self) -> bool {
        let Some(open) = &self.open else { return false };
        let has_message = self.drafts.get(&open.repo.root).is_some_and(|d| !d.summary.trim().is_empty());
        self.running.is_none()
            && match open.status.operation {
                Operation::None => open.checked_count > 0 && has_message,
                // Une fusion peut n'avoir rien changé de notre côté, et git
                // fournit un message par défaut.
                Operation::Merge => true,
                Operation::Other => false,
            }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let (commit, refresh) = ctx.input_mut(|i| {
            (i.consume_key(egui::Modifiers::COMMAND, Key::Enter), i.consume_key(egui::Modifiers::NONE, Key::F5))
        });
        if commit && self.can_commit() {
            actions.push(Action::Commit);
        }
        if refresh {
            self.refresh(true);
        }
        if !ctx.egui_wants_keyboard_input()
            && let Some(open) = &mut self.open
        {
            let (up, down) = ctx.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
            if up != down && !open.visible.is_empty() {
                let pos = open.selected_index().and_then(|i| open.visible.binary_search(&i).ok());
                let next = match pos {
                    None => 0,
                    Some(p) if down => (p + 1).min(open.visible.len() - 1),
                    Some(p) => p.saturating_sub(1),
                };
                open.scroll_to_selected = true;
                actions.push(Action::Select(open.status.entries[open.visible[next]].path.clone()));
            }
        }
        if let Some(path) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            let dir = if path.is_dir() { Some(path) } else { path.parent().map(Path::to_path_buf) };
            actions.extend(dir.map(Action::Open));
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::Open(path) => self.open_repo(path),
            Action::Pick if !self.picking => {
                self.picking = true;
                self.worker.pick_folder();
            }
            Action::Pick => {}
            Action::Forget(path) => {
                self.recents.retain(|p| *p != path);
                config::save(&self.recents);
            }
            Action::Fetch => self.start(Job::Fetch),
            Action::Pull | Action::Push => {
                let Some(open) = &self.open else { return };
                let status = Status { entries: Vec::new(), ..open.status.clone() };
                self.start(if matches!(action, Action::Pull) { Job::Pull(status) } else { Job::Push(status) });
            }
            Action::Cancel => {
                if let Some(r) = &self.running {
                    r.cancel.cancel();
                }
            }
            Action::Commit => {
                let Some(open) = &self.open else { return };
                let entries: Vec<Entry> =
                    open.status.entries.iter().zip(&open.checked).filter(|(_, c)| **c).map(|(e, _)| e.clone()).collect();
                if open.status.operation == Operation::Merge {
                    let unselected = open.status.entries.iter().zip(&open.checked).filter(|(_, c)| !**c).map(|(e, _)| e);
                    if let Some(e) = missing_from_merge(unselected) {
                        self.error = Some(format!("{} fait partie de la fusion : coche-le pour committer.", e.name));
                        return;
                    }
                }
                let draft = self.drafts.get(&open.repo.root).cloned().unwrap_or_default();
                self.start(Job::Commit(CommitRequest {
                    all: entries.len() == open.status.entries.len(),
                    entries,
                    summary: draft.summary,
                    body: draft.body,
                    operation: open.status.operation,
                }));
            }
            Action::Select(path) => {
                if let Some(open) = &mut self.open
                    && open.selected.as_ref() != Some(&path)
                {
                    open.selected = Some(path);
                    open.scroll_diff_to_top = true;
                }
                self.request_diff();
            }
        }
    }

    // ---------------------------------------------------------------- dessin

    fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        ui.horizontal_centered(|ui| {
            let name = self.open.as_ref().map(|o| repo_name(&o.repo.root)).unwrap_or_else(|| "Ouvrir un dépôt".into());
            ui.menu_button(RichText::new(format!("{name}  ⏷")).strong().size(15.0), |ui| {
                ui.set_min_width(340.0);
                if ui.button("Ouvrir un dossier…").clicked() {
                    actions.push(Action::Pick);
                }
                ui.separator();
                for path in &self.recents {
                    let label = RichText::new(repo_name(path));
                    if ui.button(label).on_hover_text(path.display().to_string()).clicked() {
                        actions.push(Action::Open(path.clone()));
                    }
                }
            });
            let Some(open) = &self.open else { return };
            let st = &open.status;
            if open.loaded {
                ui.label(RichText::new("sur").color(p.dim));
                match &st.branch {
                    Some(b) => ui.add(egui::Label::new(RichText::new(b).strong()).truncate()),
                    None => ui.colored_label(p.amber, "HEAD détachée"),
                };
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(r) = self.running.as_ref().filter(|r| r.kind != JobKind::Commit) {
                    if ui.button("Annuler").clicked() {
                        actions.push(Action::Cancel);
                    }
                    let name = match r.kind {
                        JobKind::Pull => "Pull",
                        JobKind::Push => "Push",
                        _ => "Fetch",
                    };
                    ui.label(RichText::new(format!("{name} en cours, {} s", r.since.elapsed().as_secs())).color(p.dim));
                    ui.add(egui::Spinner::new().size(16.0).color(p.accent));
                    return;
                }
                let idle = self.running.is_none() && open.loaded;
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
                if action_button(ui, &push, can_push, push_first).clicked() {
                    actions.push(Action::Push);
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

    fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let can_commit = self.can_commit();
        let committing = self.running.as_ref().is_some_and(|r| r.kind == JobKind::Commit);
        let Some(open) = &mut self.open else { return };
        let draft = self.drafts.entry(open.repo.root.clone()).or_default();
        let p = palette(ui);

        Panel::bottom("commit").frame(Frame::new().fill(p.panel).inner_margin(Margin::same(12))).show(ui, |ui| {
            ui.add_enabled_ui(!committing, |ui| {
                let merge = open.status.operation == Operation::Merge;
                let hint = if merge { "Résumé (facultatif pour une fusion)" } else { "Résumé du commit" };
                ui.add(
                    TextEdit::singleline(&mut draft.summary)
                        .hint_text(hint)
                        .margin(vec2(8.0, 6.0))
                        .desired_width(f32::INFINITY),
                );
                ScrollArea::vertical().id_salt("corps").max_height(120.0).show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut draft.body)
                            .hint_text("Description")
                            .margin(vec2(8.0, 6.0))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                });
            });
            let n = open.checked_count;
            let label = if committing {
                "Commit en cours…".to_owned()
            } else {
                let files = if n > 1 { "fichiers" } else { "fichier" };
                let branch = open.status.branch.as_deref().unwrap_or("HEAD détachée");
                match open.status.operation {
                    Operation::Merge => format!("Terminer la fusion sur {branch}"),
                    _ => format!("Committer {n} {files} sur {branch}"),
                }
            };
            let p = palette(ui);
            let text = RichText::new(label).strong().color(if can_commit { p.on_accent } else { p.dim });
            let button = Button::new(text)
                .truncate()
                .fill(if can_commit { p.accent } else { p.hover })
                .min_size(vec2(ui.available_width(), 34.0));
            if ui.add_enabled(can_commit, button).on_hover_text("Ctrl+Entrée (⌘+Entrée sur Mac)").clicked() {
                actions.push(Action::Commit);
            }
        });

        // Filtre et « tout cocher »
        Panel::top("filtre").show_separator_line(false).frame(Frame::new().inner_margin(Margin::same(12))).show(ui, |ui| {
            let filter = TextEdit::singleline(&mut open.filter)
                .hint_text("Filtrer les fichiers")
                .margin(vec2(8.0, 5.0))
                .desired_width(f32::INFINITY);
            if ui.add(filter).changed() {
                open.refilter();
            }
            let shown = open.visible.len();
            let on = open.visible.iter().filter(|&&i| open.checked[i]).count();
            let mut all = shown > 0 && on == shown;
            let label = match shown {
                0 => "Aucun changement".to_owned(),
                1 => "1 fichier changé".to_owned(),
                n => format!("{n} fichiers changés"),
            };
            let toggle = egui::Checkbox::new(&mut all, RichText::new(label).color(p.dim)).indeterminate(on > 0 && on < shown);
            if ui.add_enabled(shown > 0 && !committing, toggle).changed() {
                for &i in &open.visible {
                    open.checked[i] = all;
                }
                open.recount();
            }
        });

        // Cases à cocher lisibles même décochées sur la ligne choisie.
        ui.visuals_mut().widgets.inactive.bg_stroke.color = p.dim;
        let selected = open.selected_index();
        let mut toggled = false;
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = ScrollArea::vertical().id_salt("fichiers").auto_shrink(false);
        if std::mem::take(&mut open.scroll_to_selected)
            && let Some(row) = selected.and_then(|i| open.visible.binary_search(&i).ok())
        {
            // Garde la ligne choisie au milieu de la liste.
            area = area.vertical_scroll_offset((row as f32 * ROW - ui.available_height() / 2.0).max(0.0));
        }
        area.show_rows(ui, ROW, open.visible.len(), |ui, rows| {
            for row in rows {
                let i = open.visible[row];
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
                        .max_rect(rect.shrink2(vec2(12.0, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                if child.add_enabled(!committing, egui::Checkbox::without_text(&mut open.checked[i])).changed() {
                    toggled = true;
                }
                let (letter, color, meaning) = change_mark(entry.change, p);
                let (mark, mark_response) = child.allocate_exact_size(vec2(14.0, ROW), Sense::hover());
                child.painter().text(mark.center(), Align2::CENTER_CENTER, letter, FontId::monospace(13.0), color);
                mark_response.on_hover_text(meaning);
                file_label(&mut child, &entry.name, p);

                if response.on_hover_text_at_pointer(hover_name(entry)).clicked() {
                    actions.push(Action::Select(entry.path.clone()));
                }
            }
        });
        if toggled {
            open.recount();
        }
    }

    fn main_view(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let Some(open) = &mut self.open else { return };
        let Some(entry) = open.selected_entry().cloned() else {
            let (title, detail) = if !open.loaded {
                ("Lecture du dépôt…", "")
            } else if open.status.operation == Operation::Merge {
                ("Fusion prête", "Tous les conflits sont réglés : committe pour la terminer.")
            } else {
                ("Tout est committé", "Les fichiers que tu modifies apparaîtront ici.")
            };
            centered_message(ui, title, detail);
            return;
        };

        Panel::top("titre-diff").frame(Frame::new().inner_margin(Margin::symmetric(14, 9))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some((_, d)) = &open.diff
                        && d.message.is_none()
                    {
                        ui.label(RichText::new(format!("−{}", d.removed)).monospace().color(p.red));
                        ui.label(RichText::new(format!("+{}", d.added)).monospace().color(p.green));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(hover_name(&entry)).strong()).truncate());
                    });
                });
            });
        });

        // Tant que le nouveau diff n'est pas prêt, on laisse l'ancien : pas de clignotement.
        let Some((_, diff)) = &open.diff else { return };
        if let Some(message) = &diff.message {
            centered_message(ui, "", message);
            return;
        }
        if diff.truncated {
            Panel::bottom("coupe").frame(Frame::new().inner_margin(Margin::symmetric(14, 6))).show(ui, |ui| {
                ui.colored_label(p.amber, format!("Seules les {} premières lignes sont affichées.", diff.lines.len()));
            });
        }
        let reset = std::mem::take(&mut open.scroll_diff_to_top);
        show_diff(ui, diff, reset, p);
    }

    fn welcome(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui);
        let width = 460.0;
        let area = Rect::from_center_size(ui.max_rect().center(), vec2(width, ui.available_height() * 0.7));
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            ui.heading("Ouvre un dépôt Git");
            ui.label(RichText::new("Choisis son dossier, ou glisse-le dans la fenêtre.").color(p.dim));
            ui.add_space(10.0);
            if self.opening {
                ui.spinner();
            } else if action_button(ui, "Choisir un dossier…", !self.picking, true).clicked() {
                actions.push(Action::Pick);
            }
            if self.recents.is_empty() {
                return;
            }
            ui.add_space(22.0);
            ui.label(RichText::new("Dépôts récents").color(p.dim));
            ScrollArea::vertical().id_salt("recents").show(ui, |ui| {
                for path in &self.recents {
                    ui.horizontal(|ui| {
                        if ui.button(repo_name(path)).clicked() {
                            actions.push(Action::Open(path.clone()));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Oublier").on_hover_text("Retire de cette liste, sans toucher au dossier").clicked() {
                                actions.push(Action::Forget(path.clone()));
                            }
                            ui.add(egui::Label::new(RichText::new(path.display().to_string()).small().color(p.dim)).truncate());
                        });
                    });
                }
            });
        });
    }

    fn banners(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let frame = |fill| Frame::new().fill(fill).inner_margin(Margin::symmetric(14, 10));
        let persistent = self.open.as_ref().and_then(|o| o.status_error.clone());
        if let Some(text) = self.error.clone().or(persistent) {
            Panel::top("erreur").frame(frame(p.del_bg)).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if self.error.is_some() && ui.button("Fermer").clicked() {
                            self.error = None;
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
        let operation = self.open.as_ref().map(|o| o.status.operation).unwrap_or_default();
        let text = match operation {
            Operation::None => return,
            Operation::Merge => "Fusion en cours. Corrige les fichiers marqués « ! », puis committe. Pour abandonner : git merge --abort.",
            Operation::Other => "Rebase ou cherry-pick en cours. Termine-le dans le terminal.",
        };
        Panel::top("operation").frame(frame(p.hunk_bg)).show(ui, |ui| ui.colored_label(p.amber, text));
    }

    fn footer(&self, ui: &mut Ui) {
        let p = palette(ui);
        ui.horizontal(|ui| {
            if let Some(n) = &self.notice {
                ui.label(RichText::new(n).small().color(p.green));
            }
            if let Some(open) = &self.open {
                ui.label(RichText::new(open.repo.root.display().to_string()).small().color(p.dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let text = format!("statut {}   diff {}", ms(open.status_time), ms(open.diff_time));
                    ui.label(RichText::new(text).small().color(p.dim)).on_hover_text("Temps réel des derniers appels");
                });
            }
        });
    }
}

impl eframe::App for RapidGit {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events();
        self.poll(&ctx);
        let mut actions = Vec::new();
        self.shortcuts(&ctx, &mut actions);

        let title = match &self.open {
            Some(o) => format!("{} – RapidGit", repo_name(&o.repo.root)),
            None => "RapidGit".to_owned(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        let p = palette(ui);
        let bar = |x, y| Frame::new().fill(p.panel).inner_margin(Margin::symmetric(x, y));
        Panel::top("barre").exact_size(52.0).frame(bar(12, 0)).show(ui, |ui| self.top_bar(ui, &mut actions));
        self.banners(ui);
        if self.open.is_some() {
            Panel::bottom("pied").frame(bar(14, 4)).show(ui, |ui| self.footer(ui));
            Panel::left("changements")
                .default_size(330.0)
                .size_range(240.0..=600.0)
                .resizable(true)
                .frame(Frame::new().fill(p.panel))
                .show(ui, |ui| self.sidebar(ui, &mut actions));
        }
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg)).show(ui, |ui| {
            if self.open.is_some() { self.main_view(ui) } else { self.welcome(ui, &mut actions) }
        });

        for action in actions {
            self.apply(action);
        }
    }
}

// ------------------------------------------------------------------ éléments

fn show_diff(ui: &mut Ui, diff: &Diff, reset_scroll: bool, p: &Palette) {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let font = TextStyle::Monospace.resolve(ui.style());
    let char_width = ui.painter().layout_no_wrap("0".repeat(50), font.clone(), p.text).size().x / 50.0;
    let digits = diff.lines.iter().rev().take(200).map(|l| l.old.max(l.new)).max().unwrap_or(0).max(999).ilog10() as f32 + 1.0;
    let number_width = digits * char_width + 14.0;
    let gutter = number_width * 2.0;
    let text_x = gutter + 22.0;
    let content_width = text_x + (diff.widest as f32 + 4.0) * char_width;

    let mut area = ScrollArea::both().id_salt("diff").auto_shrink(false);
    if reset_scroll {
        area = area.scroll_offset(Vec2::ZERO);
    }
    area.show_rows(ui, DIFF_ROW, diff.lines.len(), |ui, rows| {
        let clip = ui.clip_rect();
        let left = ui.max_rect().left();
        ui.set_min_width(content_width);
        for line in &diff.lines[rows] {
            let (rect, response) =
                ui.allocate_exact_size(vec2(content_width.max(ui.available_width()), DIFF_ROW), Sense::click());
            let y = rect.center().y;
            let (bg, sign, color) = match line.kind {
                Kind::Added => (p.add_bg, "+", p.green),
                Kind::Removed => (p.del_bg, "−", p.red),
                Kind::Hunk => (p.hunk_bg, "", p.dim),
                Kind::Note | Kind::Context => (p.bg, "", p.dim),
            };
            let row = Rect::from_x_y_ranges(clip.x_range(), rect.y_range());
            ui.painter().rect_filled(row, 0.0, bg);

            let (text, cut) = diff.line_text(line);
            let text_color = if matches!(line.kind, Kind::Hunk | Kind::Note) { p.dim } else { p.text };
            let painted = ui.painter().with_clip_rect(clip.with_min_x(clip.left() + gutter + 20.0)).text(
                pos2(left + text_x, y),
                Align2::LEFT_CENTER,
                text,
                font.clone(),
                text_color,
            );
            if cut {
                ui.painter().text(pos2(painted.right(), y), Align2::LEFT_CENTER, " … ligne coupée", font.clone(), p.amber);
            }
            // La marge des numéros reste en place pendant le défilement horizontal.
            for (n, right) in [(line.old, number_width), (line.new, gutter)] {
                if n > 0 {
                    ui.painter().text(pos2(clip.left() + right - 6.0, y), Align2::RIGHT_CENTER, n, font.clone(), p.dim);
                }
            }
            if !sign.is_empty() {
                ui.painter().text(pos2(clip.left() + gutter + 12.0, y), Align2::CENTER_CENTER, sign, font.clone(), color);
            }
            response.context_menu(|ui| {
                if ui.button("Copier la ligne").clicked() {
                    ui.ctx().copy_text(text.to_owned());
                    ui.close();
                }
            });
        }
    });
}

fn action_button(ui: &mut Ui, text: &str, enabled: bool, primary: bool) -> egui::Response {
    let p = palette(ui);
    let mut label = RichText::new(text);
    let mut button_fill = None;
    if primary {
        label = label.strong().color(p.on_accent);
        button_fill = Some(p.accent);
    }
    let mut button = Button::new(label).min_size(vec2(0.0, 32.0));
    if let Some(fill) = button_fill {
        button = button.fill(fill);
    }
    ui.add_enabled(enabled, button)
}

fn centered_message(ui: &mut Ui, title: &str, detail: &str) {
    let p = palette(ui);
    let area = Rect::from_center_size(ui.max_rect().center(), vec2(ui.available_width().min(520.0), 80.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Center)), |ui| {
        if !title.is_empty() {
            ui.label(RichText::new(title).size(18.0));
        }
        ui.label(RichText::new(detail).color(p.dim));
    });
}

/// Nom du fichier d'abord, dossier en retrait : c'est le nom qu'on cherche.
fn file_label(ui: &mut Ui, path: &str, p: &Palette) {
    let split = path.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
    let (dir, name) = path.split_at(split);
    let mut job = egui::text::LayoutJob::default();
    let format = |size, color| egui::TextFormat { font_id: FontId::proportional(size), color, valign: Align::Center, ..Default::default() };
    job.append(name, 0.0, format(14.0, p.text));
    if !dir.is_empty() {
        job.append(dir.trim_end_matches('/'), 8.0, format(12.0, p.dim));
    }
    ui.add(egui::Label::new(job).truncate().selectable(false).sense(Sense::empty()));
}

fn change_mark(change: Change, p: &Palette) -> (&'static str, Color32, &'static str) {
    match change {
        Change::Added => ("+", p.green, "Nouveau"),
        Change::Modified => ("~", p.amber, "Modifié"),
        Change::Deleted => ("−", p.red, "Supprimé"),
        Change::Renamed => ("→", p.amber, "Renommé"),
        Change::Conflicted => ("!", p.red, "En conflit"),
    }
}

fn hover_name(entry: &Entry) -> String {
    match &entry.orig {
        Some(orig) => format!("{} → {}", orig.display(), entry.name),
        None => entry.name.clone(),
    }
}

fn repo_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn ms(d: Duration) -> String {
    if d.as_millis() < 1 { "< 1 ms".into() } else { format!("{} ms", d.as_millis()) }
}
