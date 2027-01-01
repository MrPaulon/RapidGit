//! Pull requests : lues et créées par GitHub CLI (`gh`), qui a déjà les
//! identifiants. Ailleurs que sur GitHub, on ouvre la page du site.

use std::ffi::{OsStr, OsString};
use std::path::Path;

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
    fn bilan_des_verifications() {
        assert_eq!(Checks::of(""), Checks::None);
        assert_eq!(Checks::of("SUCCESS,SKIPPED,NEUTRAL"), Checks::Passed);
        assert_eq!(Checks::of("SUCCESS,PENDING,SUCCESS"), Checks::Running);
        assert_eq!(Checks::of("PENDING,FAILURE"), Checks::Failed);
        assert_eq!(Checks::of("SUCCESS,TIMED_OUT"), Checks::Failed);
    }
}
