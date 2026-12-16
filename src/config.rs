//! Ce que l'application garde d'une session à l'autre : dépôts récents,
//! brouillons de commit et réglages. Perdre ces fichiers n'est jamais grave.

use std::collections::HashMap;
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

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

fn bytes_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn read(name: &str) -> Option<Vec<u8>> {
    std::fs::read(config_dir()?.join(name)).ok()
}

/// Écrit dans un fichier voisin puis le renomme : un arrêt brutal laisse
/// l'ancienne version intacte.
fn write_atomic(name: &str, data: &[u8]) -> std::io::Result<()> {
    let dir = config_dir().ok_or(std::io::ErrorKind::NotFound)?;
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, dir.join(name))
}

// ------------------------------------------------------------------ récents

pub fn load_recents() -> Vec<PathBuf> {
    read("recents.txt")
        .map(|b| b.split(|&c| c == b'\n').filter(|l| !l.is_empty()).map(bytes_path).collect())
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
    let mut data = Vec::new();
    for p in recents {
        data.extend(path_bytes(p));
        data.push(b'\n');
    }
    let _ = write_atomic("recents.txt", &data);
}

// --------------------------------------------------------------- brouillons

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub summary: String,
    pub body: String,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.summary.trim().is_empty() && self.body.trim().is_empty()
    }
}

/// Format : `chemin \0 résumé \0 description \0`, répété.
pub fn load_drafts() -> HashMap<PathBuf, Draft> {
    let Some(data) = read("drafts") else { return HashMap::new() };
    let fields: Vec<&[u8]> = data.split(|&c| c == 0).collect();
    fields
        .as_chunks::<3>()
        .0
        .iter()
        .map(|f| {
            let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            (bytes_path(f[0]), Draft { summary: text(f[1]), body: text(f[2]) })
        })
        .collect()
}

/// Enregistre dans un fil à part : l'interface n'attend pas le disque.
pub fn save_drafts(drafts: &HashMap<PathBuf, Draft>) {
    let mut data = Vec::new();
    for (path, d) in drafts.iter().filter(|(_, d)| !d.is_empty()) {
        for field in [path_bytes(path), d.summary.replace('\0', "").into_bytes(), d.body.replace('\0', "").into_bytes()] {
            data.extend(field);
            data.push(0);
        }
    }
    std::thread::spawn(move || {
        let _ = write_atomic("drafts", &data);
    });
}

// ------------------------------------------------------------------ réglages

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Fetch discret toutes les quelques minutes tant que la fenêtre est active.
    pub auto_fetch: bool,
    pub syntax_highlighting: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { auto_fetch: true, syntax_highlighting: true }
    }
}

/// Format : `clé=valeur` par ligne.
pub fn load_settings() -> Settings {
    let mut s = Settings::default();
    let text = read("settings.txt").map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let on = value.trim() == "true";
        match key.trim() {
            "auto_fetch" => s.auto_fetch = on,
            "syntax_highlighting" => s.syntax_highlighting = on,
            _ => {}
        }
    }
    s
}

pub fn save_settings(s: &Settings) {
    let text = format!("auto_fetch={}\nsyntax_highlighting={}\n", s.auto_fetch, s.syntax_highlighting);
    let _ = write_atomic("settings.txt", text.as_bytes());
}
