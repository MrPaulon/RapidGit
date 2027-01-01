//! Interface. Règle : rien ici ne bloque, tout passe par `Worker`.

mod clone;
mod dialogs;
mod diff_view;
mod history;
mod icons;
mod main_view;
mod pulls;
mod repos;
mod sidebar;
mod stash;
mod theme;
mod top_bar;
mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Frame, Key, Margin, Panel, Ui};

use crate::config::{self, Draft, Settings};
use crate::conflict::Side;
use crate::diff::{Diff, Kind};
use crate::forge::{Checks, Host, Method, NewPr, Prs};
use crate::git::{
    Branch, Canceller, Change, Commit, Entry, ErrorKind, GitError, Operation, Partial, Repo, RepoPath, Scope, Stash, Status, Take,
    missing_from_merge,
};
use crate::watch::Watcher;
use crate::worker::{CommitRequest, Event, Job, JobKind, Pick, Shown, Target, Worker};
use clone::CloneForm;
use dialogs::Dialog;
use theme::{apply_theme, palette};
use widgets::repo_name;

const ROW: f32 = 30.0;
/// Sans surveillance des fichiers : relecture régulière.
const MIN_POLL: Duration = Duration::from_secs(3);
/// Avec surveillance : simple filet de sécurité.
const WATCHED_POLL: Duration = Duration::from_secs(30);
const AUTO_FETCH: Duration = Duration::from_secs(10 * 60);
/// Un serveur muet ne doit pas bloquer les autres opérations.
const AUTO_FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// Pendant que la CI de la PR actuelle tourne.
const PR_POLL: Duration = Duration::from_secs(30);
/// Au retour dans la fenêtre, une liste plus récente n'est pas relue.
const PR_FRESH: Duration = Duration::from_secs(60);
/// Au-delà, un dossier manque sans doute dans le .gitignore.
const MANY_UNTRACKED: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Changes,
    History,
    Stash,
}

/// Groupes de fichiers pendant une fusion ou un conflit, dans l'ordre affiché.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    ToFix,
    ToReview,
    Merged,
    Other,
}

impl Group {
    fn of(entry: &Entry, merging: bool) -> Self {
        match entry.change {
            Change::Conflicted if entry.unresolved => Group::ToFix,
            Change::Conflicted => Group::ToReview,
            _ if merging && entry.staged => Group::Merged,
            _ => Group::Other,
        }
    }

    fn title(self, op: Operation) -> &'static str {
        match self {
            Group::ToFix => "À corriger",
            Group::ToReview => "À vérifier",
            Group::Merged if op == Operation::Merge => "Fusionnés sans conflit",
            Group::Merged => "Appliqués sans conflit",
            Group::Other => "Autres changements",
        }
    }
}

fn op_name(op: Operation) -> &'static str {
    match op {
        Operation::Merge => "la fusion",
        Operation::CherryPick => "le cherry-pick",
        Operation::Revert => "le revert",
        Operation::None | Operation::Other => "l'opération",
    }
}

/// Une rangée de la liste des fichiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Title(Group, usize),
    /// Indice dans `status.entries`.
    File(usize),
}

/// Lignes écartées d'un fichier, et le diff sur lequel elles portent.
struct Selection {
    diff: Diff,
    excluded: HashSet<usize>,
}

#[derive(Default)]
struct Search {
    open: bool,
    text: String,
    focus: bool,
    matches: Vec<usize>,
    current: usize,
    /// Le diff ou le texte a changé : résultats à recalculer.
    stale: bool,
    scroll: bool,
}

impl Search {
    fn step(&mut self, forward: bool) {
        let n = self.matches.len();
        if n > 0 {
            self.current = if forward { (self.current + 1) % n } else { (self.current + n - 1) % n };
            self.scroll = true;
        }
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
    /// Les mêmes, avec les titres de groupe.
    rows: Vec<Row>,
    filter: String,
    selected: Option<RepoPath>,
    diff: Option<(RepoPath, Diff)>,
    scroll_diff_to_top: bool,
    scroll_to_selected: bool,
    status_error: Option<String>,
    status_time: Duration,
    diff_time: Duration,
    /// Fichiers dont seules certaines lignes seront committées.
    partial: HashMap<RepoPath, Selection>,
    tab: Tab,
    branches: Vec<Branch>,
    branch_filter: String,
    scope: Scope,
    history: Vec<Commit>,
    /// Demandé au moins une fois, puis lu pour `scope`.
    history_loaded: bool,
    history_read: bool,
    commit_selected: Option<String>,
    /// Dans l'historique d'un fichier : montrer qui a écrit chaque ligne.
    blame: bool,
    stashes: Vec<Stash>,
    stash_selected: Option<String>,
    /// Le commit ou le stash lu en dernier.
    shown: Option<(Target, Shown)>,
    scroll_commit_to_selected: bool,
    amend: bool,
    /// Brouillon mis de côté pendant la modification du dernier commit.
    amend_backup: Option<Draft>,
    host: Option<Host>,
    prs: Option<Result<Prs, GitError>>,
    prs_asked: Instant,
    /// PR affichée à la place du diff.
    pr_view: Option<u32>,
    /// PR en cours de rédaction, et sa branche.
    pr_form: Option<(String, NewPr)>,
    watcher: Option<Watcher>,
    fs_changed: bool,
}

impl Open {
    fn new(repo: Repo, watcher: Option<Watcher>) -> Self {
        Open {
            repo,
            status: Status::default(),
            loaded: false,
            checked: Vec::new(),
            checked_count: 0,
            visible: Vec::new(),
            rows: Vec::new(),
            filter: String::new(),
            selected: None,
            diff: None,
            scroll_diff_to_top: false,
            scroll_to_selected: false,
            status_error: None,
            status_time: Duration::ZERO,
            diff_time: Duration::ZERO,
            partial: HashMap::new(),
            tab: Tab::Changes,
            branches: Vec::new(),
            branch_filter: String::new(),
            scope: Scope::Head,
            history: Vec::new(),
            history_loaded: false,
            history_read: false,
            commit_selected: None,
            blame: false,
            stashes: Vec::new(),
            stash_selected: None,
            shown: None,
            scroll_commit_to_selected: false,
            amend: false,
            amend_backup: None,
            host: None,
            prs: None,
            prs_asked: Instant::now(),
            pr_view: None,
            pr_form: None,
            watcher,
            fs_changed: false,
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
        if status.operation.finishable() && !self.status.operation.finishable() {
            // Une fusion ou un cherry-pick commence : on ne coche que ce qui en fait partie.
            let part_of_merge = |e: &Entry| e.staged || e.change == Change::Conflicted;
            self.checked = status.entries.iter().map(part_of_merge).collect();
            self.partial.clear();
            if let Some(e) = status.entries.iter().find(|e| e.change == Change::Conflicted) {
                self.selected = Some(e.path.clone());
                self.scroll_to_selected = true;
                self.scroll_diff_to_top = true;
            }
        }
        // Un fichier qui n'est plus modifié, ou plus de la même façon, se
        // committe en entier.
        self.partial.retain(|path, _| {
            status.entries.iter().any(|e| &e.path == path && e.supports_lines())
        });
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
        let merging = self.status.operation.finishable();
        self.rows.clear();
        if !merging && self.status.entries.iter().all(|e| e.change != Change::Conflicted) {
            self.rows.extend(self.visible.iter().map(|&i| Row::File(i)));
            return;
        }
        let group = |i: usize| Group::of(&self.status.entries[i], merging);
        self.visible.sort_by_key(|&i| group(i));
        for files in self.visible.chunk_by(|&a, &b| group(a) == group(b)) {
            self.rows.push(Row::Title(group(files[0]), files.len()));
            self.rows.extend(files.iter().map(|&i| Row::File(i)));
        }
    }

    /// `entries` est trié par chemin.
    fn selected_index(&self) -> Option<usize> {
        let path = self.selected.as_ref()?;
        self.status.entries.binary_search_by(|e| e.path.cmp(path)).ok()
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.selected_index().map(|i| &self.status.entries[i])
    }

    fn is_partial(&self, path: &RepoPath) -> bool {
        self.partial.get(path).is_some_and(|s| !s.excluded.is_empty())
    }

    fn set_checked(&mut self, i: usize, on: bool) {
        self.checked[i] = on;
        self.partial.remove(&self.status.entries[i].path);
    }

    /// Inclut ou exclut des lignes du fichier affiché. Si toutes sont déjà
    /// incluses, on les exclut ; sinon on les inclut toutes.
    fn toggle_lines(&mut self, lines: &[usize]) {
        let Some(i) = self.selected_index() else { return };
        let path = self.status.entries[i].path.clone();
        let Some((shown, diff)) = &self.diff else { return };
        if *shown != path {
            return;
        }
        let changes: Vec<usize> = diff
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| matches!(l.kind, Kind::Added | Kind::Removed))
            .map(|(i, _)| i)
            .collect();
        let checked = self.checked[i];
        let sel = self.partial.entry(path.clone()).or_insert_with(|| Selection {
            diff: diff.clone(),
            excluded: if checked { HashSet::new() } else { changes.iter().copied().collect() },
        });
        if !sel.diff.same_content(diff) {
            sel.diff = diff.clone();
            sel.excluded = if checked { HashSet::new() } else { changes.iter().copied().collect() };
        }
        let all_included = lines.iter().all(|l| !sel.excluded.contains(l));
        for &l in lines {
            if all_included {
                sel.excluded.insert(l);
            } else {
                sel.excluded.remove(&l);
            }
        }
        let (none, all) = (sel.excluded.is_empty(), sel.excluded.len() >= changes.len());
        if none || all {
            self.partial.remove(&path);
        }
        self.checked[i] = !all;
        self.recount();
    }

