//! Moteur Git. On pilote le `git` installé plutôt qu'une réimplémentation :
//! identifiants, SSH, hooks, LFS et signature marchent comme dans le terminal.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use crate::conflict::{self, Side};
use crate::diff::{Diff, human_size};
use crate::forge::Host;

/// Ce qui a échoué, pour que l'interface propose la bonne suite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Identifiants HTTPS absents ou refusés.
    Auth,
    /// Clé SSH refusée ou hôte inconnu.
    Ssh,
    /// Le dépôt distant a des commits que l'on n'a pas.
    Rejected,
    Offline,
    /// Des changements locaux seraient écrasés (pull, changement de branche…).
    WouldOverwrite,
    /// L'opération a laissé des conflits à corriger.
    Conflict,
    /// Le dossier du dépôt n'existe pas ou plus.
    Missing,
    /// Branche non fusionnée : `git branch -d` refuse de la supprimer.
    NotMerged,
    /// La signature GPG ou SSH du commit a échoué.
    Signing,
    Cancelled,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitError {
    pub kind: ErrorKind,
    pub message: String,
}

impl GitError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        GitError { kind, message: message.into() }
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GitError {}

impl std::ops::Deref for GitError {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

impl From<String> for GitError {
    fn from(message: String) -> Self {
        GitError::new(ErrorKind::Other, message)
    }
}

impl From<&str> for GitError {
    fn from(message: &str) -> Self {
        GitError::new(ErrorKind::Other, message)
    }
}

impl PartialEq<&str> for GitError {
    fn eq(&self, other: &&str) -> bool {
        self.message == *other
    }
}

pub type Result<T> = std::result::Result<T, GitError>;

/// Au-delà, on n'affiche pas le diff.
const MAX_DIFF_BYTES: u64 = 64 * 1024 * 1024;

/// Chemin relatif au dépôt, en octets bruts (Git n'impose pas l'UTF-8).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoPath(pub Vec<u8>);

impl RepoPath {
    pub fn display(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }

    pub fn to_os(&self) -> OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(self.0.clone())
        }
        #[cfg(not(unix))]
        {
            OsString::from(self.display())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Renamed,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: RepoPath,
    pub name: String,
    /// Ancien chemin, pour un renommage.
    pub orig: Option<RepoPath>,
    pub change: Change,
    pub untracked: bool,
    /// Suppression déjà indexée (`git rm`, `git rm --cached`).
    pub removed_from_index: bool,
    /// L'index diffère du dernier commit.
    pub staged: bool,
    /// Contient encore des marqueurs de conflit (`<<<<<<<`).
    pub unresolved: bool,
}

impl Entry {
    /// Un dossier non suivi qui est lui-même un dépôt Git.
    pub fn nested_repo(&self) -> bool {
        self.path.0.ends_with(b"/")
    }

    /// On peut choisir des lignes : fichier suivi, modifié, en texte.
    pub fn supports_lines(&self) -> bool {
        self.change == Change::Modified && !self.untracked && !self.removed_from_index
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Operation {
    #[default]
    None,
    Merge,
    CherryPick,
    Revert,
    /// Rebase ou série de commits : à terminer dans le terminal.
    Other,
}

impl Operation {
    /// Se termine par un commit de l'index entier, une fois les conflits réglés.
    pub fn finishable(self) -> bool {
        matches!(self, Operation::Merge | Operation::CherryPick | Operation::Revert)
    }
}

/// Les commits que montre l'historique.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// Ceux de la branche actuelle.
    #[default]
    Head,
    /// Ceux d'une autre branche, sans équivalent dans l'actuelle.
    Branch { name: String, remote: bool },
    /// Ceux qui ont touché ce fichier, renommages compris.
    File(RepoPath),
}

/// Qui a écrit chaque ligne d'un fichier.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Blame {
    pub commits: Vec<BlameCommit>,
    /// Pour chaque ligne, son rang dans `commits`.
    pub lines: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlameCommit {
    /// Vide si la ligne n'est pas encore committée.
    pub id: String,
    pub author: String,
    /// Secondes depuis 1970.
    pub time: i64,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// `None` = HEAD détachée.
    pub branch: Option<String>,
    pub unborn: bool,
    pub upstream: Option<String>,
    /// (à pousser, à tirer) ; `None` si la branche distante n'existe pas.
    pub ahead_behind: Option<(u32, u32)>,
    pub entries: Vec<Entry>,
    pub operation: Operation,
    /// Nombre de changements mis de côté (`git stash`).
    pub stashes: usize,
    pub untracked: usize,
    /// Dernier fetch réussi, en secondes depuis 1970.
    pub fetched: Option<i64>,
    /// Pendant une fusion, un cherry-pick ou un revert, le résumé que git a préparé.
    pub merge_summary: Option<String>,
}

impl Status {
    pub fn unresolved(&self) -> usize {
        self.entries.iter().filter(|e| e.unresolved).count()
    }

    /// Ce que l'on fusionne, d'après « Merge branch 'x' of … ».
    pub fn merge_source(&self) -> Option<&str> {
        let summary = self.merge_summary.as_deref().filter(|_| self.operation == Operation::Merge)?;
        let (_, rest) = summary.split_once('\'')?;
        let (name, rest) = rest.split_once('\'')?;
        // Un pull nomme la branche sans son dépôt distant.
        let upstream = self.upstream.as_deref().filter(|u| u.split_once('/').is_some_and(|(_, b)| b == name));
        Some(if rest.starts_with(" of ") { upstream.unwrap_or(name) } else { name })
    }
}

/// Façon de régler un fichier en conflit d'un bloc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Ours,
    Theirs,
    /// Remet les conflits d'origine.
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Nom court : `main`, `origin/main`.
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub upstream: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub short: String,
    pub author: String,
    /// Secondes depuis 1970.
    pub time: i64,
    /// Heure locale : `2026-12-31 23:52`.
    pub date: String,
    pub summary: String,
    /// Absent de toutes les branches distantes.
    pub local_only: bool,
    pub tags: Vec<String>,
    /// Nom du fichier à ce moment-là, dans l'historique d'un fichier.
    pub path: Option<RepoPath>,
}

/// Des changements mis de côté.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    pub id: String,
    /// Secondes depuis 1970.
    pub time: i64,
    pub date: String,
    pub title: String,
}

/// Un fichier à committer en partie : son diff complet et les lignes gardées.
#[derive(Clone, Debug)]
pub struct Partial {
    pub entry: Entry,
    pub patch: Vec<u8>,
}

/// Ce qu'il faut pour savoir si un diff déjà calculé est encore juste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint(Vec<Option<(SystemTime, u64)>>);

/// Ce que l'on ajoute au `.gitignore`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IgnoreKind {
    File,
    Extension,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub root: PathBuf,
    pub git_dir: PathBuf,
}

/// Permet d'interrompre une opération réseau depuis l'interface.
#[derive(Clone, Default)]
pub struct Canceller(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    child: Option<Child>,
}

impl Canceller {
    fn state(&self) -> MutexGuard<'_, CancelState> {
        // Un fil qui a paniqué ne doit pas empêcher d'annuler.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn cancel(&self) {
        let mut state = self.state();
        state.cancelled = true;
        if let Some(child) = &mut state.child {
            kill_tree(child);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state().cancelled
    }
}

/// `git pull` lance `git fetch`, qui lance ssh ou https : tuer le seul parent
/// laisserait le transfert continuer.
fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    let _ = Command::new("kill").args(["-TERM", "--", &format!("-{}", child.id())]).status();
    #[cfg(windows)]
    let _ = {
        use std::os::windows::process::CommandExt;
        Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
    };
    let _ = child.kill();
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn command(dir: &Path) -> Command {
    tool("git".as_ref(), dir)
}

