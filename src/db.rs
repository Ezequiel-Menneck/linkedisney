use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::models::{DraftContext, FACT, Fact, PREF, Post, PostStatus, Profile, VOICE_EXAMPLE};

static DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
const SCHEMA_VERSION: i64 = 5;

fn storage_path(workspace: Option<&Path>) -> Result<PathBuf> {
    match workspace {
        Some(path) => Ok(std::path::absolute(path)?.join(".linkedisney")),
        None => Ok(dirs::data_local_dir()
            .context("diretório de dados do usuário indisponível; use --workspace")?
            .join("linkedisney")),
    }
}

pub fn init(workspace: Option<&Path>) -> Result<()> {
    DATA_DIR
        .set(storage_path(workspace)?)
        .map_err(|_| anyhow::anyhow!("diretório de dados já definido"))
}

// A substituição por thread mantém o isolamento dos testes concorrentes.
#[cfg(test)]
thread_local! {
    static TEST_DATA_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn replace_test_data_dir(next: Option<PathBuf>) -> Option<PathBuf> {
    TEST_DATA_DIR.with(|slot| slot.replace(next))
}

pub(crate) fn data_dir() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(path) = TEST_DATA_DIR.with(|slot| slot.borrow().clone()) {
        return Ok(path);
    }
    DATA_DIR
        .get()
        .cloned()
        .context("diretório de dados não definido")
}

#[cfg(test)]
pub fn db_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("linkedisney.db"))
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(std::io::Error::other("esperava um diretório real"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

pub(crate) fn prepare_dir() -> Result<PathBuf> {
    let dir = data_dir()?;
    private_dir(&dir).with_context(|| format!("falha ao acessar {}", dir.display()))?;
    Ok(dir)
}

pub(crate) fn open_private(
    path: &Path,
    options: &mut fs::OpenOptions,
) -> std::io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK também permite conferir o tipo sem bloquear em um FIFO.
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("esperava um arquivo regular"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(std::io::Error::other(
                "esperava um arquivo sem redirecionamento",
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

pub fn connect() -> Result<Connection> {
    let dir = prepare_dir()?;
    let path = dir
        .canonicalize()
        .with_context(|| format!("falha ao resolver {}", dir.display()))?
        .join("linkedisney.db");
    open_private(
        &path,
        fs::OpenOptions::new().read(true).write(true).create(true),
    )
    .with_context(|| format!("falha ao acessar {}", path.display()))?;
    let mut conn = Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .with_context(|| format!("falha ao abrir {}", path.display()))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    migrate(&mut conn).with_context(|| format!("falha ao migrar {}", path.display()))?;
    Ok(conn)
}

fn schema_version(conn: &Connection) -> Result<i64> {
    let version = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        version <= SCHEMA_VERSION,
        "versão do banco {version} é mais recente que a suportada ({SCHEMA_VERSION})"
    );
    ensure!(version >= 0, "versão do banco inválida: {version}");
    Ok(version)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    if schema_version(conn)? == SCHEMA_VERSION {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Outra instância pode ter migrado o banco enquanto aguardávamos o bloqueio.
    let version = schema_version(&tx)?;
    if version == 0 {
        migrate_unversioned(&tx)?;
    }
    if version < 2 {
        tx.execute_batch(
            "ALTER TABLE posts ADD COLUMN schedule_active INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if version < 3 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS linkedin_token_expiry (
                fingerprint BLOB PRIMARY KEY NOT NULL,
                expires_at INTEGER NOT NULL
            );",
        )?;
    }
    if version < 4 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS scheduler_run (
            id INTEGER PRIMARY KEY CHECK (id = 1), started_at INTEGER NOT NULL
        );",
        )?;
    }
    if version < 5 {
        tx.execute_batch("ALTER TABLE posts ADD COLUMN draft_context TEXT;")?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

pub fn save_linkedin_token_expiry(token: &str, expires_at: DateTime<Utc>) -> Result<()> {
    let hash = ring::digest::digest(&ring::digest::SHA256, token.as_bytes());
    connect()?.execute(
        "INSERT INTO linkedin_token_expiry (fingerprint, expires_at) VALUES (?1, ?2)
         ON CONFLICT(fingerprint) DO UPDATE SET expires_at = excluded.expires_at",
        params![hash.as_ref(), expires_at.timestamp()],
    )?;
    Ok(())
}

pub fn linkedin_token_expiry(token: &str) -> Result<Option<i64>> {
    let hash = ring::digest::digest(&ring::digest::SHA256, token.as_bytes());
    let conn = connect()?;
    Ok(conn
        .query_row(
            "SELECT expires_at FROM linkedin_token_expiry WHERE fingerprint = ?1",
            [hash.as_ref()],
            |row| row.get(0),
        )
        .optional()?)
}

fn migrate_unversioned(conn: &rusqlite::Transaction<'_>) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS profile (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            name TEXT NOT NULL DEFAULT '',
            role TEXT NOT NULL DEFAULT '',
            bio TEXT NOT NULL DEFAULT '',
            industry TEXT NOT NULL DEFAULT '',
            audience TEXT NOT NULL DEFAULT '',
            topics TEXT NOT NULL DEFAULT '',
            tone TEXT NOT NULL DEFAULT '',
            language TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS posts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            content TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'draft',
            scheduled_at TEXT,
            posted_at TEXT,
            linkedin_post_id TEXT,
            publish_previous_status TEXT,
            publish_attempt_at TEXT,
            publish_attempt_token TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )?;

    // Campos de recuperação de publicação (compatível com DBs existentes).
    let post_cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(posts)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (col, ddl) in [
        (
            "publish_previous_status",
            "ALTER TABLE posts ADD COLUMN publish_previous_status TEXT",
        ),
        (
            "publish_attempt_at",
            "ALTER TABLE posts ADD COLUMN publish_attempt_at TEXT",
        ),
        (
            "publish_attempt_token",
            "ALTER TABLE posts ADD COLUMN publish_attempt_token TEXT",
        ),
    ] {
        if !post_cols.iter().any(|c| c == col) {
            conn.execute_batch(&format!("{ddl};"))?;
        }
    }

    // Reservas legadas sem metadados confiáveis permanecem ambíguas. Não
    // inferimos o estado anterior por `scheduled_at` nem a idade pela data de
    // atualização: a reconciliação exige dados confiáveis ou decisão explícita.

    // Migração da v1 (schema antigo com headline/about/style_rules/cta_preference).
    let cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(profile)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if cols.iter().any(|c| c == "headline") {
        create_profile_new(conn)?;
        let expected: usize =
            conn.query_row("SELECT COUNT(*) FROM profile", [], |row| row.get(0))?;
        let copied = conn.execute(
            "INSERT INTO profile_new (id, name, role, bio, industry, audience, topics, tone, language)
             SELECT id, name, headline, about, industry, audience, style_rules, tone, 'português' FROM profile",
            [],
        )?;
        ensure!(copied == expected, "cópia incompleta do perfil legado");
        conn.execute_batch(
            "DROP TABLE profile;
             ALTER TABLE profile_new RENAME TO profile;",
        )?;
    }

    // Campos novos do perfil (dossiê: Voice/Strategy) — compatível com DBs existentes.
    let cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(profile)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (col, ddl) in [
        (
            "voice_prefs",
            "ALTER TABLE profile ADD COLUMN voice_prefs TEXT NOT NULL DEFAULT ''",
        ),
        (
            "goals",
            "ALTER TABLE profile ADD COLUMN goals TEXT NOT NULL DEFAULT ''",
        ),
    ] {
        if !cols.iter().any(|c| c == col) {
            conn.execute_batch(&format!("{ddl};"))?;
        }
    }

    // Base de conhecimento pessoal (fatos + preferências editoriais).
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS facts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL DEFAULT 'fact',
            content TEXT NOT NULL,
            topics TEXT NOT NULL DEFAULT '',
            origin TEXT NOT NULL DEFAULT 'user',
            verified INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

fn create_profile_new(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE profile_new (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            name TEXT NOT NULL DEFAULT '',
            role TEXT NOT NULL DEFAULT '',
            bio TEXT NOT NULL DEFAULT '',
            industry TEXT NOT NULL DEFAULT '',
            audience TEXT NOT NULL DEFAULT '',
            topics TEXT NOT NULL DEFAULT '',
            tone TEXT NOT NULL DEFAULT '',
            language TEXT NOT NULL DEFAULT ''
        );",
    )?;
    Ok(())
}

pub fn load_profile() -> Result<Profile> {
    Ok(read_profile(&connect()?)?.unwrap_or_default())
}

fn read_profile(conn: &Connection) -> Result<Option<Profile>> {
    conn
        .query_row(
            "SELECT name, role, bio, industry, audience, topics, tone, language, voice_prefs, goals FROM profile WHERE id = 1",
            [],
            |r| {
                Ok(Profile {
                    name: r.get(0)?,
                    role: r.get(1)?,
                    bio: r.get(2)?,
                    industry: r.get(3)?,
                    audience: r.get(4)?,
                    topics: r.get(5)?,
                    tone: r.get(6)?,
                    language: r.get(7)?,
                    voice_prefs: r.get(8)?,
                    goals: r.get(9)?,
                })
            },
        )
        .optional()
        .context("falha ao ler o perfil")
}

pub fn save_profile(p: &Profile) -> Result<()> {
    let mut conn = connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    read_profile(&tx)?;
    tx.execute(
        "INSERT INTO profile (id, name, role, bio, industry, audience, topics, tone, language, voice_prefs, goals)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET name=?1, role=?2, bio=?3, industry=?4, audience=?5, topics=?6, tone=?7, language=?8, voice_prefs=?9, goals=?10",
        params![p.name, p.role, p.bio, p.industry, p.audience, p.topics, p.tone, p.language, p.voice_prefs, p.goals],
    )?;
    tx.commit()?;
    Ok(())
}

const POST_COLS: &str = "id, content, status, scheduled_at, posted_at, linkedin_post_id, publish_attempt_at, created_at, updated_at, schedule_active";

fn row_to_post(r: &rusqlite::Row) -> rusqlite::Result<Post> {
    let dt = |i: usize| -> DateTime<Utc> {
        r.get::<_, String>(i)
            .ok()
            .and_then(|s| parse_ts(s).ok())
            .unwrap_or_else(Utc::now)
    };
    let raw_status: String = r.get(2)?;
    let status = PostStatus::parse(&raw_status).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("status desconhecido: {raw_status}"),
            )),
        )
    })?;
    Ok(Post {
        id: r.get(0)?,
        content: r.get(1)?,
        status,
        scheduled_at: r
            .get::<_, Option<String>>(3)?
            .and_then(|s| parse_ts(s).ok()),
        posted_at: r
            .get::<_, Option<String>>(4)?
            .and_then(|s| parse_ts(s).ok()),
        linkedin_post_id: r.get(5)?,
        publish_attempt_at: r
            .get::<_, Option<String>>(6)?
            .and_then(|s| parse_ts(s).ok()),
        created_at: dt(7),
        updated_at: dt(8),
        schedule_active: r.get(9)?,
    })
}

