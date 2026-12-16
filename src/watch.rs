//! Surveillance du dossier de travail : le statut n'est relu que si quelque
//! chose a changé, au lieu de toutes les quelques secondes.

use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui;
use notify::{EventKind, RecursiveMode, Watcher as _};

pub struct Watcher {
    _inner: notify::RecommendedWatcher,
    dirty: Arc<AtomicBool>,
}

/// Dans `.git`, seuls comptent HEAD, l'index, les références et l'état d'une fusion.
fn relevant(path: &Path) -> bool {
    let mut parts = path.components().skip_while(|c| *c != Component::Normal(".git".as_ref()));
    if parts.next().is_none() {
        return true; // Hors de .git : un fichier de travail.
    }
    matches!(
        parts.next().and_then(|c| c.as_os_str().to_str()),
        Some("HEAD" | "index" | "MERGE_HEAD" | "refs" | "packed-refs" | "rebase-merge" | "rebase-apply")
    )
}

impl Watcher {
    /// `None` si le système refuse (trop de dossiers sous Linux, par exemple) :
    /// on se contente alors de relire régulièrement.
    pub fn new(root: &Path, ctx: egui::Context) -> Option<Self> {
        let dirty = Arc::new(AtomicBool::new(false));
        let flag = dirty.clone();
        let mut inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            if event.paths.iter().any(|p| relevant(p)) && !flag.swap(true, Ordering::Relaxed) {
                ctx.request_repaint();
            }
        })
        .ok()?;
        inner.watch(root, RecursiveMode::Recursive).ok()?;
        Some(Watcher { _inner: inner, dirty })
    }

    /// Vrai si quelque chose a changé depuis le dernier appel.
    pub fn take(&self) -> bool {
        self.dirty.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtre_git() {
        assert!(relevant(Path::new("/r/src/a.rs")));
        assert!(relevant(Path::new("/r/.git/index")));
        assert!(relevant(Path::new("/r/.git/refs/heads/main")));
        assert!(!relevant(Path::new("/r/.git/objects/ab/cd")));
        assert!(!relevant(Path::new("/r/.git/index.lock")));
        assert!(!relevant(Path::new("/r/.git/rapidgit-index")));
    }
}