pub(crate) fn tool(program: &OsStr, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir)
        // Un chemin nommé « *.rs » ou « :x » doit être pris au pied de la lettre.
        .env("GIT_LITERAL_PATHSPECS", "1")
        // Pas de terminal : mieux vaut une erreur claire qu'un blocage.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        // Messages d'erreur en anglais, pour pouvoir les reconnaître.
        .env("LANGUAGE", "en")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        cmd.env_remove(var);
    }
    #[cfg(target_os = "macos")]
    {
        // Une app lancée depuis le Finder n'a pas Homebrew dans son PATH.
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn spawn_error(e: std::io::Error) -> GitError {
    if e.kind() == std::io::ErrorKind::NotFound {
        "Git est introuvable. Installe-le depuis https://git-scm.com puis relance l'application.".into()
    } else {
        format!("Impossible de lancer git : {e}").into()
    }
}

/// Le stderr de git, sans les lignes de progression.
fn clean_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text
        .lines()
        .filter_map(|l| l.rsplit('\r').find(|s| !s.trim().is_empty()))
        .collect();
    lines.join("\n").trim().to_owned()
}

/// Exécute la commande, en lui envoyant éventuellement `input` sur stdin.
fn run(cmd: Command, input: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let out = output(cmd, input)?;
    if out.status.success() { Ok(out.stdout) } else { Err(failure(&out)) }
}

fn output(mut cmd: Command, input: Option<Vec<u8>>) -> Result<Output> {
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(spawn_error)?;
    let writer = input.zip(child.stdin.take()).map(|(data, mut stdin)| {
        // Fil séparé : git peut écrire avant d'avoir tout lu.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        })
    });
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if let Some(w) = writer {
        let _ = w.join();
    }
    Ok(out)
}

