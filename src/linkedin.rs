use std::fmt;

use serde_json::json;

use crate::models::{Config, count_chars};

/// Limite de caracteres aceitos pelo LinkedIn em post de texto.
pub const MAX_COMMENTARY_CHARS: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishErrorKind {
    /// Falha que garante que nada foi publicado (validação local, HTTP 4xx).
    Definitive,
    InvalidPost,
    /// Não é possível afirmar se o LinkedIn publicou (timeout, conexão, 5xx).
    Uncertain,
}

#[derive(Debug)]
pub struct PublishError {
    kind: PublishErrorKind,
    message: String,
}

impl PublishError {
    pub fn definitive(message: impl Into<String>) -> Self {
        Self {
            kind: PublishErrorKind::Definitive,
            message: message.into(),
        }
    }

    pub fn uncertain(message: impl Into<String>) -> Self {
        Self {
            kind: PublishErrorKind::Uncertain,
            message: message.into(),
        }
    }

    pub fn is_definitive(&self) -> bool {
        self.kind != PublishErrorKind::Uncertain
    }

    fn invalid_post(message: impl Into<String>) -> Self {
        Self {
            kind: PublishErrorKind::InvalidPost,
            message: message.into(),
        }
    }

    pub fn is_invalid_post(&self) -> bool {
        self.kind == PublishErrorKind::InvalidPost
    }
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PublishError {}

/// Normalização conservadora do commentary antes de publicar:
/// - remove cercas de código Markdown acidentais (``` ou ```linguagem) sem
///   tocar no resto do conteúdo;
/// - reduz runs de 3 ou mais quebras de linha para uma linha em branco só
///   (parágrafo separado continua separado);
/// - trim de espaços/linhas em branco nas pontas;
/// - NÃO converte Markdown→HTML e NÃO remove caracteres legítimos
///   (*, #, -, [], crases no meio de texto, etc).
pub fn normalize_commentary(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .filter(|l| {
            let t = l.trim();
            !(t == "```" || (t.starts_with("```") && t[3..].chars().all(|c| c.is_alphanumeric())))
        })
        .collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut blank_run = 0usize;
    for line in lines {
        if line.trim().is_empty() {
            blank_run += 1;
            // no máximo UMA linha em branco entre parágrafos
            if blank_run <= 1 {
                out.push(String::new());
            }
        } else {
            blank_run = 0;
            out.push(line.to_string());
        }
    }
    while out.first().map(|l| l.trim().is_empty()).unwrap_or(false) {
        out.remove(0);
    }
    while out.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        out.pop();
    }
    // trim das pontas (mantém espaços em branco internos intactos)
    out.join("\n")
        .trim()
        .trim_matches('\n')
        .to_string()
        .trim()
        .to_string()
}

