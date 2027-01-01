//! Pull requests : lues et créées par GitHub CLI (`gh`), qui a déjà les
//! identifiants. Ailleurs que sur GitHub, on ouvre la page du site.

use std::ffi::{OsStr, OsString};
use std::path::Path;

use crate::diff::Diff;
use crate::git::{Canceller, ErrorKind, GitError, Repo, Result, explain_local_error, hinted, run_command, tool};

/// Nombre de PR lues, au plus.
pub const LIMIT: usize = 50;
/// Un champ par information, séparés par U+001F ; une PR par ligne.
const FIELDS: &str = "number,url,headRefName,headRepositoryOwner,author,isDraft,statusCheckRollup,title";
const QUERY: &str = r#".[] | [.number, .url, .headRefName, (.headRepositoryOwner.login // ""), (.author.login // ""), .isDraft, ([.statusCheckRollup[]? | if .state then .state elif .status == "COMPLETED" then .conclusion else "PENDING" end] | join(",")), .title] | map(tostring) | join("\u001f")"#;

/// Nombre de dépôts GitHub proposés au clonage, au plus.
pub const REPO_LIMIT: usize = 200;
const REPO_QUERY: &str = r#".[] | [.nameWithOwner, .url, .sshUrl, .isPrivate] | map(tostring) | join("\u001f")"#;

/// Un dépôt GitHub que l'on peut cloner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepo {
    /// `compte/projet`.
    pub name: String,
    pub url: String,
    pub private: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    GitHub,
    GitLab,
    Bitbucket,
}

/// Le site qui héberge le dépôt distant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub site: Site,
    /// Adresse web du dépôt, sans `/` final.
    pub url: String,
}

impl Host {
    /// Reconnaît `git@hôte:a/b.git`, `ssh://git@hôte/a/b` et `https://hôte/a/b.git`.
    pub fn from_remote(remote: &str) -> Option<Host> {
        let (host, path) = split_remote(remote)?;
        let site = [("github", Site::GitHub), ("gitlab", Site::GitLab), ("bitbucket", Site::Bitbucket)]
            .into_iter()
            .find(|(name, _)| host.contains(name))?
            .1;
        // Un alias de `~/.ssh/config` n'est pas une adresse web.
        let host = match site {
            _ if host.contains('.') => host.as_str(),
            Site::GitHub => "github.com",
            Site::GitLab => "gitlab.com",
            Site::Bitbucket => "bitbucket.org",
        };
        Some(Host { site, url: format!("https://{host}/{path}") })
    }

    /// Page du site où créer une PR depuis `branch`.
    pub fn new_request(&self, branch: &str) -> String {
        let (url, branch) = (&self.url, encode(branch));
        match self.site {
            Site::GitHub => format!("{url}/compare/{branch}?expand=1"),
            Site::GitLab => format!("{url}/-/merge_requests/new?merge_request%5Bsource_branch%5D={branch}"),
            Site::Bitbucket => format!("{url}/pull-requests/new?source={branch}"),
        }
    }
}

