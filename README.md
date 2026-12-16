# RapidGit

Client Git de bureau, 100 % Rust natif (egui). Pas de navigateur embarqué.

## Lancer

Il faut [Rust](https://rustup.rs) récent et `git` 2.26 ou plus.

```sh
cargo run --release              # rouvre le dernier dépôt
cargo run --release -- ~/projet  # ouvre ce dépôt
cargo install --path .           # installe la commande « rapidgit »
```

Sous Linux, il faut aussi un compilateur C et les bibliothèques habituelles de
bureau (X11 ou Wayland, OpenGL, fontconfig).

## Fonctions

- fichiers modifiés, filtre, diff de chaque fichier ;
- commit de tous les fichiers ou d'une sélection ;
- fetch, pull, push, publication d'une nouvelle branche, annulation ;
- conflits signalés, commit de fusion ;
- thème clair ou sombre selon le système.

| Raccourci | Action |
|---|---|
| Ctrl/⌘ + Entrée | Committer |
| ↑ ↓ | Fichier précédent / suivant |
| F5 | Rafraîchir |

## Identifiants GitHub

L'application utilise ceux de ton `git`. Si `git push` marche dans ton terminal
sans rien demander, il marche ici. Sinon, avec GitHub CLI : `gh auth login`,
puis `gh auth setup-git`.

## Architecture

| Fichier | Rôle |
|---|---|
| `src/git.rs` | Toutes les commandes git et l'analyse de leur sortie |
| `src/diff.rs` | Diff compact : un tampon de texte et des positions |
| `src/worker.rs` | Fils de travail, pour ne jamais bloquer l'interface |
| `src/app.rs` | Interface |
| `src/config.rs` | Dépôts récents |

Choix faits pour la vitesse :

- seules les lignes visibles sont dessinées, dans la liste comme dans le diff ;
- git et le disque ne sont jamais appelés depuis le fil de l'interface ;
- si tu changes vite de fichier, les diffs dépassés sont sautés ;
- en arrière-plan, l'application ne relit rien.

Sur un très gros dépôt, sous Windows ou macOS, `git config core.fsmonitor true`
réduit nettement le temps de `git status`.

## Tests

`cargo test` crée de vrais dépôts temporaires. GitHub Actions compile et teste
sous Linux, macOS et Windows (`.github/workflows/build.yml`).