    /// Quitte la modification du dernier commit et rend le brouillon d'avant.
    fn stop_amend(&mut self, drafts: &mut HashMap<PathBuf, Draft>) {
        if std::mem::take(&mut self.amend) {
            drafts.insert(self.repo.root.clone(), self.amend_backup.take().unwrap_or_default());
        }
    }

    fn current_diff(&self) -> Option<&Diff> {
        match self.tab {
            _ if self.pr_view.is_some() => self.shown_diff(),
            Tab::Changes => self.diff.as_ref().filter(|(p, _)| Some(p) == self.selected.as_ref()).map(|(_, d)| d),
            Tab::History | Tab::Stash => self.shown_diff(),
        }
    }

    fn shown_diff(&self) -> Option<&Diff> {
        self.shown.as_ref().filter(|(t, _)| Some(t) == self.target().as_ref()).map(|(_, s)| &s.diff)
    }

    /// Ce que la zone centrale doit montrer, hors changements en cours.
    fn target(&self) -> Option<Target> {
        if let Some(number) = self.pr_view {
            return Some(Target::Pr(number));
        }
        match self.tab {
            Tab::Changes => None,
            Tab::History => {
                let path = match &self.scope {
                    Scope::File(path) if self.blame => return Some(Target::Blame(path.clone())),
                    Scope::File(path) => Some(path),
                    _ => None,
                };
                let id = self.commit_selected.clone()?;
                let known = self.history.iter().find(|c| c.id == id).and_then(|c| c.path.as_ref());
                Some(Target::Commit { path: path.map(|path| known.unwrap_or(path).clone()), id })
            }
            Tab::Stash => self.stash_selected.clone().map(Target::Stash),
        }
    }
}

struct Running {
    kind: JobKind,
    cancel: Canceller,
    since: Instant,
}

/// Ce que l'utilisateur a demandé pendant le dessin, appliqué ensuite.
enum Action {
    Open(PathBuf),
    Pick(Pick),
    AskClone,
    Clone,
    Forget(PathBuf),
    Fetch,
    FetchAll,
    Pull,
    Push { force: bool },
    Commit,
    Cancel,
    Select(RepoPath),
    SelectCommit(String),
    Tab(Tab),
    /// Demande confirmation avant d'annuler les changements.
    AskDiscard(Vec<Entry>),
    Discard(Vec<Entry>),
    Switch { name: String, remote: bool },
    CreateBranch { name: String, at: Option<String> },
    CreateTag { name: String, id: String },
    DeleteBranch { name: String, force: bool },
    LoadBranches,
    Stash,
    StashPop(Option<String>),
    StashDrop(String),
    SelectStash(String),
    Merge(String),
    /// Règle un conflit du fichier affiché.
    Resolve { index: usize, side: Side },
    Take { entry: Entry, take: Take },
    Abort,
    UndoCommit(String),
    CherryPick(String),
    Revert(String),
    /// Montre l'historique de la branche actuelle ou d'une autre.
    History(Scope),
    FileHistory { path: RepoPath, blame: bool },
    /// Montre le commit entier dans l'historique de la branche.
    WholeCommit(String),
    LoadPrs,
    AskPr,
    CreatePr,
    CheckoutPr(u32),
    ShowPr(u32),
    ClosePr,
    MergePr { number: u32, method: Method, head: String },
    Ignore(String),
    ShowRepos(bool),
    RefreshOverview,
    Amend(bool),
    Dialog(Dialog),
    ToggleLines(Vec<usize>),
    IncludeWhole(RepoPath),
    SaveSettings,
}

pub struct RapidGit {
    ctx: egui::Context,
    worker: Worker,
    session: u64,
    opening: bool,
    picking: bool,
    open: Option<Open>,
    recents: Vec<PathBuf>,
    drafts: HashMap<PathBuf, Draft>,
    /// Brouillons modifiés depuis le dernier enregistrement.
    drafts_changed: Option<Instant>,
    running: Option<Running>,
    /// La dernière erreur et l'opération qui l'a causée.
    error: Option<(GitError, Option<JobKind>)>,
    notice: Option<String>,
    status_pending: bool,
    last_status: Instant,
    last_fetch: Instant,
    had_focus: bool,
    title: String,
    settings: Settings,
    dark: bool,
    show_repos: bool,
    overview: HashMap<PathBuf, Result<Status, GitError>>,
    repos_filter: String,
    dialog: Option<Dialog>,
    clone: CloneForm,
    /// Branche dont la suppression a échoué faute de fusion.
    pending_delete: Option<String>,
    search: Search,
}

impl RapidGit {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        apply_theme(&cc.egui_ctx);
        let recents = config::load_recents();
        let mut app = RapidGit {
            ctx: cc.egui_ctx.clone(),
            worker: Worker::new(cc.egui_ctx.clone()),
            session: 0,
            opening: false,
            picking: false,
            open: None,
            recents,
            drafts: config::load_drafts(),
            drafts_changed: None,
            running: None,
            error: None,
            notice: None,
            status_pending: false,
            last_status: Instant::now(),
            last_fetch: Instant::now(),
            had_focus: true,
            title: String::new(),
            settings: config::load_settings(),
            dark: cc.egui_ctx.global_style().visuals.dark_mode,
            show_repos: false,
            overview: HashMap::new(),
            repos_filter: String::new(),
            dialog: None,
            clone: CloneForm::default(),
            pending_delete: None,
            search: Search::default(),
        };
        // Sans argument, on rouvre le dernier dépôt s'il existe encore.
        if let Some(path) = initial.or_else(|| app.recents.first().filter(|p| p.is_dir()).cloned()) {
            app.open_repo(path);
        } else {
            app.worker.overview(&app.recents);
        }
        app
    }