fn split_remote(remote: &str) -> Option<(String, &str)> {
    let (authority, path) = match remote.split_once("://") {
        Some(("https" | "http" | "ssh" | "git", rest)) => rest.split_once('/')?,
        Some(_) => return None,
        None => remote.split_once(':')?,
    };
    let host = authority.rsplit('@').next()?.split(':').next()?.to_lowercase();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    (!host.is_empty() && path.contains('/')).then_some((host, path))
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Résultat de l'ensemble des vérifications (CI) d'une PR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checks {
    None,
    Running,
    Failed,
    Passed,
}

impl Checks {
    fn of(states: &str) -> Checks {
        let mut all = Checks::None;
        for state in states.split(',') {
            all = match state {
                "" => continue,
                "SUCCESS" | "NEUTRAL" | "SKIPPED" => if all == Checks::None { Checks::Passed } else { all },
                "PENDING" | "EXPECTED" => Checks::Running,
                // Un échec suffit, même si le reste tourne encore.
                _ => return Checks::Failed,
            };
        }
        all
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pr {
    pub number: u32,
    pub url: String,
    pub branch: String,
    /// Compte à qui appartient la branche.
    owner: String,
    pub author: String,
    pub draft: bool,
    pub checks: Checks,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prs {
    pub open: Vec<Pr>,
    /// Celle de la branche actuelle.
    pub current: Option<u32>,
    /// Branche par défaut du dépôt distant.
    pub base: String,
}

impl Prs {
    pub fn current(&self) -> Option<&Pr> {
        self.open.iter().find(|pr| Some(pr.number) == self.current)
    }
}

/// Façon de fusionner une PR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Merge,
    Squash,
    Rebase,
}

const DETAILS: &str = "state,isDraft,mergeable,mergeStateStatus,headRefOid,baseRefOid,number,url,headRefName,baseRefName,author,statusCheckRollup,title,body";
const DETAILS_QUERY: &str = r#"[.state, .isDraft, .mergeable, .mergeStateStatus, .headRefOid, .baseRefOid, .number, .url, .headRefName, .baseRefName, (.author.login // ""), ([.statusCheckRollup[]? | if .state then .state elif .status == "COMPLETED" then .conclusion else "PENDING" end] | join(",")), .title, .body] | map(tostring) | join("\u001f")"#;
const METHODS: &str = "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed";
const METHODS_QUERY: &str = "[.mergeCommitAllowed, .squashMergeAllowed, .rebaseMergeAllowed] | map(tostring) | join(\",\")";

/// Une PR lue en entier, avant de la fusionner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrDetails {
    pub number: u32,
    pub url: String,
    pub branch: String,
    pub base: String,
    pub author: String,
    pub checks: Checks,
    pub title: String,
    pub body: String,
    /// Dernier commit lu : c'est lui, et rien de plus récent, que l'on fusionne.
    pub head: String,
    base_head: String,
    /// Méthodes que le dépôt autorise.
    pub methods: Vec<Method>,
    state: String,
    draft: bool,
    mergeable: String,
    merge_state: String,
}

impl PrDetails {
    /// Pourquoi GitHub refuserait de la fusionner maintenant.
    pub fn blocked(&self) -> Option<String> {
        let base = &self.base;
        Some(match (self.state.as_str(), self.mergeable.as_str(), self.merge_state.as_str()) {
            ("MERGED", ..) => "Elle est déjà fusionnée.".to_owned(),
            (state, ..) if state != "OPEN" => "Elle est fermée.".to_owned(),
            _ if self.draft => "C'est encore un brouillon.".to_owned(),
            (_, "CONFLICTING", _) => format!("Elle est en conflit avec {base} : fusionne d'abord {base} dans sa branche."),
            (.., "BEHIND") => format!("Sa branche doit d'abord recevoir les derniers commits de {base}."),
            (.., "BLOCKED") => "Les règles du dépôt la bloquent : relecture ou vérification manquante.".to_owned(),
            _ if self.methods.is_empty() => "Ce dépôt n'autorise aucune façon de fusionner.".to_owned(),
            _ => return None,
        })
    }
}

fn parse_details(out: &str, methods: &str) -> Option<PrDetails> {
    let f: Vec<&str> = out.splitn(14, '\u{1f}').collect();
    let [state, draft, mergeable, merge_state, head, base_head, number, url, branch, base, author, checks, title, body] = f[..] else {
        return None;
    };
    Some(PrDetails {
        number: number.parse().ok()?,
        url: url.to_owned(),
        branch: branch.to_owned(),
        base: base.to_owned(),
        author: author.to_owned(),
        checks: Checks::of(checks),
        title: title.to_owned(),
        body: body.replace("\r\n", "\n").trim().to_owned(),
        head: head.to_owned(),
        base_head: base_head.to_owned(),
        methods: [Method::Merge, Method::Squash, Method::Rebase]
            .into_iter()
            .zip(methods.trim().split(','))
            .filter_map(|(method, allowed)| (allowed == "true").then_some(method))
            .collect(),
        state: state.to_owned(),
        draft: draft == "true",
        mergeable: mergeable.to_owned(),
        merge_state: merge_state.to_owned(),
    })
}

/// Une PR à créer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewPr {
    pub base: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
}

fn parse_list(out: &str) -> Vec<Pr> {
    out.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.splitn(8, '\u{1f}').collect();
            let [number, url, branch, owner, author, draft, checks, title] = f[..] else { return None };
            Some(Pr {
                number: number.parse().ok()?,
                url: url.to_owned(),
                branch: branch.to_owned(),
                owner: owner.to_owned(),
                author: author.to_owned(),
                draft: draft == "true",
                checks: Checks::of(checks),
                title: title.to_owned(),
            })
        })
        .collect()
}

