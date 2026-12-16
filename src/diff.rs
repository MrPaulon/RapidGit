//! Représentation compacte d'un diff : un seul tampon de texte et des
//! positions. L'affichage ne touche que les lignes visibles.

/// Au-delà, le défilement perd en précision (coordonnées f32) et personne ne lit.
pub const MAX_LINES: usize = 400_000;
/// Une ligne plus longue (fichier minifié) est coupée à l'affichage.
pub const MAX_LINE_BYTES: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
    Hunk,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    /// Numéros de ligne avant / après ; 0 = absent.
    pub old: u32,
    pub new: u32,
    start: u32,
    end: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    text: String,
    pub lines: Vec<Line>,
    pub added: usize,
    pub removed: usize,
    /// Message affiché à la place du diff (binaire, trop gros, vide…).
    pub message: Option<String>,
    pub truncated: bool,
    /// Plus longue ligne, en octets affichés (largeur de défilement).
    pub widest: usize,
}

impl Diff {
    pub fn message(text: impl Into<String>) -> Self {
        Diff { message: Some(text.into()), ..Default::default() }
    }

    /// Texte d'une ligne, coupé s'il est démesuré.
    pub fn line_text(&self, line: &Line) -> (&str, bool) {
        let full = &self.text[line.start as usize..line.end as usize];
        if full.len() <= MAX_LINE_BYTES {
            return (full, false);
        }
        let mut end = MAX_LINE_BYTES;
        while !full.is_char_boundary(end) {
            end -= 1;
        }
        (&full[..end], true)
    }

    /// Fichier entièrement nouveau : toutes les lignes sont ajoutées.
    pub fn from_new_file(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Diff::message("Fichier vide.");
        }
        if is_binary(bytes) {
            return Diff::message(format!("Fichier binaire ({}).", human_size(bytes.len() as u64)));
        }
        let mut diff = Diff { text: String::from_utf8_lossy(bytes).into_owned(), ..Default::default() };
        let text = std::mem::take(&mut diff.text);
        for (i, (start, end)) in line_spans(&text).enumerate() {
            diff.push(Kind::Added, 0, i as u32 + 1, start, end);
        }
        diff.text = text;
        diff
    }

    /// Analyse la sortie de `git diff` pour un seul fichier.
    pub fn parse(bytes: &[u8]) -> Self {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut diff = Diff::default();
        let mut notes = Vec::new();
        let (mut old, mut new) = (0u32, 0u32);
        // Lignes restantes dans le bloc courant : c'est ce décompte, et non le
        // premier caractère, qui distingue contenu et en-têtes.
        let (mut old_left, mut new_left) = (0u32, 0u32);

        for (start, end) in line_spans(&text) {
            let line = &text[start..end];
            if old_left > 0 || new_left > 0 {
                let first = line.as_bytes().first().copied();
                // Le marqueur fait un octet ; une ligne de contexte vide peut l'avoir perdu.
                let body = if first.is_some() { start + 1 } else { start };
                match first {
                    Some(b'+') => {
                        diff.push(Kind::Added, 0, new, body, end);
                        new += 1;
                        new_left = new_left.saturating_sub(1);
                    }
                    Some(b'-') => {
                        diff.push(Kind::Removed, old, 0, body, end);
                        old += 1;
                        old_left = old_left.saturating_sub(1);
                    }
                    Some(b'\\') => diff.push(Kind::Note, 0, 0, start, end),
                    _ => {
                        diff.push(Kind::Context, old, new, body, end);
                        old += 1;
                        new += 1;
                        old_left = old_left.saturating_sub(1);
                        new_left = new_left.saturating_sub(1);
                    }
                }
            } else if let Some((o, ol, n, nl)) = parse_hunk(line) {
                (old, old_left, new, new_left) = (o, ol, n, nl);
                diff.push(Kind::Hunk, 0, 0, start, end);
            } else if line.starts_with('\\') {
                diff.push(Kind::Note, 0, 0, start, end);
            } else if line.starts_with("Binary files ") {
                notes.push("Fichier binaire modifié.".to_owned());
            } else if let Some(mode) = line.strip_prefix("old mode ") {
                notes.push(format!("Permissions : {mode}"));
            } else if let Some(mode) = line.strip_prefix("new mode ") {
                if let Some(last) = notes.last_mut() {
                    last.push_str(&format!(" → {mode}"));
                }
            } else if line.starts_with("rename from ") {
                notes.push("Fichier renommé sans autre changement.".to_owned());
            }
        }
        if diff.lines.is_empty() {
            diff.message = Some(if notes.is_empty() {
                "Aucune différence de contenu avec le dernier commit.".to_owned()
            } else {
                notes.join("\n")
            });
        }
        diff.text = text;
        diff
    }

    fn push(&mut self, kind: Kind, old: u32, new: u32, start: usize, end: usize) {
        match kind {
            Kind::Added => self.added += 1,
            Kind::Removed => self.removed += 1,
            _ => {}
        }
        if self.lines.len() >= MAX_LINES {
            self.truncated = true;
            return;
        }
        self.widest = self.widest.max((end - start).min(MAX_LINE_BYTES));
        self.lines.push(Line { kind, old, new, start: start as u32, end: end as u32 });
    }
}

pub fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

pub fn human_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} o"),
        1024..1_048_576 => format!("{:.1} Kio", bytes as f64 / 1024.0),
        _ => format!("{:.1} Mio", bytes as f64 / 1_048_576.0),
    }
}

/// Bornes de chaque ligne, sans `\n` ni `\r\n`.
fn line_spans(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut pos = 0;
    text.split_inclusive('\n').map(move |raw| {
        let start = pos;
        pos += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        (start, start + line.len())
    })
}

/// `@@ -12,5 +14,6 @@` → (12, 5, 14, 6)
fn parse_hunk(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let ((o, ol), (n, nl)) = (range(old)?, range(new)?);
    Some((o, ol, n, nl))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contenu_qui_ressemble_a_un_en_tete() {
        let d = Diff::parse(b"--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@ fn x\n--- vieux\n+++ neuf\n ctx\n\\ No newline at end of file\n");
        let got: Vec<_> = d.lines.iter().map(|l| (l.kind, l.old, l.new, d.line_text(l).0)).collect();
        assert_eq!(got[1], (Kind::Removed, 1, 0, "-- vieux"));
        assert_eq!(got[2], (Kind::Added, 0, 1, "++ neuf"));
        assert_eq!(got[3], (Kind::Context, 2, 2, "ctx"));
        assert_eq!(got[4].0, Kind::Note);
        assert_eq!((d.added, d.removed), (1, 1));
    }

    #[test]
    fn lignes_longues_coupees_sur_une_frontiere_utf8() {
        let d = Diff::from_new_file("é".repeat(5000).as_bytes());
        let (text, cut) = d.line_text(&d.lines[0]);
        assert!(cut && text.len() <= MAX_LINE_BYTES);
    }

    #[test]
    fn binaire_et_crlf() {
        assert!(Diff::from_new_file(b"a\0b").message.is_some());
        let d = Diff::from_new_file(b"a\r\nb");
        assert_eq!(d.line_text(&d.lines[0]).0, "a");
        assert_eq!(d.lines.len(), 2);
    }
}
