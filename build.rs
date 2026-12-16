//! Sous Windows, intègre l'icône à l'exécutable. Sans elle, l'Explorateur,
//! les raccourcis de l'installateur et la barre des tâches affichent l'icône
//! générique : l'icône posée sur la fenêtre au démarrage ne suffit pas.

#[allow(dead_code)]
#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let path = out.join("rapidgit.ico");
    std::fs::write(&path, icon::ico(&[16, 20, 24, 32, 40, 48, 64, 256])).expect("écriture de l'icône");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon(path.to_str().expect("chemin UTF-8"))
        .set("ProductName", "RapidGit")
        .set("FileDescription", "RapidGit")
        .compile()
        .expect("ressources Windows");
}
