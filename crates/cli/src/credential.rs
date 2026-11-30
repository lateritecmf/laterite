//! `lat credential`: named credentials for plugin sources that need signing in to.
//!
//! A `plugins/plugins.toml` entry names its credential (`credential = "acme-git"`),
//! never the secret. The credentials themselves live outside every repository, in
//! `credentials.toml` under `lat`'s config folder (`$LAT_CREDENTIALS` overrides the
//! path), and each one is tied to the domain it may be sent to. In CI one
//! environment variable, `LAT_CREDENTIAL_<NAME>`, carries the secret instead.
//!
//! Git receives the credential as an `http.<url>.extraheader` set through the
//! `GIT_CONFIG_*` environment, so it never appears in a URL, a process list, or a
//! clone's `.git/config`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{bail, Context, Result};
use base64::Engine;
use clap::{Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

/// The environment variable that overrides the credentials file's path.
const FILE_ENV: &str = "LAT_CREDENTIALS";
/// The prefix of the per-credential secret variable (`LAT_CREDENTIAL_ACME_GIT`).
const SECRET_ENV_PREFIX: &str = "LAT_CREDENTIAL_";

#[derive(Subcommand)]
pub enum CredentialCommand {
    /// Store a credential for a source domain. The secret is asked for unless it
    /// comes from an environment variable or a command.
    Add {
        /// The name a `plugins.toml` entry refers to (`acme-git`).
        name: String,
        /// How the secret is presented.
        #[arg(long, value_enum)]
        kind: Kind,
        /// The host the credential may be sent to (`github.com`).
        #[arg(long)]
        domain: String,
        /// The account name, for `basic` and `bitbucket`.
        #[arg(long)]
        username: Option<String>,
        /// Read the secret from this environment variable each time.
        #[arg(long, conflicts_with = "secret_command")]
        secret_env: Option<String>,
        /// Run this command each time and use its output (`gh auth token`).
        #[arg(long)]
        secret_command: Option<String>,
    },
    /// List the stored credentials, never their secrets.
    List,
    /// Remove a stored credential.
    Remove {
        /// The credential's name.
        name: String,
    },
}

/// How a credential's secret is presented to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A username and password.
    Basic,
    /// A GitHub token (personal, fine-grained, or a GitHub App installation token).
    Github,
    /// A GitLab personal, project or group access token.
    Gitlab,
    /// A Bitbucket app password, with its username.
    Bitbucket,
}

impl Kind {
    /// The username the host expects beside a token, when it is fixed.
    fn fixed_username(self) -> Option<&'static str> {
        match self {
            Kind::Github => Some("x-access-token"),
            Kind::Gitlab => Some("oauth2"),
            Kind::Basic | Kind::Bitbucket => None,
        }
    }

    /// The kind a well-known host implies, for a secret given only by environment.
    fn for_host(host: &str) -> Option<Kind> {
        match host {
            "github.com" => Some(Kind::Github),
            "gitlab.com" => Some(Kind::Gitlab),
            "bitbucket.org" => Some(Kind::Bitbucket),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Kind::Basic => "basic",
            Kind::Github => "github",
            Kind::Gitlab => "gitlab",
            Kind::Bitbucket => "bitbucket",
        }
    }
}

/// One stored credential.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stored {
    pub kind: Kind,
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_command: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredentialsFile {
    #[serde(default)]
    credential: BTreeMap<String, Stored>,
}

/// The credentials file: `$LAT_CREDENTIALS`, else `credentials.toml` in `lat`'s
/// config folder (`$XDG_CONFIG_HOME/lat`, else `~/.config/lat`).
pub fn file_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(FILE_ENV) {
        return Ok(PathBuf::from(path));
    }
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".config"),
    };
    Ok(base.join("lat").join("credentials.toml"))
}

