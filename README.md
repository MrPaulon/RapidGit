# RapidGit

Client Git de bureau, 100 % Rust natif (egui). Pas de navigateur embarqué.

## Lancer

Il faut [Rust](https://rustup.rs) récent et `git` 2.30 ou plus.

```sh
cargo run --release              # rouvre le dernier dépôt
cargo run --release -- ~/projet  # ouvre ce dépôt
cargo install --path .           # installe la commande « rapidgit »
```

Sous Linux, il faut aussi un compilateur C et les bibliothèques habituelles de
bureau (X11 ou Wayland, OpenGL, fontconfig, GTK 3).

## Fonctions

- **Tous les dépôts** : l'état de chaque dépôt récent (branche, commits à
  pousser ou à tirer, fichiers modifiés, stash) dans un tableau filtrable, et un
  fetch de tous d'un clic ;
- **cloner un dépôt** : adresse HTTPS ou SSH, ou choix parmi tes dépôts GitHub si
  GitHub CLI est connecté ; un clone annulé ne laisse rien derrière lui ;
- fichiers modifiés, filtre, diff de chaque fichier, avec coloration
  syntaxique, mots changés mis en avant et recherche (Ctrl/⌘ + F) ;
- commit de tous les fichiers, d'une sélection, ou **de certaines lignes
  seulement** : coche les lignes ou les blocs dans le diff ;
- modification du dernier commit (amend), message ou contenu ;
- **annuler les changements** d'un fichier ou des fichiers cochés, avec
  confirmation ;
- clic droit sur un fichier : ouvrir, afficher dans le Finder ou
  l'Explorateur, ajouter au `.gitignore` (le fichier, son extension, son
  dossier) ;
- **branches** : changer, créer, supprimer, suivre une branche distante ;
- **historique** : commits à pousser d'un côté, déjà poussés de l'autre, avec le
  message et le diff de chacun ; annuler le dernier s'il n'est pas poussé,
  défaire un commit (revert), créer une branche ou un tag dessus ;
- **historique d'un fichier**, renommages compris, et auteur de chaque ligne
  (blame) : depuis le menu du fichier, dans les changements ou dans un commit ;
- **cherry-pick** : « … » à côté d'une branche, « Voir ses commits », puis
  reprendre celui que tu veux ;
- mettre de côté les changements (stash), voir le contenu de chaque stash,
  réappliquer ou supprimer celui que tu choisis ;
- fetch, pull, push, publication d'une nouvelle branche, push forcé protégé
  (`--force-with-lease --force-if-includes`), annulation, fetch automatique toutes les 10 minutes ;
- **pull requests** GitHub : celle de la branche et l'état de sa CI, création,
  lecture (description et diff), fusion, passage sur la branche d'une autre.
  Commentaires et relectures restent sur GitHub. Il faut [GitHub CLI](https://cli.github.com)
  connecté (`gh auth login`) ; sans lui, et sur GitLab ou Bitbucket, la page de
  création s'ouvre dans le navigateur ;
- **fusions** : fusionner une branche, régler chaque conflit dans l'application
  (version actuelle, entrante ou les deux), fichiers à corriger regroupés, commit de fusion une fois les
  conflits réglés, ou abandon. Un cherry-pick ou un revert en conflit se règle de
  la même façon ;
- en cas d'erreur, la suite logique est proposée : pull après un push refusé,
  stash quand des changements bloquent, etc. ;
- brouillons de commit conservés d'une session à l'autre ;
- thème clair ou sombre selon le système.

| Raccourci | Action |
|---|---|
| Ctrl/⌘ + Entrée | Committer |
| Ctrl/⌘ + F | Rechercher dans le diff (Entrée : suivant, Maj + Entrée : précédent) |
| ↑ ↓ | Fichier ou commit précédent / suivant |
| F5 | Rafraîchir |
| Échap | Fermer la recherche ou la fenêtre de confirmation |

## Identifiants GitHub

L'application utilise ceux de ton `git`. Si `git push` marche dans ton terminal
sans rien demander, il marche ici. Sinon, avec GitHub CLI : `gh auth login`,
puis `gh auth setup-git`.

Pour les commits signés, il faut un outil de signature qui n'a pas besoin du
terminal (pinentry-mac sous macOS, ou un agent déjà déverrouillé).

## Architecture

| Fichier | Rôle |
|---|---|
| `src/git.rs` | Toutes les commandes git, l'analyse de leur sortie, les erreurs typées |
| `src/diff.rs` | Diff compact : un tampon de texte et des positions ; patch partiel |
| `src/highlight.rs` | Coloration syntaxique (syntect), hors du fil de l'interface |
| `src/worker.rs` | Fils de travail, pour ne jamais bloquer l'interface |
| `src/watch.rs` | Surveillance des fichiers du dépôt |
| `src/conflict.rs` | Conflits d'un fichier : les repérer, garder un côté |
| `src/forge.rs` | Pull requests, par GitHub CLI |
| `src/config.rs` | Dépôts récents, brouillons, réglages |
| `src/system.rs` | Ouvrir un fichier, l'afficher dans le gestionnaire de fichiers |
| `src/icon.rs` | Icône dessinée par le code |
| `src/app/` | Interface : `mod.rs` (état et actions), `top_bar.rs`, `sidebar.rs`, `main_view.rs`, `history.rs`, `repos.rs`, `diff_view.rs`, `dialogs.rs`, `clone.rs`, `stash.rs`, `pulls.rs`, `widgets.rs`, `icons.rs`, `theme.rs` |
| `assets/fonts/` | IBM Plex Sans et Mono, intégrées à l'exécutable (licence OFL) |

Choix faits pour la vitesse :

- seules les lignes visibles sont dessinées, dans les listes comme dans le diff ;
- git et le disque ne sont jamais appelés depuis le fil de l'interface ;
- si tu changes vite de fichier, les diffs dépassés sont sautés ;
- le statut n'est relu que quand un fichier change (surveillance du système),
  avec une relecture de sécurité toutes les 30 s ; sans surveillance possible,
  il est relu toutes les quelques secondes ;
- le diff n'est recalculé que si le fichier, l'index ou HEAD ont changé ;
- le diff s'affiche tout de suite, la coloration arrive juste après ;
- en arrière-plan, l'application ne relit rien.

Sur un très gros dépôt, sous Windows ou macOS, `git config core.fsmonitor true`
réduit nettement le temps de `git status`.

## Commit de certaines lignes

Les lignes choisies sont appliquées dans un index temporaire, à partir du
dernier commit, puis committées : les hooks tournent normalement, et ton index
réel n'est mis à jour que pour les fichiers committés. Si le fichier change sur
le disque entre-temps, la sélection est oubliée et le fichier sera committé en
entier : l'application le signale.

## Paquets

```sh
cargo run --example icone          # régénère assets/icon.png
cargo install cargo-packager
cargo packager --release           # .app/.dmg, installateur Windows, .deb/AppImage
```

Pousser un tag `v…` lance `.github/workflows/release.yml`, qui construit les
paquets des trois systèmes et les publie dans une release GitHub.

Sous macOS, l'app est signée sans compte Apple Developer : au premier lancement,
il faut l'autoriser dans Réglages Système > Confidentialité et sécurité >
« Ouvrir quand même ».

## Tests

`cargo test` crée de vrais dépôts temporaires. GitHub Actions compile, passe
clippy et teste sous Linux, macOS et Windows (`.github/workflows/build.yml`).
