use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

use rusqlite::Connection;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("linkedisney-test-{}-{index}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("falha ao criar diretório temporário: {e}"),
            }
        }
    }

    fn cli(&self, cwd: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_linkedisney-rust"));
        command
            .current_dir(cwd)
            .env("HOME", &self.0)
            .env("XDG_DATA_HOME", self.0.join("xdg"))
            .stdin(Stdio::null());
        command
    }

    #[cfg(unix)]
    fn user_data(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.0.join("Library/Application Support/linkedisney")
        } else {
            self.0.join("xdg/linkedisney")
        }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[cfg(unix)]
#[test]
fn default_destination_is_shared_between_projects() {
    let test = TestDir::new();
    let first = test.0.join("first");
    let second = test.0.join("second");
    let legacy = first.join(".linkedisney");
    fs::create_dir_all(&legacy).unwrap();
    fs::create_dir_all(second.join(".git")).unwrap();
    fs::write(first.join("Cargo.toml"), "").unwrap();

    legacy_database(&legacy);
    let initial = test
        .cli(&first)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert!(initial.status.success(), "{}", stderr(&initial));
    let repeated = test
        .cli(&second)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert_eq!(repeated.status.code(), Some(1));
    assert!(stderr(&repeated).contains("destino já existe"));
    assert_eq!(profile_name(&test.user_data()), "Perfil legado");
    assert!(!second.join(".linkedisney").exists());
}

fn legacy_database(path: &Path) -> Connection {
    let source = Connection::open(path.join("linkedisney.db")).unwrap();
    source
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         CREATE TABLE profile(id INTEGER PRIMARY KEY, name TEXT, headline TEXT,
           about TEXT, industry TEXT, audience TEXT, style_rules TEXT, tone TEXT);
         INSERT INTO profile VALUES (1, 'Perfil legado', '', '', '', '', '', '');",
        )
        .unwrap();
    source
}

fn profile_name(data: &Path) -> String {
    Connection::open(data.join("linkedisney.db"))
        .unwrap()
        .query_row("SELECT name FROM profile WHERE id = 1", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn workspace_import_preserves_wal_and_sanitizes_config() {
    let test = TestDir::new();
    let first = test.0.join("first");
    let second = test.0.join("second");
    let legacy = test.0.join("legacy");
    for path in [&first, &second, &legacy] {
        fs::create_dir(path).unwrap();
    }
    let source = legacy_database(&legacy);
    let legacy_config = r#"{"ai_model":"modelo local","ai_api_key":"key","li_client_id":"id","li_client_secret":"secret","linkedin_access_token":"token","linkedin_author_urn":"urn:li:person:1"}"#;
    fs::write(legacy.join("config.json"), legacy_config).unwrap();

    let output = test
        .cli(&second)
        .arg("--workspace")
        .arg(&first)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));

    let data = first.join(".linkedisney");
    let config = fs::read_to_string(data.join("config.json")).unwrap();
    let config: serde_json::Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["ai_model"], "modelo local");
    assert_eq!(config["linkedin_author_urn"], "urn:li:person:1");
    for key in [
        "ai_api_key",
        "li_client_id",
        "li_client_secret",
        "linkedin_access_token",
    ] {
        assert!(config.get(key).is_none());
    }
    assert_eq!(
        fs::read_to_string(legacy.join("config.json")).unwrap(),
        legacy_config
    );

    assert_eq!(profile_name(&data), "Perfil legado");
    assert!(!second.join(".linkedisney").exists());

    source
        .execute("UPDATE profile SET name = 'Outro perfil'", [])
        .unwrap();
    let repeated = test
        .cli(&second)
        .arg("--workspace")
        .arg(&first)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert_eq!(repeated.status.code(), Some(1));
    assert!(stderr(&repeated).contains("destino já existe"));
    assert_eq!(profile_name(&data), "Perfil legado");

    let separate = test
        .cli(&first)
        .arg("--workspace")
        .arg(&second)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert!(separate.status.success(), "{}", stderr(&separate));
    assert_eq!(profile_name(&second.join(".linkedisney")), "Outro perfil");
    assert_eq!(profile_name(&data), "Perfil legado");
}

