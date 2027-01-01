//! Fils de travail : l'interface n'attend jamais git ni le disque.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::conflict::Side;
use crate::diff::Diff;
use crate::forge::{Gh, Host, Method, NewPr, PrDetails, Prs, RemoteRepo, Site};
use crate::git::{self, Blame, Branch, Canceller, Commit, Entry, Fingerprint, GitError, Operation, Partial, Repo, RepoPath, Result, Scope, Stash, Status, Take};
use crate::highlight;

/// Nombre de commits lus pour l'historique.
pub const LOG_LIMIT: usize = 500;

pub struct CommitRequest {
    /// Fichiers pris en entier.
    pub entries: Vec<Entry>,
    /// Fichiers dont seules certaines lignes sont gardées.
    pub partial: Vec<Partial>,
    pub all: bool,
    pub summary: String,
    pub body: String,
    pub operation: Operation,
    pub amend: bool,
}

pub enum Job {
    Fetch,
    /// Fetch discret, sans message en cas d'échec.
    AutoFetch,
    FetchAll(Vec<PathBuf>),
    Clone { url: String, dest: PathBuf },
    Pull(Status),
    Push { status: Status, force: bool },
    Commit(CommitRequest),
    Discard { entries: Vec<Entry>, unborn: bool },
    Switch { name: String, remote: bool },
    CreateBranch { name: String, at: Option<String> },
    CreateTag { name: String, id: String },
    DeleteBranch { name: String, force: bool },
    Stash,
    /// Le stash donné, ou le dernier.
    StashPop(Option<String>),
    StashDrop(String),
    Abort(Operation),
    UndoCommit(String),
    CherryPick(String),
    Revert(String),
    Merge(String),
    CreatePr(NewPr),
    CheckoutPr(u32),
    MergePr { number: u32, method: Method, head: String },
    Resolve { entry: Entry, index: usize, expected: Vec<u8>, side: Side },
    Take { entry: Entry, take: Take },
    Ignore(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Fetch,
    AutoFetch,
    FetchAll,
    Clone,
    Pull,
    Push,
    Commit,
    Discard,
    Switch,
    CreateBranch,
    CreateTag,
    DeleteBranch,
    Stash,
    StashPop,
    StashDrop,
    Abort,
    UndoCommit,
    CherryPick,
    Revert,
    Merge,
    CreatePr,
    CheckoutPr,
    MergePr,
    Resolve,
    Take,
    Ignore,
}

impl JobKind {
    /// Les opérations réseau s'affichent avec un compteur et peuvent s'annuler.
    pub fn network(self) -> bool {
        matches!(
            self,
            JobKind::Fetch
                | JobKind::AutoFetch
                | JobKind::FetchAll
                | JobKind::Clone
                | JobKind::Pull
                | JobKind::Push
                | JobKind::CreatePr
                | JobKind::CheckoutPr
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            JobKind::Fetch | JobKind::AutoFetch => "Fetch",
            JobKind::FetchAll => "Fetch de tous les dépôts",
            JobKind::Clone => "Clonage",
            JobKind::Pull => "Pull",
            JobKind::Push => "Push",
            JobKind::Commit => "Commit",
            JobKind::Discard => "Annulation des changements",
            JobKind::Switch => "Changement de branche",
            JobKind::CreateBranch => "Création de branche",
            JobKind::DeleteBranch => "Suppression de branche",
            JobKind::Stash => "Mise de côté",
            JobKind::StashPop => "Réapplication",
            JobKind::StashDrop => "Suppression",
            JobKind::Abort => "Abandon",
            JobKind::CherryPick => "Cherry-pick",
            JobKind::Revert => "Revert",
            JobKind::CreateTag => "Création du tag",
            JobKind::UndoCommit => "Annulation du commit",
            JobKind::Merge => "Fusion",
            JobKind::CreatePr => "Création de la PR",
            JobKind::CheckoutPr => "Récupération de la PR",
            JobKind::MergePr => "Fusion de la PR",
            JobKind::Resolve => "Résolution du conflit",
            JobKind::Take => "Résolution du fichier",
            JobKind::Ignore => "Ajout au .gitignore",
        }
    }

