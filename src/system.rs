//! Ouvrir un fichier avec l'application par défaut, ou le montrer dans le
//! gestionnaire de fichiers.

use std::path::Path;
use std::process::{Command, Stdio};

fn launch(mut cmd: Command) {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Lancé et attendu hors du fil de l'interface, sans laisser de zombie.
    std::thread::spawn(move || {
        if let Ok(mut child) = cmd.spawn() {
            let _ = child.wait();
        }
    });
}

/// Ouvre le fichier avec l'application associée (souvent l'éditeur).
pub fn open(path: &Path) {
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(windows)]
    let cmd = {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    launch(cmd);
}

/// Montre le fichier dans le Finder ou l'Explorateur.
pub fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(path);
        c
    };
    #[cfg(windows)]
    let cmd = {
        let mut c = Command::new("explorer");
        // L'Explorateur veut les guillemets autour du chemin seulement.
        use std::os::windows::process::CommandExt;
        c.raw_arg(format!("/select,\"{}\"", path.display()));
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = {
        // Pas de moyen standard de sélectionner un fichier : on ouvre son dossier.
        let dir: std::path::PathBuf = if path.is_dir() { path.to_path_buf() } else { path.parent().unwrap_or(path).to_path_buf() };
        let mut c = Command::new("xdg-open");
        c.arg(dir);
        c
    };
    launch(cmd);
}

/// Ouvre une page dans le navigateur. Seules les adresses web sont acceptées.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(windows)]
    let cmd = {
        // `explorer` ouvrirait un dossier dès que l'adresse contient « ? ».
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler").arg(url);
        c
    };
    #[cfg(not(windows))]
    let cmd = {
        let mut c = Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
        c.arg(url);
        c
    };
    launch(cmd);
}
