//! Tests sur de vrais dépôts Git temporaires.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rapidgit::diff::Kind;
use rapidgit::git::*;

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init(dir: &Path) -> Repo {
    fs::create_dir_all(dir).unwrap();
    sh(dir, &["init", "-q", "-b", "main"]);
    identity(dir);
    Repo::open(dir).unwrap()
}

fn identity(dir: &Path) {
    sh(dir, &["config", "user.name", "Test"]);
    sh(dir, &["config", "user.email", "test@example.com"]);
    sh(dir, &["config", "commit.gpgsign", "false"]);
}

fn pick(st: &Status, names: &[&str]) -> Vec<Entry> {
    let v: Vec<_> = st.entries.iter().filter(|e| names.contains(&e.name.as_str())).cloned().collect();
    assert_eq!(v.len(), names.len(), "{:?}", st.entries);
    v
}

fn commit_all(repo: &Repo, msg: &str) {
    let st = repo.status(false).unwrap();
    repo.commit(&st.entries, true, msg, "", st.operation).unwrap();
}

fn files_in_head(dir: &Path) -> String {
    sh(dir, &["-c", "core.quotepath=off", "show", "--no-renames", "--name-status", "--format=", "HEAD"])
}

/// Deux clones (a, b) d'un même dépôt distant local, avec un premier commit.
fn pair(tmp: &Path) -> (PathBuf, PathBuf) {
    sh(tmp, &["init", "-q", "--bare", "-b", "main", "distant.git"]);
    let a = tmp.join("a");
    let repo = init(&a);
    sh(&a, &["remote", "add", "origin", "../distant.git"]);
    fs::write(a.join("f.txt"), "1\n").unwrap();
    commit_all(&repo, "premier");
    let st = repo.status(false).unwrap();
    assert_eq!(st.ahead_behind, None);
    repo.push(&Canceller::default(), &st).unwrap();
    assert_eq!(repo.status(false).unwrap().ahead_behind, Some((0, 0)));
    sh(tmp, &["clone", "-q", "distant.git", "b"]);
    let b = tmp.join("b");
    identity(&b);
    (a, b)
}

#[test]
fn premier_commit_partiel_et_noms_difficiles() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let names = ["*.rs", "été à Paris.txt", "autre.rs", "-tiret"];
    for n in names {
        fs::write(t.path().join(n), "x\n").unwrap();
    }
    let st = repo.status(false).unwrap();
    assert!(st.unborn);
    assert_eq!(st.entries.len(), 4);
    let sel = pick(&st, &["*.rs", "été à Paris.txt", "-tiret"]);
    assert_eq!(repo.diff(&sel[0], true).unwrap().added, 1);
    repo.commit(&sel, false, "-m piège", "# pas un commentaire", st.operation).unwrap();

    // « *.rs » n'a pas embarqué autre.rs.
    let st = repo.status(false).unwrap();
    assert_eq!(st.entries.iter().map(|e| &e.name[..]).collect::<Vec<_>>(), ["autre.rs"]);
    assert_eq!(sh(t.path(), &["log", "-1", "--format=%B"]), "-m piège\n\n# pas un commentaire");
}

#[test]
fn commit_partiel_preserve_l_index_des_autres() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    for n in ["a", "b", "c", "d"] {
        fs::write(t.path().join(n), "base\n").unwrap();
    }
    commit_all(&repo, "base");
    fs::write(t.path().join("a"), "indexé\n").unwrap();
    sh(t.path(), &["add", "a"]);
    fs::write(t.path().join("a"), "pas indexé\n").unwrap();
    fs::write(t.path().join("b"), "modif\n").unwrap();
    fs::remove_file(t.path().join("c")).unwrap();
    sh(t.path(), &["mv", "d", "renommé"]);

    let st = repo.status(false).unwrap();
    repo.commit(&pick(&st, &["b", "c", "renommé"]), false, "partiel", "", st.operation).unwrap();
    assert_eq!(files_in_head(t.path()), "M\tb\nD\tc\nD\td\nA\trenommé");
    assert_eq!(sh(t.path(), &["show", ":a"]), "indexé");
    assert_eq!(fs::read_to_string(t.path().join("a")).unwrap(), "pas indexé\n");
}

#[test]
fn rm_cached_est_respecte() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("secret"), "x\n").unwrap();
    fs::write(t.path().join("b"), "x\n").unwrap();
    commit_all(&repo, "base");
    fs::write(t.path().join(".gitignore"), "secret\n").unwrap();
    sh(t.path(), &["rm", "-q", "--cached", "secret"]);

    let st = repo.status(false).unwrap();
    assert!(repo.commit(&pick(&st, &["secret"]), false, "x", "", st.operation).is_err());
    commit_all(&repo, "retire secret");
    assert_eq!(files_in_head(t.path()), "A\t.gitignore\nD\tsecret");
    assert!(t.path().join("secret").exists());
}

#[cfg(unix)]
#[test]
fn hook_qui_refuse_ne_laisse_pas_de_trace() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("a"), "1\n").unwrap();
    commit_all(&repo, "base");
    let hook = t.path().join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\necho 'lint raté' >&2\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(t.path().join("a"), "2\n").unwrap();
    fs::write(t.path().join("neuf"), "n\n").unwrap();
    let before = repo.status(false).unwrap();
    let err = repo.commit(&pick(&before, &["neuf"]), false, "x", "", before.operation).unwrap_err();
    assert!(err.contains("lint raté"), "{err}");
    assert_eq!(repo.status(false).unwrap(), before);
    assert_eq!(fs::read_to_string(t.path().join("neuf")).unwrap(), "n\n");
}

