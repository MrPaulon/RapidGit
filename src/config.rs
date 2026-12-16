//! Liste des dépôts récents, un chemin par ligne.

use std::path::{Path, PathBuf};

const MAX_RECENTS: usize = 15;

fn config_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))?
    };
    Some(base.join("rapidgit"))
}

pub fn load_recents() -> Vec<PathBuf> {
    config_dir()
        .and_then(|d| std::fs::read_to_string(d.join("recents.txt")).ok())
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// Place `repo` en tête de liste.
pub fn remember(recents: &mut Vec<PathBuf>, repo: &Path) {
    recents.retain(|p| p != repo);
    recents.insert(0, repo.to_path_buf());
    recents.truncate(MAX_RECENTS);
    save(recents);
}

pub fn save(recents: &[PathBuf]) {
    let Some(dir) = config_dir() else { return };
    let text: String = recents.iter().map(|p| format!("{}\n", p.display())).collect();
    // Perdre la liste des récents n'est pas grave : on ignore l'erreur.
    let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("recents.txt"), text));
}
