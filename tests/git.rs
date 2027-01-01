//! Tests sur de vrais dépôts Git temporaires.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rapidgit::conflict::Side;
use rapidgit::diff::Kind;
#[cfg(unix)]
use rapidgit::forge::{Checks, Gh, Method, NewPr};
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
    // Git pour Windows convertit les fins de ligne par défaut : les tests
    // comparent des octets exacts.
    sh(dir, &["config", "core.autocrlf", "false"]);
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
    sh(tmp, &["clone", "-q", "-c", "core.autocrlf=false", "distant.git", "b"]);
    let b = tmp.join("b");
    identity(&b);
    (a, b)
}

#[test]
fn premier_commit_partiel_et_noms_difficiles() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    // Un nom qui est aussi un motif glob, et un fichier que ce motif attraperait
    // s'il était pris comme motif. Windows interdit « * » dans les noms.
    let (glob, other) = if cfg!(windows) { ("[ab].rs", "a.rs") } else { ("*.rs", "autre.rs") };
    let names = [glob, "été à Paris.txt", other, "-tiret"];
    for n in names {
        fs::write(t.path().join(n), "x\n").unwrap();
    }
    let st = repo.status(false).unwrap();
    assert!(st.unborn);
    assert_eq!(st.entries.len(), 4);
    let sel = pick(&st, &[glob, "été à Paris.txt", "-tiret"]);
    assert_eq!(repo.diff(&sel[0], true).unwrap().added, 1);
    repo.commit(&sel, false, "-m piège", "# pas un commentaire", st.operation).unwrap();

    // Le motif n'a pas embarqué l'autre fichier.
    let st = repo.status(false).unwrap();
    assert_eq!(st.entries.iter().map(|e| &e.name[..]).collect::<Vec<_>>(), [other]);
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
    assert_eq!(rb.diff(&st.entries[0], false).unwrap().conflicts.len(), 1);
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

#[test]
fn annuler_les_changements() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    for n in ["m", "s", "r", "x"] {
        fs::write(t.path().join(n), format!("{n}\n")).unwrap();
    }
    commit_all(&repo, "base");
    fs::write(t.path().join("m"), "changé\n").unwrap();
    fs::remove_file(t.path().join("s")).unwrap();
    sh(t.path(), &["mv", "r", "r2"]);
    fs::write(t.path().join("x"), "indexé\n").unwrap();
    sh(t.path(), &["add", "x"]);
    fs::write(t.path().join("neuf"), "n\n").unwrap();
    fs::write(t.path().join("indexé-neuf"), "n\n").unwrap();
    sh(t.path(), &["add", "indexé-neuf"]);

    let st = repo.status(false).unwrap();
    assert_eq!(st.entries.len(), 6);
    repo.discard(&st.entries, st.unborn).unwrap();
    assert!(repo.status(false).unwrap().entries.is_empty());
    for n in ["m", "s", "r", "x"] {
        assert_eq!(fs::read_to_string(t.path().join(n)).unwrap(), format!("{n}\n"));
    }
    assert!(!t.path().join("neuf").exists() && !t.path().join("r2").exists());
}

#[test]
fn commit_de_lignes_choisies() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let base: String = (1..=30).map(|i| format!("ligne {i}\r\n")).collect();
    fs::write(t.path().join("f"), &base).unwrap();
    fs::write(t.path().join("autre"), "a\n").unwrap();
    commit_all(&repo, "base");
    let changed = base.replace("ligne 2\r\n", "deux\r\n").replace("ligne 28\r\n", "vingt-huit\r\n");
    fs::write(t.path().join("f"), &changed).unwrap();
    fs::write(t.path().join("autre"), "b\n").unwrap();

    let st = repo.status(false).unwrap();
    let f = pick(&st, &["f"]).remove(0);
    let d = repo.diff(&f, false).unwrap();
    // On écarte le second bloc (ligne 28).
    let second = d.lines.iter().rposition(|l| l.kind == Kind::Hunk).unwrap();
    let excluded: std::collections::HashSet<usize> = d.hunk_changes(second).collect();
    let patch = d.partial_patch(&excluded).unwrap();
    let autre = pick(&st, &["autre"]);
    repo.commit_ext(&autre, &[Partial { entry: f, patch }], false, "partiel", "", st.operation, false).unwrap();

    let head = sh(t.path(), &["show", "HEAD:f"]);
    assert!(head.contains("deux") && head.contains("ligne 28") && !head.contains("vingt-huit"));
    assert_eq!(sh(t.path(), &["show", "HEAD:autre"]), "b");
    // Le reste attend sur le disque, l'index suit le commit.
    assert_eq!(fs::read_to_string(t.path().join("f")).unwrap(), changed);
    let st = repo.status(false).unwrap();
    assert_eq!(st.entries.iter().map(|e| (e.name.as_str(), e.staged)).collect::<Vec<_>>(), [("f", false)]);
    assert!(!t.path().join(".git/rapidgit-index").exists());
}

