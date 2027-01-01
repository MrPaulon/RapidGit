//! Conflits d'un fichier : les repérer entre leurs marqueurs, garder un côté.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Déjà dans la branche actuelle.
    Ours,
    /// Ce que l'opération apporte.
    Theirs,
    Both,
}

/// Un conflit, en positions dans le fichier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// Marqueurs compris.
    pub whole: Range<usize>,
    pub ours: Range<usize>,
    pub theirs: Range<usize>,
    /// Ce que git a écrit après `>>>>>>>` : une branche, un commit…
    pub label: String,
}

fn is_marker(line: &[u8], mark: u8) -> bool {
    line.len() >= 7 && line[..7].iter().all(|&b| b == mark) && matches!(line.get(7), None | Some(b' ' | b'\r' | b'\n'))
}

/// Les conflits complets de `bytes`, dans l'ordre.
pub fn find(bytes: &[u8]) -> Vec<Conflict> {
    let mut out = Vec::new();
    // Début du conflit, début et fin de notre côté, début de l'autre.
    let mut start: Option<(usize, usize)> = None;
    let mut ours_end = None;
    let mut theirs = None;
    let mut at = 0;
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        let next = at + line.len();
        if is_marker(line, b'<') {
            (start, ours_end, theirs) = (Some((at, next)), None, None);
        } else if let Some((whole, ours)) = start {
            if theirs.is_none() && is_marker(line, b'|') {
                // Version commune (`merge.conflictStyle=diff3`) : ni l'un ni l'autre.
                ours_end = ours_end.or(Some(at));
            } else if theirs.is_none() && is_marker(line, b'=') {
                ours_end = ours_end.or(Some(at));
                theirs = Some(next);
            } else if let (Some(end), Some(theirs_start)) = (ours_end, theirs)
                && is_marker(line, b'>')
            {
                out.push(Conflict {
                    whole: whole..next,
                    ours: ours..end,
                    theirs: theirs_start..at,
                    label: String::from_utf8_lossy(&line[7..]).trim().to_owned(),
                });
                start = None;
            }
        }
        at = next;
    }
    out
}

/// `bytes` avec le conflit `index` remplacé par `side`. `None` s'il n'est plus
/// celui que l'on avait affiché (`expected`).
pub fn resolve(bytes: &[u8], index: usize, expected: &[u8], side: Side) -> Option<Vec<u8>> {
    let c = find(bytes).into_iter().nth(index).filter(|c| &bytes[c.whole.clone()] == expected)?;
    let (ours, theirs) = (&bytes[c.ours], &bytes[c.theirs]);
    let kept: &[&[u8]] = match side {
        Side::Ours => &[ours],
        Side::Theirs => &[theirs],
        Side::Both => &[ours, theirs],
    };
    let mut out = bytes[..c.whole.start].to_vec();
    kept.iter().for_each(|k| out.extend_from_slice(k));
    out.extend_from_slice(&bytes[c.whole.end..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "a\n<<<<<<< HEAD\nici\n=======\nlà\r\n>>>>>>> autre\nb\n<<<<<<< HEAD\n||||||| base\nvieux\n=======\nneuf\n>>>>>>> autre";

    fn keep(text: &str, index: usize, side: Side) -> String {
        let c = &find(text.as_bytes())[index];
        let out = resolve(text.as_bytes(), index, &text.as_bytes()[c.whole.clone()], side).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn garder_un_cote() {
        assert_eq!(find(TEXT.as_bytes()).len(), 2);
        assert_eq!(find(TEXT.as_bytes())[0].label, "autre");
        let one = keep(TEXT, 0, Side::Both);
        assert!(one.starts_with("a\nici\nlà\r\nb\n<<<<<<<"));
        assert_eq!(keep(&one, 0, Side::Ours), "a\nici\nlà\r\nb\n");
        assert_eq!(keep(&one, 0, Side::Theirs), "a\nici\nlà\r\nb\nneuf\n");
        assert!(keep(TEXT, 0, Side::Theirs).starts_with("a\nlà\r\nb\n"));
    }

    #[test]
    fn un_conflit_modifie_entre_temps_est_refuse() {
        assert_eq!(resolve(TEXT.as_bytes(), 0, b"autre chose", Side::Ours), None);
        assert_eq!(resolve(TEXT.as_bytes(), 5, b"", Side::Ours), None);
    }

    #[test]
    fn marqueurs_incomplets_ou_ressemblants() {
        assert!(find(b"Titre\n=======\ntexte\n").is_empty());
        assert!(find(b"<<<<<<< HEAD\nici\n=======\nla\n").is_empty());
        assert!(find(b"<<<<<<<<< a\n=========\n>>>>>>>>> b\n").is_empty());
    }
}