fn failure(out: &Output) -> GitError {
    let mut message = clean_stderr(&out.stderr);
    if message.is_empty() {
        message = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    if message.is_empty() {
        message = format!("git a échoué ({})", out.status);
    }
    message.into()
}

/// Lit la sortie de `cmd` sans dépasser [`MAX_DIFF_BYTES`] ; `None` si c'est trop.
fn read_limited(mut cmd: Command) -> Result<Option<Vec<u8>>> {
    cmd.stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(spawn_error)?;
    let mut out = Vec::new();
    let stdout = child.stdout.take().expect("stdout redirigé");
    let read = stdout.take(MAX_DIFF_BYTES + 1).read_to_end(&mut out);
    let too_big = out.len() as u64 > MAX_DIFF_BYTES;
    if too_big {
        let _ = child.kill();
    }
    let exit = child.wait().map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if too_big {
        return Ok(None);
    }
    if !exit.success() {
        return Err("git a échoué en lisant les différences.".into());
    }
    Ok(Some(out))
}

fn trimmed(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']).to_owned()
}

const FROM_STDIN: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

/// Nom de dossier que prendra un clone de `url`.
pub fn clone_name(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let name = url.rsplit(['/', ':', '\\']).next()?;
    folder_name(name).then(|| name.to_owned())
}

/// Un seul dossier, sans chemin.
pub fn folder_name(name: &str) -> bool {
    !name.trim().is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// Clone `url` dans `dest`, qui ne doit pas exister. En cas d'échec ou
/// d'annulation, il n'en reste rien.
pub fn clone(url: &str, dest: &Path, cancel: &Canceller) -> Result<()> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('-') {
        return Err("Cette adresse de dépôt n'est pas valide.".into());
    }
    std::fs::create_dir(dest).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("{} existe déjà : choisis un autre nom.", dest.display()),
        _ => format!("Impossible de créer {} : {e}", dest.display()),
    })?;
    let mut cmd = command(dest);
    cmd.args(["clone", "--", url, "."]);
    let result = run_network(cmd, cancel).and_then(|done| {
        if done.success { Ok(()) } else { Err(explain_network_error(&done.err)) }
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    result
}

impl Repo {
    /// Ouvre le dépôt qui contient `path`.
    pub fn open(path: &Path) -> Result<Repo> {
        if !path.is_dir() {
            return Err(GitError::new(ErrorKind::Missing, format!("Ce dossier n'existe pas : {}", path.display())));
        }
        let mut cmd = command(path);
        cmd.args(["rev-parse", "--show-toplevel"]);
        let root = run(cmd, None).map_err(|e| -> GitError {
            if e.contains("not a git repository") {
                format!("{} n'est pas un dépôt Git.", path.display()).into()
            } else if e.contains("must be run in a work tree") {
                "C'est un dépôt « bare », sans fichiers de travail.".into()
            } else {
                e
            }
        })?;
        let root = PathBuf::from(trimmed(root));
        let mut cmd = command(&root);
        cmd.args(["rev-parse", "--absolute-git-dir"]);
        let git_dir = PathBuf::from(trimmed(run(cmd, None)?));
        Ok(Repo { root, git_dir })
    }

    fn git<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        let mut cmd = command(&self.root);
        cmd.args(args);
        cmd
    }

    fn config(&self, key: &str) -> Option<String> {
        run(self.git(&["config", "--get", key]), None).ok().map(trimmed)
    }

    fn has_head(&self) -> bool {
        run(self.git(&["rev-parse", "--quiet", "--verify", "HEAD"]), None).is_ok()
    }

    /// `write_index` laisse git mémoriser les dates de fichiers relues, ce qui
    /// accélère les appels suivants. À éviter en arrière-plan : le verrou
    /// pourrait gêner une commande lancée au même moment dans un terminal.
    pub fn status(&self, write_index: bool) -> Result<Status> {
        let mut cmd = self.git(&["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"]);
        if !write_index {
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        }
        let mut status = parse_status(&run(cmd, None)?);
        status.operation = self.operation();
        // Une ligne par stash dans son journal : pas besoin de lancer git.
        status.stashes = std::fs::read(self.git_dir.join("logs/refs/stash"))
            .map(|b| b.split(|&c| c == b'\n').filter(|l| !l.is_empty()).count())
            .unwrap_or(0);
        status.fetched = self.last_fetch();
        if status.operation.finishable() {
            status.merge_summary = self.prepared_message().lines().next().map(str::to_owned);
        }
        for entry in status.entries.iter_mut().filter(|e| e.change == Change::Conflicted) {
            entry.unresolved = self.has_conflict_markers(entry);
        }
        Ok(status)
    }

    fn operation(&self) -> Operation {
        let has = |name: &str| self.git_dir.join(name).exists();
        if has("MERGE_HEAD") {
            Operation::Merge
        } else if ["rebase-merge", "rebase-apply", "sequencer"].iter().any(|n| has(n)) {
            Operation::Other
        } else if has("CHERRY_PICK_HEAD") {
            Operation::CherryPick
        } else if has("REVERT_HEAD") {
            Operation::Revert
        } else {
            Operation::None
        }
    }

    /// Message préparé par git, sans la liste des conflits qu'il y ajoute en commentaire.
    fn prepared_message(&self) -> String {
        let message = std::fs::read(self.git_dir.join("MERGE_MSG")).unwrap_or_default();
        let message = String::from_utf8_lossy(&message).replace("\r\n", "\n");
        let end = message.find("\n# Conflicts:\n").unwrap_or(message.len());
        message[..end].trim().to_owned()
    }

    /// Git vide `FETCH_HEAD` au début d'un fetch : vide, le dernier a échoué.
    fn last_fetch(&self) -> Option<i64> {
        let meta = std::fs::metadata(self.git_dir.join("FETCH_HEAD")).ok().filter(|m| m.len() > 0)?;
        let since = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        Some(since.as_secs() as i64)
    }

    /// Change dès que le diff de `entry` peut changer : le fichier, l'index ou HEAD.
    pub fn fingerprint(&self, entry: &Entry) -> Fingerprint {
        let stamp = |p: PathBuf| std::fs::symlink_metadata(p).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut v = vec![
            stamp(self.root.join(entry.path.to_os())),
            stamp(self.git_dir.join("index")),
            stamp(self.git_dir.join("logs/HEAD")),
            stamp(self.git_dir.join("HEAD")),
        ];
        if let Some(orig) = &entry.orig {
            v.push(stamp(self.root.join(orig.to_os())));
        }
        Fingerprint(v)
    }

    /// Différence entre le dernier commit et le fichier sur le disque.
    pub fn diff(&self, entry: &Entry, unborn: bool) -> Result<Diff> {
        if entry.nested_repo() {
            return Ok(Diff::message("Ce dossier contient un autre dépôt Git."));
        }
        let disk = self.root.join(entry.path.to_os());
        let meta = std::fs::symlink_metadata(&disk).ok();
        if let Some(m) = meta.as_ref().filter(|m| m.is_file() && m.len() > MAX_DIFF_BYTES) {
            return Ok(Diff::message(format!("Fichier trop gros pour être affiché ({}).", human_size(m.len()))));
        }
        if entry.untracked || unborn {
            // Lecture directe : pas besoin de lancer git.
            return match meta {
                None => Ok(Diff::message("Le fichier n'existe plus.")),
                Some(m) if m.is_symlink() => {
                    let target = std::fs::read_link(&disk).map_err(|e| e.to_string())?;
                    Ok(Diff::message(format!("Lien symbolique → {}", target.display())))
                }
                Some(_) => std::fs::read(&disk)
                    .map(|b| Diff::from_new_file(&b))
                    .map_err(|e| format!("Lecture impossible : {e}").into()),
            };
        }
        if entry.unresolved
            && let Ok(bytes) = std::fs::read(&disk)
            && let Some(diff) = Diff::from_conflicts(&bytes)
        {
            return Ok(diff);
        }
        let mut cmd = self.git(&["diff", "HEAD", "--no-color", "--no-ext-diff", "--submodule=short", "-M", "--"]);
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
        if let Some(orig) = &entry.orig {
            cmd.arg(orig.to_os());
        }
        cmd.arg(entry.path.to_os());
        match read_limited(cmd)? {
            Some(out) => Ok(Diff::parse(&out)),
            None => Ok(Diff::message("Diff trop gros pour être affiché.")),
        }
    }

    /// Crée un commit avec `selected`. `all` indique que la sélection couvre
    /// tous les changements. Pendant une fusion, un cherry-pick ou un revert,
    /// c'est l'index entier qui est
    /// committé : voir [`missing_from_merge`].
    pub fn commit(&self, selected: &[Entry], all: bool, summary: &str, body: &str, op: Operation) -> Result<()> {
        self.commit_ext(selected, &[], all, summary, body, op, false)
    }

    /// Comme [`Repo::commit`], avec en plus des fichiers pris en partie
    /// (`partial`) et la possibilité de modifier le dernier commit.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_ext(
        &self,
        selected: &[Entry],
        partial: &[Partial],
        all: bool,
        summary: &str,
        body: &str,
        op: Operation,
        amend: bool,
    ) -> Result<()> {
        if op == Operation::Other {
            return Err("Un rebase ou une série de commits est en cours : termine-le dans le terminal.".into());
        }
        if amend && op.finishable() {
            return Err("Termine d'abord l'opération en cours pour modifier le dernier commit.".into());
        }
        if !partial.is_empty() && op.finishable() {
            return Err("Pendant cette opération, les fichiers se committent en entier.".into());
        }
        for entry in selected.iter().filter(|e| e.change == Change::Conflicted) {
            if self.has_conflict_markers(entry) {
                return Err(format!("{} contient encore des marqueurs de conflit (<<<<<<<).", entry.name).into());
            }
        }

        let mut message: Vec<OsString> = Vec::new();
        if amend {
            message.push("--amend".into());
        }
        if op.finishable() && summary.trim().is_empty() {
            message.push(match self.prepared_message() {
                prepared if prepared.is_empty() => "--no-edit".into(),
                prepared => format!("--message={prepared}").into(),
            });
        } else {
            message.push(format!("--message={}", summary.trim()).into());
            if !body.trim().is_empty() {
                message.push(format!("--message={}", body.trim()).into());
            }
        }

        if !partial.is_empty() {
            return self.commit_with_temp_index(selected, partial, &message).map_err(explain_commit_error);
        }

        if all || op.finishable() {
            // Les chemins sont nommés un par un : un fichier créé depuis
            // l'affichage ne se glisse pas dans le commit. Ceux déjà retirés
            // de l'index n'ont plus rien à y mettre.
            let paths = nul_list(selected.iter().filter(|e| !e.removed_from_index).map(|e| &e.path));
            if !paths.is_empty() {
                let mut add = self.git(&["add", "--all"]);
                add.args(FROM_STDIN);
                run(add, Some(paths))?;
            }
            let mut cmd = self.git(&["commit", "--quiet"]);
            cmd.args(&message);
            return run(cmd, None).map(drop).map_err(explain_commit_error);
        }

        if selected.is_empty() {
            if !amend {
                return Err("Aucun fichier choisi.".into());
            }
            // Seul le message change.
            let mut cmd = self.git(&["commit", "--quiet", "--only"]);
            cmd.args(&message);
            return run(cmd, None).map(drop).map_err(explain_commit_error);
        }

        // `commit --only` relit le fichier sur le disque : il annulerait un
        // `git rm --cached` au lieu de l'enregistrer.
        if let Some(e) = selected
            .iter()
            .find(|e| e.removed_from_index && std::fs::symlink_metadata(self.root.join(e.path.to_os())).is_ok())
        {
            return Err(format!(
                "{} est retiré du suivi mais existe encore sur le disque : ce cas demande de committer tous les fichiers ensemble.",
                e.name
            )
            .into());
        }

        // Sélection partielle : `--only` laisse intact ce qui était déjà
        // indexé pour les autres fichiers. Les nouveaux doivent être annoncés.
        let untracked = nul_list(selected.iter().filter(|e| e.untracked).map(|e| &e.path));
        if !untracked.is_empty() {
            let mut add = self.git(&["add", "--intent-to-add"]);
            add.args(FROM_STDIN);
            run(add, Some(untracked.clone()))?;
        }
        let paths = nul_list(selected.iter().flat_map(|e| e.orig.iter().chain([&e.path])));
        let mut cmd = self.git(&["commit", "--quiet", "--only"]);
        cmd.args(&message).args(FROM_STDIN);
        let result = run(cmd, Some(paths)).map(drop);
        if result.is_err() && !untracked.is_empty() {
            // Échec (hook, identité manquante…) : on remet l'index comme avant.
            let mut undo = self.git(&["rm", "--cached", "--quiet", "--force", "--ignore-unmatch"]);
            undo.args(FROM_STDIN);
            let _ = run(undo, Some(untracked));
        }
        result.map_err(explain_commit_error)
    }

    /// Commit construit dans un index temporaire, comme le fait `git commit
    /// --only` : on part de HEAD, on y met les fichiers entiers puis les
    /// lignes choisies, et l'index réel n'est touché qu'après le commit.
    fn commit_with_temp_index(&self, selected: &[Entry], partial: &[Partial], message: &[OsString]) -> Result<()> {
        let index = self.git_dir.join("rapidgit-index");
        let _ = std::fs::remove_file(&index);
        let with_index = |args: &[&str]| {
            let mut cmd = self.git(args);
            cmd.env("GIT_INDEX_FILE", &index);
            cmd
        };
        let result = (|| {
            if self.has_head() {
                run(with_index(&["read-tree", "HEAD"]), None)?;
            }
            let (gone, kept): (Vec<&Entry>, Vec<&Entry>) = selected.iter().partition(|e| {
                e.removed_from_index && std::fs::symlink_metadata(self.root.join(e.path.to_os())).is_ok()
            });
            let paths = nul_list(kept.iter().flat_map(|e| e.orig.iter().chain([&e.path])));
            if !paths.is_empty() {
                let mut add = with_index(&["add", "--all"]);
                add.args(FROM_STDIN);
                run(add, Some(paths))?;
            }
            let gone = nul_list(gone.iter().map(|e| &e.path));
            if !gone.is_empty() {
                let mut rm = with_index(&["rm", "--cached", "--quiet", "--ignore-unmatch"]);
                rm.args(FROM_STDIN);
                run(rm, Some(gone))?;
            }
            let patch: Vec<u8> = partial.iter().flat_map(|p| p.patch.iter().copied()).collect();
            run(with_index(&["apply", "--cached", "--whitespace=nowarn", "-"]), Some(patch))
                .map_err(|e| format!("Les lignes choisies ne s'appliquent plus : rafraîchis (F5) et recommence.\n\n{e}"))?;
            let mut cmd = with_index(&["commit", "--quiet"]);
            cmd.args(message);
            run(cmd, None)
        })();
        let _ = std::fs::remove_file(&index);
        result?;
        // L'index réel suit le nouveau commit pour ces chemins, et pour eux seuls.
        let paths = nul_list(
            selected.iter().chain(partial.iter().map(|p| &p.entry)).flat_map(|e| e.orig.iter().chain([&e.path])),
        );
        let mut reset = self.git(&["reset", "--quiet"]);
        reset.args(FROM_STDIN);
        run(reset, Some(paths)).map(drop)
    }

    fn has_conflict_markers(&self, entry: &Entry) -> bool {
        std::fs::read(self.root.join(entry.path.to_os()))
            .is_ok_and(|b| b.split(|&c| c == b'\n').any(|l| l.starts_with(b"<<<<<<< ")))
    }

    /// Message complet du dernier commit (pour le modifier).
    pub fn last_message(&self) -> Result<String> {
        Ok(trimmed(run(self.git(&["log", "-1", "--format=%B"]), None)?))
    }

    /// Annule le dernier commit, s'il est bien `id`, en gardant ses changements
    /// indexés. Renvoie son message.
    pub fn undo_commit(&self, id: &str) -> Result<String> {
        let line = trimmed(run(self.git(&["rev-list", "--parents", "-n1", "HEAD"]), None)?);
        let commits: Vec<&str> = line.split(' ').collect();
        if commits[0] != id {
            return Err("Un autre commit a été créé depuis : rafraîchis (F5) et recommence.".into());
        }
        let message = self.last_message()?;
        match commits[1..] {
            [] => run(self.git(&["update-ref", "-d", "HEAD", id]), None)?,
            [parent] => run(self.git(&["reset", "--soft", parent]), None)?,
            _ => return Err("Le dernier commit est une fusion : l'annuler ici perdrait le lien avec l'autre branche.".into()),
        };
        Ok(message)
    }

    /// Remet les fichiers dans l'état du dernier commit. Les fichiers nouveaux
    /// sont supprimés du disque.
    pub fn discard(&self, entries: &[Entry], unborn: bool) -> Result<()> {
        if let Some(e) = entries.iter().find(|e| e.nested_repo()) {
            return Err(format!("{} est un autre dépôt Git : supprime-le toi-même si besoin.", e.name).into());
        }
        let (new, tracked): (Vec<&Entry>, Vec<&Entry>) = entries.iter().partition(|e| e.untracked || unborn);
        if !tracked.is_empty() {
            let mut cmd = self.git(&["restore", "--source=HEAD", "--staged", "--worktree"]);
            cmd.args(FROM_STDIN);
            run(cmd, Some(nul_list(tracked.iter().flat_map(|e| e.orig.iter().chain([&e.path])))))?;
        }
        if unborn {
            let staged = nul_list(new.iter().filter(|e| !e.untracked).map(|e| &e.path));
            if !staged.is_empty() {
                let mut cmd = self.git(&["rm", "--cached", "--quiet", "--force", "--ignore-unmatch"]);
                cmd.args(FROM_STDIN);
                run(cmd, Some(staged))?;
            }
        }
        for e in new {
            let path = self.root.join(e.path.to_os());
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(format!("Impossible de supprimer {} : {err}", e.name).into()),
            }
        }
        Ok(())
    }

    /// Ajoute un motif au `.gitignore` racine.
    pub fn ignore(&self, pattern: &str) -> Result<()> {
        let file = self.root.join(".gitignore");
        let mut text = std::fs::read(&file).unwrap_or_default();
        if text.split(|&c| c == b'\n').any(|l| l.strip_suffix(b"\r").unwrap_or(l) == pattern.as_bytes()) {
            return Ok(());
        }
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.extend_from_slice(pattern.as_bytes());
        text.push(b'\n');
        std::fs::write(&file, text).map_err(|e| format!("Impossible d'écrire .gitignore : {e}").into())
    }

    // ----------------------------------------------------------- branches

    pub fn branches(&self) -> Result<Vec<Branch>> {
        let out = run(
            self.git(&[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(HEAD)%00%(refname)%00%(refname:short)%00%(upstream:short)%00%(symref)",
                "refs/heads",
                "refs/remotes",
            ]),
            None,
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut branches = Vec::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\0').collect();
            let [head, full, short, upstream, symref] = f[..] else { continue };
            if !symref.is_empty() {
                continue; // origin/HEAD
            }
            branches.push(Branch {
                name: short.to_owned(),
                remote: full.starts_with("refs/remotes/"),
                current: head == "*",
                upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
            });
        }
        Ok(branches)
    }

    /// Passe sur `name`. Une branche distante crée la branche locale qui la suit.
    pub fn switch(&self, name: &str, remote: bool) -> Result<()> {
        let args: &[&str] = if remote { &["switch", "--quiet", "--track", name] } else { &["switch", "--quiet", name] };
        run(self.git(args), None).map(drop).map_err(explain_local_error)
    }

    /// Crée une branche à partir du commit `at`, ou de l'actuel, et y passe.
    pub fn create_branch(&self, name: &str, at: Option<&str>) -> Result<()> {
        let name = name.trim();
        if run(self.git(&["check-ref-format", "--branch", name]), None).is_err() {
            return Err(format!("« {name} » n'est pas un nom de branche valide.").into());
        }
        let mut cmd = self.git(&["switch", "--quiet", "--no-track", "-c", name]);
        cmd.args(at);
        run(cmd, None).map(drop).map_err(explain_local_error)
    }

    pub fn create_tag(&self, name: &str, id: &str) -> Result<()> {
        let name = name.trim();
        let full = format!("refs/tags/{name}");
        if name.starts_with('-') || run(self.git(&["check-ref-format", &full]), None).is_err() {
            return Err(format!("« {name} » n'est pas un nom de tag valide.").into());
        }
        run(self.git(&["tag", "--no-sign", name, id]), None).map(drop).map_err(|e| {
            if e.contains("already exists") { hinted(ErrorKind::Other, "Un tag de ce nom existe déjà.", &e) } else { e }
        })
    }

    pub fn delete_branch(&self, name: &str, force: bool) -> Result<()> {
        run(self.git(&["branch", if force { "-D" } else { "-d" }, name]), None).map(drop).map_err(|e| {
            if e.contains("not fully merged") {
                GitError::new(
                    ErrorKind::NotMerged,
                    format!("La branche {name} contient des commits qui ne sont nulle part ailleurs. Les supprimer les perdrait."),
                )
            } else {
                e
            }
        })
    }

    // ----------------------------------------------------------- historique

    pub fn log(&self, scope: &Scope, limit: usize) -> Result<Vec<Commit>> {
        if !self.has_head() {
            return Ok(Vec::new());
        }
        let mut cmd = self.git(&[
            "log",
            "-z",
            &format!("-n{limit}"),
            "--date=format-local:%Y-%m-%d %H:%M",
            "--format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%ad%x1f%D%x1f%s",
        ]);
        match scope {
            Scope::Head => {}
            Scope::Branch { name, remote } => {
                let kind = if *remote { "remotes" } else { "heads" };
                cmd.args(["--right-only", "--cherry-pick", &format!("HEAD...refs/{kind}/{name}"), "--"]);
            }
            Scope::File(path) => {
                cmd.args(["--follow", "--name-only", "--"]).arg(path.to_os());
            }
        }
        let out = run(cmd, None)?;
        // Les commits qu'aucune branche distante ne contient encore.
        let local: HashSet<String> = run(self.git(&["rev-list", "HEAD", "--not", "--remotes"]), None)
            .map(|o| String::from_utf8_lossy(&o).lines().map(str::to_owned).collect())
            .unwrap_or_default();
        Ok(out
            .split(|&b| b == 0x1e)
            .filter_map(|rec| {
                // Le commit, puis les noms de fichiers s'ils sont demandés.
                let mut parts = rec.split(|&b| b == 0);
                let text = String::from_utf8_lossy(parts.next()?);
                let path = parts.next().map(|p| p.strip_prefix(b"\n").unwrap_or(p)).filter(|p| !p.is_empty());
                let f: Vec<&str> = text.split('\x1f').collect();
                let [id, short, author, time, date, refs, summary] = f[..] else { return None };
                let tag = |r: &str| Some(r.strip_prefix("tag: ")?.trim_start_matches("refs/tags/").to_owned());
                Some(Commit {
                    local_only: local.contains(id),
                    tags: refs.split(", ").filter_map(tag).collect(),
                    id: id.to_owned(),
                    short: short.to_owned(),
                    author: author.to_owned(),
                    time: time.parse().unwrap_or(0),
                    date: date.to_owned(),
                    summary: summary.to_owned(),
                    path: path.map(|p| RepoPath(p.to_vec())),
                })
            })
            .collect())
    }

    /// Le fichier sur le disque, ou celui du dernier commit s'il n'y est plus.
    pub fn blame(&self, path: &RepoPath) -> Result<(Diff, Blame)> {
        let mut cmd = self.git(&["blame", "--porcelain"]);
        if !self.root.join(path.to_os()).is_file() {
            cmd.arg("HEAD");
        }
        cmd.arg("--").arg(path.to_os());
        let out = match output(cmd, None)? {
            out if !out.status.success() => return Err(failure(&out)),
            out if out.stdout.len() as u64 > MAX_DIFF_BYTES => {
                return Ok((Diff::message("Fichier trop gros pour être affiché."), Blame::default()));
            }
            out => out.stdout,
        };
        let (text, blame) = parse_blame(&out);
        Ok((Diff::from_file(&text), blame))
    }

    /// Message d'un commit et ce qu'il change dans un seul fichier, qui s'appelle
    /// alors `path`.
    pub fn show_file(&self, id: &str, path: &RepoPath) -> Result<(String, Diff)> {
        let mut cmd = self.git(&["-c", "core.quotepath=off", "log", "-1", "-p", "-m", "--first-parent", "--follow"]);
        cmd.args(["--no-color", "--no-ext-diff", "--format=%B%x00", id, "--"]).arg(path.to_os());
        self.read_commit(cmd)
    }

    /// Message et diff d'un commit (par rapport à son premier parent).
    pub fn show(&self, id: &str) -> Result<(String, Diff)> {
        let cmd = self.git(&[
            "-c",
            "core.quotepath=off",
            "show",
            "--no-color",
            "--no-ext-diff",
            "-M",
            "-m",
            "--first-parent",
            "--format=%B%x00",
            id,
            "--",
        ]);
        self.read_commit(cmd)
    }

    fn read_commit(&self, cmd: Command) -> Result<(String, Diff)> {
        let Some(out) = read_limited(cmd)? else {
            return Ok((String::new(), Diff::message("Commit trop gros pour être affiché.")));
        };
        let split = out.iter().position(|&b| b == 0).unwrap_or(0);
        let message = String::from_utf8_lossy(&out[..split]).trim().to_owned();
        let diff = Diff::parse_multi(out.get(split + 1..).unwrap_or_default());
        Ok((message, diff))
    }

    /// Fusionne la branche `name` (locale ou distante) dans la branche actuelle.
    pub fn merge(&self, name: &str) -> Result<()> {
        if output(self.git(&["merge-base", "--is-ancestor", name, "HEAD"]), None)?.status.success() {
            return Err(format!("Rien à fusionner : la branche actuelle contient déjà tous les commits de {name}.").into());
        }
        let out = output(self.git(&["merge", "--no-edit", name]), None)?;
        if out.status.success() {
            return Ok(());
        }
        if String::from_utf8_lossy(&out.stdout).contains("CONFLICT") {
            return Err(GitError::new(
                ErrorKind::Conflict,
                format!("La fusion de {name} a créé des conflits. Corrige les fichiers marqués « ! », puis committe la fusion."),
            ));
        }
        Err(explain_local_error(failure(&out)))
    }

    /// Règle le conflit `index` du fichier, si son texte est toujours `expected`.
    pub fn resolve(&self, entry: &Entry, index: usize, expected: &[u8], side: Side) -> Result<()> {
        let disk = self.root.join(entry.path.to_os());
        let bytes = std::fs::read(&disk).map_err(|e| format!("Lecture impossible : {e}"))?;
        let Some(resolved) = conflict::resolve(&bytes, index, expected, side) else {
            return Err(format!("{} a changé entre-temps : relis le conflit et recommence.", entry.name).into());
        };
        std::fs::write(&disk, resolved).map_err(|e| format!("Écriture impossible : {e}").into())
    }

    /// Règle un fichier en conflit d'un bloc.
    pub fn take(&self, entry: &Entry, take: Take) -> Result<()> {
        let path = entry.path.to_os();
        let (option, stage) = match take {
            Take::Ours => ("--ours", " 2\t"),
            Take::Theirs => ("--theirs", " 3\t"),
            Take::Restart => ("--merge", ""),
        };
        let mut list = self.git(&["ls-files", "--unmerged", "-z", "--"]);
        list.arg(&path);
        let stages = String::from_utf8_lossy(&run(list, None)?).into_owned();
        if stages.is_empty() {
            return Err(format!("{} n'est plus en conflit.", entry.name).into());
        }
        let mut cmd = if stages.contains(stage) {
            self.git(&["checkout", "--quiet", option, "--"])
        } else {
            // Ce côté a supprimé le fichier.
            self.git(&["rm", "--quiet", "--force", "--"])
        };
        cmd.arg(&path);
        run(cmd, None).map(drop).map_err(|e| {
            if e.contains("does not have all necessary versions") || e.contains("does not have all three versions") {
                hinted(ErrorKind::Other, "Un des côtés a supprimé ce fichier : garde l'une des deux versions.", &e)
            } else {
                e
            }
        })
    }

    /// Revient à l'état d'avant l'opération. Les changements qui n'en font pas
    /// partie restent en place.
    pub fn abort(&self, op: Operation) -> Result<()> {
        let name = match op {
            Operation::Merge => "merge",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
            Operation::None | Operation::Other => return Err("Rien à abandonner ici.".into()),
        };
        run(self.git(&[name, "--abort"]), None).map(drop)
    }

    /// Applique les changements du commit `id` à la branche actuelle.
    pub fn cherry_pick(&self, id: &str) -> Result<()> {
        self.replay(Operation::CherryPick, id)
    }

    /// Crée un commit qui défait le commit `id`.
    pub fn revert(&self, id: &str) -> Result<()> {
        self.replay(Operation::Revert, id)
    }

    fn replay(&self, op: Operation, id: &str) -> Result<()> {
        if self.operation() != Operation::None {
            return Err("Termine d'abord l'opération en cours.".into());
        }
        let (args, name): (&[&str], _) = match op {
            Operation::CherryPick => (&["cherry-pick"], "cherry-pick"),
            _ => (&["revert", "--no-edit"], "revert"),
        };
        let parents = trimmed(run(self.git(&["rev-list", "--parents", "-n1", id]), None)?);
        let mut cmd = self.git(args);
        if parents.split(' ').count() > 2 {
            // Une fusion se rejoue par rapport à la branche qui l'a reçue.
            cmd.args(["-m", "1"]);
        }
        cmd.arg(id);
        let out = output(cmd, None)?;
        if out.status.success() {
            return Ok(());
        }
        if !run(self.git(&["ls-files", "--unmerged"]), None)?.is_empty() {
            return Err(GitError::new(
                ErrorKind::Conflict,
                format!("Le {name} a créé des conflits. Corrige les fichiers marqués « ! », puis termine-le."),
            ));
        }
        let e = failure(&out);
        if self.operation() == op {
            self.abort(op)?;
        }
        if ["is now empty", "nothing to commit"].iter().any(|n| e.contains(n)) {
            return Err(match op {
                Operation::CherryPick => "La branche actuelle contient déjà les changements de ce commit.",
                _ => "Les changements de ce commit ne sont déjà plus dans la branche actuelle.",
            }
            .into());
        }
        Err(explain_commit_error(explain_local_error(e)))
    }

    // ----------------------------------------------------------- stash

    /// `git stash` passe ses propres motifs en interne : avec
    /// GIT_LITERAL_PATHSPECS, il oublierait les fichiers non suivis.
    fn stash_command(&self, args: &[&str]) -> Command {
        let mut cmd = self.git(&["stash"]);
        cmd.args(args).env_remove("GIT_LITERAL_PATHSPECS");
        cmd
    }

    pub fn stash(&self) -> Result<()> {
        run(self.stash_command(&["push", "--include-untracked", "--quiet"]), None).map(drop)
    }

    pub fn stashes(&self) -> Result<Vec<Stash>> {
        let format = "--format=%H%x1f%at%x1f%ad%x1f%gs";
        let out = run(self.stash_command(&["list", "-z", "--date=format-local:%Y-%m-%d %H:%M", format]), None)?;
        Ok(String::from_utf8_lossy(&out)
            .split('\0')
            .filter_map(|rec| {
                let [id, time, date, text] = rec.trim_start_matches('\n').splitn(4, '\x1f').collect::<Vec<_>>()[..] else {
                    return None;
                };
                Some(Stash {
                    id: id.to_owned(),
                    time: time.parse().unwrap_or(0),
                    date: date.to_owned(),
                    title: stash_title(text),
                })
            })
            .collect())
    }

    /// `stash@{n}` : le rang change dès qu'un autre stash arrive ou part, pas `id`.
    fn stash_ref(&self, id: &str) -> Result<String> {
        let out = trimmed(run(self.stash_command(&["list", "--format=%H"]), None)?);
        match out.lines().position(|l| l == id) {
            Some(n) => Ok(format!("stash@{{{n}}}")),
            None => Err("Ces changements ne sont plus mis de côté.".into()),
        }
    }

    /// Contenu d'un stash, avec les fichiers non suivis qu'il a rangés.
    pub fn show_stash(&self, id: &str) -> Result<Diff> {
        let options = ["--no-color", "--no-ext-diff", "-M"];
        let mut cmd = self.git(&["-c", "core.quotepath=off", "diff"]);
        cmd.args(options).args([&format!("{id}^1"), id, "--"]);
        let untracked = format!("{id}^3");
        let mut parts = vec![cmd];
        if run(self.git(&["rev-parse", "--verify", "--quiet", &untracked]), None).is_ok() {
            let mut cmd = self.git(&["-c", "core.quotepath=off", "show", "--format="]);
            cmd.args(options).args([&untracked, "--"]);
            parts.push(cmd);
        }
        let mut all = Vec::new();
        for cmd in parts {
            match read_limited(cmd)? {
                Some(out) => all.extend(out),
                None => return Ok(Diff::message("Changements trop gros pour être affichés.")),
            }
        }
        Ok(Diff::parse_multi(&all))
    }

    pub fn stash_drop(&self, id: &str) -> Result<()> {
        let stash = self.stash_ref(id)?;
        run(self.stash_command(&["drop", "--quiet", &stash]), None).map(drop)
    }

    /// Réapplique le stash `id`, ou le dernier, puis le retire de la liste.
    pub fn stash_pop(&self, id: Option<&str>) -> Result<()> {
        let stash = id.map(|id| self.stash_ref(id)).transpose()?;
        // Sans `--quiet`, qui masquerait les lignes « CONFLICT ».
        let mut cmd = self.stash_command(&["pop"]);
        cmd.args(stash);
        let out = output(cmd, None)?;
        if out.status.success() {
            return Ok(());
        }
        if String::from_utf8_lossy(&out.stdout).contains("CONFLICT") {
            return Err(GitError::new(
                ErrorKind::Conflict,
                "Les changements mis de côté entrent en conflit. Corrige les fichiers marqués « ! » : le stash est conservé, supprime-le ensuite dans l'onglet « De côté ».",
            ));
        }
        let e = failure(&out);
        if e.contains("already exists, no checkout") {
            return Err(hinted(
                ErrorKind::Other,
                "Un fichier mis de côté existe déjà sur le disque. Déplace-le ou supprime-le, puis recommence : le stash est conservé.",
                &e,
            ));
        }
        Err(explain_local_error(e))
    }

    // ----------------------------------------------------------- site distant

    /// Adresse du dépôt distant de la branche actuelle et nom qu'elle y porte
    /// (`refs/heads/…`).
    pub(crate) fn tracked(&self) -> Option<(String, String)> {
        let branch = trimmed(run(self.git(&["symbolic-ref", "--short", "HEAD"]), None).ok()?);
        let remote = self.config(&format!("branch.{branch}.remote"))?;
        let merge = self.config(&format!("branch.{branch}.merge"))?;
        // `gh` peut y mettre directement une adresse au lieu d'un nom.
        let url = self.config(&format!("remote.{remote}.url")).unwrap_or(remote);
        Some((url, merge))
    }

    pub fn host(&self) -> Option<Host> {
        ["upstream", "origin"].iter().find_map(|r| Host::from_remote(&self.config(&format!("remote.{r}.url"))?))
    }

    /// Branche par défaut du dépôt distant, telle que git la connaît.
    pub(crate) fn default_branch(&self) -> Option<String> {
        ["upstream", "origin"].iter().find_map(|remote| {
            let head = format!("refs/remotes/{remote}/HEAD");
            let target = trimmed(run(self.git(&["symbolic-ref", "--quiet", &head]), None).ok()?);
            target.strip_prefix(&format!("refs/remotes/{remote}/")).map(str::to_owned)
        })
    }

    /// Titre et description d'une PR vers `base`, tirés des commits.
    pub fn describe_pr(&self, base: &str) -> Result<(String, String)> {
        let known = |r: &&str| {
            run(self.git(&["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{r}/{base}")]), None).is_ok()
        };
        let Some(remote) = ["upstream", "origin"].into_iter().find(known) else {
            return Ok(Default::default());
        };
        let range = format!("refs/remotes/{remote}/{base}..HEAD");
        let log = run(self.git(&["log", "-z", "--reverse", "--no-merges", "-n100", "--format=%B", &range]), None)?;
        let log = String::from_utf8_lossy(&log);
        let messages: Vec<&str> = log.split('\0').map(str::trim).filter(|m| !m.is_empty()).collect();
        Ok(match messages[..] {
            [] => Default::default(),
            [one] => {
                let (title, body) = one.split_once('\n').unwrap_or((one, ""));
                (title.trim().to_owned(), body.trim().to_owned())
            }
            _ => {
                let branch = trimmed(run(self.git(&["symbolic-ref", "--short", "HEAD"]), None)?);
                let name = branch.rsplit('/').next().unwrap_or(&branch).replace(['-', '_'], " ");
                let mut chars = name.chars();
                let title = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
                let list: Vec<String> =
                    messages.iter().filter_map(|m| m.lines().next()).map(|m| format!("- {m}")).collect();
                (title, list.join("\n"))
            }
        })
    }

    // ----------------------------------------------------------- réseau

    pub fn fetch(&self, cancel: &Canceller) -> Result<()> {
        self.network(&["fetch"], cancel)
    }

    /// Ce que `head` change depuis qu'il a quitté `base`, deux commits du dépôt
    /// distant à l'adresse `source`. Aucune branche n'est créée ni déplacée.
    pub fn fetched_diff(&self, source: &str, base: &str, head: &str, cancel: &Canceller) -> Result<Diff> {
        let remote = self.remote_for(source)?.unwrap_or_else(|| source.to_owned());
        self.network(&["fetch", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", &remote, base, head], cancel)?;
        let range = format!("{base}...{head}");
        let cmd = self.git(&["-c", "core.quotepath=off", "diff", "--no-color", "--no-ext-diff", "-M", &range, "--"]);
        Ok(match read_limited(cmd)? {
            Some(out) => Diff::parse_multi(&out),
            None => Diff::message("PR trop grosse pour être affichée."),
        })
    }

    /// Le dépôt distant configuré pour `source`, avec ses identifiants (SSH…).
    /// Seul « compte/projet » compte : l'hôte peut être un alias SSH.
    fn remote_for(&self, source: &str) -> Result<Option<String>> {
        let slug = |url: &str| {
            let url = url.trim_end_matches('/').to_lowercase();
            let mut parts = url.strip_suffix(".git").unwrap_or(&url).rsplit(['/', ':']).map(str::to_owned);
            Some((parts.next()?, parts.next()?))
        };
        let out = output(self.git(&["config", "--get-regexp", r"^remote\..*\.url$"]), None)?;
        let wanted = slug(source);
        Ok(String::from_utf8_lossy(&out.stdout).lines().find_map(|line| {
            let (key, url) = line.split_once(' ')?;
            let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
            (wanted.is_some() && slug(url) == wanted).then(|| name.to_owned())
        }))
    }

    pub fn pull(&self, cancel: &Canceller, status: &Status) -> Result<()> {
        // Sans réglage, git refuse de choisir entre fusion et rebase quand les
        // branches divergent : on fusionne, comme GitHub Desktop.
        let branch_rebase = status.branch.as_ref().map(|b| format!("branch.{b}.rebase"));
        let configured = ["pull.rebase", "pull.ff"].into_iter().chain(branch_rebase.as_deref());
        if configured.into_iter().any(|key| self.config(key).is_some()) {
            self.network(&["pull", "--no-edit"], cancel)
        } else {
            self.network(&["pull", "--no-edit", "--no-rebase"], cancel)
        }
    }

    pub fn push(&self, cancel: &Canceller, status: &Status) -> Result<()> {
        self.push_ext(cancel, status, false)
    }

    /// `force` remplace la branche distante, mais seulement si ses commits sont
    /// déjà passés par la branche locale : `--force-with-lease` seul ne protège
    /// plus dès qu'un fetch automatique a eu lieu.
    pub fn push_ext(&self, cancel: &Canceller, status: &Status, force: bool) -> Result<()> {
        let mut args = vec!["push".to_owned()];
        if force {
            args.extend(["--force-with-lease".into(), "--force-if-includes".into()]);
        }
        if status.ahead_behind.is_some() {
            // Branche suivie sous un autre nom : `push.default=simple` (le
            // réglage par défaut) refuserait. On nomme la destination.
            if let Some(branch) = &status.branch
                && self.config("push.default").is_none()
                && let Some(remote) = self.config(&format!("branch.{branch}.remote"))
                && let Some(merge) = self.config(&format!("branch.{branch}.merge"))
                && merge.strip_prefix("refs/heads/") != Some(branch.as_str())
            {
                args.extend([remote, format!("HEAD:{merge}")]);
            }
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            return self.network(&args, cancel);
        }
        // Branche jamais publiée : on la crée sur le dépôt distant.
        let remotes = trimmed(run(self.git(&["remote"]), None)?);
        let remotes: Vec<&str> = remotes.lines().collect();
        let remote = if remotes.contains(&"origin") {
            "origin"
        } else {
            match remotes[..] {
                [] => return Err("Ce dépôt n'a pas de dépôt distant (git remote add origin …).".into()),
                [only] => only,
                _ => return Err("Plusieurs dépôts distants et aucun « origin » : fais le premier push dans le terminal.".into()),
            }
        };
        args.extend(["--set-upstream".into(), remote.into(), "HEAD".into()]);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.network(&args, cancel)
    }

    fn network(&self, args: &[&str], cancel: &Canceller) -> Result<()> {
        let done = run_network(self.git(args), cancel)?;
        if done.success {
            return Ok(());
        }
        let (out, err) = (done.out, done.err);
        if out.contains("CONFLICT") {
            return Err(GitError::new(
                ErrorKind::Conflict,
                "Le pull a créé des conflits. Corrige les fichiers marqués « ! » puis committe la fusion.",
            ));
        }
        Err(explain_network_error(if err.is_empty() { out.trim() } else { &err }))
    }
}

fn run_network(mut cmd: Command, cancel: &Canceller) -> Result<Done> {
    // Sans terminal, ssh attendrait une réponse indéfiniment. On ne touche
    // à rien si l'utilisateur a sa propre configuration.
    let configured = || {
        let mut config = command(cmd.get_current_dir().unwrap_or(Path::new(".")));
        config.args(["config", "--get", "core.sshCommand"]);
        run(config, None).is_ok()
    };
    if !["GIT_SSH_COMMAND", "GIT_SSH", "SSH_ASKPASS"].iter().any(|v| std::env::var_os(v).is_some()) && !configured() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    run_command(cmd, cancel).map_err(|e| match e.kind {
        ErrorKind::Missing => spawn_error(std::io::ErrorKind::NotFound.into()),
        _ => e,
    })
}

pub(crate) struct Done {
    pub success: bool,
    pub out: String,
    pub err: String,
}

/// Exécute une commande que `cancel` peut interrompre, avec les processus
/// qu'elle a lancés. Programme introuvable : [`ErrorKind::Missing`].
pub(crate) fn run_command(mut cmd: Command, cancel: &Canceller) -> Result<Done> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => GitError::new(ErrorKind::Missing, e.to_string()),
        _ => e.to_string().into(),
    })?;
    let stdout = child.stdout.take().expect("stdout redirigé");
    let mut stderr = child.stderr.take().expect("stderr redirigé");
    {
        let mut state = cancel.state();
        if state.cancelled {
            kill_tree(&mut child);
        }
        state.child = Some(child);
    }
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = { stdout }.read_to_end(&mut buf);
        buf
    });
    let mut err = Vec::new();
    let _ = stderr.read_to_end(&mut err);
    let out = out_reader.join().unwrap_or_default();

    // Les tubes sont fermés : git a fini ou est sur le point de finir.
    let (exit, cancelled) = {
        let mut state = cancel.state();
        let mut child = state.child.take().expect("processus enregistré");
        (child.wait().map_err(|e| e.to_string())?, state.cancelled)
    };
    if cancelled && !exit.success() {
        return Err(GitError::new(ErrorKind::Cancelled, "Opération annulée."));
    }
    Ok(Done { success: exit.success(), out: String::from_utf8_lossy(&out).into_owned(), err: clean_stderr(&err) })
}