#[test]
fn commit_de_lignes_sans_saut_de_ligne_final() {
    let cases: [(&str, &str, &[usize], &str); 4] = [
        ("a", "a\nb", &[0], "a\na\nb"),
        ("a", "a\nb", &[0, 1], "a\nb"),
        ("a", "a\nb", &[2], "a\n"),
        ("x\na", "x\nb\n", &[0], "x\na\nb\n"),
    ];
    for (old, new, skipped, expected) in cases {
        let t = tempfile::tempdir().unwrap();
        let repo = init(t.path());
        fs::write(t.path().join("f"), old).unwrap();
        commit_all(&repo, "base");
        fs::write(t.path().join("f"), new).unwrap();
        let st = repo.status(false).unwrap();
        let f = pick(&st, &["f"]).remove(0);
        let d = repo.diff(&f, false).unwrap();
        let changes: Vec<usize> = d.hunk_changes(0).collect();
        let excluded = skipped.iter().map(|&i| changes[i]).collect();
        let patch = d.partial_patch(&excluded).unwrap();
        repo.commit_ext(&[], &[Partial { entry: f, patch }], false, "partiel", "", st.operation, false).unwrap();
        let out = Command::new("git").current_dir(t.path()).args(["show", "HEAD:f"]).output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{old:?} → {new:?} sans {skipped:?}");
    }
}

#[test]
fn modifier_le_dernier_commit() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("a"), "1\n").unwrap();
    commit_all(&repo, "premier");
    fs::write(t.path().join("a"), "2\n").unwrap();
    commit_all(&repo, "faute de frappe");
    assert_eq!(repo.last_message().unwrap(), "faute de frappe");
    repo.commit_ext(&[], &[], false, "corrigé", "détail", Operation::None, true).unwrap();
    assert_eq!(sh(t.path(), &["log", "-1", "--format=%B"]), "corrigé\n\ndétail");
    fs::write(t.path().join("b"), "oubli\n").unwrap();
    let st = repo.status(false).unwrap();
    repo.commit_ext(&st.entries, &[], true, "corrigé", "", st.operation, true).unwrap();
    assert_eq!(sh(t.path(), &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(files_in_head(t.path()), "M\ta\nA\tb");
}

#[test]
fn branches_creation_changement_suppression() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("a"), "1\n").unwrap();
    commit_all(&repo, "base");
    assert!(repo.create_branch("pas valide..", None).unwrap_err().contains("pas un nom"));
    repo.create_branch("essai", None).unwrap();
    fs::write(t.path().join("a"), "2\n").unwrap();
    commit_all(&repo, "sur essai");
    let names: Vec<_> = repo.branches().unwrap().into_iter().map(|b| (b.name, b.current)).collect();
    assert!(names.contains(&("essai".into(), true)) && names.contains(&("main".into(), false)));

    repo.switch("main", false).unwrap();
    assert_eq!(repo.status(false).unwrap().branch.as_deref(), Some("main"));
    let err = repo.delete_branch("essai", false).unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotMerged);
    repo.delete_branch("essai", true).unwrap();
    assert!(repo.branches().unwrap().iter().all(|b| b.name != "essai"));

    // Changement de branche qui écraserait un fichier modifié.
    repo.create_branch("autre", None).unwrap();
    fs::write(t.path().join("a"), "3\n").unwrap();
    commit_all(&repo, "sur autre");
    fs::write(t.path().join("a"), "local\n").unwrap();
    assert_eq!(repo.switch("main", false).unwrap_err().kind, ErrorKind::WouldOverwrite);
}

#[test]
fn stash_et_gitignore() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("a"), "1\n").unwrap();
    commit_all(&repo, "base");
    fs::write(t.path().join("a"), "2\n").unwrap();
    fs::write(t.path().join("neuf"), "n\n").unwrap();
    repo.stash().unwrap();
    let st = repo.status(false).unwrap();
    assert_eq!((st.entries.len(), st.stashes), (0, 1));
    repo.stash_pop(None).unwrap();
    let st = repo.status(false).unwrap();
    assert_eq!((st.entries.len(), st.stashes), (2, 0));

    fs::create_dir_all(t.path().join("build/sous")).unwrap();
    fs::write(t.path().join("build/sous/x.o"), "").unwrap();
    // Windows interdit « * » dans les noms : les crochets suffisent à piéger.
    let log_name = if cfg!(windows) { "[a]b.log" } else { "[a]*.log" };
    fs::write(t.path().join(log_name), "").unwrap();
    let st = repo.status(false).unwrap();
    let obj = pick(&st, &["build/sous/x.o"]).remove(0);
    assert_eq!(ignore_pattern(&obj.path, IgnoreKind::Folder).as_deref(), Some("/build/sous/"));
    assert_eq!(ignore_pattern(&obj.path, IgnoreKind::Extension).as_deref(), Some("*.o"));
    let log = pick(&st, &[log_name]).remove(0);
    let pattern = ignore_pattern(&log.path, IgnoreKind::File).unwrap();
    repo.ignore(&pattern).unwrap();
    repo.ignore(&pattern).unwrap();
    repo.ignore("/build/").unwrap();
    assert_eq!(fs::read_to_string(t.path().join(".gitignore")).unwrap().lines().count(), 2);
    let names: Vec<_> = repo.status(false).unwrap().entries.into_iter().map(|e| e.name).collect();
    assert_eq!(names, [".gitignore", "a", "neuf"]);
}

