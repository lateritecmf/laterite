//! `lat`: the Laterite command-line tool.
//!
//! It scaffolds and sets up an application (`lat new`), checks that a project is
//! ready to serve (`lat doctor`), and manages administrators. Creating the first
//! administrator and recovering access must be reliable and must never depend on
//! a configured mail server, so `admin reset-password` sets a password directly.
//! Every command reports what it did and returns a non-zero exit code on failure.

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use laterite_auth::{store, AuthConfig, AuthService, NewOperator};
use laterite_core::config::DatabaseConfig;
use laterite_core::Db;

mod cache;
mod credential;
mod crypt;
mod deps;
mod doctor;
mod domain;
mod external;
mod i18n;
mod key;
mod mail;
mod make;
mod media;
mod new;
mod plugin;
mod project;
mod queue;
mod routes;
mod schedule;
mod seed;
mod serve;
mod theme;

#[derive(Parser)]
#[command(
    name = "lat",
    version,
    about = "The Laterite command-line tool",
    after_help = "Any other command runs the application's own, added by its modules (`lat pdf check`). `lat help-app` lists them."
)]
struct Cli {
    /// Database connection URL (Postgres, MySQL, or SQLite). Falls back to the
    /// DATABASE_URL environment variable, then to the configuration of the
    /// application found from the current directory upward.
    #[arg(long, global = true, env = "DATABASE_URL")]
    database_url: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scaffold and set up a new Laterite application (interactive).
    New(new::NewArgs),
    /// Scaffold a new migration file in a plugin's src/migrations/ directory.
    #[command(name = "make:migration")]
    MakeMigration(make::MakeMigrationArgs),
    /// Scaffold a new plugin crate in the expected layout.
    #[command(name = "make:plugin")]
    MakePlugin(make::MakePluginArgs),
    /// Scaffold an entity's migration, schema, store and admin screen.
    #[command(name = "make:resource")]
    MakeResource(make::MakeResourceArgs),
    /// Scaffold a typed model struct for a table.
    #[command(name = "make:model")]
    MakeModel(make::MakeModelArgs),
    /// Run the application's seeders, or one module's.
    Seed(seed::SeedArgs),
    /// Run this application (from its directory), optionally overriding the address.
    Serve(serve::ServeArgs),
    /// List every URL this application answers, with its owner, filtered or as JSON.
    Routes(routes::RoutesArgs),
    /// Set up local wildcard domains (*.test -> 127.0.0.1) for development.
    Domain(domain::DomainArgs),
    /// Check that this application is set up to run (run from its directory).
    Doctor,
    /// Manage backend (admin) users.
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    /// Credentials for plugin sources that need signing in to.
    Credential {
        #[command(subcommand)]
        command: credential::CredentialCommand,
    },
    /// Manage this application's plugins (the plugins/ folder tree).
    Plugin {
        #[command(subcommand)]
        command: plugin::PluginCommand,
    },
    /// Derive and check the UI-string message catalogs.
    I18n(i18n::I18nArgs),
    /// Export, import, list, build and preview the site's themes.
    Theme {
        #[command(subcommand)]
        command: theme::ThemeCommand,
    },
    /// Collect unused files and verify the stored ones.
    Media {
        #[command(subcommand)]
        command: media::MediaCommand,
    },
    /// Generate or show the application key (app.key).
    Key {
        #[command(subcommand)]
        command: key::KeyCommand,
    },
    /// Re-seal stored values under the current application key.
    Crypt {
        #[command(subcommand)]
        command: crypt::CryptCommand,
    },
    /// Clear or list the shared cache generations.
    Cache {
        #[command(subcommand)]
        command: cache::CacheCommand,
    },
    /// The jobs waiting, the failed list, and a worker.
    Queue {
        #[command(subcommand)]
        command: queue::QueueCommand,
    },
    /// The scheduled entries' last runs, and the ticker.
    Schedule {
        #[command(subcommand)]
        command: schedule::ScheduleCommand,
    },
    /// A test message through the configured transport.
    Mail {
        #[command(subcommand)]
        command: mail::MailCommand,
    },
    /// Any other command runs the application's own, from its modules
    /// (`lat pdf check`); `lat help-app` lists them.
    #[command(external_subcommand)]
    External(Vec<String>),
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Create a backend superuser.
    Create(CreateArgs),
    /// Set a new password for a backend user (no email required).
    ResetPassword(ResetArgs),
    /// List backend users.
    List,
    /// Clear a backend user's failed-login lockout.
    Unlock {
        /// The username to unlock.
        username: String,
    },
    /// Remove expired sessions and stay-signed-in credentials.
    Purge,
}