    pub fn done(self) -> Option<&'static str> {
        Some(match self {
            JobKind::Fetch => "Fetch terminé",
            JobKind::AutoFetch => return None,
            JobKind::FetchAll => "Tous les dépôts sont à jour",
            JobKind::Clone => "Dépôt cloné",
            JobKind::Pull => "Pull terminé",
            JobKind::Push => "Push terminé",
            JobKind::Commit => "Commit créé",
            JobKind::Discard => "Changements annulés",
            JobKind::Switch => "Branche changée",
            JobKind::CreateBranch => "Branche créée",
            JobKind::DeleteBranch => "Branche supprimée",
            JobKind::Stash => "Changements mis de côté",
            JobKind::StashPop => "Changements réappliqués",
            JobKind::StashDrop => "Changements mis de côté supprimés",
            JobKind::Abort => "Opération abandonnée",
            JobKind::CherryPick => "Commit repris dans la branche actuelle",
            JobKind::Revert => "Commit défait par un nouveau commit",
            JobKind::CreateTag => "Tag créé",
            JobKind::UndoCommit => "Commit annulé, ses changements sont conservés",
            JobKind::Merge => "Branche fusionnée",
            JobKind::CreatePr => "PR créée",
            JobKind::CheckoutPr => "Branche de la PR récupérée",
            JobKind::MergePr => "PR fusionnée",
            JobKind::Resolve => "Conflit réglé",
            JobKind::Take => "Fichier remplacé",
            JobKind::Ignore => "Ajouté au .gitignore",
        })
    }
}

impl Job {
    pub fn kind(&self) -> JobKind {
        match self {
            Job::Fetch => JobKind::Fetch,
            Job::AutoFetch => JobKind::AutoFetch,
            Job::FetchAll(_) => JobKind::FetchAll,
            Job::Clone { .. } => JobKind::Clone,
            Job::Pull(_) => JobKind::Pull,
            Job::Push { .. } => JobKind::Push,
            Job::Commit(_) => JobKind::Commit,
            Job::Discard { .. } => JobKind::Discard,
            Job::Switch { .. } => JobKind::Switch,
            Job::CreateBranch { .. } => JobKind::CreateBranch,
            Job::DeleteBranch { .. } => JobKind::DeleteBranch,
            Job::Stash => JobKind::Stash,
            Job::StashPop(_) => JobKind::StashPop,
            Job::StashDrop(_) => JobKind::StashDrop,
            Job::Abort(_) => JobKind::Abort,
            Job::CherryPick(_) => JobKind::CherryPick,
            Job::Revert(_) => JobKind::Revert,
            Job::CreateTag { .. } => JobKind::CreateTag,
            Job::UndoCommit(_) => JobKind::UndoCommit,
            Job::Merge(_) => JobKind::Merge,
            Job::CreatePr(_) => JobKind::CreatePr,
            Job::CheckoutPr(_) => JobKind::CheckoutPr,
            Job::MergePr { .. } => JobKind::MergePr,
            Job::Resolve { .. } => JobKind::Resolve,
            Job::Take { .. } => JobKind::Take,
            Job::Ignore(_) => JobKind::Ignore,
        }
    }
}

/// Pourquoi on choisit un dossier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Open,
    CloneInto,
}

/// `session` change à chaque ouverture de dépôt : une réponse tardive
/// concernant l'ancien dépôt est ainsi reconnue et jetée.
pub enum Event {
    Opened { session: u64, result: Result<Repo> },
    Status { session: u64, result: Result<Status>, took: Duration },
    Diff { session: u64, entry: Entry, result: Result<Diff>, took: Duration },
    JobDone { session: u64, kind: JobKind, result: Result<()> },
    FolderPicked(Pick, Option<PathBuf>),
    /// Dépôts GitHub que l'on peut cloner.
    RemoteRepos(Result<Vec<RemoteRepo>>),
    Branches { session: u64, result: Result<Vec<Branch>> },
    Log { session: u64, scope: Scope, result: Result<Vec<Commit>> },
    Show { session: u64, target: Target, result: Result<Shown> },
    Stashes { session: u64, result: Result<Vec<Stash>> },
    LastMessage { session: u64, result: Result<String> },
    /// Message du commit que l'on vient d'annuler.
    Undone { session: u64, message: String },
    /// Site qui héberge le dépôt et, sur GitHub, ses PR.
    Prs { session: u64, host: Option<Host>, result: Result<Prs> },
    /// Titre et description proposés pour une PR vers `base`.
    PrDraft { session: u64, base: String, result: Result<(String, String)> },
    /// Résumé d'un dépôt récent, pour la vue d'ensemble.
    Overview { path: PathBuf, result: Result<Status> },
}