#[test]
fn erreurs_de_stash_pop() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("a"), "1\n").unwrap();
    commit_all(&repo, "base");
    let err = repo.create_branch("main", None).unwrap_err();
    assert!(err.contains("Une branche de ce nom existe déjà"), "{err}");

    fs::write(t.path().join("neuf"), "n\n").unwrap();
    repo.stash().unwrap();
    fs::write(t.path().join("neuf"), "autre\n").unwrap();
    let err = repo.stash_pop(None).unwrap_err();
    assert!(err.contains("existe déjà sur le disque"), "{err}");
    assert_eq!(fs::read_to_string(t.path().join("neuf")).unwrap(), "autre\n");
    assert_eq!(repo.status(false).unwrap().stashes, 1);

    fs::remove_file(t.path().join("neuf")).unwrap();
    repo.stash_pop(None).unwrap();
    fs::write(t.path().join("a"), "2\n").unwrap();
    repo.stash().unwrap();
    fs::write(t.path().join("a"), "3\n").unwrap();
    commit_all(&repo, "autre version");
    assert_eq!(repo.stash_pop(None).unwrap_err().kind, ErrorKind::Conflict);
    assert_eq!(repo.status(false).unwrap().stashes, 1);
}

#[test]
fn historique_et_contenu_d_un_commit() {
    let t = tempfile::tempdir().unwrap();
    let (a, _) = pair(t.path());
    let repo = Repo::open(&a).unwrap();
    fs::write(a.join("f.txt"), "2\n").unwrap();
    fs::write(a.join("été.txt"), "g\n").unwrap();
    commit_all(&repo, "deuxième\n\ncorps");
    let log = repo.log(&Scope::Head, 10).unwrap();
    assert_eq!(log.iter().map(|c| (c.summary.as_str(), c.local_only)).collect::<Vec<_>>(), [("deuxième", true), ("premier", false)]);
    let (message, diff) = repo.show(&log[0].id).unwrap();
    assert_eq!(message, "deuxième\n\ncorps");
    let files: Vec<_> = diff.lines.iter().filter(|l| l.kind == Kind::File).map(|l| diff.full_text(l)).collect();
    assert_eq!(files, ["f.txt", "été.txt"]);
    assert_eq!((diff.added, diff.removed), (2, 1));
    let counts: Vec<_> = diff.files.iter().map(|f| (f.line, f.added, f.removed)).collect();
    assert_eq!(counts, [(0, 1, 1), (4, 1, 0)]);
    assert_eq!(diff.heads, [0, 1, 4, 5]);
}

#[test]
fn push_vers_un_autre_nom_et_push_force() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = pair(t.path());
    let (ra, rb) = (Repo::open(&a).unwrap(), Repo::open(&b).unwrap());
    let c = Canceller::default();
    // Branche locale « travail » qui suit « origin/main ».
    sh(&b, &["switch", "-q", "-c", "travail", "--track", "origin/main"]);
    fs::write(b.join("t.txt"), "t\n").unwrap();
    commit_all(&rb, "depuis travail");
    rb.push(&c, &rb.status(false).unwrap()).unwrap();
    assert_eq!(rb.status(false).unwrap().ahead_behind, Some((0, 0)));

    // a réécrit main : le push simple est refusé, le push forcé passe.
    ra.fetch(&c).unwrap();
    ra.pull(&c, &ra.status(false).unwrap()).unwrap();
    ra.commit_ext(&[], &[], false, "réécrit", "", Operation::None, true).unwrap();
    let err = ra.push(&c, &ra.status(false).unwrap()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Rejected);
    ra.push_ext(&c, &ra.status(false).unwrap(), true).unwrap();
    assert_eq!(ra.status(false).unwrap().ahead_behind, Some((0, 0)));
}

#[test]
fn push_force_refuse_apres_un_fetch_non_integre() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = pair(t.path());
    let (ra, rb) = (Repo::open(&a).unwrap(), Repo::open(&b).unwrap());
    let c = Canceller::default();
    fs::write(b.join("g.txt"), "b\n").unwrap();
    commit_all(&rb, "travail de b");
    rb.push(&c, &rb.status(false).unwrap()).unwrap();

    ra.commit_ext(&[], &[], false, "réécrit", "", Operation::None, true).unwrap();
    ra.fetch(&c).unwrap();
    let err = ra.push_ext(&c, &ra.status(false).unwrap(), true).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Rejected);
    assert!(err.contains("push forcé est annulé"), "{err}");
    assert_eq!(sh(&t.path().join("distant.git"), &["log", "-1", "--format=%s", "main"]), "travail de b");
}

#[test]
fn empreinte_du_diff() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    fs::write(t.path().join("a"), "1\n").unwrap();
    commit_all(&repo, "base");
    fs::write(t.path().join("a"), "2\n").unwrap();
    let e = repo.status(false).unwrap().entries.remove(0);
    let before = repo.fingerprint(&e);
    assert_eq!(before, repo.fingerprint(&e));
    fs::write(t.path().join("a"), "333\n").unwrap();
    assert_ne!(before, repo.fingerprint(&e));
}

#[test]
fn date_du_dernier_fetch_reussi() {
    let t = tempfile::tempdir().unwrap();
    let (a, _) = pair(t.path());
    let repo = Repo::open(&a).unwrap();
    assert_eq!(repo.status(false).unwrap().fetched, None);
    repo.fetch(&Canceller::default()).unwrap();
    assert!(repo.status(false).unwrap().fetched.is_some());

    sh(&a, &["remote", "set-url", "origin", "../absent.git"]);
    assert!(repo.fetch(&Canceller::default()).is_err());
    assert_eq!(repo.status(false).unwrap().fetched, None);
}