#[cfg(unix)]
#[test]
fn workspace_import_can_be_retried_after_restoring_write_access() {
    let test = TestDir::new();
    let source = test.0.join("legacy");
    let workspace = test.0.join("workspace");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(source.join("config.json"), r#"{"ai_model":"modelo local"}"#).unwrap();
    fs::set_permissions(&workspace, fs::Permissions::from_mode(0o500)).unwrap();

    // Usuários privilegiados podem escrever em diretórios sem o bit de escrita.
    if fs::File::create(workspace.join("probe")).is_ok() {
        fs::set_permissions(&workspace, fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }

    let import = || {
        test.cli(&test.0)
            .arg("--workspace")
            .arg(&workspace)
            .arg("import")
            .arg(&source)
            .output()
            .unwrap()
    };
    let failed = import();
    let configure = test
        .cli(&test.0)
        .arg("--workspace")
        .arg(&workspace)
        .arg("configure")
        .output()
        .unwrap();
    fs::set_permissions(&workspace, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert!(stderr(&failed).contains("falha ao criar"));
    assert_eq!(configure.status.code(), Some(1));
    assert!(stderr(&configure).contains("falha ao acessar"));
    assert!(!workspace.join(".linkedisney").exists());

    let retried = import();
    assert!(retried.status.success(), "{}", stderr(&retried));
    assert!(workspace.join(".linkedisney/config.json").is_file());
    assert!(!test.user_data().exists());
}

#[test]
fn concurrent_imports_publish_only_one_source() {
    let test = TestDir::new();
    let workspace = test.0.join("workspace");
    fs::create_dir(&workspace).unwrap();

    for model in ["first", "second"] {
        let source = test.0.join(model);
        fs::create_dir(&source).unwrap();
        fs::write(
            source.join("config.json"),
            serde_json::to_vec(&serde_json::json!({"ai_model": model})).unwrap(),
        )
        .unwrap();
    }
    let start = |model| {
        test.cli(&test.0)
            .arg("--workspace")
            .arg(&workspace)
            .arg("import")
            .arg(test.0.join(model))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start("first");
    let second = start("second");
    let first = first.wait_with_output().unwrap();
    let second = second.wait_with_output().unwrap();
    let (winner, loser) = match (first.status.success(), second.status.success()) {
        (true, false) => ("first", second),
        (false, true) => ("second", first),
        _ => panic!(
            "esperava um vencedor: {} {}",
            stderr(&first),
            stderr(&second)
        ),
    };
    assert_eq!(loser.status.code(), Some(1));
    assert!(stderr(&loser).contains("destino já existe"));
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(workspace.join(".linkedisney/config.json")).unwrap())
            .unwrap();
    assert_eq!(data["ai_model"], winner);
}

#[test]
fn failed_import_can_be_retried_with_orphaned_staging() {
    let test = TestDir::new();
    let source = test.0.join("legacy");
    let workspace = test.0.join("workspace");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("config.json"),
        r#"{"ai_model":"preferência válida"}"#,
    )
    .unwrap();
    fs::write(source.join("linkedisney.db"), b"banco invalido").unwrap();

    let orphan = workspace.join(".linkedisney-12345-0/data");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(
        orphan.join("config.json"),
        r#"{"ai_model":"copia interrompida"}"#,
    )
    .unwrap();

    let import = || {
        test.cli(&test.0)
            .arg("--workspace")
            .arg(&workspace)
            .arg("import")
            .arg(&source)
            .output()
            .unwrap()
    };
    let failed = import();
    assert_eq!(failed.status.code(), Some(1));
    assert!(!workspace.join(".linkedisney").exists());
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1);

    fs::remove_file(source.join("linkedisney.db")).unwrap();
    let db = legacy_database(&source);
    let retried = import();
    assert!(retried.status.success(), "{}", stderr(&retried));
    let data = workspace.join(".linkedisney");
    assert_eq!(profile_name(&data), "Perfil legado");
    assert!(
        fs::read_to_string(data.join("config.json"))
            .unwrap()
            .contains("preferência válida")
    );
    assert!(orphan.join("config.json").is_file());
    drop(db);
}

#[cfg(unix)]
#[test]
fn interrupted_import_leaves_destination_available_for_retry() {
    use std::{
        ffi::CString,
        os::unix::ffi::OsStrExt,
        thread,
        time::{Duration, Instant},
    };

    let test = TestDir::new();
    let source = test.0.join("legacy");
    let workspace = test.0.join("workspace");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&workspace).unwrap();
    let config = source.join("config.json");
    // O FIFO bloqueia a leitura do legado depois que o staging já foi criado.
    let fifo = CString::new(config.as_os_str().as_bytes()).unwrap();
    // O caminho terminado em NUL permanece válido durante a chamada.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let command = || {
        let mut cli = test.cli(&test.0);
        cli.arg("--workspace")
            .arg(&workspace)
            .arg("import")
            .arg(&source);
        cli
    };
    let mut child = command().spawn().unwrap();
    let staged = workspace.join(format!(".linkedisney-{}-0/data", child.id()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !staged.is_dir() && Instant::now() < deadline && child.try_wait().unwrap().is_none() {
        thread::sleep(Duration::from_millis(10));
    }
    let killed = child.kill();
    let status = child.wait().unwrap();
    assert!(staged.is_dir(), "a importação não chegou à área temporária");
    assert!(killed.is_ok() && !status.success());
    assert!(!workspace.join(".linkedisney").exists());

    fs::remove_file(&config).unwrap();
    fs::write(&config, r#"{"ai_model":"dados recuperados"}"#).unwrap();
    let output = command().output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        fs::read_to_string(workspace.join(".linkedisney/config.json"))
            .unwrap()
            .contains("dados recuperados")
    );
}