/// GitHub CLI.
#[derive(Clone, Debug)]
pub struct Gh(pub OsString);

impl Default for Gh {
    fn default() -> Self {
        Gh("gh".into())
    }
}

impl Gh {
    fn run<S: AsRef<OsStr>>(&self, dir: &Path, args: &[S], cancel: &Canceller) -> Result<String> {
        let mut cmd = tool(&self.0, dir);
        cmd.args(args).env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").env("NO_COLOR", "1");
        let done = run_command(cmd, cancel).map_err(|e| match e.kind {
            ErrorKind::Missing => GitError::new(
                ErrorKind::Missing,
                "GitHub CLI est introuvable. Installe-le depuis https://cli.github.com, puis « gh auth login ».",
            ),
            _ => e,
        })?;
        if done.success { Ok(done.out) } else { Err(explain(&done.err)) }
    }

    /// Les dépôts du compte connecté, avec l'adresse du protocole qu'il préfère.
    pub fn repos(&self, dir: &Path, cancel: &Canceller) -> Result<Vec<RemoteRepo>> {
        let limit = REPO_LIMIT.to_string();
        let fields = "nameWithOwner,url,sshUrl,isPrivate";
        let out = self.run(dir, &["repo", "list", "--limit", &limit, "--json", fields, "--jq", REPO_QUERY], cancel)?;
        let ssh = self.run(dir, &["config", "get", "git_protocol"], cancel).is_ok_and(|p| p.trim() == "ssh");
        Ok(out
            .lines()
            .filter_map(|line| {
                let [name, https, by_ssh, private] = line.split('\u{1f}').collect::<Vec<_>>()[..] else { return None };
                let url = if ssh { by_ssh.to_owned() } else { format!("{https}.git") };
                Some(RemoteRepo { name: name.to_owned(), url, private: private == "true" })
            })
            .collect())
    }

    pub fn list(&self, repo: &Repo, cancel: &Canceller) -> Result<Prs> {
        let limit = LIMIT.to_string();
        let open = parse_list(&self.run(&repo.root, &["pr", "list", "--limit", &limit, "--json", FIELDS, "--jq", QUERY], cancel)?);
        let base = match repo.default_branch() {
            Some(base) => base,
            None => {
                let query = ["repo", "view", "--json", "defaultBranchRef", "--jq", ".defaultBranchRef.name"];
                self.run(&repo.root, &query, cancel)?.trim().to_owned()
            }
        };
        let current = repo.tracked().and_then(|(remote, merge)| {
            let owner = split_remote(&remote).and_then(|(_, path)| path.split('/').next().map(str::to_owned));
            let mine = |pr: &&Pr| {
                merge == format!("refs/pull/{}/head", pr.number)
                    || merge.strip_prefix("refs/heads/") == Some(&pr.branch)
                        && owner.as_ref().is_some_and(|o| o.eq_ignore_ascii_case(&pr.owner))
            };
            open.iter().find(mine).map(|pr| pr.number)
        });
        Ok(Prs { open, current, base })
    }

