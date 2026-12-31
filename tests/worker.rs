//! Tests des fils de travail sur un vrai dépôt temporaire.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

use eframe::egui;
use rapidgit::git::Repo;
use rapidgit::worker::{Event, Worker};

#[test]
fn une_seconde_demande_ne_fait_pas_perdre_la_coloration() {
    let t = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").current_dir(t.path()).args(args).status().unwrap().success());
    git(&["init", "-q"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "commit.gpgsign", "false"]);
    fs::write(t.path().join("a.rs"), "fn a() {}\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    fs::write(t.path().join("a.rs"), "fn b() { let s = \"x\"; }\n").unwrap();
    let repo = Repo::open(t.path()).unwrap();
    let entry = repo.status(false).unwrap().entries.remove(0);

    for delay in 0..15 {
        let worker = Worker::new(egui::Context::default());
        worker.diff(0, &repo, &entry, false, true, Some(true));
        std::thread::sleep(Duration::from_millis(delay));
        worker.diff(0, &repo, &entry, false, false, Some(true));
        let limit = Instant::now() + Duration::from_secs(10);
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            let event = worker.events.recv_timeout(left).unwrap_or_else(|_| panic!("pas de couleur ({delay} ms)"));
            if matches!(event, Event::Diff { result: Ok(diff), .. } if diff.has_tokens()) {
                break;
            }
        }
    }
}
