//! Représentation compacte d'un diff : un seul tampon de texte et des
//! positions. L'affichage ne touche que les lignes visibles.

use std::collections::HashSet;

use crate::conflict;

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
    /// Début d'un fichier, dans le diff d'un commit.
    File,
    /// Début d'un conflit, puis les lignes de chaque côté.
    Conflict,
    Ours,
    Theirs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    /// Numéros de ligne avant / après ; 0 = absent.
    pub old: u32,
    pub new: u32,
    start: u32,
    end: u32,
    /// Partie réellement changée, relative au début de la ligne (0..0 = aucune).
    pub emph: (u32, u32),
}

/// Couleur d'un morceau de ligne, en octets relatifs au début de la ligne.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub start: u32,
    pub end: u32,
    pub rgb: [u8; 3],
}

/// Un fichier dans le diff d'un commit : sa ligne d'en-tête et son bilan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileHead {
    pub line: usize,
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    text: String,
    pub lines: Vec<Line>,
    pub added: usize,
    pub removed: usize,
    /// Fichiers touchés, même ceux d'un diff coupé.
    pub file_count: usize,
    /// Message affiché à la place du diff (binaire, trop gros, vide…).
    pub message: Option<String>,
    pub truncated: bool,
    /// Positions dans `lines` des débuts de bloc et de fichier.
    pub heads: Vec<usize>,
    pub files: Vec<FileHead>,
    /// Texte exact de chaque conflit du fichier, dans l'ordre des lignes `Kind::Conflict`.
    pub conflicts: Vec<Vec<u8>>,
    /// Plus longue ligne, en octets affichés (largeur de défilement).
    pub widest: usize,
    /// Fin des en-têtes (`diff --git`, `---`, `+++`) avant le premier bloc.
    header_end: usize,
    /// Le texte d'origine n'était pas de l'UTF-8 valide.
    lossy: bool,
    /// Coloration syntaxique : jetons de chaque ligne, `token_index[i]..token_index[i + 1]`.
    tokens: Vec<Token>,
    token_index: Vec<u32>,
}

impl Diff {
    pub fn message(text: impl Into<String>) -> Self {
        Diff { message: Some(text.into()), ..Default::default() }
    }

    /// Même contenu, coloration mise à part.
    pub fn same_content(&self, other: &Diff) -> bool {
        self.text == other.text && self.lines == other.lines && self.message == other.message
    }

    /// Texte d'une ligne, coupé s'il est démesuré.
    pub fn line_text(&self, line: &Line) -> (&str, bool) {
        let full = self.full_text(line);
        if full.len() <= MAX_LINE_BYTES {
            return (full, false);
        }
        let mut end = MAX_LINE_BYTES;
        while !full.is_char_boundary(end) {
            end -= 1;
        }
        (&full[..end], true)
    }

    pub fn full_text(&self, line: &Line) -> &str {
        &self.text[line.start as usize..line.end as usize]
    }

    pub fn tokens(&self, index: usize) -> &[Token] {
        match (self.token_index.get(index), self.token_index.get(index + 1)) {
            (Some(&a), Some(&b)) => &self.tokens[a as usize..b as usize],
            _ => &[],
        }
    }

    pub fn has_tokens(&self) -> bool {
        !self.tokens.is_empty()
    }

    /// Remplace la coloration : un vecteur de jetons par ligne.
    pub fn set_tokens(&mut self, per_line: Vec<Vec<Token>>) {
        self.tokens.clear();
        self.token_index.clear();
        for line in per_line {
            self.token_index.push(self.tokens.len() as u32);
            self.tokens.extend(line);
        }
        self.token_index.push(self.tokens.len() as u32);
    }

    /// Fichier entièrement nouveau : toutes les lignes sont ajoutées.
    pub fn from_new_file(bytes: &[u8]) -> Self {
        Self::whole_file(bytes, Kind::Added)
    }

    /// Un fichier tel quel, sans changement.
    pub fn from_file(bytes: &[u8]) -> Self {
        Self::whole_file(bytes, Kind::Context)
    }