    fn open_repo(&mut self, path: PathBuf) {
        if let Some(r) = &self.running {
            if r.kind != JobKind::AutoFetch {
                self.set_error("Attends la fin de l'opération en cours avant de changer de dépôt.".into(), None);
                return;
            }
            // Un fetch automatique ne retient personne.
            r.cancel.cancel();
            self.running = None;
        }
        self.session += 1;
        self.opening = true;
        self.error = None;
        self.notice = None;
        self.worker.open(self.session, path);
    }

    fn set_error(&mut self, e: GitError, kind: Option<JobKind>) {
        self.error = Some((e, kind));
    }

    fn refresh(&mut self, write_index: bool) {
        if let Some(open) = &self.open {
            self.status_pending = true;
            self.worker.status(self.session, &open.repo, write_index);
        }
    }

    fn highlight(&self) -> Option<bool> {
        self.settings.syntax_highlighting.then_some(self.dark)
    }

    fn request_diff(&self, force: bool) {
        if let Some(open) = &self.open
            && let Some(entry) = open.selected_entry()
        {
            self.worker.diff(self.session, &open.repo, entry, open.status.unborn, force, self.highlight());
        }
    }

    fn request_show(&self) {
        if let Some(open) = &self.open
            && let Some(target) = open.target()
        {
            self.worker.show(self.session, &open.repo, target, self.highlight());
        }
    }

    /// Lit ce qui est choisi, si ce n'est pas déjà à l'écran.
    fn show_target(&self) {
        if let Some(open) = &self.open
            && open.target().as_ref() != open.shown.as_ref().map(|(t, _)| t)
        {
            self.request_show();
        }
    }

    fn load_stashes(&self) {
        if let Some(open) = &self.open {
            self.worker.stashes(self.session, &open.repo);
        }
    }

    fn load_history(&mut self) {
        if let Some(open) = &mut self.open {
            open.history_loaded = true;
            self.worker.log(self.session, &open.repo, &open.scope);
        }
    }

    fn show_scope(&mut self, scope: Scope) {
        if let Some(open) = &mut self.open
            && open.scope != scope
        {
            open.scope = scope;
            open.history.clear();
            open.history_read = false;
            open.commit_selected = None;
            open.blame = false;
            open.shown = None;
            self.search.stale = true;
            self.load_history();
        }
    }

    fn load_prs(&mut self) {
        if let Some(open) = &mut self.open {
            open.prs_asked = Instant::now();
            self.worker.prs(self.session, &open.repo);
        }
    }

    fn start(&mut self, job: Job) {
        if self.running.is_some() {
            return;
        }
        let kind = job.kind();
        let repo = self.open.as_ref().map(|o| &o.repo);
        if repo.is_none() && !matches!(kind, JobKind::FetchAll | JobKind::Clone) {
            return;
        }
        let cancel = Canceller::default();
        if kind != JobKind::AutoFetch {
            self.error = None;
            self.notice = None;
        }
        if matches!(kind, JobKind::Fetch | JobKind::AutoFetch | JobKind::Pull | JobKind::FetchAll) {
            self.last_fetch = Instant::now();
        }
        self.running = Some(Running { kind, cancel: cancel.clone(), since: Instant::now() });
        self.worker.job(self.session, repo, job, cancel);
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.worker.events.try_recv() {
            match event {
                Event::FolderPicked(pick, path) => {
                    self.picking = false;
                    match (pick, path) {
                        (_, None) => {}
                        (Pick::Open, Some(path)) => self.open_repo(path),
                        (Pick::CloneInto, Some(path)) => self.clone.parent = path,
                    }
                }
                Event::RemoteRepos(repos) => self.clone.repos = Some(repos),
                Event::Opened { session, result } if session == self.session => {
                    self.opening = false;
                    match result {
                        Ok(repo) => {
                            config::remember(&mut self.recents, &repo.root);
                            if let Some(previous) = &mut self.open {
                                previous.stop_amend(&mut self.drafts);
                            }
                            let watcher = Watcher::new(&repo.root, self.ctx.clone());
                            self.open = Some(Open::new(repo, watcher));
                            self.show_repos = false;
                            self.search = Search::default();
                            self.refresh(true);
                            self.load_prs();
                        }
                        Err(e) => {
                            self.set_error(e, None);
                            // L'ancien dépôt reste affiché : on relance sa lecture
                            // sous la nouvelle session.
                            self.refresh(false);
                        }
                    }
                }
                Event::Status { session, result, took } if session == self.session => {
                    self.status_pending = false;
                    self.last_status = Instant::now();
                    let mut moved = false;
                    let stashes = |o: &Option<Open>| o.as_ref().map(|o| o.status.stashes);
                    let stashes_before = stashes(&self.open);
                    if let Some(open) = &mut self.open {
                        open.status_time = took;
                        match result {
                            Ok(status) => {
                                open.status_error = None;
                                let at = |s: &Status| (s.branch.clone(), s.upstream.clone());
                                moved = open.loaded && at(&open.status) != at(&status);
                                open.set_status(status);
                                if open.status.operation != Operation::None {
                                    open.stop_amend(&mut self.drafts);
                                }
                            }
                            Err(e) => open.status_error = Some(e.message),
                        }
                    }
                    if moved {
                        self.load_prs();
                    }
                    if stashes(&self.open) != stashes_before {
                        self.load_stashes();
                    }
                    // Le contenu peut changer sans que le statut change ; le
                    // fil du diff ne refait le calcul que si le fichier a bougé.
                    self.request_diff(false);
                    if self.open.as_ref().is_some_and(|o| matches!(o.target(), Some(Target::Blame(_)))) {
                        self.request_show();
                    }
                }
                Event::Diff { session, entry, result, took } if session == self.session => {
                    if let Some(open) = &mut self.open
                        && open.selected.as_ref() == Some(&entry.path)
                    {
                        open.diff_time = took;
                        let diff = result.unwrap_or_else(|e| Diff::message(e.message));
                        if let Some(sel) = open.partial.get(&entry.path)
                            && !sel.diff.same_content(&diff)
                        {
                            open.partial.remove(&entry.path);
                            self.notice = Some(format!("{} a changé : il sera committé en entier.", entry.name));
                        }
                        let same = open.diff.as_ref().is_some_and(|(p, d)| *p == entry.path && d.same_content(&diff));
                        open.diff = Some((entry.path, diff));
                        if !same && open.tab == Tab::Changes {
                            self.search.stale = true;
                        }
                    }
                }
                Event::Show { session, target, result } if session == self.session => {
                    if let Some(open) = &mut self.open
                        && open.target().as_ref() == Some(&target)
                    {
                        let shown = result
                            .unwrap_or_else(|e| Shown { diff: Diff::message(e.message), ..Default::default() });
                        let same = |(t, s): &(Target, Shown)| *t == target && s.diff.same_content(&shown.diff);
                        self.search.stale |= !open.shown.as_ref().is_some_and(same);
                        open.shown = Some((target, shown));
                    }
                }
                Event::Stashes { session, result } if session == self.session => {
                    if let (Some(open), Ok(stashes)) = (&mut self.open, result) {
                        open.stashes = stashes;
                        if !open.stashes.iter().any(|s| Some(&s.id) == open.stash_selected.as_ref()) {
                            open.stash_selected = open.stashes.first().map(|s| s.id.clone());
                            open.scroll_diff_to_top = true;
                        }
                        if open.stashes.is_empty() && open.tab == Tab::Stash {
                            self.apply(Action::Tab(Tab::Changes));
                        }
                        self.show_target();
                    }
                }
                Event::Branches { session, result } if session == self.session => {
                    if let (Some(open), Ok(branches)) = (&mut self.open, result) {
                        open.branches = branches;
                    }
                }
                Event::Log { session, scope, result } if session == self.session => {
                    if let Some(open) = &mut self.open
                        && open.scope == scope
                    {
                        match result {
                            Ok(mut log) => {
                                open.history_read = true;
                                // Un commit local n'est jamais l'ancêtre d'un commit poussé :
                                // les regrouper respecte l'ordre de l'historique.
                                log.sort_by_key(|c| !c.local_only);
                                open.history = log;
                                if !open.history.iter().any(|c| Some(&c.id) == open.commit_selected.as_ref()) {
                                    open.commit_selected = None;
                                    open.shown = None;
                                }
                                if open.commit_selected.is_none()
                                    && let Some(first) = open.history.first()
                                {
                                    open.commit_selected = Some(first.id.clone());
                                }
                                self.show_target();
                            }
                            Err(e) => {
                                self.error = Some((e, None));
                                // La branche montrée n'existe peut-être plus.
                                self.show_scope(Scope::Head);
                            }
                        }
                    }
                }
                Event::LastMessage { session, result } if session == self.session => {
                    if let (Some(open), Ok(message)) = (&self.open, result)
                        && open.amend
                    {
                        let (summary, body) = message.split_once('\n').unwrap_or((&message, ""));
                        let draft = self.drafts.entry(open.repo.root.clone()).or_default();
                        draft.summary = summary.trim().to_owned();
                        draft.body = body.trim().to_owned();
                    }
                }
                Event::Undone { session, message } if session == self.session => {
                    if let Some(open) = &mut self.open {
                        open.tab = Tab::Changes;
                        self.search.stale = true;
                        let draft = self.drafts.entry(open.repo.root.clone()).or_default();
                        if draft.is_empty() {
                            let (summary, body) = message.split_once('\n').unwrap_or((&message, ""));
                            *draft = Draft { summary: summary.trim().to_owned(), body: body.trim().to_owned() };
                            self.drafts_changed = Some(Instant::now());
                        }
                    }
                }
                Event::Prs { session, host, result } if session == self.session => {
                    if let Some(open) = &mut self.open {
                        open.host = host;
                        // Une relecture ratée ne vide pas une liste déjà là.
                        if result.is_ok() || !matches!(open.prs, Some(Ok(_))) {
                            open.prs = Some(result);
                        }
                    }
                }
                Event::PrDraft { session, base, result } if session == self.session => {
                    if let Some(open) = &mut self.open
                        && let Some((_, form)) = &mut open.pr_form
                        && let Ok((title, body)) = result
                        && form.base == base
                        && form.title.is_empty()
                        && form.body.is_empty()
                    {
                        (form.title, form.body) = (title, body);
                    }
                }
                Event::Overview { path, result } => {
                    self.overview.insert(path, result);
                }
                Event::JobDone { session, kind, result } if session == self.session => {
                    self.job_done(kind, result);
                }
                _ => {}
            }
        }
    }