pub(crate) fn hinted(kind: ErrorKind, hint: &str, err: &str) -> GitError {
    GitError::new(kind, format!("{hint}\n\n{err}"))
}

/// Ajoute une piste de solution aux erreurs courantes.
fn explain_network_error(err: &str) -> GitError {
    let has = |needles: &[&str]| needles.iter().any(|n| err.contains(n));
    if has(&["could not read Username", "could not read Password", "Authentication failed", "terminal prompts disabled"]) {
        hinted(
            ErrorKind::Auth,
            "Git n'a pas d'identifiants pour ce dépôt. Avec GitHub CLI : « gh auth login », puis « gh auth setup-git ».",
            err,
        )
    } else if has(&["Permission denied (publickey", "Host key verification failed"]) {
        hinted(
            ErrorKind::Ssh,
            "Connexion SSH refusée. Essaie « ssh -T git@github.com » dans un terminal pour charger ta clé ou accepter l'hôte.",
            err,
        )
    } else if has(&["stale info", "remote ref updated since checkout"]) {
        hinted(
            ErrorKind::Rejected,
            "La branche distante contient des commits que tu n'as pas intégrés : le push forcé est annulé pour ne rien écraser. Fais un pull d'abord.",
            err,
        )
    } else if has(&["[rejected]", "non-fast-forward", "fetch first"]) {
        hinted(ErrorKind::Rejected, "Le dépôt distant contient des commits que tu n'as pas. Fais un pull d'abord.", err)
    } else if has(&["Could not resolve host", "Couldn't connect", "Failed to connect", "Could not resolve hostname"]) {
        hinted(ErrorKind::Offline, "Serveur injoignable. Vérifie ta connexion.", err)
    } else if has(&["Repository not found", "does not appear to be a git repository", "does not exist"]) {
        hinted(ErrorKind::Other, "Dépôt distant introuvable. Vérifie son adresse et que tu y as accès.", err)
    } else if has(&["would be overwritten by merge"]) {
        hinted(
            ErrorKind::WouldOverwrite,
            "Le pull écraserait des changements non committés. Committe-les ou mets-les de côté d'abord.",
            err,
        )
    } else {
        err.into()
    }
}