#[test]
fn diff_modifie_renomme_supprime() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let long: String = (0..50).map(|i| format!("ligne {i}\n")).collect();
    for n in ["m", "r", "s"] {
        fs::write(t.path().join(n), &long).unwrap();
    }
    commit_all(&repo, "base");
    fs::write(t.path().join("m"), long.replace("ligne 20\n", "changée\n")).unwrap();
    sh(t.path(), &["mv", "r", "r2"]);
    fs::remove_file(t.path().join("s")).unwrap();
    let st = repo.status(false).unwrap();
    let d = repo.diff(&pick(&st, &["m"])[0], false).unwrap();
    assert_eq!((d.added, d.removed), (1, 1));
    let add = d.lines.iter().find(|l| l.kind == Kind::Added).unwrap();
    assert_eq!((add.new, d.line_text(add).0), (21, "changée"));
    assert!(repo.diff(&pick(&st, &["r2"])[0], false).unwrap().message.unwrap().contains("renommé"));
    assert_eq!(repo.diff(&pick(&st, &["s"])[0], false).unwrap().removed, 50);
}

#[test]
fn fetch_pull_push_et_rejet() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = pair(t.path());
    let (ra, rb) = (Repo::open(&a).unwrap(), Repo::open(&b).unwrap());
    let c = Canceller::default();

    fs::write(a.join("g.txt"), "a\n").unwrap();
    commit_all(&ra, "depuis a");
    assert_eq!(ra.status(false).unwrap().ahead_behind, Some((1, 0)));
    ra.push(&c, &ra.status(false).unwrap()).unwrap();

    fs::write(b.join("h.txt"), "b\n").unwrap();
    commit_all(&rb, "depuis b");
    let err = rb.push(&c, &rb.status(false).unwrap()).unwrap_err();
    assert!(err.contains("Fais un pull"), "{err}");
    rb.fetch(&c).unwrap();
    assert_eq!(rb.status(false).unwrap().ahead_behind, Some((1, 1)));
    rb.pull(&c, &rb.status(false).unwrap()).unwrap();
    rb.push(&c, &rb.status(false).unwrap()).unwrap();
    assert_eq!(rb.status(false).unwrap().ahead_behind, Some((0, 0)));
}

#[test]
fn conflit_de_pull_resolu_dans_l_app() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = pair(t.path());
    let (ra, rb) = (Repo::open(&a).unwrap(), Repo::open(&b).unwrap());
    let c = Canceller::default();
    fs::write(a.join("f.txt"), "version a\n").unwrap();
    commit_all(&ra, "a");
    ra.push(&c, &ra.status(false).unwrap()).unwrap();
    fs::write(b.join("f.txt"), "version b\n").unwrap();
    commit_all(&rb, "b");
    assert!(rb.pull(&c, &rb.status(false).unwrap()).unwrap_err().contains("conflits"));

    let st = rb.status(false).unwrap();
    assert_eq!((st.operation, st.entries[0].change), (Operation::Merge, Change::Conflicted));
    assert!(rb.diff(&st.entries[0], false).unwrap().added > 0);
    assert!(rb.commit(&st.entries, true, "", "", st.operation).unwrap_err().contains("marqueurs"));
    fs::write(b.join("f.txt"), "les deux\n").unwrap();
    // Un fichier sans rapport reste en dehors du commit de fusion.
    fs::write(b.join("brouillon"), "x\n").unwrap();
    let st = rb.status(false).unwrap();
    assert_eq!(missing_from_merge(st.entries.iter()).unwrap().name, "f.txt");
    assert!(missing_from_merge(pick(&st, &["brouillon"]).iter()).is_none());
    rb.commit(&pick(&st, &["f.txt"]), false, "", "", st.operation).unwrap();
    assert_eq!(rb.status(false).unwrap().entries[0].name, "brouillon");
    assert_eq!(sh(&b, &["rev-list", "--parents", "-1", "HEAD"]).split(' ').count(), 3);
    assert_eq!(rb.status(false).unwrap().operation, Operation::None);
}

#[test]
fn annulation_et_erreurs_d_ouverture() {
    let t = tempfile::tempdir().unwrap();
    let (a, _) = pair(t.path());
    let repo = Repo::open(&a).unwrap();
    let c = Canceller::default();
    c.cancel();
    // Un serveur qui ne répond jamais.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    sh(&a, &["remote", "set-url", "origin", &format!("git://{}/x", l.local_addr().unwrap())]);
    assert_eq!(repo.fetch(&c).unwrap_err(), "Opération annulée.");
    let c = Canceller::default();
    let c2 = c.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        c2.cancel();
    });
    // pull lance fetch dans un sous-processus : il doit s'arrêter aussi.
    let start = std::time::Instant::now();
    let st = repo.status(false).unwrap();
    assert_eq!(repo.pull(&c, &st).unwrap_err(), "Opération annulée.");
    assert!(start.elapsed().as_secs() < 5);

    assert!(Repo::open(Path::new("/n/existe/pas")).is_err());
    let empty = tempfile::tempdir().unwrap();
    assert!(Repo::open(empty.path()).unwrap_err().contains("pas un dépôt"));
}
