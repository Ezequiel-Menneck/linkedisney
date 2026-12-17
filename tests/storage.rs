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
        let mut command = Command::new(env!("CARGO_BIN_EXE_linkedisney-rust"));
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