#[test]
fn abandonner_une_fusion() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = pair(t.path());
    let (ra, rb) = (Repo::open(&a).unwrap(), Repo::open(&b).unwrap());
    let c = Canceller::default();
    fs::write(b.join("libre.txt"), "1\n").unwrap();
    fs::write(b.join("f.txt"), "distant\n").unwrap();
    commit_all(&rb, "distant");
    rb.push(&c, &rb.status(false).unwrap()).unwrap();
    fs::write(a.join("a-part.txt"), "1\n").unwrap();
    fs::write(a.join("f.txt"), "local\n").unwrap();
    commit_all(&ra, "local");
    let head = sh(&a, &["rev-parse", "HEAD"]);
    fs::write(a.join("a-part.txt"), "2\n").unwrap();

    let st = ra.status(false).unwrap();
    assert_eq!((st.merge_summary.as_deref(), st.merge_source()), (None, None));
    assert_eq!(ra.pull(&c, &st).unwrap_err().kind, ErrorKind::Conflict);
    let st = ra.status(false).unwrap();
    assert_eq!(st.operation, Operation::Merge);
    assert_eq!(st.merge_source(), Some("origin/main"));
    assert_eq!(st.unresolved(), 1);
    assert!(pick(&st, &["f.txt"])[0].unresolved);

    fs::write(a.join("f.txt"), "corrigé\n").unwrap();
    assert_eq!(ra.status(false).unwrap().unresolved(), 0);

    ra.abort(Operation::Merge).unwrap();
    let st = ra.status(false).unwrap();
    assert_eq!(st.operation, Operation::None);
    assert_eq!(st.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a-part.txt"]);
    assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "local\n");
    assert_eq!(fs::read_to_string(a.join("a-part.txt")).unwrap(), "2\n");
    assert!(!a.join("libre.txt").exists());
    assert_eq!(sh(&a, &["rev-parse", "HEAD"]), head);
    assert!(ra.abort(Operation::Merge).is_err());
}

#[test]
fn annuler_le_dernier_commit() {
    let t = tempfile::tempdir().unwrap();
    let (a, _) = pair(t.path());
    let repo = Repo::open(&a).unwrap();
    fs::write(a.join("f.txt"), "2\n").unwrap();
    commit_all(&repo, "deuxième\n\ncorps");
    let first = sh(&a, &["rev-parse", "HEAD~1"]);
    assert!(repo.undo_commit(&first).is_err());

    assert_eq!(repo.undo_commit(&sh(&a, &["rev-parse", "HEAD"])).unwrap(), "deuxième\n\ncorps");
    assert_eq!(sh(&a, &["rev-parse", "HEAD"]), first);
    assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "2\n");
    assert_eq!(repo.status(false).unwrap().entries.len(), 1);

    repo.undo_commit(&first).unwrap();
    assert!(repo.status(false).unwrap().unborn);
    assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "2\n");
}

#[test]
fn fusionner_une_branche() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let write = |name: &str, text: &str| fs::write(t.path().join(name), text).unwrap();
    write("f.txt", "0\n");
    commit_all(&repo, "départ");
    repo.create_branch("autre", None).unwrap();
    write("g.txt", "1\n");
    commit_all(&repo, "autre");
    repo.switch("main", false).unwrap();

    write("g.txt", "à moi\n");
    assert_eq!(repo.merge("autre").unwrap_err().kind, ErrorKind::WouldOverwrite);
    assert_eq!(fs::read_to_string(t.path().join("g.txt")).unwrap(), "à moi\n");
    fs::remove_file(t.path().join("g.txt")).unwrap();
    repo.merge("autre").unwrap();
    assert!(t.path().join("g.txt").exists());
    assert!(repo.merge("autre").unwrap_err().contains("Rien à fusionner"));

    write("f.txt", "ici\n");
    commit_all(&repo, "ici");
    repo.switch("autre", false).unwrap();
    write("f.txt", "là\n");
    commit_all(&repo, "là");
    repo.switch("main", false).unwrap();
    assert_eq!(repo.merge("autre").unwrap_err().kind, ErrorKind::Conflict);
    let st = repo.status(false).unwrap();
    assert_eq!((st.operation, st.merge_source(), st.unresolved()), (Operation::Merge, Some("autre"), 1));
}

#[test]
fn proposer_le_texte_d_une_pr() {
    let t = tempfile::tempdir().unwrap();
    let (a, _) = pair(t.path());
    let repo = Repo::open(&a).unwrap();
    repo.create_branch("moi/ajout-de_tri", None).unwrap();
    let empty = (String::new(), String::new());
    assert_eq!(repo.describe_pr("main").unwrap(), empty);
    assert_eq!(repo.describe_pr("inconnue").unwrap(), empty);
    fs::write(a.join("f.txt"), "2\n").unwrap();
    commit_all(&repo, "un\n\ndétail");
    assert_eq!(repo.describe_pr("main").unwrap(), ("un".to_owned(), "détail".to_owned()));
    fs::write(a.join("f.txt"), "3\n").unwrap();
    commit_all(&repo, "deux");
    assert_eq!(repo.describe_pr("main").unwrap(), ("Ajout de tri".to_owned(), "- un\n- deux".to_owned()));
}

/// Un faux `gh` : le vrai créerait de vraies PR.
#[cfg(unix)]
#[test]
fn pull_requests() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let repo = init(&t.path().join("depot"));
    let dir = &repo.root;
    fs::write(dir.join("f.txt"), "1\n").unwrap();
    commit_all(&repo, "premier");
    repo.create_branch("tri", None).unwrap();
    sh(dir, &["remote", "add", "origin", "git@github.com:Moi/projet.git"]);
    let track = |merge: &str| {
        sh(dir, &["config", "branch.tri.remote", "origin"]);
        sh(dir, &["config", "branch.tri.merge", merge]);
    };
    let program = t.path().join("gh");
    let script = r#"#!/bin/sh
