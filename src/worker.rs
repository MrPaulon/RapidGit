//! Fils de travail : l'interface n'attend jamais git ni le disque.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::diff::Diff;
use crate::git::{Canceller, Entry, Operation, Repo, Result, Status};

pub struct CommitRequest {
    pub entries: Vec<Entry>,
    pub all: bool,
    pub summary: String,
    pub body: String,
    pub operation: Operation,
}

pub enum Job {
    Fetch,
    Pull(Status),
    Push(Status),
    Commit(CommitRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Fetch,
    Pull,
    Push,
    Commit,
}

impl Job {
    pub fn kind(&self) -> JobKind {
        match self {
            Job::Fetch => JobKind::Fetch,
            Job::Pull(_) => JobKind::Pull,
            Job::Push(_) => JobKind::Push,
            Job::Commit(_) => JobKind::Commit,
        }
    }
}

/// `session` change à chaque ouverture de dépôt : une réponse tardive
/// concernant l'ancien dépôt est ainsi reconnue et jetée.
pub enum Event {
    Opened { session: u64, result: Result<Repo> },
    Status { session: u64, result: Result<Status>, took: Duration },
    Diff { session: u64, entry: Entry, result: Result<Diff>, took: Duration },
    JobDone { session: u64, kind: JobKind, result: Result<()> },
    FolderPicked(Option<PathBuf>),
}

struct DiffRequest {
    session: u64,
    repo: Repo,
    entry: Entry,
    unborn: bool,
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

        let (diff_tx, diff_rx) = channel::<DiffRequest>();
        let o = out.clone();
        std::thread::spawn(move || {
            while let Some(r) = latest(&diff_rx) {
                let t = Instant::now();
                let result = r.repo.diff(&r.entry, r.unborn);
                o.send(Event::Diff { session: r.session, entry: r.entry, result, took: t.elapsed() });
            }
        });

        Worker { out, events, status_tx, diff_tx }
    }

    pub fn open(&self, session: u64, path: PathBuf) {
        let out = self.out.clone();
        std::thread::spawn(move || out.send(Event::Opened { session, result: Repo::open(&path) }));
    }

    pub fn status(&self, session: u64, repo: &Repo, write_index: bool) {
        let _ = self.status_tx.send(StatusRequest { session, repo: repo.clone(), write_index });
    }

    pub fn diff(&self, session: u64, repo: &Repo, entry: &Entry, unborn: bool) {
        let _ = self.diff_tx.send(DiffRequest { session, repo: repo.clone(), entry: entry.clone(), unborn });
    }

    pub fn job(&self, session: u64, repo: &Repo, job: Job, cancel: Canceller) {
        let (out, repo) = (self.out.clone(), repo.clone());
        std::thread::spawn(move || {
            let kind = job.kind();
            let result = match job {
                Job::Fetch => repo.fetch(&cancel),
                Job::Pull(status) => repo.pull(&cancel, &status),
                Job::Push(status) => repo.push(&cancel, &status),
                Job::Commit(c) => repo.commit(&c.entries, c.all, &c.summary, &c.body, c.operation),
            };
            out.send(Event::JobDone { session, kind, result });
        });
    }

    pub fn pick_folder(&self) {
        // macOS impose d'ouvrir le sélecteur depuis le fil principal.
        #[cfg(target_os = "macos")]
        self.out.send(Event::FolderPicked(rfd::FileDialog::new().pick_folder()));
        #[cfg(not(target_os = "macos"))]
        {
            let out = self.out.clone();
            std::thread::spawn(move || out.send(Event::FolderPicked(rfd::FileDialog::new().pick_folder())));
        }
    }
}