fn read_file() -> Result<CredentialsFile> {
    let path = file_path()?;
    if !path.is_file() {
        return Ok(CredentialsFile::default());
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn write_file(file: &CredentialsFile) -> Result<()> {
    let path = file_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let text = format!(
        "# Credentials for plugin sources, managed by `lat credential`. Keep this file\n\
         # out of every repository.\n\n{}",
        toml::to_string(file)?
    );
    fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn run(command: CredentialCommand) -> Result<()> {
    match command {
        CredentialCommand::Add {
            name,
            kind,
            domain,
            username,
            secret_env,
            secret_command,
        } => {
            if kind.fixed_username().is_none() && username.is_none() {
                bail!("a {} credential needs --username", kind.as_str());
            }
            let secret = if secret_env.is_none() && secret_command.is_none() {
                let typed = rpassword::prompt_password(format!("Secret for {name}: "))?;
                if typed.is_empty() {
                    bail!("no secret given");
                }
                Some(typed)
            } else {
                None
            };
            let mut file = read_file()?;
            file.credential.insert(
                name.clone(),
                Stored {
                    kind,
                    domain: domain.trim().to_ascii_lowercase(),
                    username,
                    secret,
                    secret_env,
                    secret_command,
                },
            );
            write_file(&file)?;
            println!("Stored {name} in {}.", file_path()?.display());
            Ok(())
        }
        CredentialCommand::List => {
            let file = read_file()?;
            if file.credential.is_empty() {
                println!("No credentials stored in {}.", file_path()?.display());
            }
            for (name, c) in &file.credential {
                println!(
                    "{name}\t{}\t{}\t{}",
                    c.kind.as_str(),
                    c.domain,
                    secret_origin(c)
                );
            }
            Ok(())
        }
        CredentialCommand::Remove { name } => {
            let mut file = read_file()?;
            if file.credential.remove(&name).is_none() {
                bail!("no credential named {name}");
            }
            write_file(&file)?;
            println!("Removed {name}.");
            Ok(())
        }
    }
}

/// Where a stored credential's secret comes from, for `list`.
fn secret_origin(c: &Stored) -> String {
    match (&c.secret_env, &c.secret_command) {
        (Some(var), _) => format!("from ${var}"),
        (None, Some(cmd)) => format!("from `{cmd}`"),
        (None, None) => "stored".to_string(),
    }
}

/// The variable that carries a credential's secret in CI (`acme-git` reads
/// `LAT_CREDENTIAL_ACME_GIT`).
pub fn secret_env_name(name: &str) -> String {
    let mut var = String::from(SECRET_ENV_PREFIX);
    var.extend(name.chars().map(|c| {
        if c.is_ascii_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        }
    }));
    var
}

/// The host of a git source URL (`https://github.com/acme/blog.git` is
/// `github.com`). Only HTTPS sources take a credential.
pub fn https_host(source: &str) -> Option<String> {
    let rest = source.strip_prefix("https://")?;
    let authority = rest.split('/').next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The git configuration that presents credential `name` to `source`'s host, as
/// `(key, value)` for `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0`.
pub fn git_header(name: &str, source: &str) -> Result<(String, String)> {
    let file = read_file()?;
    let env_secret = std::env::var(secret_env_name(name))
        .ok()
        .filter(|s| !s.is_empty());
    header_for(
        name,
        source,
        file.credential.get(name),
        env_secret,
        run_secret_command,
    )
}

fn run_secret_command(command: &str) -> Result<String> {
    let out = if cfg!(windows) {
        Command::new("cmd").args(["/C", command]).output()
    } else {
        Command::new("sh").args(["-c", command]).output()
    }
    .with_context(|| format!("running `{command}`"))?;
    if !out.status.success() {
        bail!(
            "`{command}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// [`git_header`] with its inputs passed in, so the rules are testable without
/// touching the environment or the user's credentials file.
fn header_for(
    name: &str,
    source: &str,
    stored: Option<&Stored>,
    env_secret: Option<String>,
    command: impl Fn(&str) -> Result<String>,
) -> Result<(String, String)> {
    let Some(host) = https_host(source) else {
        bail!("{source} is not an https:// address, so credential {name} cannot be sent to it");
    };
    let (kind, username, secret) = match (stored, env_secret) {
        (Some(c), env) => {
            if c.domain != host {
                bail!(
                    "credential {name} is for {}, but {source} is on {host}; it is never sent \
                     to another host",
                    c.domain
                );
            }
            let secret = match (env, &c.secret_env, &c.secret_command, &c.secret) {
                (Some(env), ..) => env,
                (None, Some(var), _, _) => std::env::var(var)
                    .ok()
                    .filter(|s| !s.is_empty())
                    .with_context(|| format!("credential {name} reads ${var}, which is not set"))?,
                (None, None, Some(cmd), _) => command(cmd)?,
                (None, None, None, Some(secret)) => secret.clone(),
                (None, None, None, None) => bail!("credential {name} has no secret"),
            };
            (c.kind, c.username.clone(), secret)
        }
        (None, Some(env)) => {
            let Some(kind) = Kind::for_host(&host) else {
                bail!(
                    "credential {name} is not stored and {host} is not a host lat knows; add it \
                     with `lat credential add {name} --kind basic --domain {host} --username ...`"
                );
            };
            (kind, None, env)
        }
        (None, None) => bail!(
            "no credential named {name}: add it with `lat credential add {name}`, or set {}",
            secret_env_name(name)
        ),
    };
    let user = match (kind.fixed_username(), username) {
        (Some(fixed), _) => fixed.to_string(),
        (None, Some(user)) => user,
        (None, None) => bail!("credential {name} needs a username"),
    };
    let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"));
    Ok((
        format!("http.https://{host}/.extraheader"),
        format!("AUTHORIZATION: basic {token}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(kind: Kind, domain: &str) -> Stored {
        Stored {
            kind,
            domain: domain.into(),
            username: None,
            secret: Some("s3cret".into()),
            secret_env: None,
            secret_command: None,
        }
    }

    fn no_command(_: &str) -> Result<String> {
        unreachable!("no command configured")
    }

    #[test]
    fn a_stored_token_becomes_a_basic_header_for_its_own_host_only() {
        let c = stored(Kind::Github, "github.com");
        let (key, value) = header_for(
            "acme-git",
            "https://github.com/acme/blog.git",
            Some(&c),
            None,
            no_command,
        )
        .unwrap();
        assert_eq!(key, "http.https://github.com/.extraheader");
        let expected = base64::engine::general_purpose::STANDARD.encode("x-access-token:s3cret");
        assert_eq!(value, format!("AUTHORIZATION: basic {expected}"));

        let refused = header_for(
            "acme-git",
            "https://gitlab.com/acme/blog.git",
            Some(&c),
            None,
            no_command,
        )
        .unwrap_err();
        assert!(refused.to_string().contains("never sent"), "{refused}");
        let ssh = header_for(
            "acme-git",
            "git@github.com:acme/blog.git",
            Some(&c),
            None,
            no_command,
        )
        .unwrap_err();
        assert!(ssh.to_string().contains("https://"), "{ssh}");
    }

    #[test]
    fn the_environment_wins_and_a_well_known_host_needs_nothing_stored() {
        let c = stored(Kind::Gitlab, "gitlab.com");
        let (_, value) = header_for(
            "acme",
            "https://gitlab.com/acme/blog",
            Some(&c),
            Some("from-env".into()),
            no_command,
        )
        .unwrap();
        let expected = base64::engine::general_purpose::STANDARD.encode("oauth2:from-env");
        assert!(value.ends_with(&expected));

        let (key, _) = header_for(
            "acme",
            "https://github.com/acme/blog",
            None,
            Some("t".into()),
            no_command,
        )
        .unwrap();
        assert_eq!(key, "http.https://github.com/.extraheader");
        let unknown = header_for(
            "acme",
            "https://git.acme.com/blog",
            None,
            Some("t".into()),
            no_command,
        )
        .unwrap_err();
        assert!(unknown.to_string().contains("--kind basic"), "{unknown}");
        let missing = header_for(
            "acme-git",
            "https://github.com/acme/blog",
            None,
            None,
            no_command,
        )
        .unwrap_err();
        assert!(
            missing.to_string().contains("LAT_CREDENTIAL_ACME_GIT"),
            "{missing}"
        );
    }

    #[test]
    fn a_command_supplies_the_secret_and_basic_needs_a_username() {
        let mut c = stored(Kind::Bitbucket, "bitbucket.org");
        c.secret = None;
        c.secret_command = Some("print-it".into());
        let refused = header_for(
            "bb",
            "https://bitbucket.org/acme/blog",
            Some(&c),
            None,
            |_| Ok("p".into()),
        )
        .unwrap_err();
        assert!(refused.to_string().contains("username"), "{refused}");
        c.username = Some("acme".into());
        let (_, value) = header_for(
            "bb",
            "https://bitbucket.org/acme/blog",
            Some(&c),
            None,
            |cmd| {
                assert_eq!(cmd, "print-it");
                Ok("p".into())
            },
        )
        .unwrap();
        let expected = base64::engine::general_purpose::STANDARD.encode("acme:p");
        assert!(value.ends_with(&expected));
    }

    #[test]
    fn names_hosts_and_variables_are_derived_plainly() {
        assert_eq!(secret_env_name("acme-git"), "LAT_CREDENTIAL_ACME_GIT");
        assert_eq!(
            https_host("https://user@GitHub.com:443/a/b").as_deref(),
            Some("github.com")
        );
        assert_eq!(https_host("http://github.com/a/b"), None);
    }
}