    fn job_done(&mut self, kind: JobKind, result: Result<(), GitError>) {
        self.running = None;
        match result {
            Ok(()) if kind == JobKind::Clone => {
                let dest = self.clone.dest();
                self.clone = CloneForm::default();
                self.open_repo(dest);
                self.notice = kind.done().map(str::to_owned);
                return;
            }
            Ok(()) => {
                self.notice = kind.done().map(str::to_owned);
                if kind == JobKind::DeleteBranch {
                    self.pending_delete = None;
                }
                if let Some(open) = &mut self.open
                    && kind == JobKind::Commit
                {
                    if let Some(backup) = open.amend_backup.take() {
                        // Le brouillon d'avant la modification revient.
                        self.drafts.insert(open.repo.root.clone(), backup);
                    } else {
                        self.drafts.remove(&open.repo.root);
                    }
                    open.amend = false;
                    open.partial.clear();
                    self.drafts_changed = Some(Instant::now());
                }
                if let Some(open) = &mut self.open
                    && matches!(
                        kind,
                        JobKind::Switch
                            | JobKind::CreateBranch
                            | JobKind::Pull
                            | JobKind::Merge
                            | JobKind::CheckoutPr
                            | JobKind::CherryPick
                            | JobKind::Revert
                    )
                {
                    // Le dernier commit n'est plus celui que l'on modifiait.
                    open.stop_amend(&mut self.drafts);
                }
                if let Some(open) = &mut self.open
                    && kind == JobKind::CreatePr
                {
                    open.pr_form = None;
                }
                if matches!(kind, JobKind::Switch | JobKind::CreateBranch | JobKind::CheckoutPr) {
                    self.show_scope(Scope::Head);
                }
                if kind == JobKind::MergePr {
                    self.close_pr();
                }
                if kind == JobKind::FetchAll {
                    self.worker.overview(&self.recents);
                }
            }
            // Un fetch automatique raté (hors ligne…) ne mérite pas d'alerte.
            Err(_) if kind == JobKind::AutoFetch => {}
            Err(e) => {
                if e.kind != ErrorKind::NotMerged {
                    self.pending_delete = None;
                }
                if e.kind == ErrorKind::Conflict {
                    // C'est là que les fichiers se corrigent.
                    self.apply(Action::Tab(Tab::Changes));
                }
                self.set_error(e, Some(kind));
            }
        }
        if let Some(open) = &self.open {
            if open.history_loaded && !matches!(kind, JobKind::Ignore | JobKind::Discard | JobKind::Stash | JobKind::StashPop | JobKind::StashDrop | JobKind::Resolve | JobKind::Take) {
                self.worker.log(self.session, &open.repo, &open.scope);
            }
            if matches!(kind, JobKind::Stash | JobKind::StashPop | JobKind::StashDrop) {
                self.load_stashes();
            }
            if matches!(kind, JobKind::Switch | JobKind::CreateBranch | JobKind::DeleteBranch | JobKind::Fetch | JobKind::Pull | JobKind::Merge | JobKind::CheckoutPr | JobKind::MergePr) {
                self.worker.branches(self.session, &open.repo);
            }
        }
        if matches!(kind, JobKind::Fetch | JobKind::AutoFetch | JobKind::Pull | JobKind::Push | JobKind::CreatePr | JobKind::MergePr) {
            self.load_prs();
        }
        self.refresh(true);
    }