pub(crate) fn explain_local_error(e: GitError) -> GitError {
    if e.contains("would be overwritten") {
        hinted(
            ErrorKind::WouldOverwrite,
            "Des changements non committés seraient écrasés. Committe-les ou mets-les de côté d'abord.",
            &e,
        )
    } else if e.contains("a branch named") {
        hinted(ErrorKind::Other, "Une branche de ce nom existe déjà.", &e)
    } else {
        e
    }
}

fn explain_commit_error(e: GitError) -> GitError {
    if e.kind != ErrorKind::Other {
        return e;
    }
    let has = |needles: &[&str]| needles.iter().any(|n| e.contains(n));
    if has(&["gpg failed to sign", "error: gpg", "failed to write commit object", "signing failed", "ssh-keygen"]) {
        hinted(
            ErrorKind::Signing,
            "La signature du commit a échoué. Sans terminal, ton outil de signature ne peut pas demander ta phrase secrète : utilise un pinentry graphique (pinentry-mac sous macOS) ou un agent déjà déverrouillé.",
            &e,
        )
    } else if has(&["Please tell me who you are", "empty ident name"]) {
        hinted(
            ErrorKind::Other,
            "Git ne connaît pas ton nom. Dans un terminal : git config --global user.name \"Ton Nom\" puis git config --global user.email toi@exemple.com",
            &e,
        )
    } else {
        e
    }
}