    /// Une PR et son diff.
    pub fn read(&self, repo: &Repo, number: u32) -> Result<(PrDetails, Diff)> {
        let id = number.to_string();
        // Un `Canceller` ne suit qu'un processus : chaque lecture a le sien.
        let run = |args: &[&str]| self.run(&repo.root, args, &Canceller::default());
        let (details, methods, diff) = std::thread::scope(|s| {
            let details = s.spawn(|| run(&["pr", "view", &id, "--json", DETAILS, "--jq", DETAILS_QUERY]));
            let methods = s.spawn(|| run(&["repo", "view", "--json", METHODS, "--jq", METHODS_QUERY]));
            let diff = run(&["pr", "diff", &id, "--color", "never"]);
            (details.join(), methods.join(), diff)
        });
        let lost = || GitError::from("La lecture de la PR a échoué.");
        let (details, methods) = (details.map_err(|_| lost())??, methods.map_err(|_| lost())??);
        let details = parse_details(&details, &methods).ok_or_else(lost)?;
        let diff = match diff {
            Ok(diff) => Ok(Diff::parse_multi(diff.as_bytes())),
            // Au-delà de 300 fichiers ou 20 000 lignes, GitHub refuse : git le calcule ici.
            Err(e) if e.message.contains("HTTP 406") => {
                let source = details.url.split("/pull/").next().unwrap_or_default();
                repo.fetched_diff(source, &details.base_head, &details.head, &Canceller::default())
            }
            Err(e) => Err(e),
        };
        // Sans diff, la PR reste lisible.
        let diff = diff.unwrap_or_else(|e| Diff::message(format!("Le diff de la PR n'a pas pu être lu. {}", e.message)));
        Ok((details, diff))
    }

    /// Fusionne la PR sur GitHub, si son dernier commit est toujours `head`.
    pub fn merge(&self, repo: &Repo, number: u32, method: Method, head: &str, cancel: &Canceller) -> Result<()> {
        let number = number.to_string();
        let method = match method {
            Method::Merge => "--merge",
            Method::Squash => "--squash",
            Method::Rebase => "--rebase",
        };
        self.run(&repo.root, &["pr", "merge", &number, method, "--match-head-commit", head], cancel)?;
        // Avec une file de fusion, GitHub accepte mais fusionne plus tard.
        match self.run(&repo.root, &["pr", "view", &number, "--json", "state", "--jq", ".state"], cancel) {
            Ok(state) if state.trim() != "MERGED" => {
                Err("GitHub a accepté la demande, mais la PR attend encore son tour ou ses vérifications.".into())
            }
            _ => Ok(()),
        }
    }

    /// Passe sur la branche de la PR, en la récupérant au besoin.
    pub fn checkout(&self, repo: &Repo, number: u32, cancel: &Canceller) -> Result<()> {
        self.run(&repo.root, &["pr", "checkout", &number.to_string()], cancel).map(drop).map_err(explain_local_error)
    }

    pub fn create(&self, repo: &Repo, pr: &NewPr, cancel: &Canceller) -> Result<()> {
        // `--option=valeur` : un titre peut commencer par un tiret.
        let mut args = vec!["pr".to_owned(), "create".to_owned()];
        args.push(format!("--base={}", pr.base.trim()));
        args.push(format!("--title={}", pr.title.trim()));
        args.push(format!("--body={}", pr.body.trim()));
        if pr.draft {
            args.push("--draft".to_owned());
        }
        self.run(&repo.root, &args, cancel).map(drop)
    }
}