    /// Relit le statut quand les fichiers changent, au retour dans la fenêtre,
    /// et de temps en temps par sécurité. En arrière-plan, l'application ne
    /// fait rien.
    fn poll(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(i.focused));
        let gained = focused && !self.had_focus;
        self.had_focus = focused;
        if let Some(r) = &self.running
            && r.kind == JobKind::AutoFetch
            && r.since.elapsed() >= AUTO_FETCH_TIMEOUT
            && !r.cancel.is_cancelled()
        {
            r.cancel.cancel();
        }
        let Some(open) = &mut self.open else { return };
        if open.watcher.as_ref().is_some_and(Watcher::take) {
            open.fs_changed = true;
        }
        let busy = self.running.as_ref().is_some_and(|r| r.kind != JobKind::Clone);
        if !focused || self.status_pending || busy || self.opening {
            return;
        }
        let since = open.prs_asked.elapsed();
        let checking = matches!(&open.prs, Some(Ok(prs)) if prs.current().is_some_and(|pr| pr.checks == Checks::Running));
        let load_prs = open.host.is_some() && (checking && since >= PR_POLL || gained && since >= PR_FRESH);
        if checking && !load_prs {
            ctx.request_repaint_after(PR_POLL.saturating_sub(since));
        }
        let watched = open.watcher.is_some();
        let has_upstream = open.status.upstream.is_some();
        let interval = if watched { WATCHED_POLL } else { MIN_POLL.max(open.status_time * 10) };
        // Sur un dépôt lent, git n'occupe jamais plus d'un quart du temps.
        let min_gap = Duration::from_millis(300).max(open.status_time * 3);
        let elapsed = self.last_status.elapsed();
        if gained || elapsed >= interval || (open.fs_changed && elapsed >= min_gap) {
            open.fs_changed = false;
            self.refresh(false);
        } else if open.fs_changed {
            ctx.request_repaint_after(min_gap - elapsed);
        } else {
            ctx.request_repaint_after(interval - elapsed);
        }
        if load_prs {
            self.load_prs();
        }
        if self.settings.auto_fetch && has_upstream && self.running.is_none() {
            let since = self.last_fetch.elapsed();
            if since >= AUTO_FETCH {
                self.start(Job::AutoFetch);
            } else {
                ctx.request_repaint_after(AUTO_FETCH - since);
            }
        }
    }

    fn can_commit(&self) -> bool {
        let Some(open) = &self.open else { return false };
        let has_message = self.drafts.get(&open.repo.root).is_some_and(|d| !d.summary.trim().is_empty());
        self.running.is_none()
            && match open.status.operation {
                Operation::None if open.amend => has_message,
                Operation::None => open.checked_count > 0 && has_message,
                // Une fusion peut n'avoir rien changé de notre côté, et git
                // fournit un message par défaut.
                Operation::Merge | Operation::CherryPick | Operation::Revert => open.status.unresolved() == 0,
                Operation::Other => false,
            }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let (commit, refresh, find, escape) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, Key::Enter),
                i.consume_key(egui::Modifiers::NONE, Key::F5),
                i.consume_key(egui::Modifiers::COMMAND, Key::F),
                self.search.open && i.consume_key(egui::Modifiers::NONE, Key::Escape),
            )
        });
        let commit_visible = self.dialog.is_none()
            && !self.show_repos
            && self.open.as_ref().is_some_and(|o| o.tab == Tab::Changes);
        if commit && commit_visible && self.can_commit() {
            actions.push(Action::Commit);
        }
        if refresh {
            self.refresh(true);
            self.request_diff(true);
        }
        if find && self.open.is_some() {
            self.search.open = true;
            self.search.focus = true;
        }
        if escape {
            self.search.open = false;
        }
        if self.dialog.is_none()
            && !ctx.egui_wants_keyboard_input()
            && let Some(open) = &mut self.open
            && open.pr_view.is_none()
        {
            let (up, down) = ctx.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
            if up != down {
                match open.tab {
                    Tab::Changes if !open.visible.is_empty() => {
                        let pos = open.selected_index().and_then(|i| open.visible.iter().position(|&v| v == i));
                        let next = step(pos, down, open.visible.len());
                        open.scroll_to_selected = true;
                        actions.push(Action::Select(open.status.entries[open.visible[next]].path.clone()));
                    }
                    Tab::History if !open.history.is_empty() => {
                        let pos = open.history.iter().position(|c| Some(&c.id) == open.commit_selected.as_ref());
                        let next = step(pos, down, open.history.len());
                        open.scroll_commit_to_selected = true;
                        actions.push(Action::SelectCommit(open.history[next].id.clone()));
                    }
                    Tab::Stash if !open.stashes.is_empty() => {
                        let pos = open.stashes.iter().position(|s| Some(&s.id) == open.stash_selected.as_ref());
                        let next = step(pos, down, open.stashes.len());
                        actions.push(Action::SelectStash(open.stashes[next].id.clone()));
                    }
                    _ => {}
                }
            }
        }
        if let Some(path) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            let dir = if path.is_dir() { Some(path) } else { path.parent().map(Path::to_path_buf) };
            actions.extend(dir.map(Action::Open));
        }
    }

    fn close_pr(&mut self) {
        if let Some(open) = &mut self.open
            && open.pr_view.take().is_some()
        {
            self.search.stale = true;
            self.show_target();
        }
    }

    fn apply(&mut self, action: Action) {
        if matches!(
            action,
            Action::Select(_)
                | Action::SelectCommit(_)
                | Action::SelectStash(_)
                | Action::Tab(_)
                | Action::WholeCommit(_)
                | Action::ClosePr
        ) {
            self.close_pr();
        }
        match action {
            Action::Open(path) => self.open_repo(path),
            Action::Pick(pick) if !self.picking => {
                self.picking = true;
                self.worker.pick_folder(pick);
            }
            Action::Pick(_) => {}
            Action::AskClone => {
                if self.clone.parent.as_os_str().is_empty() {
                    self.clone.parent = clone::default_parent(&self.recents);
                }
                if !matches!(self.clone.repos, Some(Ok(_))) {
                    self.clone.repos = None;
                    self.worker.remote_repos(self.clone.parent.clone());
                }
                self.dialog = Some(Dialog::Clone);
            }
            Action::Clone => {
                let (url, dest) = (self.clone.url.trim().to_owned(), self.clone.dest());
                self.start(Job::Clone { url, dest });
            }
            Action::Forget(path) => {
                self.recents.retain(|p| *p != path);
                self.overview.remove(&path);
                config::save(&self.recents);
            }
            Action::Fetch => self.start(Job::Fetch),
            Action::FetchAll => self.start(Job::FetchAll(self.recents.clone())),
            Action::Pull | Action::Push { .. } => {
                let Some(open) = &self.open else { return };
                let status = Status { entries: Vec::new(), ..open.status.clone() };
                self.start(match action {
                    Action::Push { force } => Job::Push { status, force },
                    _ => Job::Pull(status),
                });
            }
            Action::Cancel => {
                if let Some(r) = &self.running {
                    r.cancel.cancel();
                }
            }
            Action::Commit => self.commit(),
            Action::Select(path) => {
                if let Some(open) = &mut self.open
                    && open.selected.as_ref() != Some(&path)
                {
                    open.selected = Some(path);
                    open.scroll_diff_to_top = true;
                    self.search.stale = true;
                }
                self.request_diff(true);
            }
            Action::SelectCommit(id) => {
                if let Some(open) = &mut self.open
                    && (open.blame || open.commit_selected.as_ref() != Some(&id))
                {
                    open.blame = false;
                    open.commit_selected = Some(id);
                    open.scroll_diff_to_top = true;
                    self.search.stale = true;
                    self.request_show();
                }
            }
            Action::SelectStash(id) => {
                if let Some(open) = &mut self.open
                    && open.stash_selected.as_ref() != Some(&id)
                {
                    open.stash_selected = Some(id);
                    open.scroll_diff_to_top = true;
                    self.search.stale = true;
                    self.request_show();
                }
            }
            Action::Tab(tab) => {
                let Some(open) = &mut self.open else { return };
                open.tab = tab;
                self.search.stale = true;
                if tab == Tab::History && !open.history_loaded {
                    self.load_history();
                }
                self.show_target();
            }
            Action::AskDiscard(entries) => {
                if !entries.is_empty() {
                    self.dialog = Some(Dialog::Discard(entries));
                }
            }
            Action::Discard(entries) => {
                let unborn = self.open.as_ref().is_some_and(|o| o.status.unborn);
                self.start(Job::Discard { entries, unborn });
            }
            Action::Switch { name, remote } => self.start(Job::Switch { name, remote }),
            Action::CreateBranch { name, at } => self.start(Job::CreateBranch { name, at }),
            Action::CreateTag { name, id } => self.start(Job::CreateTag { name, id }),
            Action::DeleteBranch { name, force } => {
                self.pending_delete = Some(name.clone());
                self.start(Job::DeleteBranch { name, force });
            }
            Action::LoadBranches => {
                if let Some(open) = &self.open {
                    self.worker.branches(self.session, &open.repo);
                }
            }
            Action::Stash => self.start(Job::Stash),
            Action::StashPop(id) => self.start(Job::StashPop(id)),
            Action::StashDrop(id) => self.start(Job::StashDrop(id)),
            Action::Merge(name) => self.start(Job::Merge(name)),
            Action::Resolve { index, side } => {
                let Some(open) = &self.open else { return };
                let shown = open.diff.as_ref().filter(|(p, _)| Some(p) == open.selected.as_ref());
                if let (Some(entry), Some((_, diff))) = (open.selected_entry(), shown)
                    && let Some(expected) = diff.conflicts.get(index)
                {
                    let (entry, expected) = (entry.clone(), expected.clone());
                    self.start(Job::Resolve { entry, index, expected, side });
                }
            }
            Action::Take { entry, take } => self.start(Job::Take { entry, take }),
            Action::Abort => {
                if let Some(op) = self.open.as_ref().map(|o| o.status.operation) {
                    self.start(Job::Abort(op));
                }
            }
            Action::CherryPick(id) => self.start(Job::CherryPick(id)),
            Action::Revert(id) => self.start(Job::Revert(id)),
            Action::History(scope) => {
                self.show_scope(scope);
                self.apply(Action::Tab(Tab::History));
            }
            Action::FileHistory { path, blame } => {
                self.show_scope(Scope::File(path));
                if let Some(open) = &mut self.open {
                    open.blame = blame;
                    open.scroll_diff_to_top = true;
                }
                self.apply(Action::Tab(Tab::History));
            }
            Action::WholeCommit(id) => {
                self.show_scope(Scope::Head);
                if let Some(open) = &mut self.open {
                    open.commit_selected = Some(id);
                    open.scroll_commit_to_selected = true;
                    open.scroll_diff_to_top = true;
                }
                self.show_target();
            }
            Action::UndoCommit(id) => self.start(Job::UndoCommit(id)),
            Action::LoadPrs => self.load_prs(),
            Action::AskPr => {
                let Some(open) = &mut self.open else { return };
                let (Some(branch), Some(Ok(prs))) = (&open.status.branch, &open.prs) else { return };
                // Après un échec, le texte déjà écrit est toujours là.
                if open.pr_form.as_ref().is_none_or(|(b, _)| b != branch) {
                    open.pr_form = Some((branch.clone(), NewPr { base: prs.base.clone(), ..Default::default() }));
                    self.worker.pr_draft(self.session, &open.repo, prs.base.clone());
                }
                self.dialog = Some(Dialog::NewPr);
            }
            Action::CreatePr => {
                if let Some((_, pr)) = self.open.as_ref().and_then(|o| o.pr_form.clone()) {
                    self.start(Job::CreatePr(pr));
                }
            }
            Action::ClosePr => {}
            Action::ShowPr(number) => {
                if let Some(open) = &mut self.open {
                    open.pr_view = Some(number);
                    open.shown = None;
                    open.scroll_diff_to_top = true;
                    self.search.stale = true;
                    self.show_repos = false;
                    self.request_show();
                }
            }
            Action::MergePr { number, method, head } => self.start(Job::MergePr { number, method, head }),
            Action::CheckoutPr(number) => self.start(Job::CheckoutPr(number)),
            Action::Ignore(pattern) => self.start(Job::Ignore(pattern)),
            Action::ShowRepos(on) => {
                self.show_repos = on;
                if on {
                    self.worker.overview(&self.recents);
                }
            }
            Action::RefreshOverview => self.worker.overview(&self.recents),
            Action::Amend(on) => {
                let Some(open) = &mut self.open else { return };
                if open.amend == on {
                    return;
                }
                if on {
                    open.amend = true;
                    open.amend_backup = Some(self.drafts.get(&open.repo.root).cloned().unwrap_or_default());
                    self.worker.last_message(self.session, &open.repo);
                } else {
                    open.stop_amend(&mut self.drafts);
                }
            }
            Action::Dialog(d) => self.dialog = Some(d),
            Action::ToggleLines(lines) => {
                if let Some(open) = &mut self.open {
                    open.toggle_lines(&lines);
                }
            }
            Action::IncludeWhole(path) => {
                if let Some(open) = &mut self.open
                    && let Some(i) = open.status.entries.iter().position(|e| e.path == path)
                {
                    open.set_checked(i, true);
                    open.recount();
                }
            }
            Action::SaveSettings => {
                config::save_settings(&self.settings);
                self.request_diff(true);
                self.request_show();
            }
        }
    }

    /// Le dernier commit, si on peut l'annuler sans réécrire ce qui est poussé.
    fn undoable(&self) -> Option<&str> {
        let open = self.open.as_ref()?;
        let calm = self.running.is_none() && open.status.operation == Operation::None && !open.amend;
        let calm = calm && open.scope == Scope::Head;
        open.history.first().filter(|c| calm && c.local_only).map(|c| c.id.as_str())
    }

    fn commit(&mut self) {
        let Some(open) = &self.open else { return };
        let mut entries = Vec::new();
        let mut partial = Vec::new();
        for (e, _) in open.status.entries.iter().zip(&open.checked).filter(|(_, c)| **c) {
            match open.partial.get(&e.path).filter(|s| !s.excluded.is_empty()) {
                Some(sel) => match sel.diff.partial_patch(&sel.excluded) {
                    Some(patch) => partial.push(Partial { entry: e.clone(), patch }),
                    None => {
                        self.set_error(format!("Impossible de ne committer qu'une partie de {}.", e.name).into(), None);
                        return;
                    }
                },
                None => entries.push(e.clone()),
            }
        }
        if open.status.operation.finishable() {
            let unselected = open.status.entries.iter().zip(&open.checked).filter(|(_, c)| !**c).map(|(e, _)| e);
            if let Some(e) = missing_from_merge(unselected) {
                self.set_error(format!("{} en fait partie : coche-le pour terminer {}.", e.name, op_name(open.status.operation)).into(), None);
                return;
            }
        }
        let draft = self.drafts.get(&open.repo.root).cloned().unwrap_or_default();
        let request = CommitRequest {
            all: partial.is_empty() && entries.len() == open.status.entries.len(),
            entries,
            partial,
            summary: draft.summary,
            body: draft.body,
            operation: open.status.operation,
            amend: open.amend,
        };
        self.start(Job::Commit(request));
    }

    fn save_drafts_if_needed(&mut self) {
        if let Some(t) = self.drafts_changed
            && t.elapsed() >= Duration::from_secs(1)
        {
            self.drafts_changed = None;
            // Pendant une modification, le message du dernier commit n'est pas un brouillon.
            let mut drafts = self.drafts.clone();
            if let Some(open) = &self.open
                && open.amend
            {
                match &open.amend_backup {
                    Some(b) => drafts.insert(open.repo.root.clone(), b.clone()),
                    None => drafts.remove(&open.repo.root),
                };
            }
            config::save_drafts(&drafts);
        } else if let Some(t) = self.drafts_changed {
            self.ctx.request_repaint_after(Duration::from_secs(1).saturating_sub(t.elapsed()));
        }
    }

    fn footer(&self, ui: &mut Ui) {
        let p = palette(ui);
        ui.horizontal_centered(|ui| {
            if let Some(n) = &self.notice {
                ui.label(egui::RichText::new(n).small().color(p.green));
            }
            if let Some(open) = &self.open {
                ui.label(egui::RichText::new(widgets::short_path(&open.repo.root)).small().color(p.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = format!("Statut {}, diff {}", widgets::ms(open.status_time), widgets::ms(open.diff_time));
                    ui.label(egui::RichText::new(text).small().color(p.dim)).on_hover_text("Temps réel des derniers appels");
                    if open.watcher.is_none() {
                        ui.label(egui::RichText::new("relecture périodique").small().color(p.dim))
                            .on_hover_text("La surveillance des fichiers n'est pas disponible : le statut est relu toutes les quelques secondes.");
                    }
                });
            }
        });
    }
}

