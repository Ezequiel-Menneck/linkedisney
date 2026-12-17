mod ai;
mod auth;
mod db;
mod linkedin;
mod log;
mod models;
mod tui;

use std::path::{Path, PathBuf};

use anyhow::Result;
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
    /// Usa este arquivo em vez do .env do diretório atual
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
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("erro: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    db::init(cli.workspace.as_deref())?;
    if let Some(path) = cli.env_file {
        load_env(&path, true)?;
    } else {
        load_env(Path::new(".env"), false)?;
    }
    match cli.command {
        None => tui::hub::HubApp::new().run(),
        Some(Commands::Configure) => tui::ConfigureApp::new()?.run(),
        Some(Commands::Generate) => tui::GenerateApp::new()?.run(),
        Some(Commands::Post) => tui::PostApp::new()?.run(),
        Some(Commands::Login { .. }) => do_login(),
    }
}

fn load_env(path: &Path, required: bool) -> Result<()> {
    match dotenvy::from_path(path) {
        Ok(()) => Ok(()),
        Err(dotenvy::Error::Io(error))
            if !required && error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(())
        }
        Err(_) => anyhow::bail!("falha ao carregar variáveis de {}", path.display()),
    }
}

fn do_login() -> Result<()> {
    let cfg = models::Config::from_env();
    let logged = tui::block_on(auth::login(&cfg))?;
    eprintln!(
        "conectado como {} · token expira em {}s",
        logged.name, logged.expires_in
    );
    eprintln!("Defina no .env: LINKEDIN_AUTHOR_URN={}", logged.author_urn);
    println!("{}", logged.access_token);
    Ok(())
}
