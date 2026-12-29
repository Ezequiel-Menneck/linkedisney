use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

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
        let mut command = Command::new(env!("CARGO_BIN_EXE_linkedisney"));
        command
            .current_dir(cwd)
            .env("HOME", &self.0)
            .env("XDG_DATA_HOME", self.0.join("xdg"))
            .stdin(Stdio::null());
        command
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
fn explicit_env_file_replaces_the_current_directory_default() {
    let test = TestDir::new();
    fs::write(test.0.join(".env"), "linha sem atribuição\n").unwrap();
    let template = test.0.join(".env.local");
    fs::write(&template, include_str!("../.env.local")).unwrap();
    let login = || {
        let mut command = test.cli(&test.0);
        command
            .args(["--workspace", "."])
            .env_remove("LINKEDIN_CLIENT_ID")
            .env_remove("LINKEDIN_CLIENT_SECRET")
            .args(["login", "--print-token"]);
        command
    };

    let default = login().output().unwrap();
    assert!(!default.status.success());
    assert!(stderr(&default).contains("falha ao carregar variáveis de .env"));

    let explicit = login().arg("--env-file").arg(template).output().unwrap();
    assert!(!explicit.status.success());
    assert!(stderr(&explicit).contains("defina LINKEDIN_CLIENT_ID e LINKEDIN_CLIENT_SECRET"));
}

#[test]
fn cli_rejects_legacy_import_command() {
    let test = TestDir::new();
    let output = test.cli(&test.0).arg("import").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("unrecognized subcommand 'import'"));
}

#[test]
fn scheduled_commands_use_the_same_workspace_and_preserve_unconfirmed_posts() {
    let test = TestDir::new();
    let cli = |args: &[&str]| {
        test.cli(&test.0)
            .args(["--workspace", "."])
            .env_remove("LINKEDIN_ACCESS_TOKEN")
            .env_remove("LINKEDIN_AUTHOR_URN")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(cli(&["run-due"]).status.success());
    let conn = rusqlite::Connection::open(test.0.join(".linkedisney/linkedisney.db")).unwrap();
    conn.execute_batch(
        "INSERT INTO posts (id, status, content, scheduled_at, created_at, updated_at)
         VALUES (42, 'scheduled', 'post legado', '2000-01-01T00:00:00Z',
                 '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z');",
    )
    .unwrap();
    assert!(cli(&["run-due"]).status.success());
    let premature = cli(&["reconcile-published", "42"]);
    assert!(!premature.status.success());

    assert!(cli(&["activate-schedule", "42"]).status.success());
    let result = cli(&["run-due"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("defina LINKEDIN_ACCESS_TOKEN e LINKEDIN_AUTHOR_URN"));
    let log_path = cli(&["log-path"]);
    assert!(log_path.status.success());
    let log_path = String::from_utf8(log_path.stdout).unwrap();
    let logs = fs::read_to_string(log_path.trim_end()).unwrap();
    assert!(logs.contains("run-due encontrou 0 agendamento(s)"));
    assert!(logs.contains("run-due encontrou 1 agendamento(s)"));
    assert!(logs.contains("agendamento #42 ativado"));
    assert!(logs.contains("defina LINKEDIN_ACCESS_TOKEN e LINKEDIN_AUTHOR_URN"));
    let status: String = conn
        .query_row("SELECT status FROM posts WHERE id = 42", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(status, "scheduled");
}