for a in "$@"; do printf '[%s]' "$a"; done >> "$0.log"
case "$1 $2" in
"pr list")
  printf '7\037https://x/7\037tri\037autrui\037lea\037false\037FAILURE\037Tri homonyme\n'
  printf '8\037https://x/8\037tri\037moi\037moi\037true\037SUCCESS,PENDING\037Trier "tout"\n' ;;
"repo view") echo main ;;
"pr create") echo "GraphQL: No commits between main and tri" >&2; exit 1 ;;
esac
"#;
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let gh = Gh(program.clone().into());
    let c = Canceller::default();

    let prs = gh.list(&repo, &c).unwrap();
    assert_eq!((prs.open.len(), prs.current, prs.base.as_str()), (2, None, "main"));
    track("refs/heads/tri");
    let prs = gh.list(&repo, &c).unwrap();
    let pr = prs.current().unwrap();
    assert_eq!((pr.number, pr.draft, pr.checks, pr.title.as_str()), (8, true, Checks::Running, "Trier \"tout\""));
    track("refs/pull/7/head");
    assert_eq!(gh.list(&repo, &c).unwrap().current, Some(7));

    fs::remove_file(t.path().join("gh.log")).unwrap();
    gh.checkout(&repo, 8, &c).unwrap();
    let new = NewPr { base: "main".into(), title: "-x".into(), body: "a\nb".into(), draft: true };
    assert!(gh.create(&repo, &new, &c).unwrap_err().starts_with("Cette branche n'a aucun commit"));
    let log = fs::read_to_string(t.path().join("gh.log")).unwrap();
    assert_eq!(log, "[pr][checkout][8][pr][create][--base=main][--title=-x][--body=a\nb][--draft]");

    let missing = Gh(t.path().join("absent").into());
    assert_eq!(missing.list(&repo, &c).unwrap_err().kind, ErrorKind::Missing);
}

#[test]
fn regler_les_conflits() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let write = |name: &str, text: &str| fs::write(t.path().join(name), text).unwrap();
    let read = |name: &str| fs::read_to_string(t.path().join(name)).unwrap();
    let middle = "x\n".repeat(20);
    write("f.txt", &format!("0\n{middle}0\n"));
    write("supprime.txt", "0\n");
    commit_all(&repo, "départ");
    repo.create_branch("autre", None).unwrap();
    write("f.txt", &format!("là\n{middle}là\n"));
    fs::remove_file(t.path().join("supprime.txt")).unwrap();
    commit_all(&repo, "autre");
    repo.switch("main", false).unwrap();
    write("f.txt", &format!("ici\n{middle}ici\n"));
    write("supprime.txt", "1\n");
    commit_all(&repo, "ici");
    assert_eq!(repo.merge("autre").unwrap_err().kind, ErrorKind::Conflict);

    let entry = |name: &str| pick(&repo.status(false).unwrap(), &[name]).remove(0);
    let diff = repo.diff(&entry("f.txt"), false).unwrap();
    assert_eq!(diff.conflicts.len(), 2);
    let lines: Vec<_> = diff.lines.iter().map(|l| (l.kind, l.new, diff.full_text(l))).collect();
    assert_eq!(
        lines[..5],
        [
            (Kind::Conflict, 0, "Conflit 1 sur 2"),
            (Kind::Note, 0, "Version actuelle"),
            (Kind::Ours, 2, "ici"),
            (Kind::Note, 0, "Version entrante (autre)"),
            (Kind::Theirs, 4, "là"),
        ]
    );
    assert_eq!(lines[5], (Kind::Context, 6, "x"));
    assert_eq!(lines[9], (Kind::Note, 0, "12 lignes sans conflit"));
    assert_eq!(lines[13], (Kind::Context, 25, "x"));
    assert_eq!(lines[14].0, Kind::Conflict);

    let f = entry("f.txt");
    repo.resolve(&f, 1, &diff.conflicts[1], Side::Theirs).unwrap();
    assert!(repo.resolve(&f, 1, &diff.conflicts[1], Side::Ours).is_err());
    repo.resolve(&f, 0, &diff.conflicts[0], Side::Both).unwrap();
    assert_eq!(read("f.txt"), format!("ici\nlà\n{middle}là\n"));
    assert!(!entry("f.txt").unresolved);

    repo.take(&f, Take::Restart).unwrap();
    assert!(entry("f.txt").unresolved);
    repo.take(&f, Take::Theirs).unwrap();
    assert_eq!(read("f.txt"), format!("là\n{middle}là\n"));
    repo.take(&f, Take::Ours).unwrap();
    assert_eq!(read("f.txt"), format!("ici\n{middle}ici\n"));

    let gone = entry("supprime.txt");
    assert!(repo.take(&gone, Take::Restart).is_err());
    assert_eq!(read("supprime.txt"), "1\n");
    repo.take(&gone, Take::Theirs).unwrap();
    assert!(!t.path().join("supprime.txt").exists());
    assert!(repo.take(&gone, Take::Ours).unwrap_err().contains("n'est plus en conflit"));
    commit_all(&repo, "");
    assert_eq!(repo.status(false).unwrap().operation, Operation::None);
    assert_eq!(files_in_head(t.path()).trim(), "");
    assert!(!sh(t.path(), &["ls-files"]).contains("supprime"));
}

