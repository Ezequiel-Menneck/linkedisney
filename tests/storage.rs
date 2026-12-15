#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

use rusqlite::Connection;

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

#[test]
fn import_preserves_wal_profile_and_uses_the_same_database_from_two_projects() {
    let test = TestDir::new();
    let first = test.0.join("first");
    let second = test.0.join("second");
    let legacy = first.join(".linkedisney");
    fs::create_dir_all(&legacy).unwrap();
    fs::create_dir_all(second.join(".git")).unwrap();
    fs::write(first.join("Cargo.toml"), "").unwrap();

    let source = Connection::open(legacy.join("linkedisney.db")).unwrap();
    source
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         CREATE TABLE profile(id INTEGER PRIMARY KEY, name TEXT, headline TEXT,
           about TEXT, industry TEXT, audience TEXT, style_rules TEXT, tone TEXT);
         INSERT INTO profile VALUES (1, 'Perfil legado', '', '', '', '', '', '');",
        )
        .unwrap();
    let legacy_config = r#"{"ai_model":"modelo local","ai_api_key":"key","li_client_id":"id","li_client_secret":"secret","linkedin_access_token":"token","linkedin_author_urn":"urn:li:person:1"}"#;
    fs::write(legacy.join("config.json"), legacy_config).unwrap();

    let output = test
        .cli(&first)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));

    let data = test.user_data();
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

    let db_path = data.join("linkedisney.db");
    let read_profile = || {
        Connection::open(&db_path)
            .unwrap()
            .query_row("SELECT name FROM profile WHERE id = 1", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
    };
    assert_eq!(read_profile(), "Perfil legado");
    assert_eq!(
        fs::metadata(&data).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(data.join("config.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&db_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    for project in [&first, &second] {
        // Configure abre o perfil antes de tentar inicializar o terminal.
        fs::set_permissions(&db_path, fs::Permissions::from_mode(0o644)).unwrap();
        test.cli(project).arg("configure").output().unwrap();
        assert_eq!(
            fs::metadata(&db_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(read_profile(), "Perfil legado");
    }
    assert!(!second.join(".linkedisney").exists());

    source
        .execute("UPDATE profile SET name = 'Outro perfil'", [])
        .unwrap();
    let output = test
        .cli(&second)
        .arg("import")
        .arg(&legacy)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(stderr(&output).contains("destino já existe"));
    assert_eq!(read_profile(), "Perfil legado");
}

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