    fn whole_file(bytes: &[u8], kind: Kind) -> Self {
        if bytes.is_empty() {
            return Diff::message("Fichier vide.");
        }
        if is_binary(bytes) {
            return Diff::message(format!("Fichier binaire ({}).", human_size(bytes.len() as u64)));
        }
        let mut diff = Diff { text: String::from_utf8_lossy(bytes).into_owned(), ..Default::default() };
        let text = std::mem::take(&mut diff.text);
        for (i, (start, end)) in line_spans(&text).enumerate() {
            diff.push(kind, 0, i as u32 + 1, start, end);
        }
        diff.text = text;
        diff
    }

    /// Les conflits d'un fichier, avec quelques lignes autour. `None` s'il n'en a pas.
    pub fn from_conflicts(bytes: &[u8]) -> Option<Self> {
        const AROUND: usize = 4;
        let conflicts = conflict::find(bytes);
        if conflicts.is_empty() || is_binary(bytes) {
            return None;
        }
        let mut diff = Diff::default();
        let mut text = String::new();
        let mut add = |diff: &mut Diff, kind, n: usize, line: &str| {
            let start = text.len();
            text.push_str(line);
            diff.push(kind, 0, n as u32, start, text.len());
        };
        let numbered = |range: std::ops::Range<usize>, first: usize| {
            let part = String::from_utf8_lossy(&bytes[range]).into_owned();
            let lines: Vec<String> = line_spans(&part).map(|(a, b)| part[a..b].to_owned()).collect();
            (first..).zip(lines).collect::<Vec<_>>()
        };
        let newlines = |range: std::ops::Range<usize>| bytes[range].iter().filter(|&&b| b == b'\n').count();
        let total = conflicts.len();
        let (mut at, mut line) = (0, 1);
        for i in 0..=total {
            let end = conflicts.get(i).map_or(bytes.len(), |c| c.whole.start);
            let between = numbered(at..end, line);
            let (before, after) = (if i > 0 { AROUND } else { 0 }, if i < total { AROUND } else { 0 });
            let hidden = between.len().saturating_sub(before + after);
            for (k, (n, l)) in between.iter().enumerate() {
                if k < before || k >= before + hidden {
                    add(&mut diff, Kind::Context, *n, l);
                } else if k == before && i > 0 && i < total {
                    let s = if hidden > 1 { "s" } else { "" };
                    add(&mut diff, Kind::Note, 0, &format!("{hidden} ligne{s} sans conflit"));
                }
            }
            line += newlines(at..end);
            let Some(c) = conflicts.get(i) else { break };
            add(&mut diff, Kind::Conflict, 0, &format!("Conflit {} sur {total}", i + 1));
            let label = match c.label.split_once(' ').map_or(c.label.as_str(), |(first, _)| first) {
                id if id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()) => &id[..7],
                _ => c.label.as_str(),
            };
            let label = if label.is_empty() { String::new() } else { format!(" ({label})") };
            let sides = [
                (Kind::Ours, &c.ours, "Version actuelle".to_owned()),
                (Kind::Theirs, &c.theirs, format!("Version entrante{label}")),
            ];
            for (kind, range, title) in sides {
                let first = line + newlines(c.whole.start..range.start);
                let empty = if range.is_empty() { " : ces lignes sont supprimées" } else { "" };
                add(&mut diff, Kind::Note, 0, &format!("{title}{empty}"));
                for (n, l) in numbered(range.clone(), first) {
                    add(&mut diff, kind, n, &l);
                }
            }
            line += newlines(c.whole.clone());
            at = c.whole.end;
            diff.conflicts.push(bytes[c.whole.clone()].to_vec());
        }
        diff.text = text;
        Some(diff)
    }

    /// Analyse la sortie de `git diff` pour un seul fichier.
    pub fn parse(bytes: &[u8]) -> Self {
        Self::parse_inner(bytes, false)
    }

    /// Analyse un diff de plusieurs fichiers (celui d'un commit).
    pub fn parse_multi(bytes: &[u8]) -> Self {
        Self::parse_inner(bytes, true)
    }

    fn parse_inner(bytes: &[u8], multi: bool) -> Self {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut diff = Diff { lossy: std::str::from_utf8(bytes).is_err(), ..Default::default() };
        let mut notes = Vec::new();
        let mut header_done = false;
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
                if !header_done {
                    diff.header_end = start;
                    header_done = true;
                }
                (old, old_left, new, new_left) = (o, ol, n, nl);
                diff.push(Kind::Hunk, 0, 0, start, end);
            } else if line.starts_with('\\') {
                diff.push(Kind::Note, 0, 0, start, end);
            } else if multi && let Some(rest) = line.strip_prefix("diff --git ") {
                let name = file_name_of(rest);
                let offset = start + (line.len() - name.len());
                diff.push(Kind::File, 0, 0, offset, end);
            } else if line.starts_with("Binary files ") {
                if multi {
                    diff.push(Kind::Note, 0, 0, start, end);
                }
                notes.push("Fichier binaire modifié.".to_owned());
            } else if let Some(mode) = line.strip_prefix("old mode ") {
                notes.push(format!("Permissions : {mode}"));
            } else if let Some(mode) = line.strip_prefix("new mode ") {
                if let Some(last) = notes.last_mut() {
                    last.push_str(&format!(" → {mode}"));
                }
            } else if line.starts_with("rename from ") {
                if multi {
                    diff.push(Kind::Note, 0, 0, start, end);
                }
                notes.push("Fichier renommé sans autre changement.".to_owned());
            }
        }
        if diff.lines.iter().all(|l| l.kind == Kind::File) {
            diff.lines.clear();
            diff.heads.clear();
            diff.message = Some(if notes.is_empty() {
                if multi { "Ce commit ne change aucun fichier.".to_owned() } else { "Aucune différence de contenu avec le dernier commit.".to_owned() }
            } else {
                notes.join("\n")
            });
        }
        diff.text = text;
        diff.mark_changed_words();
        diff
    }

    fn push(&mut self, kind: Kind, old: u32, new: u32, start: usize, end: usize) {
        match kind {
            Kind::Added => self.added += 1,
            Kind::Removed => self.removed += 1,
            Kind::File => self.file_count += 1,
            _ => {}
        }
        if self.lines.len() >= MAX_LINES {
            self.truncated = true;
            return;
        }
        self.widest = self.widest.max((end - start).min(MAX_LINE_BYTES));
        let line = self.lines.len();
        match (kind, self.files.last_mut()) {
            (Kind::File, _) => {
                self.heads.push(line);
                self.files.push(FileHead { line, added: 0, removed: 0 });
            }
            (Kind::Hunk | Kind::Conflict, _) => self.heads.push(line),
            (Kind::Added, Some(file)) => file.added += 1,
            (Kind::Removed, Some(file)) => file.removed += 1,
            _ => {}
        }
        self.lines.push(Line { kind, old, new, start: start as u32, end: end as u32, emph: (0, 0) });
    }

    /// Dans un bloc « lignes retirées puis ajoutées » de même taille, chaque
    /// paire est comparée : le préfixe et le suffixe communs sont estompés.
    fn mark_changed_words(&mut self) {
        let mut i = 0;
        while i < self.lines.len() {
            if self.lines[i].kind != Kind::Removed {
                i += 1;
                continue;
            }
            let removed = i;
            while i < self.lines.len() && self.lines[i].kind == Kind::Removed {
                i += 1;
            }
            let added = i;
            while i < self.lines.len() && self.lines[i].kind == Kind::Added {
                i += 1;
            }
            let (n_removed, n_added) = (added - removed, i - added);
            if n_removed != n_added {
                continue;
            }
            for k in 0..n_removed {
                let (a, b) = (self.lines[removed + k], self.lines[added + k]);
                let (ta, tb) = (self.full_text(&a), self.full_text(&b));
                if ta.len() > MAX_LINE_BYTES || tb.len() > MAX_LINE_BYTES {
                    continue;
                }
                let prefix = common_prefix(ta, tb);
                let suffix = common_suffix(&ta[prefix..], &tb[prefix..]);
                if prefix + suffix == 0 {
                    continue; // Rien de commun : la ligne entière a changé.
                }
                let (la, lb) = (ta.len(), tb.len());
                self.lines[removed + k].emph = (prefix as u32, (la - suffix) as u32);
                self.lines[added + k].emph = (prefix as u32, (lb - suffix) as u32);
            }
        }
    }

    /// Patch qui n'applique que les lignes non exclues (indices de `lines`).
    /// `None` si aucune ligne changée n'est gardée ou si c'est impossible.
    pub fn partial_patch(&self, excluded: &HashSet<usize>) -> Option<Vec<u8>> {
        if self.lossy || self.truncated || self.message.is_some() || self.header_end == 0 {
            return None;
        }
        let mut out = String::from(&self.text[..self.header_end]);
        let mut any = false;
        // Décalage cumulé des lignes « après » dû aux blocs précédents gardés.
        let mut delta: i64 = 0;
        let mut i = 0;
        while i < self.lines.len() {
            let hunk = self.lines[i];
            i += 1;
            if hunk.kind != Kind::Hunk {
                continue;
            }
            let (old_start, ..) = parse_hunk(self.full_text(&hunk))?;
            let mut body = String::new();
            let (mut old_count, mut new_count, mut changed) = (0i64, 0i64, false);
            // La note « \ No newline » suit la ligne qu'elle décrit.
            let mut last_kept = false;
            while i < self.lines.len() && self.lines[i].kind != Kind::Hunk {
                let line = self.lines[i];
                let text = self.raw_line(&line);
                let keep = !excluded.contains(&i);
                // Des ajouts suivent une dernière ligne sans saut de ligne : il faut lui en donner un.
                if line.kind == Kind::Removed
                    && !keep
                    && let Some(note) = self.lines.get(i + 1).filter(|l| l.kind == Kind::Note)
                    && self.addition_kept_after(i + 2, excluded)
                {
                    body.push_str(&format!("-{text}\n{}\n+{text}\n", self.raw_line(note)));
                    old_count += 1;
                    new_count += 1;
                    last_kept = true;
                    i += 2;
                    continue;
                }
                // (marqueur, compte dans l'ancien, compte dans le nouveau)
                let emitted = match line.kind {
                    Kind::Context => Some((' ', 1, 1)),
                    Kind::Removed if keep => Some(('-', 1, 0)),
                    // Une suppression écartée reste en place : elle devient du contexte.
                    Kind::Removed => Some((' ', 1, 1)),
                    Kind::Added if keep => Some(('+', 0, 1)),
                    Kind::Added => None,
                    Kind::Note => {
                        if last_kept {
                            body.push_str(text);
                            body.push('\n');
                        }
                        i += 1;
                        continue;
                    }
                    Kind::Hunk | Kind::File | Kind::Conflict | Kind::Ours | Kind::Theirs => None,
                };
                last_kept = emitted.is_some();
                if let Some((marker, o, n)) = emitted {
                    body.push(marker);
                    body.push_str(text);
                    body.push('\n');
                    old_count += o;
                    new_count += n;
                    changed |= marker != ' ';
                }
                i += 1;
            }
            if !changed {
                continue;
            }
            any = true;
            let old_start = old_start as i64;
            let mut new_start = old_start + delta;
            if old_count == 0 {
                new_start += 1;
            } else if new_count == 0 {
                new_start -= 1;
            }
            out.push_str(&format!("@@ -{old_start},{old_count} +{},{new_count} @@\n", new_start.max(0)));
            out.push_str(&body);
            delta += new_count - old_count;
        }
        any.then(|| out.into_bytes())
    }

    fn addition_kept_after(&self, start: usize, excluded: &HashSet<usize>) -> bool {
        (start..self.lines.len())
            .take_while(|&i| self.lines[i].kind != Kind::Hunk)
            .any(|i| self.lines[i].kind == Kind::Added && !excluded.contains(&i))
    }

    /// Texte d'une ligne avec son `\r` éventuel (fichiers CRLF).
    fn raw_line(&self, line: &Line) -> &str {
        let (start, mut end) = (line.start as usize, line.end as usize);
        if self.text.as_bytes().get(end) == Some(&b'\r') {
            end += 1;
        }
        &self.text[start..end]
    }

    /// Lignes changées (ajoutées ou retirées) du bloc qui commence à `hunk`.
    pub fn hunk_changes(&self, hunk: usize) -> impl Iterator<Item = usize> + '_ {
        (hunk + 1..self.lines.len())
            .take_while(|&i| !matches!(self.lines[i].kind, Kind::Hunk | Kind::File))
            .filter(|&i| matches!(self.lines[i].kind, Kind::Added | Kind::Removed))
    }

    /// Chemin du fichier auquel appartient la ligne `index` (diff de commit).
    pub fn file_at(&self, index: usize) -> Option<&str> {
        self.lines[..=index.min(self.lines.len().saturating_sub(1))]
            .iter()
            .rev()
            .find(|l| l.kind == Kind::File)
            .map(|l| self.full_text(l))
    }
}