#[test]
fn cloner_un_depot() {
    for (url, name) in [
        ("https://github.com/moi/projet.git", Some("projet")),
        (" git@github.com:projet.git ", Some("projet")),
        ("https://exemple.org/moi/projet/", Some("projet")),
        ("https://", None),
        ("..", None),
        ("", None),
    ] {
        assert_eq!(clone_name(url).as_deref(), name, "{url}");
    }

    let t = tempfile::tempdir().unwrap();
    let c = Canceller::default();
    pair(t.path());
    let source = t.path().join("distant.git").display().to_string();
    let dest = t.path().join("copie");
    clone(&source, &dest, &c).unwrap();
    assert_eq!(fs::read_to_string(dest.join("f.txt")).unwrap().trim_end(), "1");
    assert_eq!(Repo::open(&dest).unwrap().status(false).unwrap().ahead_behind, Some((0, 0)));

    assert!(clone(&source, &dest, &c).unwrap_err().contains("existe déjà"));
    assert!(dest.join("f.txt").exists());

    let failed = t.path().join("rate");
    let absent = t.path().join("absent.git").display().to_string();
    assert!(clone(&absent, &failed, &c).unwrap_err().starts_with("Dépôt distant introuvable"));
    assert!(!failed.exists());
    assert!(clone("--upload-pack=x", &failed, &c).is_err());
    assert!(!failed.exists());

    c.cancel();
    assert_eq!(clone(&source, &failed, &c).unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!failed.exists());
}

#[cfg(unix)]
#[test]
fn depots_github_a_cloner() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let program = t.path().join("gh");
    let script = "#!/bin/sh\ncase \"$1\" in\nrepo) printf 'moi/a\\037https://github.com/moi/a\\037git@github.com:moi/a.git\\037true\\n' ;;\nconfig) cat protocole ;;\nesac\n";
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let gh = Gh(program.into());
    for (protocol, url) in [("https\n", "https://github.com/moi/a.git"), ("ssh\n", "git@github.com:moi/a.git")] {
        fs::write(t.path().join("protocole"), protocol).unwrap();
        let repos = gh.repos(t.path(), &Canceller::default()).unwrap();
        assert_eq!((repos[0].name.as_str(), repos[0].url.as_str(), repos[0].private), ("moi/a", url, true));
    }
}

#[test]
fn reprendre_et_defaire_un_commit() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let write = |name: &str, text: &str| fs::write(t.path().join(name), text).unwrap();
    let head = || sh(t.path(), &["rev-parse", "HEAD"]);
    write("f", "0\n");
    commit_all(&repo, "départ");
    repo.create_branch("autre", None).unwrap();
    write("g", "1\n");
    commit_all(&repo, "ajoute g");
    sh(t.path(), &["commit", "-q", "--amend", "--no-edit", "--author=Autre <autre@example.com>"]);
    write("f", "autre\n");
    commit_all(&repo, "change f");
    let other = Scope::Branch { name: "autre".into(), remote: false };
    assert!(repo.log(&other, 10).unwrap().is_empty());
    repo.switch("main", false).unwrap();
    write("f", "ici\n");
    commit_all(&repo, "f ici");

    let log = repo.log(&other, 10).unwrap();
    assert_eq!(log.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>(), ["change f", "ajoute g"]);
    let (change_f, add_g) = (&log[0].id, &log[1].id);

    write("libre", "1\n");
    repo.cherry_pick(add_g).unwrap();
    assert_eq!(files_in_head(t.path()), "A\tg");
    assert_eq!(repo.log(&other, 10).unwrap().len(), 1);
    let before = head();
    assert!(repo.cherry_pick(add_g).unwrap_err().contains("contient déjà"));
    assert_eq!((repo.status(false).unwrap().operation, head()), (Operation::None, before.clone()));

    assert_eq!(repo.cherry_pick(change_f).unwrap_err().kind, ErrorKind::Conflict);
    let st = repo.status(false).unwrap();
    assert_eq!((st.operation, st.unresolved()), (Operation::CherryPick, 1));
    assert_eq!((st.merge_summary.as_deref(), st.merge_source()), (Some("change f"), None));
    assert!(repo.revert(add_g).unwrap_err().contains("opération en cours"));
    repo.abort(st.operation).unwrap();
    let st = repo.status(false).unwrap();
    assert_eq!((st.operation, st.entries.len(), head()), (Operation::None, 1, before));

    repo.cherry_pick(change_f).unwrap_err();
    write("f", "les deux\n");
    let st = repo.status(false).unwrap();
    repo.commit(&pick(&st, &["f"]), false, "", "", st.operation).unwrap();
    assert_eq!(sh(t.path(), &["log", "-1", "--format=%B"]), "change f");
    assert_eq!(files_in_head(t.path()), "M\tf");
    assert_eq!(repo.status(false).unwrap().operation, Operation::None);

    repo.revert(&repo.log(&Scope::Head, 10).unwrap()[1].id).unwrap();
    assert!(!t.path().join("g").exists());
    assert_eq!(sh(t.path(), &["log", "-1", "--format=%an"]), "Test");
    let first = repo.log(&Scope::Head, 10).unwrap()[3].id.clone();
    assert_eq!(repo.revert(&first).unwrap_err().kind, ErrorKind::Conflict);
    let st = repo.status(false).unwrap();
    assert_eq!(st.operation, Operation::Revert);
    repo.abort(st.operation).unwrap();
    assert_eq!(fs::read_to_string(t.path().join("libre")).unwrap(), "1\n");

    write("f", "pas committé\n");
    sh(t.path(), &["add", "f"]);
    assert_eq!(repo.cherry_pick(change_f).unwrap_err().kind, ErrorKind::WouldOverwrite);
    assert_eq!(repo.status(false).unwrap().operation, Operation::None);
}