/// Motif de `.gitignore` qui désigne exactement `path` (ou son extension, ou
/// son dossier).
pub fn ignore_pattern(path: &RepoPath, kind: IgnoreKind) -> Option<String> {
    let text = path.display();
    let text = text.trim_end_matches('/');
    let escape = |s: &str| {
        let mut out = String::new();
        for c in s.chars() {
            if matches!(c, '*' | '?' | '[' | ']' | '\\' | '!' | '#') {
                out.push('\\');
            }
            out.push(c);
        }
        if out.ends_with(' ') {
            out.insert(out.len() - 1, '\\');
        }
        out
    };
    match kind {
        IgnoreKind::File => Some(format!("/{}", escape(text))),
        IgnoreKind::Folder => text.rsplit_once('/').map(|(dir, _)| format!("/{}/", escape(dir))),
        IgnoreKind::Extension => {
            let name = text.rsplit('/').next()?;
            let (stem, ext) = name.rsplit_once('.')?;
            (!stem.is_empty() && !ext.is_empty()).then(|| format!("*.{}", escape(ext)))
        }
    }
}

/// Un fichier que le commit de fusion contiendra forcément, mais que
/// l'utilisateur a décoché. Les modifications locales sans rapport avec la
/// fusion peuvent, elles, rester de côté.
pub fn missing_from_merge<'a>(mut unselected: impl Iterator<Item = &'a Entry>) -> Option<&'a Entry> {
    unselected.find(|e| e.staged || e.change == Change::Conflicted)
}

