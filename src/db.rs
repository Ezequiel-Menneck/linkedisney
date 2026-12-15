use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::models::{Config, FACT, Fact, PREF, Post, Profile};

static DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn init(workspace: Option<&Path>) -> Result<()> {
    let dir = match workspace {
        Some(path) => std::path::absolute(path)?.join(".linkedisney"),
        None => dirs::data_local_dir()
            .context("diretório de dados do usuário indisponível; use --workspace")?
            .join("linkedisney"),
    };
    DATA_DIR
        .set(dir)
        .map_err(|_| anyhow::anyhow!("diretório de dados já definido"))
}

fn data_dir() -> Result<&'static Path> {
    DATA_DIR
        .get()
        .map(PathBuf::as_path)
        .context("diretório de dados não definido")
}

pub fn db_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("linkedisney.db"))
}

fn config_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("config.json"))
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

pub(crate) fn prepare_dir() -> Result<&'static Path> {
    let dir = data_dir()?;
    private_dir(dir).with_context(|| format!("falha ao acessar {}", dir.display()))?;
    Ok(dir)
}

pub(crate) fn open_private(
    path: &Path,
    options: &mut fs::OpenOptions,
) -> std::io::Result<fs::File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(std::io::Error::other("esperava um arquivo regular"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

pub fn connect() -> Result<Connection> {
    prepare_dir()?;
    let path = db_path()?;
    open_private(
        &path,
        fs::OpenOptions::new().read(true).write(true).create(true),
    )
    .with_context(|| format!("falha ao acessar {}", path.display()))?;
    let mut conn =
        Connection::open(&path).with_context(|| format!("falha ao abrir {}", path.display()))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    migrate(&tx)?;
    tx.commit()?;
    Ok(conn)
}

// Um diretório temporário no mesmo sistema de arquivos permite publicar com rename.
struct StagingDir(PathBuf);

impl StagingDir {
    fn new(parent: &Path) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = parent.join(format!(".linkedisney-{}-{number}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(e).with_context(|| format!("falha ao criar {}", path.display()));
                }
            }
        }
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn import_legacy(source: &Path) -> Result<PathBuf> {
    let dest = data_dir()?;
    match fs::symlink_metadata(dest) {
        Ok(_) => anyhow::bail!("destino já existe: {}", dest.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("falha ao acessar {}", dest.display())),
    }

    let db = source.join("linkedisney.db");
    let config = source.join("config.json");
    let has_db = db.try_exists()?;
    let has_config = config.try_exists()?;
    anyhow::ensure!(
        has_db || has_config,
        "nenhum dado legado em {}",
        source.display()
    );

    let parent = dest.parent().context("destino sem diretório pai")?;
    fs::create_dir_all(parent).with_context(|| format!("falha ao criar {}", parent.display()))?;
    let staging = StagingDir::new(parent)?;
    // Mantém o destino do rename dentro do staging, para o Drop limpar somente o temporário.
    let imported = staging.0.join("data");
    private_dir(&imported)?;
    if has_config {
        let file = fs::File::open(&config)
            .with_context(|| format!("falha ao ler {}", config.display()))?;
        write_config(&imported.join("config.json"), &read_config(&config, file)?)?;
    }
    if has_db {
        let original = Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("falha ao abrir banco legado {}", db.display()))?;
        let snapshot = imported.join("linkedisney.db");
        open_private(
            &snapshot,
            fs::OpenOptions::new().write(true).create_new(true),
        )?;
        // O backup do SQLite inclui transações confirmadas que ainda estejam no WAL.
        original.backup(rusqlite::DatabaseName::Main, &snapshot, None)?;
        let mut copied = Connection::open(&snapshot)?;
        let tx = copied.transaction()?;
        migrate(&tx)?;
        tx.commit()?;
    }
    fs::rename(imported, dest)
        .with_context(|| format!("falha ao importar para {}", dest.display()))?;
    Ok(dest.to_path_buf())
}

fn migrate(conn: &Connection) -> Result<()> {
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
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )?;

    // Migração da v1 (schema antigo com headline/about/style_rules/cta_preference).
    let cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(profile)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if cols.iter().any(|c| c == "headline") {
        create_profile_new(conn)?;
        conn.execute_batch(
            "INSERT OR REPLACE INTO profile_new (id, name, role, bio, industry, audience, topics, tone, language)
             SELECT id, name, headline, about, industry, audience, style_rules, tone, 'português' FROM profile WHERE id = 1;
             DROP TABLE profile;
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
        "CREATE TABLE IF NOT EXISTS profile_new (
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

fn read_config(path: &Path, file: fs::File) -> Result<Config> {
    serde_json::from_reader(file)
        .with_context(|| format!("configuração inválida em {}", path.display()))
}

pub fn load_config() -> Result<Config> {
    let dir = data_dir()?;
    match fs::symlink_metadata(dir) {
        Ok(_) => {
            prepare_dir()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(e).with_context(|| format!("falha ao acessar {}", dir.display())),
    }
    let path = config_path()?;
    match open_private(&path, fs::OpenOptions::new().read(true)) {
        Ok(file) => read_config(&path, file),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| format!("falha ao acessar {}", path.display())),
    }
}

fn write_config(path: &Path, cfg: &Config) -> Result<()> {
    let mut file = open_private(path, fs::OpenOptions::new().write(true).create_new(true))?;
    serde_json::to_writer_pretty(&mut file, cfg)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

pub fn save_config(cfg: &Config) -> Result<()> {
    let staging = StagingDir::new(prepare_dir()?)?;
    let temp = staging.0.join("config.json");
    write_config(&temp, cfg)?;
    let path = config_path()?;
    fs::rename(temp, &path).with_context(|| format!("falha ao salvar {}", path.display()))
}

pub fn load_profile() -> Result<Profile> {
    Ok(connect()?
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
        .optional()?
        .unwrap_or_default())
}

pub fn save_profile(p: &Profile) -> Result<()> {
    let conn = connect()?;
    conn.execute(
        "INSERT INTO profile (id, name, role, bio, industry, audience, topics, tone, language, voice_prefs, goals)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET name=?1, role=?2, bio=?3, industry=?4, audience=?5, topics=?6, tone=?7, language=?8, voice_prefs=?9, goals=?10",
        params![p.name, p.role, p.bio, p.industry, p.audience, p.topics, p.tone, p.language, p.voice_prefs, p.goals],
    )?;
    Ok(())
}

const POST_COLS: &str = "id, content, status, scheduled_at, posted_at, created_at, updated_at";

fn row_to_post(r: &rusqlite::Row) -> rusqlite::Result<Post> {
    let dt = |i: usize| -> DateTime<Utc> {
        r.get::<_, String>(i)
            .ok()
            .and_then(|s| parse_ts(s).ok())
            .unwrap_or_else(Utc::now)
    };
    Ok(Post {
        id: r.get(0)?,
        content: r.get(1)?,
        status: r.get(2)?,
        scheduled_at: r
            .get::<_, Option<String>>(3)?
            .and_then(|s| parse_ts(s).ok()),
        posted_at: r
            .get::<_, Option<String>>(4)?
            .and_then(|s| parse_ts(s).ok()),
        created_at: dt(5),
        updated_at: dt(6),
    })
}

fn parse_ts(s: String) -> Result<DateTime<Utc>, chrono::ParseError> {
    DateTime::parse_from_rfc3339(&s).map(|d| d.with_timezone(&Utc))
}

pub fn insert_post(content: &str) -> Result<i64> {
    let conn = connect()?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO posts (content, status, created_at, updated_at) VALUES (?1, 'draft', ?2, ?2)",
        params![content, now],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn list_posts(statuses: &[&str]) -> Result<Vec<Post>> {
    let conn = connect()?;
    let placeholders = statuses.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT {POST_COLS} FROM posts WHERE status IN ({placeholders}) ORDER BY updated_at DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let posts = stmt
        .query_map(rusqlite::params_from_iter(statuses.iter()), row_to_post)?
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
    conn.execute(
        "UPDATE posts SET content = ?1, updated_at = ?2 WHERE id = ?3",
        params![content, Utc::now().to_rfc3339(), id],
    )?;
    Ok(())
}

pub fn update_post_status_raw(id: i64, status: &str) -> Result<()> {
    let conn = connect()?;
    conn.execute(
        "UPDATE posts SET status = ?1, scheduled_at = NULL, updated_at = ?2 WHERE id = ?3",
        params![status, Utc::now().to_rfc3339(), id],
    )?;
    Ok(())
}

pub fn schedule_post(id: i64, at: DateTime<Utc>) -> Result<()> {
    let conn = connect()?;
    conn.execute(
        "UPDATE posts SET status = 'scheduled', scheduled_at = ?1, updated_at = ?2 WHERE id = ?3",
        params![at.to_rfc3339(), Utc::now().to_rfc3339(), id],
    )?;
    Ok(())
}

pub fn mark_posted(id: i64, linkedin_id: &str) -> Result<()> {
    let conn = connect()?;
    conn.execute(
        "UPDATE posts SET status = 'posted', posted_at = ?1, linkedin_post_id = ?2, updated_at = ?1 WHERE id = ?3",
        params![Utc::now().to_rfc3339(), linkedin_id, id],
    )?;
    Ok(())
}

pub fn delete_post(id: i64) -> Result<()> {
    let conn = connect()?;
    conn.execute("DELETE FROM posts WHERE id = ?1", [id])?;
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
    let conn = connect()?;
    let mut stmt = conn.prepare(&format!("SELECT {FACT_COLS} FROM facts ORDER BY id ASC"))?;
    let facts = stmt
        .query_map([], row_to_fact)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(facts)
}

pub fn update_fact(id: i64, content: &str, topics: &str) -> Result<()> {
    let conn = connect()?;
    conn.execute(
        "UPDATE facts SET content = ?1, topics = ?2, updated_at = ?3 WHERE id = ?4",
        params![content, topics, Utc::now().to_rfc3339(), id],
    )?;
    Ok(())
}

pub fn delete_fact(id: i64) -> Result<()> {
    let conn = connect()?;
    conn.execute("DELETE FROM facts WHERE id = ?1", [id])?;
    Ok(())
}