#[test]
fn un_cherry_pick_en_conflit_garde_l_auteur() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let write = |text: &str| fs::write(t.path().join("f"), text).unwrap();
    write("0\n");
    commit_all(&repo, "départ");
    repo.create_branch("autre", None).unwrap();
    write("1\n");
    commit_all(&repo, "un");
    sh(t.path(), &["commit", "-q", "--amend", "--no-edit", "--author=Autre <autre@example.com>"]);
    repo.switch("main", false).unwrap();
    write("2\n");
    commit_all(&repo, "deux");
    repo.cherry_pick("autre").unwrap_err();
    write("3\n");
    let st = repo.status(false).unwrap();
    repo.commit(&st.entries, true, "mon texte", "", st.operation).unwrap();
    assert_eq!(sh(t.path(), &["log", "-1", "--format=%an %s"]), "Autre mon texte");
}

#[test]
fn branche_et_tag_sur_un_commit() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    for n in ["1", "2"] {
        fs::write(t.path().join("f"), n).unwrap();
        commit_all(&repo, n);
    }
    let first = repo.log(&Scope::Head, 10).unwrap()[1].id.clone();
    repo.create_tag("v1", &first).unwrap();
    assert!(repo.create_tag("v1", &first).unwrap_err().starts_with("Un tag de ce nom existe déjà"));
    for bad in ["-d", "a b", ""] {
        assert!(repo.create_tag(bad, &first).unwrap_err().contains("valide"), "{bad}");
    }
    assert_eq!(repo.log(&Scope::Head, 10).unwrap()[1].tags, ["v1"]);
    repo.create_branch("ancienne", Some(&first)).unwrap();
    assert_eq!(sh(t.path(), &["rev-parse", "HEAD"]), first);
    assert_eq!(repo.status(false).unwrap().branch.as_deref(), Some("ancienne"));
}

#[test]
fn choisir_un_stash() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let write = |name: &str, text: &str| fs::write(t.path().join(name), text).unwrap();
    write("f", "0\n");
    commit_all(&repo, "départ : f");
    write("f", "1\n");
    write("été", "nouveau\n");
    repo.stash().unwrap();
    write("g", "2\n");
    sh(t.path(), &["stash", "push", "-q", "-u", "-m", "mon essai"]);

    let stashes = repo.stashes().unwrap();
    let titles: Vec<&str> = stashes.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["mon essai", "Sur main, après « départ : f »"]);
    assert_eq!(repo.status(false).unwrap().stashes, 2);
    let old = &stashes[1].id;
    let diff = repo.show_stash(old).unwrap();
    let files: Vec<_> = diff.files.iter().map(|f| diff.full_text(&diff.lines[f.line])).collect();
    assert_eq!((files, diff.added, diff.removed), (vec!["f", "été"], 2, 1));

    write("h", "3\n");
    repo.stash().unwrap();
    repo.stash_pop(Some(old)).unwrap();
    assert_eq!(fs::read_to_string(t.path().join("f")).unwrap(), "1\n");
    assert!(t.path().join("été").exists() && !t.path().join("g").exists() && !t.path().join("h").exists());
    assert!(repo.stash_pop(Some(old)).unwrap_err().contains("ne sont plus"));

    repo.stash_drop(&stashes[0].id).unwrap();
    let left = repo.stashes().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(repo.show_stash(&left[0].id).unwrap().added, 1);
}

#[test]
fn historique_et_blame_d_un_fichier() {
    let t = tempfile::tempdir().unwrap();
    let repo = init(t.path());
    let write = |name: &str, text: &str| fs::write(t.path().join(name), text).unwrap();
    write("vieux.txt", "un\ndeux\ntrois\nquatre\n");
    commit_all(&repo, "crée");
    sh(t.path(), &["mv", "vieux.txt", "été.txt"]);
    commit_all(&repo, "renomme");
    write("autre.txt", "x\n");
    commit_all(&repo, "sans rapport");
    write("été.txt", "un\nDEUX\ntrois\nquatre\n");
    write("autre.txt", "y\n");
    commit_all(&repo, "change");
    write("été.txt", "un\nDEUX\ntrois\nquatre\ncinq\n");

    let path = RepoPath("été.txt".as_bytes().to_vec());
    let log = repo.log(&Scope::File(path.clone()), 10).unwrap();
    let seen: Vec<_> = log.iter().map(|c| (c.summary.as_str(), c.path.as_ref().unwrap().display())).collect();
    let expected = [("change", "été.txt"), ("renomme", "été.txt"), ("crée", "vieux.txt")];
    assert_eq!(seen, expected.map(|(s, p)| (s, p.to_owned())));

    let show = |i: usize| repo.show_file(&log[i].id, log[i].path.as_ref().unwrap()).unwrap();
    let (message, diff) = show(0);
    assert_eq!((message.as_str(), diff.files.len(), diff.added, diff.removed), ("change", 1, 1, 1));
    let (_, renamed) = show(1);
    assert_eq!((renamed.added, renamed.removed), (0, 0));
    assert_eq!(show(2).1.added, 4);

    let (text, blame) = repo.blame(&path).unwrap();
    assert_eq!(text.lines.iter().map(|l| text.full_text(l)).collect::<Vec<_>>(), ["un", "DEUX", "trois", "quatre", "cinq"]);
    let origin: Vec<&str> = blame.lines.iter().map(|&n| blame.commits[n].id.as_str()).collect();
    let (change, create) = (log[0].id.as_str(), log[2].id.as_str());
    assert_eq!(origin, [create, change, create, create, ""]);
    assert_eq!(blame.commits[blame.lines[0]].summary, "crée");
    assert_eq!(blame.commits[blame.lines[0]].author, "Test");

    fs::remove_file(t.path().join("été.txt")).unwrap();
    assert_eq!(repo.blame(&path).unwrap().1.lines.len(), 4);
    assert!(repo.blame(&RepoPath(b"absent".to_vec())).is_err());
}