fn nul_list<'a>(paths: impl Iterator<Item = &'a RepoPath>) -> Vec<u8> {
    let mut out = Vec::new();
    for p in paths {
        out.extend_from_slice(&p.0);
        out.push(0);
    }
    out
}

/// Analyse `git blame --porcelain` : le texte du fichier et l'origine de chaque ligne.
fn parse_blame(out: &[u8]) -> (Vec<u8>, Blame) {
    let (mut text, mut blame) = (Vec::new(), Blame::default());
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut current = 0;
    for line in out.split_inclusive(|&b| b == b'\n') {
        if let Some(content) = line.strip_prefix(b"\t") {
            text.extend_from_slice(content);
            blame.lines.push(current);
            continue;
        }
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches('\n');
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key.len() >= 40 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            current = *known.entry(key.to_owned()).or_insert_with(|| {
                let id = if key.bytes().all(|b| b == b'0') { String::new() } else { key.to_owned() };
                blame.commits.push(BlameCommit { id, ..Default::default() });
                blame.commits.len() - 1
            });
            continue;
        }
        let commit = &mut blame.commits[current];
        match key {
            "author" => commit.author = value.to_owned(),
            "author-time" => commit.time = value.parse().unwrap_or(0),
            "summary" => commit.summary = value.to_owned(),
            _ => {}
        }
    }
    (text, blame)
}

