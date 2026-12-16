//! Écrit l'icône des paquets : `cargo run --example icone`.

fn main() -> std::io::Result<()> {
    std::fs::create_dir_all("assets")?;
    std::fs::write("assets/icon.png", rapidgit::icon::png(512))?;
    println!("assets/icon.png écrit");
    Ok(())
}
