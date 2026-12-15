mod ai;
mod auth;
mod db;
mod linkedin;
mod log;
mod models;
mod tui;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "linkedisney",
    about = "Seu ghostwriter de posts do LinkedIn com IA",
    version
)]
struct Cli {
    /// Guarda dados em DIRETÓRIO/.linkedisney
    #[arg(long, global = true, value_name = "DIRETÓRIO")]
    workspace: Option<PathBuf>,
    /// Carrega variáveis de um arquivo indicado explicitamente
    #[arg(long, global = true, value_name = "ARQUIVO")]
    env_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Configure perfil LinkedIn + conexão de IA
    Configure,
    /// Conversa iterativa com a IA para criar posts
    Generate,
    /// Posts prontos: postar, agendar, editar ou excluir
    Post,
    /// Login OAuth no LinkedIn (gera access token + author URN)
    Login {
        /// Emite o token em stdout para uso em LINKEDIN_ACCESS_TOKEN
        #[arg(long, required = true)]
        print_token: bool,
    },
    /// Importa o banco e as preferências de uma pasta .linkedisney legada
    Import {
        #[arg(value_name = "DIRETÓRIO")]
        source: PathBuf,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("erro: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    if let Some(path) = cli.env_file {
        dotenvy::from_path(&path)
            .map_err(|_| anyhow::anyhow!("falha ao carregar variáveis de {}", path.display()))?;
    }
    db::init(cli.workspace.as_deref())?;
    match cli.command {
        None => tui::hub::HubApp::new().run(),
        Some(Commands::Configure) => tui::ConfigureApp::new()?.run(),
        Some(Commands::Generate) => tui::GenerateApp::new()?.run(),
        Some(Commands::Post) => tui::PostApp::new()?.run(),
        Some(Commands::Login { .. }) => do_login(),
        Some(Commands::Import { source }) => {
            let dest = db::import_legacy(&source)?;
            println!("dados importados para {}", dest.display());
            Ok(())
        }
    }
}

fn do_login() -> Result<()> {
    let mut cfg = db::load_config()?;
    let logged = tui::block_on(auth::login(&cfg.clone().resolved()))?;
    cfg.linkedin_author_urn = logged.author_urn;
    db::save_config(&cfg).context("falha ao salvar o author URN")?;
    eprintln!(
        "conectado como {} · urn: {} · token expira em {}s",
        logged.name, cfg.linkedin_author_urn, logged.expires_in,
    );
    println!("{}", logged.access_token);
    Ok(())
}