/// « WIP on main: 1a2b3c4 sujet » ou « On main: message ».
fn stash_title(text: &str) -> String {
    if let Some((branch, last)) = text.strip_prefix("WIP on ").and_then(|t| t.split_once(": ")) {
        let subject = last.split_once(' ').map_or(last, |(_, s)| s);
        return format!("Sur {branch}, après « {subject} »");
    }
    match text.strip_prefix("On ").and_then(|t| t.split_once(": ")) {
        Some((_, message)) => message.to_owned(),
        None => text.to_owned(),
    }
}

/// Analyse `git status --porcelain=v2 -z --branch`.
pub fn parse_status(bytes: &[u8]) -> Status {
    let mut status = Status::default();
    let mut index: HashMap<RepoPath, usize> = HashMap::new();
    let mut records = bytes.split(|&b| b == 0);

    while let Some(rec) = records.next() {
        if let Some(header) = rec.strip_prefix(b"# ") {
            let header = String::from_utf8_lossy(header);
            let Some((key, value)) = header.split_once(' ') else { continue };
            match key {
                "branch.oid" => status.unborn = value == "(initial)",
                "branch.head" => status.branch = (value != "(detached)").then(|| value.to_owned()),
                "branch.upstream" => status.upstream = Some(value.to_owned()),
                "branch.ab" => {
                    status.ahead_behind = value.split_once(' ').and_then(|(a, b)| {
                        Some((a.strip_prefix('+')?.parse().ok()?, b.strip_prefix('-')?.parse().ok()?))
                    });
                }
                _ => {}
            }
            continue;
        }
        // Nombre de champs avant le chemin, selon le type d'enregistrement.
        let fields = match rec.first() {
            Some(b'1') => 8,
            Some(b'2') => 9,
            Some(b'u') => 10,
            Some(b'?') => 1,
            _ => continue,
        };
        let Some(path) = rec.splitn(fields + 1, |&b| b == b' ').nth(fields) else { continue };
        let path = RepoPath(path.to_vec());
        let untracked = rec[0] == b'?';
        let (x, y) = if untracked { (b'?', b'?') } else { (rec[2], rec[3]) };
        let orig = if rec[0] == b'2' { records.next().map(|p| RepoPath(p.to_vec())) } else { None };
        // Un fichier copié ne touche pas à sa source.
        let renamed = x == b'R' || y == b'R';
        let change = match rec[0] {
            b'u' => Change::Conflicted,
            b'?' => Change::Added,
            _ if y == b'D' => Change::Deleted,
            _ if renamed => Change::Renamed,
            _ if x == b'A' || x == b'C' || y == b'A' => Change::Added,
            _ if x == b'D' => Change::Deleted,
            _ => Change::Modified,
        };
        // Retiré de l'index mais toujours présent : git donne deux lignes pour
        // le même chemin. Pour le prochain commit, c'est un fichier modifié.
        if untracked && let Some(&i) = index.get(&path) {
            status.entries[i].change = Change::Modified;
            status.entries[i].removed_from_index = false;
            continue;
        }
        if untracked {
            status.untracked += 1;
        }
        index.insert(path.clone(), status.entries.len());
        status.entries.push(Entry {
            name: path.display(),
            path,
            orig: orig.filter(|_| renamed),
            change,
            untracked,
            staged: !untracked && x != b'.',
            unresolved: false,
            removed_from_index: x == b'D' && rec[0] != b'u',
        });
    }
    status.entries.sort_by(|a, b| a.path.cmp(&b.path));
    status
}