/// Position suivante ou précédente dans une liste de `len` éléments.
fn step(pos: Option<usize>, down: bool, len: usize) -> usize {
    match pos {
        None => 0,
        Some(p) if down => (p + 1).min(len - 1),
        Some(p) => p.saturating_sub(1),
    }
}

impl eframe::App for RapidGit {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dark = ui.visuals().dark_mode;
        if dark != self.dark {
            // Les couleurs de syntaxe dépendent du thème.
            self.dark = dark;
            self.request_diff(true);
            self.request_show();
        }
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
        Panel::top("barre").exact_size(56.0).frame(bar(12, 0)).show(ui, |ui| self.top_bar(ui, &mut actions));
        self.banners(ui, &mut actions);
        let repos_view = self.open.is_none() || self.show_repos;
        if !repos_view {
            Panel::bottom("pied").exact_size(28.0).frame(bar(14, 0)).show(ui, |ui| self.footer(ui));
            Panel::left("changements")
                .default_size(336.0)
                .size_range(280.0..=600.0)
                .resizable(true)
                .frame(Frame::new().fill(p.panel))
                .show(ui, |ui| self.sidebar(ui, &mut actions));
        }
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg)).show(ui, |ui| {
            if repos_view { self.repos_view(ui, &mut actions) } else { self.main_view(ui, &mut actions) }
        });
        self.dialogs(&ctx, &mut actions);

        for action in actions {
            self.apply(action);
        }
        self.save_drafts_if_needed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn app(dir: &Path) -> RapidGit {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "commit.gpgsign", "false"]);
        git(dir, &["config", "core.autocrlf", "false"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
        let ctx = egui::Context::default();
        RapidGit {
            worker: Worker::new(ctx.clone()),
            ctx,
            session: 0,
            opening: false,
            picking: false,
            open: Some(Open::new(Repo::open(dir).unwrap(), None)),
            recents: Vec::new(),
            drafts: HashMap::new(),
            drafts_changed: None,
            running: None,
            error: None,
            notice: None,
            status_pending: false,
            last_status: Instant::now(),
            last_fetch: Instant::now(),
            had_focus: true,
            title: String::new(),
            settings: Settings::default(),
            dark: true,
            show_repos: false,
            overview: HashMap::new(),
            repos_filter: String::new(),
            dialog: None,
            clone: CloneForm::default(),
            pending_delete: None,
            search: Search::default(),
        }
    }

    fn wait(app: &mut RapidGit, done: impl Fn(&RapidGit) -> bool) {
        let start = Instant::now();
        while !done(app) {
            assert!(start.elapsed() < Duration::from_secs(10), "délai dépassé");
            app.handle_events();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn refresh(app: &mut RapidGit) {
        app.refresh(false);
        wait(app, |a| !a.status_pending);
    }

    fn open(app: &RapidGit) -> &Open {
        app.open.as_ref().unwrap()
    }

    fn draft(app: &RapidGit) -> &str {
        app.drafts.get(&open(app).repo.root).map_or("", |d| &d.summary)
    }

    /// Modification du dernier commit en cours, avec un brouillon mis de côté.
    fn amending(dir: &Path) -> RapidGit {
        let mut app = app(dir);
        refresh(&mut app);
        let root = open(&app).repo.root.clone();
        app.drafts.insert(root, Draft { summary: "brouillon".into(), body: String::new() });
        app.apply(Action::Amend(true));
        wait(&mut app, |a| draft(a) == "base");
        app
    }

    #[test]
    fn une_fusion_met_fin_a_la_modification_du_dernier_commit() {
        let t = tempfile::tempdir().unwrap();
        let mut app = amending(t.path());
        std::fs::copy(t.path().join(".git/refs/heads/main"), t.path().join(".git/MERGE_HEAD")).unwrap();
        refresh(&mut app);
        assert_eq!(open(&app).status.operation, Operation::Merge);
        assert!(!open(&app).amend);
        assert_eq!(draft(&app), "brouillon");
    }

    #[test]
    fn un_fetch_automatique_sans_reponse_est_abandonne() {
        let t = tempfile::tempdir().unwrap();
        let mut app = app(t.path());
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        git(t.path(), &["remote", "add", "origin", &format!("git://{}/x", server.local_addr().unwrap())]);
        app.start(Job::AutoFetch);
        let ctx = app.ctx.clone();
        app.poll(&ctx);
        assert!(!app.running.as_ref().unwrap().cancel.is_cancelled());

        app.running.as_mut().unwrap().since = Instant::now().checked_sub(AUTO_FETCH_TIMEOUT).unwrap();
        app.poll(&ctx);
        wait(&mut app, |a| a.running.is_none());
        assert!(app.error.is_none());
    }

    fn commit_shortcut(app: &mut RapidGit) -> bool {
        let ctx = app.ctx.clone();
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        ctx.begin_pass(input);
        let mut actions = Vec::new();
        app.shortcuts(&ctx, &mut actions);
        ctx.end_pass().textures_delta.clear();
        actions.iter().any(|a| matches!(a, Action::Commit))
    }

    #[test]
    fn le_raccourci_ne_committe_que_si_la_zone_de_commit_est_visible() {
        let t = tempfile::tempdir().unwrap();
        let mut app = app(t.path());
        std::fs::write(t.path().join("a"), "1\n").unwrap();
        refresh(&mut app);
        let root = open(&app).repo.root.clone();
        app.drafts.insert(root, Draft { summary: "message".into(), body: String::new() });
        assert!(commit_shortcut(&mut app));

        app.show_repos = true;
        assert!(!commit_shortcut(&mut app));
        app.show_repos = false;
        app.dialog = Some(Dialog::ForcePush);
        assert!(!commit_shortcut(&mut app));
        app.dialog = None;
        app.apply(Action::Tab(Tab::History));
        assert!(!commit_shortcut(&mut app));
    }

    #[test]
    fn changer_de_branche_rend_le_brouillon() {
        let t = tempfile::tempdir().unwrap();
        let mut app = amending(t.path());
        git(t.path(), &["branch", "autre"]);
        app.apply(Action::Switch { name: "autre".into(), remote: false });
        wait(&mut app, |a| a.running.is_none() && !a.status_pending);
        assert_eq!(open(&app).status.branch.as_deref(), Some("autre"));
        assert!(!open(&app).amend);
        assert_eq!(draft(&app), "brouillon");
    }

    /// Fusion en conflit sur `b`, avec `c` fusionné sans conflit et `a` à part.
    fn merging(dir: &Path) -> RapidGit {
        let app = app(dir);
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        let commit = |message: &str| {
            git(dir, &["add", "."]);
            git(dir, &["commit", "-q", "-m", message]);
        };
        write("b", "0\n");
        commit("départ");
        git(dir, &["switch", "-q", "-c", "autre"]);
        write("b", "1\n");
        write("c", "1\n");
        commit("autre");
        git(dir, &["switch", "-q", "main"]);
        write("b", "2\n");
        commit("ici");
        write("a", "1\n");
        let merge = Command::new("git").current_dir(dir).args(["merge", "autre"]).output().unwrap();
        assert!(!merge.status.success());
        app
    }

    #[test]
    fn une_fusion_groupe_les_fichiers_et_attend_les_corrections() {
        let t = tempfile::tempdir().unwrap();
        let mut app = merging(t.path());
        refresh(&mut app);
        let rows = &open(&app).rows;
        assert_eq!(
            rows[..],
            [
                Row::Title(Group::ToFix, 1),
                Row::File(1),
                Row::Title(Group::Merged, 1),
                Row::File(2),
                Row::Title(Group::Other, 1),
                Row::File(0),
            ]
        );
        assert_eq!(open(&app).status.merge_source(), Some("autre"));
        assert!(!app.can_commit());

        std::fs::write(t.path().join("b"), "3\n").unwrap();
        refresh(&mut app);
        assert_eq!(open(&app).rows[0], Row::Title(Group::ToReview, 1));
        assert!(app.can_commit());

        app.apply(Action::Abort);
        wait(&mut app, |a| a.running.is_none() && !a.status_pending);
        assert!(app.error.is_none());
        assert_eq!(open(&app).rows, [Row::File(0)]);
        assert_eq!(std::fs::read_to_string(t.path().join("b")).unwrap(), "2\n");
    }

    #[test]
    fn annuler_le_dernier_commit_rend_son_message() {
        let t = tempfile::tempdir().unwrap();
        let mut app = app(t.path());
        std::fs::write(t.path().join("a"), "1\n").unwrap();
        git(t.path(), &["add", "."]);
        git(t.path(), &["commit", "-q", "-m", "ajout", "-m", "détail"]);
        refresh(&mut app);
        app.apply(Action::Tab(Tab::History));
        wait(&mut app, |a| open(a).history.len() == 2);
        let id = app.undoable().unwrap().to_owned();
        app.apply(Action::UndoCommit(id));
        wait(&mut app, |a| a.running.is_none() && !a.status_pending && open(a).history.len() == 1);
        assert!(app.error.is_none());
        assert_eq!(open(&app).tab, Tab::Changes);
        assert_eq!(open(&app).status.entries.len(), 1);
        assert_eq!(draft(&app), "ajout");
        assert_eq!(app.drafts[&open(&app).repo.root].body, "détail");
    }

    #[test]
    fn un_cherry_pick_en_conflit_se_termine_dans_l_app() {
        let t = tempfile::tempdir().unwrap();
        let mut app = merging(t.path());
        git(t.path(), &["merge", "--abort"]);
        refresh(&mut app);
        app.apply(Action::History(Scope::Branch { name: "autre".into(), remote: false }));
        wait(&mut app, |a| open(a).history_read);
        assert_eq!(open(&app).tab, Tab::History);
        let [commit] = &open(&app).history[..] else { panic!("{:?}", open(&app).history) };
        assert_eq!((commit.summary.as_str(), app.undoable()), ("autre", None));

        app.apply(Action::CherryPick(commit.id.clone()));
        wait(&mut app, |a| a.running.is_none() && !a.status_pending);
        assert_eq!(app.error.as_ref().unwrap().0.kind, ErrorKind::Conflict);
        assert_eq!(open(&app).tab, Tab::Changes);
        assert_eq!(open(&app).status.operation, Operation::CherryPick);
        assert!(!app.can_commit());
        std::fs::write(t.path().join("b"), "3\n").unwrap();
        refresh(&mut app);
        assert!(app.can_commit());
        app.apply(Action::Commit);
        wait(&mut app, |a| a.running.is_none() && !a.status_pending);
        assert!(app.error.is_none());
        assert_eq!(open(&app).rows, [Row::File(0)]);

        app.apply(Action::History(Scope::Head));
        wait(&mut app, |a| open(a).history_read);
        assert_eq!(open(&app).history[0].summary, "autre");
    }

    #[test]
    fn l_onglet_des_stash_suit_leur_nombre() {
        let t = tempfile::tempdir().unwrap();
        let mut app = app(t.path());
        for name in ["a", "b"] {
            std::fs::write(t.path().join(name), "1\n").unwrap();
            git(t.path(), &["stash", "push", "-q", "-u", "-m", name]);
        }
        refresh(&mut app);
        app.apply(Action::Tab(Tab::Stash));
        let title = |a: &RapidGit| {
            let (target, shown) = open(a).shown.as_ref()?;
            let Target::Stash(id) = target else { return None };
            let stash = open(a).stashes.iter().find(|s| &s.id == id)?;
            Some((stash.title.clone(), shown.diff.added))
        };
        wait(&mut app, |a| title(a) == Some(("b".into(), 1)));
        let oldest = open(&app).stashes[1].id.clone();
        app.apply(Action::SelectStash(oldest.clone()));
        wait(&mut app, |a| title(a) == Some(("a".into(), 1)));

        app.apply(Action::StashPop(Some(oldest)));
        wait(&mut app, |a| a.running.is_none() && open(a).stashes.len() == 1);
        assert!(t.path().join("a").exists() && !t.path().join("b").exists());
        let last = open(&app).stashes[0].id.clone();
        app.apply(Action::StashDrop(last));
        wait(&mut app, |a| a.running.is_none() && open(a).stashes.is_empty());
        assert_eq!(open(&app).tab, Tab::Changes);
    }

    #[test]
    fn du_blame_au_commit_entier() {
        let t = tempfile::tempdir().unwrap();
        let mut app = app(t.path());
        for n in ["1", "2"] {
            std::fs::write(t.path().join("f"), format!("{n}\n")).unwrap();
            std::fs::write(t.path().join("g"), format!("{n}\n")).unwrap();
            git(t.path(), &["add", "."]);
            git(t.path(), &["commit", "-q", "-m", n]);
        }
        refresh(&mut app);
        let path = RepoPath(b"f".to_vec());
        app.apply(Action::FileHistory { path: path.clone(), blame: true });
        let files = |a: &RapidGit| open(a).current_diff().map(|d| d.files.len());
        wait(&mut app, |a| open(a).history.len() == 2 && files(a) == Some(0));
        let (target, shown) = open(&app).shown.as_ref().unwrap();
        assert_eq!(*target, Target::Blame(path.clone()));
        let blame = shown.blame.as_ref().unwrap();
        let id = blame.commits[blame.lines[0]].id.clone();
        assert_eq!(id, open(&app).history[0].id);

        app.apply(Action::SelectCommit(id.clone()));
        wait(&mut app, |a| files(a) == Some(1));
        assert_eq!(open(&app).target(), Some(Target::Commit { id: id.clone(), path: Some(path) }));
        app.apply(Action::WholeCommit(id.clone()));
        wait(&mut app, |a| open(a).history.len() == 3 && files(a) == Some(2));
        assert_eq!(open(&app).commit_selected, Some(id));
    }
}
