mod ai;
mod auth;
mod db;
mod linkedin;
mod log;
mod models;
mod publishing;
mod tui;

use std::path::{Path, PathBuf};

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
    /// Envia agendamentos ativos que já venceram
    RunDue,
    /// Mostra o caminho do log usado pelo workspace atual
    LogPath,
    /// Ativa o envio de um agendamento local, mesmo se já vencido
    ActivateSchedule { id: i64 },
    /// Marca uma publicação pendente após conferir o LinkedIn, sem enviar
    ReconcilePublished {
        id: i64,
        #[arg(long)]
        linkedin_post_id: Option<String>,
    },
    /// Login OAuth no LinkedIn (gera access token + author URN)
    Login {
        /// Emite o token em stdout para uso em LINKEDIN_ACCESS_TOKEN
        #[arg(long, required = true)]
        print_token: bool,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        log::error(&format!("{e:#}"));
        eprintln!("erro: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    db::init(cli.workspace.as_deref())?;
    if matches!(&cli.command, Some(Commands::LogPath)) {
        println!("{}", log::path()?.display());
        return Ok(());
    }
    if let Some(path) = cli.env_file {
        load_env(&path, true)?;
    } else {
        load_env(Path::new(".env"), false)?;
    }
    match cli.command {
        None => tui::hub::HubApp::new()?.run(),
        Some(Commands::Configure) => tui::ConfigureApp::new()?.run(),
        Some(Commands::Generate) => tui::GenerateApp::new()?.run(),
        Some(Commands::Post) => tui::PostApp::new()?.run(),
        Some(Commands::RunDue) => run_due(),
        Some(Commands::LogPath) => Ok(()),
        Some(Commands::ActivateSchedule { id }) => {
            db::activate_schedule(id)?;
            log::info(&format!("agendamento #{id} ativado para run-due"));
            println!("agendamento #{id} ativo para run-due");
            Ok(())
        }
        Some(Commands::ReconcilePublished {
            id,
            linkedin_post_id,
        }) => {
            db::reconcile_published(id, linkedin_post_id.as_deref())?;
            log::info(&format!("post #{id} reconciliado como publicado"));
            println!("post #{id} marcado como publicado");
            Ok(())
        }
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
    let logged = runtime()?.block_on(auth::login(&cfg))?;
    db::save_linkedin_token_expiry(&logged.access_token, logged.expires_at)
        .context("falha ao salvar a expiração do token do LinkedIn")?;
    eprintln!(
        "Login concluído. O token expira em {} (UTC).",
        logged.expires_at.format("%Y-%m-%d %H:%M:%S")
    );
    eprintln!("Defina no .env: LINKEDIN_AUTHOR_URN={}", logged.author_urn);
    println!("{}", logged.access_token);
    Ok(())
}

fn run_due() -> Result<()> {
    let cfg = models::Config::from_env();
    let now = chrono::Utc::now();
    db::record_scheduler_run(now)?;
    log::info("run-due iniciado");
    let ids = db::due_post_ids(now)?;
    log::info(&format!(
        "run-due encontrou {} agendamento(s) ativo(s) vencido(s)",
        ids.len()
    ));
    if ids.is_empty() {
        return Ok(());
    }
    publishing::validate_credentials(&cfg)?;
    let runtime = runtime()?;
    let mut failures = 0;
    publishing::run_due(
        ids,
        now,
        |content| runtime.block_on(linkedin::create_text_post(&cfg, content)),
        |id, result| match result {
            Ok(true) => {
                log::info(&format!("run-due: post #{id} publicado"));
                println!("post #{id} publicado");
            }
            Ok(false) => log::info(&format!("run-due: post #{id} deixou de estar disponível")),
            Err(error) => {
                failures += 1;
                log::error(&format!("run-due: post #{id}: {error:#}"));
                eprintln!("{error:#}");
            }
        },
    )?;
    anyhow::ensure!(
        failures == 0,
        "run-due encerrou com {failures} publicação(ões) com erro"
    );
    log::info("run-due concluído");
    Ok(())
}

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: std::sync::LazyLock<std::io::Result<tokio::runtime::Runtime>> =
        std::sync::LazyLock::new(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
        });
    RUNTIME
        .as_ref()
        .map_err(|error| anyhow::anyhow!("falha ao iniciar Tokio: {error}"))
}