struct DiffRequest {
    session: u64,
    repo: Repo,
    entry: Entry,
    unborn: bool,
    /// Recalculer même si rien n'a changé sur le disque.
    force: bool,
    /// `Some(sombre)` pour colorer la syntaxe.
    highlight: Option<bool>,
    generation: u64,
}

/// Ce que l'on lit en entier, hors des changements en cours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// `path` : seulement ce fichier, tel qu'il s'appelait alors.
    Commit { id: String, path: Option<RepoPath> },
    Stash(String),
    Blame(RepoPath),
    Pr(u32),
}

#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub message: String,
    pub diff: Diff,
    pub blame: Option<Blame>,
    pub pr: Option<Box<PrDetails>>,
}

impl Shown {
    fn colored(repo: &Repo, target: &Target, highlight: Option<bool>) -> Result<Shown> {
        let mut shown = Shown::read(repo, target)?;
        if let Some(dark) = highlight {
            let name = if let Target::Blame(path) = target { path.display() } else { String::new() };
            highlight::highlight(&mut shown.diff, &name, dark);
        }
        Ok(shown)
    }

    fn read(repo: &Repo, target: &Target) -> Result<Shown> {
        Ok(match target {
            Target::Commit { id, path } => {
                let (message, diff) = match path {
                    Some(path) => repo.show_file(id, path)?,
                    None => repo.show(id)?,
                };
                Shown { message, diff, ..Default::default() }
            }
            Target::Blame(path) => {
                let (diff, blame) = repo.blame(path)?;
                Shown { diff, blame: Some(blame), ..Default::default() }
            }
            Target::Pr(number) => {
                let (pr, diff) = Gh::default().read(repo, *number)?;
                Shown { diff, pr: Some(Box::new(pr)), ..Default::default() }
            }
            Target::Stash(id) => Shown { diff: repo.show_stash(id)?, ..Default::default() },
        })
    }
}

struct ShowRequest {
    session: u64,
    repo: Repo,
    target: Target,
    highlight: Option<bool>,
}

struct StatusRequest {
    session: u64,
    repo: Repo,
    write_index: bool,
}

#[derive(Clone)]
struct Outbox {
    tx: Sender<Event>,
    ctx: egui::Context,
}

impl Outbox {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
}

pub struct Worker {
    out: Outbox,
    pub events: Receiver<Event>,
    status_tx: Sender<StatusRequest>,
    diff_tx: Sender<DiffRequest>,
    show_tx: Sender<ShowRequest>,
    diff_generation: Arc<AtomicU64>,
}

/// Attend une demande puis ne garde que la plus récente.
fn latest<T>(rx: &Receiver<T>) -> Option<T> {
    let first = rx.recv().ok()?;
    Some(rx.try_iter().last().unwrap_or(first))
}