/// Un faux `gh`, là aussi : le vrai fusionnerait pour de bon.
#[cfg(unix)]
#[test]
fn lire_et_fusionner_une_pr() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let repo = init(&t.path().join("depot"));
    let c = Canceller::default();
    let script = r#"#!/bin/sh
cd "$(dirname "$0")" && echo "$*" >> gh.log
case "$1 $2 $5" in
"pr view state") cat etat ;;
"pr view "*) printf 'OPEN\037false\037MERGEABLE\037CLEAN\037abc123\037def456\0377\037https://github.com/a/b/pull/7\037idee\037main\037moi\037SUCCESS\037Une idée\037Ligne 1\nLigne 2\n' ;;
"repo view "*) echo true,true,false ;;
"pr diff "*) [ -f gros ] && { echo "could not find pull request diff: HTTP 406: Sorry, the diff exceeded the maximum number of files (300)." >&2; exit 1; }
  printf 'diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-1\n+2\n' ;;
"pr merge "*) [ -f bouge ] && { echo "GraphQL: Head branch was modified. Review and try the merge again." >&2; exit 1; }; exit 0 ;;
esac
"#;
    let program = t.path().join("gh");
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let gh = Gh(program.into());

    let (pr, diff) = gh.read(&repo, 7).unwrap();
    assert_eq!((pr.number, pr.title.as_str(), pr.body.as_str()), (7, "Une idée", "Ligne 1\nLigne 2"));
    assert_eq!((pr.checks, pr.blocked(), &pr.methods[..]), (Checks::Passed, None, &[Method::Merge, Method::Squash][..]));
    assert_eq!((diff.files.len(), diff.added, diff.removed), (1, 1, 1));
    fs::write(t.path().join("gros"), "").unwrap();
    let (pr, diff) = gh.read(&repo, 7).unwrap();
    assert!(diff.message.unwrap().starts_with("Le diff de la PR n'a pas pu être lu."));

    let log = t.path().join("gh.log");
    fs::remove_file(&log).unwrap();
    fs::write(t.path().join("etat"), "MERGED\n").unwrap();
    gh.merge(&repo, 7, Method::Squash, &pr.head, &c).unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap().lines().next(), Some("pr merge 7 --squash --match-head-commit abc123"));
    fs::write(t.path().join("etat"), "OPEN\n").unwrap();
    assert!(gh.merge(&repo, 7, Method::Merge, &pr.head, &c).unwrap_err().contains("attend encore"));
    fs::write(t.path().join("bouge"), "").unwrap();
    assert!(gh.merge(&repo, 7, Method::Merge, &pr.head, &c).unwrap_err().starts_with("De nouveaux commits"));
}

#[test]
fn diff_d_une_pr_sans_github() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = pair(t.path());
    let other = Repo::open(&b).unwrap();
    sh(&b, &["switch", "-q", "-c", "idee"]);
    for n in 0..320 {
        fs::write(b.join(format!("été{n}.txt")), "1\n").unwrap();
    }
    commit_all(&other, "beaucoup de fichiers");
    let head = sh(&b, &["rev-parse", "HEAD"]);
    sh(&b, &["push", "-q", "origin", "HEAD:refs/pull/7/head"]);
    sh(&b, &["switch", "-q", "main"]);
    fs::write(b.join("f.txt"), "2\n").unwrap();
    commit_all(&other, "sans rapport");
    let base = sh(&b, &["rev-parse", "HEAD"]);
    sh(&b, &["push", "-q", "origin", "main"]);

    let repo = Repo::open(&a).unwrap();
    fs::rename(t.path().join("distant.git"), t.path().join("Projet.git")).unwrap();
    sh(&a, &["remote", "set-url", "origin", "../Projet.git"]);
    sh(&a, &["remote", "add", "fork", "../absent/autre.git"]);
    let refs = sh(&a, &["for-each-ref"]);
    let diff = repo.fetched_diff("https://github.com/../projet", &base, &head, &Canceller::default()).unwrap();
    assert_eq!((diff.files.len(), diff.added, diff.removed), (320, 320, 0));
    assert_eq!(sh(&a, &["for-each-ref"]), refs);
    assert!(!a.join(".git/FETCH_HEAD").exists());
    assert_eq!(sh(&a, &["status", "--porcelain"]), "");
}