fn parse_ts(s: String) -> Result<DateTime<Utc>, chrono::ParseError> {
    DateTime::parse_from_rfc3339(&s).map(|d| d.with_timezone(&Utc))
}

#[cfg(test)]
pub fn insert_post(content: &str) -> Result<i64> {
    let conn = connect()?;
    insert_draft(&conn, content, None)
}

fn insert_draft(conn: &Connection, content: &str, context: Option<&str>) -> Result<i64> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO posts (content, status, created_at, updated_at, draft_context)
         VALUES (?1, 'draft', ?2, ?2, ?3)",
        params![content, now, context],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn load_draft_context(id: i64) -> Result<Option<DraftContext>> {
    let context: Option<String> = connect()?
        .query_row(
            "SELECT draft_context FROM posts WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    context
        .map(|json| serde_json::from_str(&json).context("contexto do rascunho inválido"))
        .transpose()
}

pub fn save_generated_post(
    content: &str,
    context: &DraftContext,
    target: Option<(i64, PostStatus)>,
) -> Result<i64> {
    let conn = connect()?;
    let context = serde_json::to_string(context)?;
    let Some((id, status)) = target else {
        return insert_draft(&conn, content, Some(&context));
    };
    ensure!(status.is_open(), "status inválido para salvar uma revisão");
    let changed = conn.execute(
        "UPDATE posts SET content = ?1, draft_context = ?2, updated_at = ?3
         WHERE id = ?4 AND status = ?5",
        params![
            content,
            context,
            Utc::now().to_rfc3339(),
            id,
            status.as_str()
        ],
    )?;
    ensure!(changed == 1, "post #{id} mudou de status ou foi excluído");
    Ok(id)
}

pub fn list_posts(statuses: &[PostStatus]) -> Result<Vec<Post>> {
    if statuses.is_empty() {
        return Ok(Vec::new());
    }
    let conn = connect()?;
    let labels: Vec<&str> = statuses.iter().map(|s| s.as_str()).collect();
    let placeholders = labels.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT {POST_COLS} FROM posts WHERE status IN ({placeholders}) ORDER BY updated_at DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let posts = stmt
        .query_map(rusqlite::params_from_iter(labels.iter()), row_to_post)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(posts)
}

pub fn get_post(id: i64) -> Result<Option<Post>> {
    let conn = connect()?;
    let sql = format!("SELECT {POST_COLS} FROM posts WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query_map([id], row_to_post)?;
    Ok(rows.next().transpose()?)
}

pub fn update_post_content(id: i64, content: &str) -> Result<()> {
    let conn = connect()?;
    let changed = conn.execute(
        "UPDATE posts SET content = ?1, updated_at = ?2
         WHERE id = ?3 AND status IN ('draft', 'scheduled')",
        params![content, Utc::now().to_rfc3339(), id],
    )?;
    ensure!(
        changed > 0,
        "post #{id} não pode ser editado no status atual"
    );
    Ok(())
}

/// Transição para rascunho. Só é permitida a partir de um post agendado
/// (limpando o agendamento); publicados ficam imutáveis.
pub fn revert_to_draft(id: i64) -> Result<()> {
    let conn = connect()?;
    let changed = conn.execute(
        "UPDATE posts SET status = 'draft', scheduled_at = NULL, schedule_active = 0, updated_at = ?1
         WHERE id = ?2 AND status = 'scheduled'",
        params![Utc::now().to_rfc3339(), id],
    )?;
    ensure!(changed > 0, "post #{id} não está agendado");
    Ok(())
}

pub fn schedule_post(id: i64, at: DateTime<Utc>) -> Result<()> {
    let now = Utc::now();
    ensure!(at > now, "escolha um horário futuro");
    let conn = connect()?;
    let changed = conn.execute(
        "UPDATE posts SET status = 'scheduled', scheduled_at = ?1, schedule_active = 1, updated_at = ?2
         WHERE id = ?3 AND status IN ('draft', 'scheduled')",
        params![at.to_rfc3339(), now.to_rfc3339(), id],
    )?;
    ensure!(
        changed > 0,
        "post #{id} não pode ser agendado no status atual"
    );
    Ok(())
}

pub fn activate_schedule(id: i64) -> Result<()> {
    let conn = connect()?;
    let changed = conn.execute(
        "UPDATE posts SET schedule_active = 1, updated_at = ?1
         WHERE id = ?2 AND status = 'scheduled' AND julianday(scheduled_at) IS NOT NULL",
        params![Utc::now().to_rfc3339(), id],
    )?;
    ensure!(
        changed > 0,
        "post #{id} não tem agendamento válido para ativar"
    );
    Ok(())
}

pub fn record_scheduler_run(now: DateTime<Utc>) -> Result<()> {
    connect()?.execute(
        "INSERT INTO scheduler_run VALUES (1, ?1) ON CONFLICT(id) DO UPDATE
         SET started_at = MAX(started_at, excluded.started_at)",
        [now.timestamp()],
    )?;
    Ok(())
}

pub fn last_scheduler_run() -> Result<Option<DateTime<Utc>>> {
    let timestamp: Option<i64> = connect()?
        .query_row(
            "SELECT started_at FROM scheduler_run WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(timestamp.and_then(|ts| DateTime::from_timestamp(ts, 0)))
}

pub fn recent_drafts() -> Result<Vec<Post>> {
    let conn = connect()?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {POST_COLS} FROM posts WHERE status = 'draft' ORDER BY updated_at DESC, id DESC LIMIT 8"
    ))?;
    Ok(stmt
        .query_map([], row_to_post)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn dashboard_counts() -> Result<(usize, usize, usize)> {
    Ok(connect()?.query_row(
        "SELECT count(*) FILTER (WHERE status='draft'), count(*) FILTER (WHERE status='scheduled'),
                count(*) FILTER (WHERE status='publishing') FROM posts",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?)
}

pub fn next_scheduled_post(now: DateTime<Utc>) -> Result<Option<Post>> {
    Ok(connect()?.query_row(
        &format!("SELECT {POST_COLS} FROM posts WHERE status = 'scheduled' AND schedule_active = 1
            AND julianday(scheduled_at) >= julianday(?1) ORDER BY julianday(scheduled_at), id LIMIT 1"),
        [now.to_rfc3339()], row_to_post,
    ).optional()?)
}

pub fn due_post_ids(now: DateTime<Utc>) -> Result<Vec<i64>> {
    let conn = connect()?;
    let mut stmt = conn.prepare(
        "SELECT id FROM posts WHERE status = 'scheduled' AND schedule_active = 1
          AND julianday(scheduled_at) <= julianday(?1)
         ORDER BY julianday(scheduled_at), id",
    )?;
    let ids = stmt
        .query_map([now.to_rfc3339()], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Reserva vencedora de uma publicação: identifica a tentativa e guarda o
/// estado anterior para eventual restauração.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishAttempt {
    pub previous: PostStatus,
    /// Token único da tentativa. Confirmação e liberação só valem para o token
    /// vigente, impedindo que uma tentativa antiga altere uma tentativa nova.
    pub token: String,
}

/// Reserva atômica para publicação: `draft`/`scheduled` -> `publishing`.
/// Retorna a tentativa que ganhou a reserva local. Isso não garante publicação
/// exactly-once no serviço externo.
pub fn reserve_for_publish(
    id: i64,
    due_at: Option<DateTime<Utc>>,
) -> Result<Option<PublishAttempt>> {
    let mut conn = connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let row = tx
        .query_row(
            "SELECT status, scheduled_at, schedule_active FROM posts WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((status, scheduled_at, active)) = row else {
        return Ok(None);
    };
    let Some(previous) = PostStatus::parse(&status).filter(|s| s.is_open()) else {
        return Ok(None);
    };
    if let Some(now) = due_at
        && (previous != PostStatus::Scheduled
            || !active
            || !scheduled_at
                .and_then(|at| parse_ts(at).ok())
                .is_some_and(|at| at <= now))
    {
        return Ok(None);
    }
    let now = Utc::now().to_rfc3339();
    let changed = tx.execute(
        "UPDATE posts
            SET status = 'publishing', publish_previous_status = ?1,
                publish_attempt_at = ?2,
                publish_attempt_token = lower(hex(randomblob(16))),
                updated_at = ?2
          WHERE id = ?3 AND status IN ('draft', 'scheduled')",
        params![previous.as_str(), now, id],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    let token: String = tx.query_row(
        "SELECT publish_attempt_token FROM posts WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?;
    tx.commit()?;
    Ok(Some(PublishAttempt { previous, token }))
}

/// Confirma publicação externa bem-sucedida: `publishing` -> `posted`.
/// Só aceita a confirmação da tentativa vigente (token) e limpa os metadados.
pub fn confirm_published(id: i64, token: &str, linkedin_id: &str) -> Result<()> {
    ensure!(
        !linkedin_id.trim().is_empty(),
        "ID da publicação está vazio"
    );
    mark_published(id, Some(token), Some(linkedin_id))
}

pub fn reconcile_published(id: i64, linkedin_id: Option<&str>) -> Result<()> {
    let linkedin_id = linkedin_id.map(str::trim).filter(|id| !id.is_empty());
    mark_published(id, None, linkedin_id)
}

fn mark_published(id: i64, token: Option<&str>, linkedin_id: Option<&str>) -> Result<()> {
    let conn = connect()?;
    let now = Utc::now().to_rfc3339();
    let changed = conn.execute(
        "UPDATE posts SET status = 'posted', posted_at = ?1, scheduled_at = NULL, schedule_active = 0,
                          linkedin_post_id = ?2, publish_previous_status = NULL,
                          publish_attempt_at = NULL, publish_attempt_token = NULL,
                          updated_at = ?1
         WHERE id = ?3 AND status = 'publishing' AND (?4 IS NULL OR publish_attempt_token = ?4)",
        params![now, linkedin_id, id, token],
    )?;
    ensure!(
        changed > 0,
        "post #{id} não pertence a esta tentativa de publicação"
    );
    Ok(())
}

/// Checagem de melhor esforço imediatamente antes da chamada externa.
/// Uma reconciliação ainda pode ocorrer logo depois desta leitura; isso reduz
/// a janela de corrida, mas não substitui idempotência no serviço externo.
pub fn publish_attempt_is_current(id: i64, token: &str) -> Result<bool> {
    let conn = connect()?;
    let current = conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM posts
              WHERE id = ?1 AND status = 'publishing' AND publish_attempt_token = ?2
         )",
        params![id, token],
        |r| r.get(0),
    )?;
    Ok(current)
}

/// Intervalo mínimo antes de oferecer reconciliação manual. Não prova que a
/// chamada externa terminou; o token só impede que uma tentativa obsoleta
/// altere o estado local.
const PUBLISH_STALE_AFTER_SECS: i64 = 120;

struct PublishingRecoveryMetadata {
    previous: Option<PostStatus>,
    attempt_at: Option<String>,
    token: Option<String>,
    scheduled_at: Option<String>,
}

/// Lê os metadados de recuperação sem inferir valores ausentes.
fn publishing_recovery_metadata(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
) -> Result<PublishingRecoveryMetadata> {
    let (previous, attempt_at, token, scheduled_at) = match tx.query_row(
        "SELECT publish_previous_status, publish_attempt_at, publish_attempt_token, scheduled_at
           FROM posts WHERE id = ?1 AND status = 'publishing'",
        [id],
        |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        },
    ) {
        Ok(row) => row,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            anyhow::bail!("post #{id} não está reservado para publicação")
        }
        Err(e) => return Err(e.into()),
    };
    let previous = previous
        .as_deref()
        .and_then(PostStatus::parse)
        .filter(|s| s.is_open());
    Ok(PublishingRecoveryMetadata {
        previous,
        attempt_at,
        token,
        scheduled_at,
    })
}

/// Desfaz a reserva após falha definitiva da API (nada foi publicado). Só
/// atua sobre a tentativa dona do token; se ela já foi reconciliada ou
/// substituída, não mexe no estado atual. Usado logo após a resposta, então não
/// aplica o intervalo de reconciliação manual.
pub fn release_publish(id: i64, token: &str, pause: bool) -> Result<PostStatus> {
    let mut conn = connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let previous = match tx.query_row(
        "SELECT publish_previous_status
           FROM posts
          WHERE id = ?1 AND status = 'publishing' AND publish_attempt_token = ?2",
        params![id, token],
        |r| r.get::<_, Option<String>>(0),
    ) {
        Ok(raw) => raw,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            anyhow::bail!("post #{id} não pertence a esta tentativa de publicação")
        }
        Err(e) => return Err(e.into()),
    };
    let previous = previous
        .as_deref()
        .and_then(PostStatus::parse)
        .filter(|s| s.is_open())
        .ok_or_else(|| {
            anyhow::anyhow!("post #{id} não tem status anterior válido para liberar a reserva")
        })?;
    let changed = tx.execute(
        "UPDATE posts SET status = ?1, publish_previous_status = NULL,
                          publish_attempt_at = NULL, publish_attempt_token = NULL,
                          schedule_active = CASE WHEN ?5 THEN 0 ELSE schedule_active END, updated_at = ?2
         WHERE id = ?3 AND status = 'publishing' AND publish_attempt_token = ?4",
        params![previous.as_str(), Utc::now().to_rfc3339(), id, token, pause],
    )?;
    ensure!(
        changed > 0,
        "post #{id} não pertence a esta tentativa de publicação"
    );
    tx.commit()?;
    Ok(previous)
}

/// Reconciliação manual de uma reserva abandonada. Requer verificação externa
/// pelo operador. O limite de idade é heurístico: uma instância suspensa pode
/// retomar depois e publicar, embora não consiga alterar o estado local.
pub fn reconcile_publish(id: i64) -> Result<PostStatus> {
    let mut conn = connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let PublishingRecoveryMetadata {
        previous,
        attempt_at,
        token,
        scheduled_at,
    } = publishing_recovery_metadata(&tx, id)?;
    let token = token.ok_or_else(|| {
        anyhow::anyhow!("post #{id} é legado; use a recuperação explícita após conferir o LinkedIn")
    })?;
    let previous = previous.ok_or_else(|| {
        anyhow::anyhow!("post #{id} não tem estado anterior válido para reconciliação normal")
    })?;
    let attempt_at = attempt_at.and_then(|at| parse_ts(at).ok()).ok_or_else(|| {
        anyhow::anyhow!("post #{id} não tem timestamp válido para reconciliação normal")
    })?;
    let elapsed = Utc::now().signed_duration_since(attempt_at);
    ensure!(
        elapsed.num_seconds() >= PUBLISH_STALE_AFTER_SECS,
        "publicação do post #{id} pode ainda estar em andamento; confira o LinkedIn e aguarde antes de liberar"
    );
    let scheduled_at = validated_recovery_schedule(id, previous, scheduled_at, None)?;
    finish_publish_recovery(&tx, id, Some(token), previous, scheduled_at)?;
    tx.commit()?;
    Ok(previous)
}

/// Recupera uma reserva legada apenas quando não há token de tentativa. Esse
/// campo nulo identifica tentativas criadas antes da reserva tokenizada; um
/// timestamp inválido sozinho nunca habilita o caminho de recuperação.
pub fn recover_legacy_publish(
    id: i64,
    fallback: PostStatus,
    new_scheduled_at: Option<DateTime<Utc>>,
) -> Result<PostStatus> {
    ensure!(
        fallback.is_open(),
        "o estado de recuperação deve ser draft ou scheduled"
    );
    let mut conn = connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let PublishingRecoveryMetadata {
        previous: saved_previous,
        attempt_at,
        token,
        scheduled_at: saved_schedule,
    } = publishing_recovery_metadata(&tx, id)?;
    ensure!(
        token.is_none(),
        "post #{id} tem token de tentativa atual; recuperação legada não permitida"
    );
    if let Some(attempt_at) = attempt_at.and_then(|s| parse_ts(s).ok()) {
        let elapsed = Utc::now().signed_duration_since(attempt_at);
        ensure!(
            elapsed.num_seconds() >= PUBLISH_STALE_AFTER_SECS,
            "publicação do post #{id} pode ainda estar em andamento; confira o LinkedIn e aguarde antes de liberar"
        );
    }
    let previous = saved_previous.unwrap_or(fallback);
    let scheduled_at = validated_recovery_schedule(id, previous, saved_schedule, new_scheduled_at)?;
    finish_publish_recovery(&tx, id, token, previous, scheduled_at)?;
    tx.commit()?;
    Ok(previous)
}

fn validated_recovery_schedule(
    id: i64,
    previous: PostStatus,
    saved_schedule: Option<String>,
    new_schedule: Option<DateTime<Utc>>,
) -> Result<Option<String>> {
    if previous == PostStatus::Draft {
        return Ok(None);
    }
    let scheduled_at = saved_schedule
        .and_then(|value| parse_ts(value).ok())
        .or(new_schedule)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "post #{id} será recuperado como scheduled, mas não tem scheduled_at válido; informe nova data ou recupere como draft"
            )
        })?;
    Ok(Some(scheduled_at.to_rfc3339()))
}

fn finish_publish_recovery(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    token: Option<String>,
    previous: PostStatus,
    scheduled_at: Option<String>,
) -> Result<()> {
    let changed = if let Some(token) = token {
        tx.execute(
            "UPDATE posts SET status = ?1, scheduled_at = ?2, schedule_active = 0,
                              publish_previous_status = NULL, publish_attempt_at = NULL,
                              publish_attempt_token = NULL, updated_at = ?3
             WHERE id = ?4 AND status = 'publishing' AND publish_attempt_token = ?5",
            params![
                previous.as_str(),
                scheduled_at,
                Utc::now().to_rfc3339(),
                id,
                token
            ],
        )?
    } else {
        tx.execute(
            "UPDATE posts SET status = ?1, publish_previous_status = NULL,
                          scheduled_at = ?2, schedule_active = 0, publish_attempt_at = NULL,
                          publish_attempt_token = NULL, updated_at = ?3
         WHERE id = ?4 AND status = 'publishing' AND publish_attempt_token IS NULL",
            params![previous.as_str(), scheduled_at, Utc::now().to_rfc3339(), id],
        )?
    };
    ensure!(changed > 0, "post #{id} não está reservado para publicação");
    Ok(())
}

/// Remove um post localmente. Posts em `publishing` não podem ser excluídos:
/// o LinkedIn pode já tê-los publicado e o registro local é a única forma de
/// reconciliar a tentativa.
pub fn delete_post(id: i64) -> Result<()> {
    delete_post_with_status(id, None)
}

pub fn delete_draft(id: i64) -> Result<()> {
    delete_post_with_status(id, Some(PostStatus::Draft))
}

fn delete_post_with_status(id: i64, required: Option<PostStatus>) -> Result<()> {
    let mut conn = connect()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let status = match tx.query_row("SELECT status FROM posts WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    }) {
        Ok(raw) => Some(raw),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(e.into()),
    };
    let Some(status) = status else {
        anyhow::bail!("post #{id} não encontrado");
    };
    ensure!(
        PostStatus::parse(&status) != Some(PostStatus::Publishing),
        "post #{id} está sendo publicado e não pode ser excluído"
    );
    if let Some(required) = required {
        ensure!(
            PostStatus::parse(&status) == Some(required),
            "post #{id} já mudou de status; atualize a lista antes de excluir"
        );
    }
    let changed = tx.execute("DELETE FROM posts WHERE id = ?1", [id])?;
    ensure!(changed > 0, "post #{id} não encontrado");
    tx.commit()?;
    Ok(())
}

// ---------- base de conhecimento (fatos + preferências) ----------

const FACT_COLS: &str = "id, kind, content, topics";

fn row_to_fact(r: &rusqlite::Row) -> rusqlite::Result<Fact> {
    Ok(Fact {
        id: r.get(0)?,
        kind: r.get(1)?,
        content: r.get(2)?,
        topics: r.get(3)?,
    })
}

pub fn insert_fact(kind: &str, content: &str, topics: &str) -> Result<i64> {
    let kind = match kind {
        PREF => PREF,
        VOICE_EXAMPLE => VOICE_EXAMPLE,
        _ => FACT,
    };
    let conn = connect()?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO facts (kind, content, topics, origin, verified, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'user', 1, ?4, ?4)",
        params![kind, content, topics, now],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn list_facts() -> Result<Vec<Fact>> {
    query_facts("id ASC")
}

pub fn list_facts_by_recency() -> Result<Vec<Fact>> {
    query_facts("updated_at DESC, id DESC")
}

fn query_facts(order: &str) -> Result<Vec<Fact>> {
    let conn = connect()?;
    let mut stmt = conn.prepare(&format!("SELECT {FACT_COLS} FROM facts ORDER BY {order}"))?;
    let facts = stmt
        .query_map([], row_to_fact)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(facts)
}

pub fn update_fact(id: i64, content: &str, topics: &str) -> Result<()> {
    let conn = connect()?;
    let changed = conn.execute(
        "UPDATE facts SET content = ?1, topics = ?2, updated_at = ?3 WHERE id = ?4",
        params![content, topics, Utc::now().to_rfc3339(), id],
    )?;
    ensure!(changed == 1, "registro #{id} foi excluído");
    Ok(())
}

pub fn delete_fact(id: i64) -> Result<()> {
    let conn = connect()?;
    conn.execute("DELETE FROM facts WHERE id = ?1", [id])?;
    Ok(())
}

/// Isola o banco de dados em testes via injeção por thread (sem mutex global
/// nem mutação de variáveis de ambiente). Testes podem rodar em paralelo.
#[cfg(test)]
pub mod test_support {
    use super::replace_test_data_dir;
    use std::path::PathBuf;

    pub struct TestDb {
        dir: PathBuf,
        previous: Option<PathBuf>,
    }

    impl TestDb {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("linkedisney-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("criar diretório de teste");
            let previous = replace_test_data_dir(Some(dir.clone()));
            Self { dir, previous }
        }
    }

    impl Drop for TestDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
            replace_test_data_dir(self.previous.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::TestDb;
    use super::*;

    fn legacy_db() -> Connection {
        let conn = Connection::open(db_path().unwrap()).unwrap();
        conn.execute_batch(
            "CREATE TABLE profile (
                id INTEGER PRIMARY KEY, name TEXT, headline TEXT, about TEXT,
                industry TEXT, audience TEXT, style_rules TEXT, tone TEXT, cta_preference TEXT
            );
            INSERT INTO profile VALUES
                (1, 'Ana', 'Engenheira', 'Bio', 'Tecnologia', 'Pares', 'Rust', 'Direto', '');
            CREATE TABLE posts (
                id INTEGER PRIMARY KEY, content TEXT NOT NULL, status TEXT NOT NULL,
                scheduled_at TEXT, posted_at TEXT, linkedin_post_id TEXT,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            INSERT INTO posts (id, content, status, created_at, updated_at)
                VALUES (42, 'Rascunho', 'draft', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn legacy_migration_preserves_data_across_reopens() {
        let _db = TestDb::new("legacy_migration");
        drop(legacy_db());

        for _ in 0..2 {
            let conn = connect().unwrap();
            assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
            let profile = load_profile().unwrap();
            assert_eq!(profile.name, "Ana");
            assert_eq!(profile.role, "Engenheira");
            assert_eq!(profile.bio, "Bio");
            assert_eq!(profile.industry, "Tecnologia");
            assert_eq!(profile.audience, "Pares");
            assert_eq!(profile.topics, "Rust");
            assert_eq!(profile.tone, "Direto");
            assert_eq!(profile.language, "português");
            assert_eq!(get_post(42).unwrap().unwrap().content, "Rascunho");
        }
    }

    #[test]
    fn migrated_schedules_require_individual_activation() {
        let _db = TestDb::new("schedule_activation");
        let id = insert_post("conteúdo").unwrap();
        let due = Utc::now() - chrono::TimeDelta::hours(1);
        let conn = connect().unwrap();
        conn.execute_batch(
            "ALTER TABLE posts DROP COLUMN schedule_active;
             ALTER TABLE posts DROP COLUMN draft_context;
             PRAGMA user_version = 1;",
        )
        .unwrap();
        conn.execute(
            "UPDATE posts SET status = 'scheduled', scheduled_at = ?1 WHERE id = ?2",
            params![due.to_rfc3339(), id],
        )
        .unwrap();

        let now = Utc::now();
        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.scheduled_at, Some(due));
        assert!(!post.schedule_active);
        assert!(due_post_ids(now).unwrap().is_empty());
        assert!(reserve_for_publish(id, Some(now)).unwrap().is_none());
        assert!(schedule_post(id, due).is_err());

        activate_schedule(id).unwrap();
        assert_eq!(due_post_ids(now).unwrap(), [id]);
        revert_to_draft(id).unwrap();
        assert!(reserve_for_publish(id, Some(now)).unwrap().is_none());
        assert!(activate_schedule(id).is_err());

        schedule_post(id, now + chrono::TimeDelta::hours(1)).unwrap();
        assert!(reserve_for_publish(id, Some(now)).unwrap().is_none());
    }

    #[test]
    fn legacy_migration_rolls_back_when_a_later_step_fails() {
        let _db = TestDb::new("legacy_rollback");
        let legacy = legacy_db();
        // O índice impede a criação de facts, feita após a troca de profile.
        legacy
            .execute("CREATE INDEX facts ON posts(content)", [])
            .unwrap();
        let error = connect().unwrap_err();
        assert!(format!("{error:#}").contains("facts"));
        assert_eq!(schema_version(&legacy).unwrap(), 0);
        let headline: String = legacy
            .query_row("SELECT headline FROM profile WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(headline, "Engenheira");
        assert!(legacy.prepare("SELECT * FROM profile_new").is_err());
        assert!(
            legacy
                .prepare("SELECT publish_attempt_token FROM posts")
                .is_err()
        );

        legacy.execute("DROP INDEX facts", []).unwrap();
        assert_eq!(load_profile().unwrap().role, "Engenheira");
        assert_eq!(schema_version(&legacy).unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn invalid_profile_is_preserved_when_save_fails() {
        let _db = TestDb::new("invalid_profile");
        assert!(load_profile().unwrap().name.is_empty());

        let conn = connect().unwrap();
        conn.execute("INSERT INTO profile (id, name) VALUES (1, X'FF')", [])
            .unwrap();
        assert!(load_profile().is_err());
        assert!(save_profile(&Profile::default()).is_err());
        let name: Vec<u8> = conn
            .query_row("SELECT name FROM profile WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(name, [0xff]);
    }

    #[test]
    fn default_storage_uses_platform_user_directory() {
        let platform_dir = dirs::data_local_dir().unwrap();
        assert_eq!(
            storage_path(None).unwrap(),
            platform_dir.join("linkedisney")
        );
    }

    #[cfg(unix)]
    #[test]
    fn private_storage_refuses_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let _db = TestDb::new("private_symlinks");
        let root = data_dir().unwrap();
        let target = root.join("target");
        fs::write(&target, "{}").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();

        let db = db_path().unwrap();
        symlink(&target, &db).unwrap();
        assert!(connect().is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[cfg(unix)]
    #[test]
    fn sqlite_auxiliary_files_are_private_during_writes_and_reopen() {
        use std::os::unix::fs::PermissionsExt;

        let _db = TestDb::new("sqlite_auxiliary_permissions");
        let dir = data_dir().unwrap();
        let path = db_path().unwrap();
        let assert_mode = |path: &Path, expected| {
            let mode = fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, expected, "{}", path.display());
        };
        let mut conn = connect().unwrap();
        assert_mode(&dir, 0o700);
        assert_mode(&path, 0o600);

        let transaction = conn.transaction().unwrap();
        transaction
            .execute("INSERT INTO profile (id, name) VALUES (1, 'Perfil')", [])
            .unwrap();
        assert_mode(&dir.join("linkedisney.db-journal"), 0o600);
        transaction.commit().unwrap();
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_mode, "wal");
        conn.execute("UPDATE profile SET name = 'Perfil no WAL'", [])
            .unwrap();

        let assert_wal_mode = || {
            assert_mode(&dir.join("linkedisney.db-wal"), 0o600);
            assert_mode(&dir.join("linkedisney.db-shm"), 0o600);
        };
        assert_wal_mode();
        let reopened = connect().unwrap();
        assert_wal_mode();
        assert_eq!(load_profile().unwrap().name, "Perfil no WAL");
        drop(reopened);
        drop(conn);

        let reopened = connect().unwrap();
        let journal_mode: String = reopened
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_mode, "wal");
        assert_wal_mode();
        assert_eq!(load_profile().unwrap().name, "Perfil no WAL");
    }

    fn publish(id: i64, external_id: &str) {
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        confirm_published(id, &attempt.token, external_id).unwrap();
    }

    #[test]
    fn valid_transitions_apply_and_clear_scheduled_at() {
        let _db = TestDb::new("db_valid");

        let id = insert_post("conteúdo").unwrap();
        let at = Utc::now() + chrono::Duration::hours(2);
        schedule_post(id, at).unwrap();

        let scheduled = get_post(id).unwrap().unwrap();
        assert_eq!(scheduled.status, PostStatus::Scheduled);
        assert!(scheduled.scheduled_at.is_some());

        publish(id, "urn:li:share:42");
        let posted = get_post(id).unwrap().unwrap();
        assert_eq!(posted.status, PostStatus::Posted);
        assert!(posted.posted_at.is_some());
        assert!(posted.scheduled_at.is_none(), "scheduled_at deve ser limpo");
        assert_eq!(posted.linkedin_post_id.as_deref(), Some("urn:li:share:42"));
    }

    #[test]
    fn posted_posts_are_immutable() {
        let _db = TestDb::new("db_posted");

        let id = insert_post("original").unwrap();
        schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        publish(id, "urn:li:share:1");

        assert!(update_post_content(id, "alterado").is_err());
        assert!(schedule_post(id, Utc::now()).is_err());
        assert!(reserve_for_publish(id, None).unwrap().is_none());
        assert!(confirm_published(id, "token", "urn:li:share:2").is_err());
        assert!(revert_to_draft(id).is_err());

        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.content, "original");
        assert_eq!(post.status, PostStatus::Posted);
        assert_eq!(post.linkedin_post_id.as_deref(), Some("urn:li:share:1"));
    }

    #[test]
    fn scheduled_can_revert_to_draft() {
        let _db = TestDb::new("db_revert");

        let id = insert_post("agendado").unwrap();
        schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        revert_to_draft(id).unwrap();

        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Draft);
        assert!(post.scheduled_at.is_none());
    }

    #[test]
    fn reserve_for_publish_only_wins_once() {
        let _db = TestDb::new("db_reserve");

        let id = insert_post("concorrente").unwrap();

        assert!(
            reserve_for_publish(id, None).unwrap().is_some(),
            "primeira reserva vence"
        );
        assert!(
            reserve_for_publish(id, None).unwrap().is_none(),
            "segunda reserva não deve vencer"
        );
        assert_eq!(
            get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
    }

    #[test]
    fn reserve_records_attempt_and_confirm_clears_it() {
        let _db = TestDb::new("db_reserve_meta");

        let id = insert_post("reservar").unwrap();
        schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        assert_eq!(attempt.previous, PostStatus::Scheduled);
        assert!(!attempt.token.is_empty());
        assert!(get_post(id).unwrap().unwrap().publish_attempt_at.is_some());

        confirm_published(id, &attempt.token, "urn:li:share:77").unwrap();
        assert_eq!(get_post(id).unwrap().unwrap().publish_attempt_at, None);
    }

    fn backdate_attempt(id: i64, secs: i64) {
        let conn = connect().unwrap();
        let at = (Utc::now() - chrono::Duration::seconds(secs)).to_rfc3339();
        conn.execute(
            "UPDATE posts SET publish_attempt_at = ?1 WHERE id = ?2",
            params![at, id],
        )
        .unwrap();
    }

    fn set_legacy_metadata(
        id: i64,
        previous: Option<&str>,
        attempt_at: Option<&str>,
        token: Option<&str>,
        scheduled_at: Option<&str>,
    ) {
        let conn = connect().unwrap();
        conn.execute(
            "UPDATE posts SET status = 'publishing', publish_previous_status = ?1,
                              publish_attempt_at = ?2, publish_attempt_token = ?3,
                              scheduled_at = ?4 WHERE id = ?5",
            params![previous, attempt_at, token, scheduled_at, id],
        )
        .unwrap();
    }

    #[test]
    fn legacy_recovery_prefers_saved_scheduled_state_over_draft_fallback() {
        let _db = TestDb::new("db_legacy_prefers_scheduled");
        let id = insert_post("legado").unwrap();
        let at = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
        let stale = (Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
        set_legacy_metadata(id, Some("scheduled"), Some(&stale), None, Some(&at));

        assert_eq!(
            recover_legacy_publish(id, PostStatus::Draft, None).unwrap(),
            PostStatus::Scheduled
        );
        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Scheduled);
        assert_eq!(post.scheduled_at, Some(parse_ts(at).unwrap()));
    }

    #[test]
    fn legacy_recovery_prefers_saved_draft_state_over_scheduled_fallback() {
        let _db = TestDb::new("db_legacy_prefers_draft");
        let id = insert_post("legado").unwrap();
        let at = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
        set_legacy_metadata(id, Some("draft"), None, None, Some(&at));

        assert_eq!(
            recover_legacy_publish(id, PostStatus::Scheduled, None).unwrap(),
            PostStatus::Draft
        );
        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Draft);
        assert!(post.scheduled_at.is_none());
    }

    #[test]
    fn legacy_recovery_uses_fallback_when_previous_state_is_missing() {
        let _db = TestDb::new("db_legacy_missing_previous");
        let id = insert_post("legado").unwrap();
        set_legacy_metadata(id, None, None, None, None);

        assert_eq!(
            recover_legacy_publish(id, PostStatus::Draft, None).unwrap(),
            PostStatus::Draft
        );
        assert_eq!(get_post(id).unwrap().unwrap().status, PostStatus::Draft);
    }

    #[test]
    fn legacy_recovery_uses_fallback_when_previous_state_is_invalid() {
        let _db = TestDb::new("db_legacy_invalid_previous");
        let id = insert_post("legado").unwrap();
        set_legacy_metadata(id, Some("posted"), None, None, None);

        assert_eq!(
            recover_legacy_publish(id, PostStatus::Draft, None).unwrap(),
            PostStatus::Draft
        );
    }

    #[test]
    fn normal_reconciliation_rejects_missing_timestamp() {
        let _db = TestDb::new("db_reconcile_missing_timestamp");
        let id = insert_post("atual").unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        let conn = connect().unwrap();
        conn.execute(
            "UPDATE posts SET publish_attempt_at = NULL WHERE id = ?1",
            [id],
        )
        .unwrap();

        assert!(reconcile_publish(id).is_err());
        assert!(recover_legacy_publish(id, PostStatus::Draft, None).is_err());
        assert!(publish_attempt_is_current(id, &attempt.token).unwrap());
    }

    #[test]
    fn normal_reconciliation_rejects_invalid_timestamp() {
        let _db = TestDb::new("db_reconcile_invalid_timestamp");
        let id = insert_post("atual").unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        let conn = connect().unwrap();
        conn.execute(
            "UPDATE posts SET publish_attempt_at = 'not-a-timestamp' WHERE id = ?1",
            [id],
        )
        .unwrap();

        assert!(reconcile_publish(id).is_err());
        assert!(recover_legacy_publish(id, PostStatus::Draft, None).is_err());
        assert!(publish_attempt_is_current(id, &attempt.token).unwrap());
    }

    #[test]
    fn normal_reconciliation_rejects_recent_tokenized_attempt() {
        let _db = TestDb::new("db_reconcile_recent_token");
        let id = insert_post("atual").unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");

        assert!(reconcile_publish(id).is_err());
        assert!(publish_attempt_is_current(id, &attempt.token).unwrap());
    }

    #[test]
    fn legacy_recovery_rejects_current_token_even_with_invalid_timestamp() {
        let _db = TestDb::new("db_legacy_rejects_current");
        let id = insert_post("atual").unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        let conn = connect().unwrap();
        conn.execute(
            "UPDATE posts SET publish_attempt_at = 'not-a-timestamp' WHERE id = ?1",
            [id],
        )
        .unwrap();

        assert!(recover_legacy_publish(id, PostStatus::Draft, None).is_err());
        assert!(publish_attempt_is_current(id, &attempt.token).unwrap());
    }

    #[test]
    fn legacy_scheduled_recovery_requires_valid_existing_or_new_date() {
        let _db = TestDb::new("db_legacy_scheduled_no_date");
        let id = insert_post("legado").unwrap();
        set_legacy_metadata(id, None, None, None, None);

        assert!(recover_legacy_publish(id, PostStatus::Scheduled, None).is_err());
        assert_eq!(
            get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
    }

    #[test]
    fn legacy_scheduled_recovery_stores_explicit_new_date() {
        let _db = TestDb::new("db_legacy_scheduled_new_date");
        let id = insert_post("legado").unwrap();
        set_legacy_metadata(id, None, None, None, None);
        let scheduled_at = Utc::now() + chrono::Duration::hours(1);

        assert_eq!(
            recover_legacy_publish(id, PostStatus::Scheduled, Some(scheduled_at)).unwrap(),
            PostStatus::Scheduled
        );
        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Scheduled);
        assert_eq!(post.scheduled_at, Some(scheduled_at));
    }

    #[test]
    fn release_publish_restores_previous_status_from_db() {
        let _db = TestDb::new("db_release");

        let id = insert_post("liberar").unwrap();
        schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        assert_eq!(
            release_publish(id, &attempt.token, false).unwrap(),
            PostStatus::Scheduled
        );

        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Scheduled);
        assert!(post.scheduled_at.is_some());
        assert_eq!(post.publish_attempt_at, None);
    }

    #[test]
    fn reconcile_refuses_recent_attempt() {
        let _db = TestDb::new("db_reconcile_recent");

        let id = insert_post("em voo").unwrap();
        assert!(reserve_for_publish(id, None).unwrap().is_some());

        // tentativa recém-iniciada: pode estar em execução em outra instância
        assert!(reconcile_publish(id).is_err());
        assert_eq!(
            get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
    }

    #[test]
    fn reconcile_releases_abandoned_attempt_from_db() {
        let _db = TestDb::new("db_reconcile_stale");

        let id = insert_post("abandonado").unwrap();
        schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        let attempt = reserve_for_publish(id, None).unwrap().expect("reserva");
        backdate_attempt(id, PUBLISH_STALE_AFTER_SECS + 60);

        assert_eq!(reconcile_publish(id).unwrap(), PostStatus::Scheduled);
        assert!(confirm_published(id, &attempt.token, "urn:li:share:old").is_err());
        let next = reserve_for_publish(id, None)
            .unwrap()
            .expect("nova reserva");
        assert!(release_publish(id, &attempt.token, false).is_err());
        assert!(confirm_published(id, &next.token, "urn:li:share:new").is_ok());
        let post = get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Posted);
        assert_eq!(post.publish_attempt_at, None);
    }

    #[test]
    fn delete_refuses_publishing_but_removes_open_posts() {
        let _db = TestDb::new("db_delete");

        let open = insert_post("rascunho").unwrap();
        delete_post(open).unwrap();
        assert!(get_post(open).unwrap().is_none());

        let publishing = insert_post("em voo").unwrap();
        assert!(reserve_for_publish(publishing, None).unwrap().is_some());
        assert!(delete_post(publishing).is_err());
        assert_eq!(
            get_post(publishing).unwrap().unwrap().status,
            PostStatus::Publishing
        );

        assert!(delete_post(999_999).is_err(), "id inexistente deve falhar");
    }

    #[test]
    fn list_posts_filters_by_status_enum() {
        let _db = TestDb::new("db_list");

        let draft = insert_post("rascunho").unwrap();
        let scheduled = insert_post("agendado").unwrap();
        schedule_post(scheduled, Utc::now() + chrono::Duration::hours(1)).unwrap();

        let drafts = list_posts(&[PostStatus::Draft]).unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].id, draft);

        let scheduled_posts = list_posts(&[PostStatus::Scheduled]).unwrap();
        assert_eq!(scheduled_posts.len(), 1);
        assert_eq!(scheduled_posts[0].id, scheduled);
    }
}