impl Worker {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, events) = channel();
        let out = Outbox { tx, ctx };

        let (status_tx, status_rx) = channel::<StatusRequest>();
        let o = out.clone();
        std::thread::spawn(move || {
            while let Some(r) = latest(&status_rx) {
                let t = Instant::now();
                let result = r.repo.status(r.write_index);
                o.send(Event::Status { session: r.session, result, took: t.elapsed() });
            }
        });

        let diff_generation = Arc::new(AtomicU64::new(0));
        let (diff_tx, diff_rx) = channel::<DiffRequest>();
        let o = out.clone();
        let generation = diff_generation.clone();
        std::thread::spawn(move || {
            // Le dernier diff calculé : inutile de le refaire si rien n'a bougé.
            let mut last: Option<(u64, RepoPath, Fingerprint, Option<bool>)> = None;
            while let Some(r) = latest(&diff_rx) {
                let print = r.repo.fingerprint(&r.entry);
                let key = (r.session, r.entry.path.clone(), print, r.highlight);
                if !r.force && last.as_ref() == Some(&key) {
                    continue;
                }
                let t = Instant::now();
                let mut result = r.repo.diff(&r.entry, r.unborn);
                let took = t.elapsed();
                last = Some(key);
                let Some(dark) = r.highlight else {
                    o.send(Event::Diff { session: r.session, entry: r.entry, result, took });
                    continue;
                };
                // D'abord le diff brut, tout de suite ; la couleur suit.
                if let Ok(diff) = &result {
                    o.send(Event::Diff { session: r.session, entry: r.entry.clone(), result: Ok(diff.clone()), took });
                }
                if generation.load(Ordering::Relaxed) != r.generation {
                    // La demande suivante peut porter sur le même fichier : elle devra le colorer.
                    last = None;
                    continue;
                }
                if let Ok(diff) = &mut result {
                    highlight::highlight(diff, &r.entry.name, dark);
                    if !diff.has_tokens() {
                        continue;
                    }
                }
                o.send(Event::Diff { session: r.session, entry: r.entry, result, took });
            }
        });

        let (show_tx, show_rx) = channel::<ShowRequest>();
        let o = out.clone();
        std::thread::spawn(move || {
            while let Some(r) = latest(&show_rx) {
                let result = Shown::colored(&r.repo, &r.target, r.highlight);
                o.send(Event::Show { session: r.session, target: r.target, result });
            }
        });

        Worker { out, events, status_tx, diff_tx, show_tx, diff_generation }
    }

    fn query(&self, f: impl FnOnce() -> Event + Send + 'static) {
        let out = self.out.clone();
        std::thread::spawn(move || out.send(f()));
    }

    pub fn open(&self, session: u64, path: PathBuf) {
        self.query(move || Event::Opened { session, result: Repo::open(&path) });
    }

    pub fn status(&self, session: u64, repo: &Repo, write_index: bool) {
        let _ = self.status_tx.send(StatusRequest { session, repo: repo.clone(), write_index });
    }

    pub fn diff(&self, session: u64, repo: &Repo, entry: &Entry, unborn: bool, force: bool, highlight: Option<bool>) {
        let generation = self.diff_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.diff_tx.send(DiffRequest {
            session,
            repo: repo.clone(),
            entry: entry.clone(),
            unborn,
            force,
            highlight,
            generation,
        });
    }

    pub fn show(&self, session: u64, repo: &Repo, target: Target, highlight: Option<bool>) {
        if let Target::Pr(_) = target {
            // Le réseau peut être lent : les commits n'attendent pas derrière.
            let repo = repo.clone();
            return self.query(move || Event::Show { session, result: Shown::colored(&repo, &target, highlight), target });
        }
        let _ = self.show_tx.send(ShowRequest { session, repo: repo.clone(), target, highlight });
    }

    pub fn branches(&self, session: u64, repo: &Repo) {
        let repo = repo.clone();
        self.query(move || Event::Branches { session, result: repo.branches() });
    }

    pub fn log(&self, session: u64, repo: &Repo, scope: &Scope) {
        let (repo, scope) = (repo.clone(), scope.clone());
        self.query(move || Event::Log { session, result: repo.log(&scope, LOG_LIMIT), scope });
    }

    pub fn stashes(&self, session: u64, repo: &Repo) {
        let repo = repo.clone();
        self.query(move || Event::Stashes { session, result: repo.stashes() });
    }

    pub fn last_message(&self, session: u64, repo: &Repo) {
        let repo = repo.clone();
        self.query(move || Event::LastMessage { session, result: repo.last_message() });
    }

    pub fn prs(&self, session: u64, repo: &Repo) {
        let repo = repo.clone();
        self.query(move || {
            let host = repo.host();
            let result = match host.as_ref().map(|h| h.site) {
                Some(Site::GitHub) => Gh::default().list(&repo, &Canceller::default()),
                _ => Ok(Prs::default()),
            };
            Event::Prs { session, host, result }
        });
    }

    pub fn pr_draft(&self, session: u64, repo: &Repo, base: String) {
        let repo = repo.clone();
        self.query(move || Event::PrDraft { session, result: repo.describe_pr(&base), base });
    }

    pub fn overview(&self, paths: &[PathBuf]) {
        for path in paths {
            let path = path.clone();
            self.query(move || {
                let result = Repo::open(&path).and_then(|r| r.status(false));
                Event::Overview { path, result }
            });
        }
    }

    pub fn job(&self, session: u64, repo: Option<&Repo>, job: Job, cancel: Canceller) {
        let (out, repo) = (self.out.clone(), repo.cloned());
        std::thread::spawn(move || {
            let kind = job.kind();
            let result = match (job, repo) {
                (Job::FetchAll(paths), _) => fetch_all(&paths, &cancel),
                (Job::Clone { url, dest }, _) => git::clone(&url, &dest, &cancel),
                (_, None) => Err("Aucun dépôt ouvert.".into()),
                (job, Some(repo)) => match job {
                    Job::Fetch | Job::AutoFetch => repo.fetch(&cancel),
                    Job::FetchAll(_) | Job::Clone { .. } => unreachable!(),
                    Job::Pull(status) => repo.pull(&cancel, &status),
                    Job::Push { status, force } => repo.push_ext(&cancel, &status, force),
                    Job::Commit(c) => {
                        repo.commit_ext(&c.entries, &c.partial, c.all, &c.summary, &c.body, c.operation, c.amend)
                    }
                    Job::Discard { entries, unborn } => repo.discard(&entries, unborn),
                    Job::Switch { name, remote } => repo.switch(&name, remote),
                    Job::CreateBranch { name, at } => repo.create_branch(&name, at.as_deref()),
                    Job::CreateTag { name, id } => repo.create_tag(&name, &id),
                    Job::DeleteBranch { name, force } => repo.delete_branch(&name, force),
                    Job::Stash => repo.stash(),
                    Job::StashPop(id) => repo.stash_pop(id.as_deref()),
                    Job::StashDrop(id) => repo.stash_drop(&id),
                    Job::Abort(op) => repo.abort(op),
                    Job::CherryPick(id) => repo.cherry_pick(&id),
                    Job::Revert(id) => repo.revert(&id),
                    Job::UndoCommit(id) => {
                        repo.undo_commit(&id).map(|message| out.send(Event::Undone { session, message }))
                    }
                    Job::Merge(name) => repo.merge(&name),
                    Job::CreatePr(pr) => Gh::default().create(&repo, &pr, &cancel),
                    Job::CheckoutPr(number) => Gh::default().checkout(&repo, number, &cancel),
                    Job::MergePr { number, method, head } => {
                        let merged = Gh::default().merge(&repo, number, method, &head, &cancel);
                        if merged.is_ok() {
                            // Pour voir tout de suite les commits à tirer.
                            let _ = repo.fetch(&cancel);
                        }
                        merged
                    }
                    Job::Resolve { entry, index, expected, side } => repo.resolve(&entry, index, &expected, side),
                    Job::Take { entry, take } => repo.take(&entry, take),
                    Job::Ignore(pattern) => repo.ignore(&pattern),
                },
            };
            out.send(Event::JobDone { session, kind, result });
        });
    }

    pub fn remote_repos(&self, dir: PathBuf) {
        self.query(move || Event::RemoteRepos(Gh::default().repos(&dir, &Canceller::default())));
    }

    pub fn pick_folder(&self, pick: Pick) {
        // macOS impose d'ouvrir le sélecteur depuis le fil principal.
        #[cfg(target_os = "macos")]
        self.out.send(Event::FolderPicked(pick, rfd::FileDialog::new().pick_folder()));
        #[cfg(not(target_os = "macos"))]
        self.query(move || Event::FolderPicked(pick, rfd::FileDialog::new().pick_folder()));
    }
}

/// Fetch de chaque dépôt, l'un après l'autre. Les échecs sont regroupés.
fn fetch_all(paths: &[PathBuf], cancel: &Canceller) -> Result<()> {
    let mut failures = Vec::new();
    for path in paths {
        if cancel.is_cancelled() {
            return Err(GitError::new(crate::git::ErrorKind::Cancelled, "Opération annulée."));
        }
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        if let Err(e) = Repo::open(path).and_then(|r| r.fetch(cancel)) {
            if e.kind == crate::git::ErrorKind::Cancelled {
                return Err(e);
            }
            let first = e.lines().next().unwrap_or_default().to_owned();
            failures.push(format!("{name} : {first}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("Certains dépôts n'ont pas pu être récupérés :\n{}", failures.join("\n")).into())
    }
}