#[derive(Args)]
struct CreateArgs {
    /// The login username.
    username: String,
    #[arg(long)]
    email: String,
    #[arg(long)]
    first_name: String,
    #[arg(long)]
    last_name: Option<String>,
    /// Set the password directly. If omitted, you are prompted.
    #[arg(long)]
    password: Option<String>,
    /// Generate a strong random password and print it.
    #[arg(long, conflicts_with = "password")]
    generate: bool,
}

#[derive(Args)]
struct ResetArgs {
    /// The username whose password to reset.
    username: String,
    /// Set the password directly. If omitted, you are prompted.
    #[arg(long)]
    password: Option<String>,
    /// Generate a strong random password and print it.
    #[arg(long, conflicts_with = "password")]
    generate: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::New(args) => new::run(args).await,
        Command::MakeMigration(args) => make::run(args),
        Command::MakePlugin(args) => make::run_plugin(args),
        Command::MakeResource(args) => make::run_resource(args),
        Command::MakeModel(args) => make::run_model(args),
        Command::Seed(args) => seed::run(args),
        Command::Serve(args) => serve::run(args).await,
        Command::Routes(args) => routes::run(args),
        Command::Domain(args) => domain::run(args),
        Command::Doctor => doctor::run().await,
        Command::Admin { command } => run_admin(command, cli.database_url).await,
        Command::Credential { command } => credential::run(command),
        Command::Plugin { command } => match command {
            plugin::PluginCommand::Enable { id } => {
                plugin::set_enabled(&id, true, cli.database_url).await
            }
            plugin::PluginCommand::Disable { id } => {
                plugin::set_enabled(&id, false, cli.database_url).await
            }
            other => plugin::run(other),
        },
        Command::I18n(args) => i18n::run(args),
        Command::Theme { command } => theme::run(command, cli.database_url).await,
        Command::Media { command } => {
            let db = connect(cli.database_url).await?;
            media::run(command, db).await
        }
        Command::Key { command } => key::run(command, cli.database_url).await,
        Command::Crypt { command } => crypt::run(command, cli.database_url).await,
        Command::Cache { command } => cache::run(command, cli.database_url).await,
        Command::Queue { command } => queue::run(command, cli.database_url).await,
        Command::Schedule { command } => schedule::run(command, cli.database_url).await,
        Command::Mail { command } => mail::run(command, cli.database_url).await,
        Command::External(mut args) => {
            if args.first().map(String::as_str) == Some("help-app") {
                args[0] = "help".into();
            }
            external::run(args)
        }
    }
}