/// `a/x b/x` → `x` (quand les deux noms sont identiques), sinon le texte brut.
fn file_name_of(rest: &str) -> &str {
    let n = rest.len();
    if n >= 5 && (n - 5).is_multiple_of(2) {
        let half = (n - 5) / 2;
        if let (Some(a), Some(b)) = (rest.get(2..2 + half), rest.get(5 + half..))
            && rest.starts_with("a/")
            && a == b
        {
            return b;
        }
    }
    rest.rsplit_once(" b/").map_or(rest, |(_, b)| b)
}

fn common_prefix(a: &str, b: &str) -> usize {
    let mut n = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(n) {
        n -= 1;
    }
    n
}

fn common_suffix(a: &str, b: &str) -> usize {
    let mut n = a.bytes().rev().zip(b.bytes().rev()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(a.len() - n) || !b.is_char_boundary(b.len() - n) {
        n -= 1;
    }
    n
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
    fn un_diff_coupe_compte_tous_ses_fichiers() {
        let file = |name: &str, lines: usize| {
            format!("diff --git a/{name} b/{name}\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,{lines} @@\n{}", "+x\n".repeat(lines))
        };
        let d = Diff::parse_multi((file("a", MAX_LINES) + &file("b", 2)).as_bytes());
        assert!(d.truncated);
        assert_eq!((d.files.len(), d.file_count, d.added), (1, 2, MAX_LINES + 2));
    }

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

    #[test]
    fn mots_changes() {
        let d = Diff::parse(b"--- a/f\n+++ b/f\n@@ -1 +1 @@\n-let x = 1;\n+let x = 42;\n");
        let (r, a) = (d.lines[1], d.lines[2]);
        assert_eq!(&d.full_text(&r)[r.emph.0 as usize..r.emph.1 as usize], "1");
        assert_eq!(&d.full_text(&a)[a.emph.0 as usize..a.emph.1 as usize], "42");
    }

    #[test]
    fn patch_partiel() {
        let d = Diff::parse(b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n-a\n+A\n b\n-c\n+C\n");
        // On garde la 2e paire (lignes 4 et 5), on écarte la 1re (1 et 2).
        let patch = d.partial_patch(&HashSet::from([1, 2])).unwrap();
        assert_eq!(
            String::from_utf8(patch).unwrap(),
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n b\n-c\n+C\n"
        );
        assert!(d.partial_patch(&HashSet::from([1, 2, 4, 5])).is_none());
    }

    #[test]
    fn diff_de_commit() {
        let d = Diff::parse_multi(
            b"diff --git a/x y b/x y\n--- a/x y\n+++ b/x y\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/z b/z\nnew file mode 100644\n--- /dev/null\n+++ b/z\n@@ -0,0 +1 @@\n+z\n",
        );
        let files: Vec<_> = d.lines.iter().filter(|l| l.kind == Kind::File).map(|l| d.full_text(l)).collect();
        assert_eq!(files, ["x y", "z"]);
        assert_eq!(d.file_at(d.lines.len() - 1), Some("z"));
        assert_eq!((d.added, d.removed), (2, 1));
    }
}
