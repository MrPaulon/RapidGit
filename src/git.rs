//! Moteur Git. On pilote le `git` installé plutôt qu'une réimplémentation :
//! identifiants, SSH, hooks, LFS et signature marchent comme dans le terminal.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::diff::{Diff, human_size};

pub type Result<T> = std::result::Result<T, String>;

/// Au-delà, on n'affiche pas le diff.
const MAX_DIFF_BYTES: u64 = 64 * 1024 * 1024;

/// Chemin relatif au dépôt, en octets bruts (Git n'impose pas l'UTF-8).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoPath(pub Vec<u8>);

impl RepoPath {
    pub fn display(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }

    fn to_os(&self) -> OsString {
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
}

impl Entry {
    /// Un dossier non suivi qui est lui-même un dépôt Git.
    pub fn nested_repo(&self) -> bool {
        self.path.0.ends_with(b"/")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Operation {
    #[default]
    None,
    Merge,
    /// Rebase, cherry-pick ou revert : à terminer dans le terminal.
    Other,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub root: PathBuf,
    git_dir: PathBuf,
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
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.cancelled = true;
        if let Some(child) = &mut state.child {
            kill_tree(child);
        }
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
    let mut cmd = Command::new("git");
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

fn spawn_error(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        "Git est introuvable. Installe-le depuis https://git-scm.com puis relance l'application.".into()
    } else {
        format!("Impossible de lancer git : {e}")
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
fn run(mut cmd: Command, input: Option<Vec<u8>>) -> Result<Vec<u8>> {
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
    if out.status.success() {
        return Ok(out.stdout);
    }
    let mut message = clean_stderr(&out.stderr);
    if message.is_empty() {
        message = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    if message.is_empty() {
        message = format!("git a échoué ({})", out.status);
    }
    Err(message)
}

fn trimmed(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']).to_owned()
}

impl Repo {
    /// Ouvre le dépôt qui contient `path`.
    pub fn open(path: &Path) -> Result<Repo> {
        if !path.is_dir() {
            return Err(format!("Ce dossier n'existe pas : {}", path.display()));
        }
        let mut cmd = command(path);
        cmd.args(["rev-parse", "--show-toplevel"]);
        let root = run(cmd, None).map_err(|e| {
            if e.contains("not a git repository") {
                format!("{} n'est pas un dépôt Git.", path.display())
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

    /// `write_index` laisse git mémoriser les dates de fichiers relues, ce qui
    /// accélère les appels suivants. À éviter en arrière-plan : le verrou
    /// pourrait gêner une commande lancée au même moment dans un terminal.
    pub fn status(&self, write_index: bool) -> Result<Status> {
        let mut cmd = self.git(&["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"]);
        if !write_index {
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        }
        let mut status = parse_status(&run(cmd, None)?);
        let has = |name: &str| self.git_dir.join(name).exists();
        status.operation = if has("MERGE_HEAD") {
            Operation::Merge
        } else if ["rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "REVERT_HEAD"].iter().any(|n| has(n)) {
            Operation::Other
        } else {
            Operation::None
        };
        Ok(status)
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
                    .map_err(|e| format!("Lecture impossible : {e}")),
            };
        }
        let mut cmd = self.git(&["diff", "HEAD", "--no-color", "--no-ext-diff", "--submodule=short", "-M", "--"]);
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
        if let Some(orig) = &entry.orig {
            cmd.arg(orig.to_os());
        }
        cmd.arg(entry.path.to_os()).stderr(Stdio::null());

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
            return Ok(Diff::message("Diff trop gros pour être affiché."));
        }
        if !exit.success() {
            return Err("git diff a échoué.".into());
        }
        Ok(Diff::parse(&out))
    }

    /// Crée un commit avec `selected`. `all` indique que la sélection couvre
    /// tous les changements. Pendant une fusion, c'est l'index entier qui est
    /// committé : voir [`missing_from_merge`].
    pub fn commit(&self, selected: &[Entry], all: bool, summary: &str, body: &str, op: Operation) -> Result<()> {
        if op == Operation::Other {
            return Err("Un rebase ou un cherry-pick est en cours : termine-le dans le terminal.".into());
        }
        for entry in selected.iter().filter(|e| e.change == Change::Conflicted) {
            if self.has_conflict_markers(entry) {
                return Err(format!("{} contient encore des marqueurs de conflit (<<<<<<<).", entry.name));
            }
        }

        let mut message: Vec<OsString> = Vec::new();
        if op == Operation::Merge && summary.trim().is_empty() {
            message.push("--no-edit".into());
        } else {
            message.push(format!("--message={}", summary.trim()).into());
            if !body.trim().is_empty() {
                message.push(format!("--message={}", body.trim()).into());
            }
        }
        const FROM_STDIN: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

        if all || op == Operation::Merge {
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
            return run(cmd, None).map(drop);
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
            ));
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
        result
    }

    fn has_conflict_markers(&self, entry: &Entry) -> bool {
        std::fs::read(self.root.join(entry.path.to_os()))
            .is_ok_and(|b| b.split(|&c| c == b'\n').any(|l| l.starts_with(b"<<<<<<< ")))
    }

    pub fn fetch(&self, cancel: &Canceller) -> Result<()> {
        self.network(&["fetch"], cancel)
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
        if status.ahead_behind.is_some() {
            return self.network(&["push"], cancel);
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
        self.network(&["push", "--set-upstream", remote, "HEAD"], cancel)
    }

    fn network(&self, args: &[&str], cancel: &Canceller) -> Result<()> {
        let mut cmd = self.git(args);
        // Sans terminal, ssh attendrait une réponse indéfiniment. On ne touche
        // à rien si l'utilisateur a sa propre configuration.
        let custom_ssh = ["GIT_SSH_COMMAND", "GIT_SSH", "SSH_ASKPASS"].iter().any(|v| std::env::var_os(v).is_some())
            || self.config("core.sshCommand").is_some();
        if !custom_ssh {
            cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn().map_err(spawn_error)?;
        let stdout = child.stdout.take().expect("stdout redirigé");
        let mut stderr = child.stderr.take().expect("stderr redirigé");
        {
            let mut state = cancel.0.lock().unwrap();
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
            let mut state = cancel.0.lock().unwrap();
            let mut child = state.child.take().expect("processus enregistré");
            (child.wait().map_err(|e| e.to_string())?, state.cancelled)
        };
        if exit.success() {
            return Ok(());
        }
        if cancelled {
            return Err("Opération annulée.".into());
        }
        let err = clean_stderr(&err);
        let out = String::from_utf8_lossy(&out);
        if out.contains("CONFLICT") {
            return Err("Le pull a créé des conflits. Corrige les fichiers marqués « ! » dans ton éditeur, puis committe la fusion.".into());
        }
        Err(explain_network_error(if err.is_empty() { out.trim() } else { &err }))
    }
}

/// Ajoute une piste de solution aux erreurs courantes.
fn explain_network_error(err: &str) -> String {
    let has = |needles: &[&str]| needles.iter().any(|n| err.contains(n));
    let hint = if has(&["could not read Username", "could not read Password", "Authentication failed", "terminal prompts disabled"]) {
        "Git n'a pas d'identifiants pour ce dépôt. Avec GitHub CLI : « gh auth login », puis « gh auth setup-git »."
    } else if has(&["Permission denied (publickey", "Host key verification failed"]) {
        "Connexion SSH refusée. Essaie « ssh -T git@github.com » dans un terminal pour charger ta clé ou accepter l'hôte."
    } else if has(&["[rejected]", "non-fast-forward", "fetch first"]) {
        "Le dépôt distant contient des commits que tu n'as pas. Fais un pull d'abord."
    } else if has(&["Could not resolve host", "Couldn't connect", "Failed to connect", "Could not resolve hostname"]) {
        "Serveur injoignable. Vérifie ta connexion."
    } else if has(&["would be overwritten by merge"]) {
        "Le pull écraserait des changements non committés. Committe-les d'abord."
    } else {
        return err.to_owned();
    };
    format!("{hint}\n\n{err}")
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
        index.insert(path.clone(), status.entries.len());
        status.entries.push(Entry {
            name: path.display(),
            path,
            orig: orig.filter(|_| renamed),
            change,
            untracked,
            staged: !untracked && x != b'.',
            removed_from_index: x == b'D' && rec[0] != b'u',
        });
    }
    status.entries.sort_by(|a, b| a.path.cmp(&b.path));
    status
}