async fn run_admin(command: AdminCommand, database_url: Option<String>) -> Result<()> {
    let pool = connect(database_url).await?;
    match command {
        AdminCommand::Create(args) => {
            let plain = resolve_password(args.password, args.generate)?;
            let auth = AuthService::new(pool, auth_from_project());
            let id = auth
                .create_superuser(NewOperator {
                    username: &args.username,
                    email: &args.email,
                    first_name: &args.first_name,
                    last_name: args.last_name.as_deref(),
                    password: &plain,
                    timezone: None,
                })
                .await
                .context("could not create backend user")?;
            let actor = laterite_core::Actor::system("lat admin create");
            let target = id.to_string();
            auth.record_audit(
                laterite_auth::AuditEntry::new(&actor, "backend.user.create").target(
                    "backend_user",
                    &target,
                    Some(&args.username),
                ),
            )
            .await
            .context("could not record the audit entry")?;
            // A generated password was made to be handed over, so its holder
            // replaces it at first sign-in; a typed one is the operator's own.
            if args.generate {
                auth.require_password_change(id).await?;
            }
            println!("Created backend superuser '{}' ({id})", args.username);
            if args.generate {
                println!("The generated password must be changed at first sign-in");
            }
        }
        AdminCommand::ResetPassword(args) => {
            let plain = resolve_password(args.password, args.generate)?;
            // Through the service, so the reset signs the account out everywhere:
            // a password is usually reset because someone else may hold it.
            let svc = AuthService::new(pool.clone(), auth_from_project());
            if !svc
                .reset_password(
                    &args.username,
                    &plain,
                    &laterite_core::Actor::system("lat admin reset-password"),
                )
                .await?
            {
                bail!("no backend user named '{}'", args.username);
            }
            if args.generate {
                if let Some(user) = store::find_user_by_username(&pool, &args.username).await? {
                    svc.require_password_change(user.id).await?;
                }
            }
            println!(
                "Password reset for '{}'; every session and stay-signed-in device was signed out",
                args.username
            );
            if args.generate {
                println!("The generated password must be changed at first sign-in");
            }
        }
        AdminCommand::Purge => {
            let auth = AuthService::new(pool, auth_from_project());
            let purged = auth.purge_expired().await?;
            println!(
                "Removed {} expired sessions, {} expired stay-signed-in credentials and {} access log rows",
                purged.sessions, purged.remember_tokens, purged.access_log
            );
        }
        AdminCommand::List => {
            let users = store::list_backend_users(&pool).await?;
            if users.is_empty() {
                println!("No backend users.");
                return Ok(());
            }
            for u in users {
                let role = if u.is_superuser { "superuser" } else { "user" };
                let state = if u.is_active { "active" } else { "inactive" };
                println!("{:<20} {:<30} {:<10} {}", u.username, u.email, role, state);
            }
        }
        AdminCommand::Unlock { username } => {
            let cleared = store::clear_failed_attempts(&pool, &username).await?;
            println!("Cleared {cleared} failed-login record(s) for '{username}'");
        }
    }
    Ok(())
}

pub(crate) async fn connect(database_url: Option<String>) -> Result<Db> {
    let config = match database_url {
        Some(url) => DatabaseConfig {
            url,
            max_connections: 5,
            acquire_timeout_secs: 5,
        },
        None => database_from_project()?,
    };
    laterite_core::db::connect(&config)
        .await
        .context("could not connect to the database")
}

/// The `[auth]` section of the application found from the current directory
/// upward, so a command applies the password policy the panel applies. The
/// defaults when no application is found.
fn auth_from_project() -> AuthConfig {
    #[derive(serde::Deserialize)]
    struct AuthOnly {
        #[serde(default)]
        auth: AuthConfig,
    }
    project::Project::locate()
        .and_then(|project| project.load::<AuthOnly>())
        .map(|config| config.auth)
        .unwrap_or_default()
}

/// The database settings of the application found from the current directory
/// upward, for when neither `--database-url` nor `DATABASE_URL` is given.
fn database_from_project() -> Result<DatabaseConfig> {
    #[derive(serde::Deserialize)]
    struct DatabaseOnly {
        database: DatabaseConfig,
    }
    let project = project::Project::locate().context(
        "no database URL: pass --database-url, set DATABASE_URL, or run inside a Laterite \
         application",
    )?;
    let config: DatabaseOnly = project.load()?;
    Ok(config.database)
}

/// Resolves the password from an explicit value, a generated one, or an
/// interactive prompt (with confirmation). Rejects an empty password.
fn resolve_password(explicit: Option<String>, generate: bool) -> Result<String> {
    if let Some(password) = explicit {
        if password.is_empty() {
            bail!("password must not be empty");
        }
        return Ok(password);
    }
    if generate {
        let password = laterite_auth::password::generate();
        println!("Generated password: {password}");
        return Ok(password);
    }
    let password = rpassword::prompt_password("Password: ")?;
    let confirm = rpassword::prompt_password("Confirm password: ")?;
    if password != confirm {
        bail!("passwords do not match");
    }
    if password.is_empty() {
        bail!("password must not be empty");
    }
    Ok(password)
}
