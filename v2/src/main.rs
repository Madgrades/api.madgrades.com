//! Runs the Madgrades API's server, or one of its commands.

use std::{
    error::Error,
    fs::File,
    io::{self, Write as _},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use madgrades_api::{
    AppState, Config,
    accounts::{
        site_key::{self, Origin},
        v1,
    },
    api_db::ApiDb,
};
use tokio::{net::TcpListener, signal};
use tracing_subscriber::EnvFilter;

/// The Madgrades API's server. It's configured with the textproto file
/// `MADGRADES_CONFIG` names, and secrets in `MADGRADES_*` environment
/// variables.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serves the API, which is what the server does without a command.
    Serve,
    /// Manages the site key, which a website calls the API with from its
    /// visitors' browsers.
    SiteKey {
        #[command(subcommand)]
        command: SiteKeyCommand,
    },
    /// Checks that the server this configuration configures, running on
    /// this machine, has course data to serve, for a container's
    /// healthcheck. It exits with an error if not.
    Healthcheck,
    /// Imports v1's accounts from CSV exports of its `users` and `identities`
    /// tables. It can run again: it updates the accounts it imported before.
    ImportV1 {
        /// The export of v1's `users` table.
        #[arg(long, value_name = "CSV")]
        users: PathBuf,
        /// The export of v1's `identities` table.
        #[arg(long, value_name = "CSV")]
        identities: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum SiteKeyCommand {
    /// Makes a new site key for an origin, replacing the origin's old one,
    /// and prints it. It's shown only this once.
    Create {
        /// The origin the key works from, such as `https://madgrades.com`.
        #[arg(long)]
        origin: String,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(io::stderr)
        .init();

    let result = match cli.command {
        None | Some(Command::Serve) => serve().await,
        Some(Command::SiteKey {
            command: SiteKeyCommand::Create { origin },
        }) => create_site_key(&origin).await,
        Some(Command::Healthcheck) => healthcheck().await,
        Some(Command::ImportV1 { users, identities }) => import_v1(users, identities).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let config = Config::from_env()?;
    let listener = TcpListener::bind(config.addr).await?;
    let state = AppState::new(&config)
        .await
        .map_err(|error| error as Box<dyn Error>)?;
    madgrades_api::serve(listener, state, shutdown_signal()).await?;
    Ok(())
}

async fn healthcheck() -> Result<(), Box<dyn Error>> {
    madgrades_api::health::check(&Config::from_env()?).await?;
    Ok(())
}

/// Opens `api.sqlite` as the configuration says.
async fn api_db() -> Result<ApiDb, Box<dyn Error>> {
    let config = Config::from_env()?;
    Ok(ApiDb::open(&config.api_db, config.backups).await?)
}

async fn create_site_key(origin: &str) -> Result<(), Box<dyn Error>> {
    let origin = Origin::parse(origin)?;
    let db = api_db().await?;
    let token = site_key::create(&db, &origin)
        .await
        .map_err(|error| error as Box<dyn Error>)?;
    eprintln!(
        "Made a new site key for {}, replacing any it had. It's shown only this once:",
        origin.as_str()
    );
    writeln!(io::stdout().lock(), "{}", token.as_str())?;
    Ok(())
}

async fn import_v1(users: PathBuf, identities: PathBuf) -> Result<(), Box<dyn Error>> {
    let read =
        |path: &PathBuf| File::open(path).map_err(|error| format!("{}: {error}", path.display()));
    let users_csv = read(&users)?;
    let identities_csv = read(&identities)?;
    let users =
        v1::read_users(users_csv).map_err(|error| format!("{}: {error}", users.display()))?;
    let identities = v1::read_identities(identities_csv)
        .map_err(|error| format!("{}: {error}", identities.display()))?;

    let db = api_db().await?;
    if let Some(path) = db.back_up().await? {
        eprintln!("Backed api.sqlite up to {} first.", path.display());
    }
    let summary = v1::import(&db, users, identities).await?;
    writeln!(io::stdout().lock(), "{summary}")?;
    Ok(())
}

/// Completes on ctrl-c or, on Unix, `SIGTERM`.
async fn shutdown_signal() {
    // A signal that can't be listened for never completes, so the server
    // keeps running and the other signal can still stop it.
    let ctrl_c = async {
        if let Err(error) = signal::ctrl_c().await {
            tracing::error!(%error, "failed to listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