fn explain(err: &str) -> GitError {
    let has = |needles: &[&str]| needles.iter().any(|n| err.contains(n));
    if has(&["gh auth login", "HTTP 401", "Bad credentials"]) {
        hinted(ErrorKind::Auth, "GitHub CLI n'est pas connecté. Dans un terminal : « gh auth login ».", err)
    } else if has(&["No default remote repository"]) {
        hinted(ErrorKind::Other, "Ce dépôt a plusieurs dépôts distants. Dans un terminal, choisis le principal : « gh repo set-default ».", err)
    } else if has(&["error connecting to", "Could not resolve host", "dial tcp"]) {
        hinted(ErrorKind::Offline, "GitHub est injoignable. Vérifie ta connexion.", err)
    } else if has(&["Head branch was modified", "head commit"]) {
        hinted(ErrorKind::Other, "De nouveaux commits sont arrivés dans cette PR : relis-la avant de la fusionner.", err)
    } else if has(&["not mergeable", "is not in a mergeable state"]) {
        hinted(ErrorKind::Other, "GitHub refuse de fusionner cette PR : conflit, relecture ou vérification manquante.", err)
    } else if has(&["already exists"]) {
        hinted(ErrorKind::Other, "Une PR existe déjà pour cette branche.", err)
    } else if has(&["No commits between"]) {
        hinted(ErrorKind::Other, "Cette branche n'a aucun commit de plus que la branche visée.", err)
    } else if err.is_empty() {
        "GitHub CLI a échoué sans dire pourquoi.".into()
    } else {
        err.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresses_des_sites() {
        let url = |remote| Host::from_remote(remote).map(|h| h.url);
        for remote in [
            "git@github.com:moi/projet.git",
            "https://github.com/moi/projet",
            "https://jeton@github.com/moi/projet.git",
            "ssh://git@github.com:22/moi/projet.git",
            "github-perso:moi/projet.git",
        ] {
            assert_eq!(url(remote).as_deref(), Some("https://github.com/moi/projet"), "{remote}");
        }
        assert_eq!(url("../distant.git"), None);
        assert_eq!(url("/srv/github/projet.git"), None);
        assert_eq!(url(r"C:\depots\projet"), None);
        assert_eq!(url("git@exemple.org:moi/projet.git"), None);
        let lab = Host::from_remote("git@gitlab.exemple.org:a/b/c.git").unwrap();
        assert_eq!(
            lab.new_request("essai#1"),
            "https://gitlab.exemple.org/a/b/c/-/merge_requests/new?merge_request%5Bsource_branch%5D=essai%231"
        );
    }

    #[test]
    fn ce_qui_bloque_une_fusion() {
        let read = |state: &str, draft: &str, mergeable: &str, merge_state: &str, methods: &str| {
            let rest = "abc\u{1f}def\u{1f}7\u{1f}url\u{1f}b\u{1f}main\u{1f}moi\u{1f}\u{1f}T\u{1f}un\u{1f}deux";
            parse_details(&[state, draft, mergeable, merge_state, rest].join("\u{1f}"), methods).unwrap()
        };
        let pr = read("OPEN", "false", "MERGEABLE", "CLEAN", "true,false,true\n");
        assert_eq!((pr.blocked(), &pr.methods[..]), (None, &[Method::Merge, Method::Rebase][..]));
        assert_eq!((pr.head.as_str(), pr.body.as_str()), ("abc", "un\u{1f}deux"));
        // Une vérification facultative en échec ne bloque pas.
        assert_eq!(read("OPEN", "false", "MERGEABLE", "UNSTABLE", "true,true,true").blocked(), None);
        for (pr, reason) in [
            (read("MERGED", "false", "UNKNOWN", "UNKNOWN", "true,true,true"), "déjà fusionnée"),
            (read("CLOSED", "false", "MERGEABLE", "CLEAN", "true,true,true"), "fermée"),
            (read("OPEN", "true", "MERGEABLE", "DRAFT", "true,true,true"), "brouillon"),
            (read("OPEN", "false", "CONFLICTING", "DIRTY", "true,true,true"), "conflit avec main"),
            (read("OPEN", "false", "MERGEABLE", "BLOCKED", "true,true,true"), "règles"),
            (read("OPEN", "false", "MERGEABLE", "CLEAN", "false,false,false"), "aucune façon"),
        ] {
            assert!(pr.blocked().unwrap().contains(reason), "{reason}");
        }
    }

    #[test]
    fn bilan_des_verifications() {
        assert_eq!(Checks::of(""), Checks::None);
        assert_eq!(Checks::of("SUCCESS,SKIPPED,NEUTRAL"), Checks::Passed);
        assert_eq!(Checks::of("SUCCESS,PENDING,SUCCESS"), Checks::Running);
        assert_eq!(Checks::of("PENDING,FAILURE"), Checks::Failed);
        assert_eq!(Checks::of("SUCCESS,TIMED_OUT"), Checks::Failed);
    }
}
