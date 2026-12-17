use std::{fs::OpenOptions, io::Write};

/// Loga quando foi a última vez que truncamos (evita truncar toda hora).
const MAX_LOG_SIZE: u64 = 512 * 1024; // 512KB antes de rotacionar

pub fn log(level: &str, msg: &str) {
    let Ok(dir) = crate::db::prepare_dir() else {
        return;
    };
    let path = dir.join("linkedisney.log");
    let Ok(mut file) = crate::db::open_private(&path, OpenOptions::new().create(true).append(true))
    else {
        return;
    };
    if file.metadata().is_ok_and(|m| m.len() > MAX_LOG_SIZE) {
        drop(file);
        // rotação simples: guarda o último pedaço
        let _ = std::fs::rename(&path, dir.join("linkedisney.log.1"));
        let Ok(new_file) =
            crate::db::open_private(&path, OpenOptions::new().create(true).append(true))
        else {
            return;
        };
        file = new_file;
    }
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let line = format!("{ts} [{level}] {msg}\n");
    let _ = file.write_all(line.as_bytes());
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
