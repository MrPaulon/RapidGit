//! Coloration syntaxique des diffs, calculée hors du fil de l'interface.

use std::sync::OnceLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{Color, Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

use crate::diff::{Diff, Kind, MAX_LINE_BYTES, Token};

/// Au-delà, la coloration coûterait plus qu'elle n'apporte.
const MAX_HIGHLIGHT_LINES: usize = 20_000;

struct Assets {
    syntaxes: SyntaxSet,
    dark: Theme,
    light: Theme,
}

fn assets() -> &'static Assets {
    static ASSETS: OnceLock<Assets> = OnceLock::new();
    ASSETS.get_or_init(|| {
        let mut themes = ThemeSet::load_defaults().themes;
        Assets {
            syntaxes: SyntaxSet::load_defaults_newlines(),
            dark: themes.remove("base16-ocean.dark").expect("thème sombre"),
            light: themes.remove("InspiredGitHub").expect("thème clair"),
        }
    })
}

fn syntax_for<'a>(set: &'a SyntaxSet, path: &str) -> Option<&'a SyntaxReference> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map_or(name, |(_, e)| e);
    set.find_syntax_by_extension(ext).or_else(|| set.find_syntax_by_extension(name))
}

/// Colore `diff`. `path` sert à deviner le langage ; pour le diff d'un commit,
/// chaque fichier a le sien.
pub fn highlight(diff: &mut Diff, path: &str, dark: bool) {
    if diff.lines.is_empty() || diff.lines.len() > MAX_HIGHLIGHT_LINES {
        return;
    }
    let a = assets();
    let theme = if dark { &a.dark } else { &a.light };
    let default_fg = theme.settings.foreground.unwrap_or(Color::BLACK);
    let mut syntax = syntax_for(&a.syntaxes, path);
    // Deux états : l'ancienne version et la nouvelle avancent séparément.
    let mut states: Option<(HighlightLines, HighlightLines)> = None;
    let mut out = Vec::with_capacity(diff.lines.len());
    let mut any = false;
    let mut seen_hunk = false;

    for (i, line) in diff.lines.iter().enumerate() {
        match line.kind {
            Kind::File => {
                syntax = syntax_for(&a.syntaxes, diff.full_text(line));
                states = None;
                out.push(Vec::new());
                continue;
            }
            Kind::Hunk | Kind::Conflict => {
                seen_hunk = true;
                // Chaque bloc repart de zéro : on ne voit pas ce qui précède.
                states = syntax.map(|s| (HighlightLines::new(s, theme), HighlightLines::new(s, theme)));
                out.push(Vec::new());
                continue;
            }
            Kind::Note => {
                out.push(Vec::new());
                continue;
            }
            _ => {}
        }
        if states.is_none() && !seen_hunk && i == 0 {
            // Fichier nouveau, sans en-tête de bloc.
            states = syntax.map(|s| (HighlightLines::new(s, theme), HighlightLines::new(s, theme)));
        }
        let Some((old, new)) = &mut states else {
            out.push(Vec::new());
            continue;
        };
        let text = diff.full_text(line);
        if text.len() > MAX_LINE_BYTES {
            out.push(Vec::new());
            continue;
        }
        let input = format!("{text}\n");
        let ranges = match line.kind {
            Kind::Removed | Kind::Ours => old.highlight_line(&input, &a.syntaxes),
            Kind::Added | Kind::Theirs => new.highlight_line(&input, &a.syntaxes),
            _ => {
                let _ = old.highlight_line(&input, &a.syntaxes);
                new.highlight_line(&input, &a.syntaxes)
            }
        };
        let Ok(ranges) = ranges else {
            out.push(Vec::new());
            continue;
        };
        let mut tokens = Vec::new();
        let mut pos = 0u32;
        for (style, piece) in ranges {
            let len = piece.len() as u32;
            let end = (pos + len).min(text.len() as u32);
            let c = style.foreground;
            if end > pos && c != default_fg {
                tokens.push(Token { start: pos, end, rgb: [c.r, c.g, c.b] });
            }
            pos += len;
        }
        any |= !tokens.is_empty();
        out.push(tokens);
    }
    if any {
        diff.set_tokens(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colore_un_diff_rust() {
        for dark in [true, false] {
            let mut d = Diff::parse(b"--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-fn a() {}\n+fn b() { let s = \"x\"; }\n");
            highlight(&mut d, "src/x.rs", dark);
            assert!(d.has_tokens());
            assert!(!d.tokens(2).is_empty());
        }
        let mut d = Diff::parse_multi(b"diff --git a/x.py b/x.py\n--- a/x.py\n+++ b/x.py\n@@ -0,0 +1 @@\n+def f(): pass\n");
        highlight(&mut d, "", true);
        assert!(!d.tokens(2).is_empty());
    }
}
