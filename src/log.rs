use std::{fs::OpenOptions, io::Write};

const MAX_LOG_SIZE: u64 = 512 * 1024;

pub fn path() -> anyhow::Result<std::path::PathBuf> {
    Ok(crate::db::data_dir()?.join("linkedisney.log"))
}

pub fn log(level: &str, msg: &str) {
    if let Err(error) = append(level, msg) {
        let _ = writeln!(
            std::io::stderr(),
            "falha ao gravar linkedisney.log: {error:#}"
        );
    }
}

fn append(level: &str, msg: &str) -> anyhow::Result<()> {
    let dir = crate::db::prepare_dir()?;
    let path = dir.join("linkedisney.log");
    let open = || crate::db::open_private(&path, OpenOptions::new().create(true).append(true));
    let mut file = open()?;
    if file.metadata()?.len() > MAX_LOG_SIZE {
        drop(file);
        let rotation = std::fs::rename(&path, dir.join("linkedisney.log.1"));
        file = open()?;
        if let Err(error) = rotation
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let _ = writeln!(
                std::io::stderr(),
                "falha ao rotacionar linkedisney.log: {error}"
            );
        }
    }
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z");
    let line = format!("{ts} [{level}] {msg}\n");
    file.write_all(line.as_bytes())?;
    Ok(())
}

pub fn info(msg: &str) {
    log("INFO", msg);
}

pub fn warn(msg: &str) {
    log("WARN", msg);
}

pub fn error(msg: &str) {
    log("ERRO", msg);
}

pub fn debug(msg: &str) {
    log("DEBUG", msg);
}

pub fn http_error(provider: &str, response: &reqwest::Response) -> String {
    let mut message = format!("{provider} respondeu HTTP {}", response.status().as_u16());
    if let Some(id) = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|id| {
            id.len() <= 128
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
    {
        message.push_str(&format!(" (requisição {id})"));
    }
    message
}