/// Escapa os caracteres reservados do formato "little text" do LinkedIn
/// (Posts API). Sem escape, a API trunca silenciosamente o commentary no
/// primeiro caractere reservado (ex: "(" de um parêntese).
fn escape_little_text(s: &str) -> String {
    const RESERVED: [char; 15] = [
        '\\', '|', '{', '}', '@', '[', ']', '(', ')', '<', '>', '#', '*', '_', '~',
    ];
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if RESERVED.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Classifica a resposta de erro do LinkedIn. Só tratamos como definitivas as
/// respostas 4xx que garantem nada ter sido criado; `408` (timeout do servidor)
/// e `429` (limite de requisições) permanecem incertos para nunca duplicar.
fn classify_error(status: reqwest::StatusCode, message: String) -> PublishError {
    match status.as_u16() {
        408 | 429 => PublishError::uncertain(message),
        413 | 422 => PublishError::invalid_post(message),
        400..=499 => PublishError::definitive(message),
        _ => PublishError::uncertain(message),
    }
}

pub async fn create_text_post(cfg: &Config, content: &str) -> Result<String, PublishError> {
    create_text_post_at(
        cfg,
        content,
        "https://api.linkedin.com/rest/posts",
        std::time::Duration::from_secs(30),
    )
    .await
}

pub(crate) async fn create_text_post_at(
    cfg: &Config,
    content: &str,
    url: &str,
    timeout: std::time::Duration,
) -> Result<String, PublishError> {
    // normaliza artefatos de Markdown e valida limites antes de ir pra API
    let content = normalize_commentary(content);
    if content.trim().is_empty() {
        return Err(PublishError::invalid_post(
            "conteúdo do post vazio após normalização",
        ));
    }
    let count = count_chars(&content);
    if count > MAX_COMMENTARY_CHARS {
        return Err(PublishError::invalid_post(format!(
            "post excede o limite da API do LinkedIn ({} > {} caracteres)",
            count, MAX_COMMENTARY_CHARS
        )));
    }
    let body = json!({
        "author": cfg.linkedin_author_urn,
        "commentary": escape_little_text(&content),
        "visibility": "PUBLIC",
        "distribution": { "feedDistribution": "MAIN_FEED", "targetEntities": [] },
        "lifecycleState": "PUBLISHED",
        "isReshareDisabledByAuthor": false
    });

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|e| PublishError::definitive(format!("falha ao configurar cliente HTTP: {e}")))?;
    crate::log::debug("linkedin: POST /rest/posts");
    let resp = client
        .post(url)
        .timeout(timeout)
        .header(
            "Authorization",
            format!("Bearer {}", cfg.linkedin_access_token),
        )
        .header("Content-Type", "application/json")
        .header("X-Restli-Protocol-Version", "2.0.0")
        .header("LinkedIn-Version", cfg.li_api_version.trim())
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                PublishError::uncertain("tempo limite da requisição ao LinkedIn atingido")
            } else {
                PublishError::uncertain(format!("falha na requisição ao LinkedIn: {e}"))
            }
        })?;

    let status = resp.status();

    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(PublishError::definitive(
            "LinkedIn recusou o token; execute login --print-token e atualize LINKEDIN_ACCESS_TOKEN",
        ));
    }
    if !status.is_success() {
        return Err(classify_error(
            status,
            crate::log::http_error("LinkedIn", &resp),
        ));
    }
    let post_id = resp
        .headers()
        .get("x-restli-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            PublishError::uncertain(
                "LinkedIn aceitou o envio, mas não retornou um x-restli-id válido",
            )
        })?
        .to_owned();
    crate::log::info(&format!("linkedin: post publicado (external id {post_id})"));
    Ok(post_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_reserved_characters_single_pass() {
        assert_eq!(escape_little_text("(18%)"), "\\(18%\\)");
        assert_eq!(escape_little_text("back \\ slash"), "back \\\\ slash");
        assert_eq!(escape_little_text("#rust @man"), "\\#rust \\@man");
        assert_eq!(escape_little_text("`code`"), "`code`"); // não reservado
        assert_eq!(escape_little_text("normal"), "normal");
    }

    #[test]
    fn normaliza_texto_puro_vira_ele_mesmo() {
        // texto já em plain text: intacto (hashtag, url, acento, emoji, bullet)
        let t = "Post sobre Java ☕\n• ponto um\n→ ponto dois\n#Java #SoftwareEngineering\nhttps://exemplo.com/doc";
        assert_eq!(normalize_commentary(t), t);
    }

    #[test]
    fn remove_cercas_de_codigo_acidentais() {
        let t = "```text\nlinha um\n```";
        assert_eq!(normalize_commentary(t), "linha um");
        let t = "\n```python\nprint(1)\n```\n";
        assert_eq!(normalize_commentary(t), "print(1)");
        // cerca com conteúdo além do nome de linguagem NÃO é removida (conservadorismo)
        let t = "```isso aqui é texto legítimo";
        assert_eq!(normalize_commentary(t), "```isso aqui é texto legítimo");
    }

    #[test]
    fn preserva_paragrafos_e_colapsa_excesso() {
        let t = "parágrafo 1\n\n\n\nparágrafo 2\n\nparágrafo 3";
        assert_eq!(
            normalize_commentary(t),
            "parágrafo 1\n\nparágrafo 2\n\nparágrafo 3"
        );
    }

    #[test]
    fn preserva_unicode_emojis_acentos() {
        let t = "Coração ❤️  acentuação ção 汉字";
        assert_eq!(normalize_commentary(t), t);
        assert_eq!(normalize_commentary(t).chars().count(), t.chars().count());
    }

    #[test]
    fn trim_e_linhas_vazias_nas_pontas() {
        assert_eq!(normalize_commentary("\n\n   inicio\n\n\n"), "inicio");
        assert_eq!(normalize_commentary("   \n\n"), "");
    }

    #[test]
    fn limite_vazio_e_estouro() {
        assert!(normalize_commentary("").is_empty());
        assert!(normalize_commentary("\n``` \n```\n").is_empty());
        let at_limit = format!("{}\n🙂", "é".repeat(MAX_COMMENTARY_CHARS - 2));
        assert_eq!(
            count_chars(&normalize_commentary(&at_limit)),
            MAX_COMMENTARY_CHARS
        );
        assert_eq!(
            count_chars(&normalize_commentary(&format!("{at_limit}🙂"))),
            MAX_COMMENTARY_CHARS + 1
        );
        assert_eq!(count_chars(&normalize_commentary(" ")), 0);
    }

    #[test]
    fn escapamento_e_normalizacao_coexistem() {
        // pipeline real: normalize → escape; quebras de linha preservadas
        let t = "```text\nPonto (importante):\n#line\n```";
        let n = normalize_commentary(t);
        assert_eq!(n, "Ponto (importante):\n#line");
        let e = escape_little_text(&n);
        assert!(e.contains("\\(importante\\)"));
        assert!(e.contains("\\n") || e.contains('\n')); // \n literal preservado pelo serde json
    }

    const _: () = assert!(MAX_COMMENTARY_CHARS > crate::ai::MAX_POST_CHARS);

    #[test]
    fn classifica_4xx_definitivo_mas_408_429_incerto() {
        use reqwest::StatusCode;
        for code in [400, 401, 403, 404, 422] {
            let err = classify_error(StatusCode::from_u16(code).unwrap(), format!("erro {code}"));
            assert!(err.is_definitive(), "{code} deveria ser definitivo");
        }
        for code in [408, 429, 500, 502, 503] {
            let err = classify_error(StatusCode::from_u16(code).unwrap(), format!("erro {code}"));
            assert!(!err.is_definitive(), "{code} deveria ser incerto");
        }
    }
}
