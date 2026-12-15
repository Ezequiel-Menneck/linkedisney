use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(skip)]
    pub ai_api_key: String,
    pub ai_base_url: String,
    pub ai_model: String,
    #[serde(skip)]
    pub li_client_id: String,
    #[serde(skip)]
    pub li_client_secret: String,
    #[serde(skip)]
    pub linkedin_access_token: String,
    pub linkedin_author_urn: String,
    /// Versão mensal da API REST do LinkedIn (ex: "202608"); window devida.
    pub li_api_version: String,
}

pub const OAUTH_REDIRECT_PORT: u16 = 6555;
pub const OAUTH_REDIRECT_URI: &str = "http://localhost:6555/callback";

/// Versão mensal da API REST do LinkedIn (YYYYMM). Cada versão vive ~12 meses;
/// com um ano de janela, bump a cada ~6 meses. Ajuste via env LINKEDIN_API_VERSION.
pub const LINKEDIN_API_VERSION_DEFAULT: &str = "202608";

impl Config {
    /// Combina preferências locais com credenciais do ambiente.
    pub fn resolved(mut self) -> Self {
        self.ai_api_key = std::env::var("AI_API_KEY")
            .or_else(|_| std::env::var("OPENAI_API_KEY"))
            .unwrap_or_default();
        self.li_client_id = std::env::var("LINKEDIN_CLIENT_ID").unwrap_or_default();
        self.li_client_secret = std::env::var("LINKEDIN_CLIENT_SECRET").unwrap_or_default();
        self.linkedin_access_token = std::env::var("LINKEDIN_ACCESS_TOKEN").unwrap_or_default();
        if self.ai_base_url.is_empty() {
            self.ai_base_url =
                std::env::var("AI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".into());
        }
        if self.ai_model.is_empty() {
            self.ai_model = std::env::var("AI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".into());
        }
        if self.linkedin_author_urn.is_empty() {
            self.linkedin_author_urn = std::env::var("LINKEDIN_AUTHOR_URN").unwrap_or_default();
        }
        if self.li_api_version.trim().is_empty() {
            self.li_api_version = std::env::var("LINKEDIN_API_VERSION")
                .unwrap_or_else(|_| LINKEDIN_API_VERSION_DEFAULT.to_string());
        }
        self
    }

    pub fn ai_ready(&self) -> bool {
        !self.ai_api_key.trim().is_empty() && !self.ai_base_url.trim().is_empty()
    }

    pub fn oauth_ready(&self) -> bool {
        !self.li_client_id.trim().is_empty() && !self.li_client_secret.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Profile {
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub bio: String,
    #[serde(default)]
    pub industry: String,
    #[serde(default)]
    pub audience: String,
    #[serde(default)]
    pub topics: String,
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub language: String,
    /// Voice: preferências de escrita (ritmo, vocabulário, o que evitar).
    #[serde(default)]
    pub voice_prefs: String,
    /// Strategy: objetivos e posicionamento desejado no LinkedIn.
    #[serde(default)]
    pub goals: String,
}

/// Registro da base de conhecimento pessoal (sempre fornecido pelo usuário).
#[derive(Debug, Clone)]
pub struct Fact {
    pub id: i64,
    /// "fact" (matéria-prima factual) ou "preference" (feedback/preferência editorial).
    pub kind: String,
    pub content: String,
    /// Temas associados, separados por vírgula.
    pub topics: String,
}

pub const FACT: &str = "fact";
pub const PREF: &str = "preference";

impl Fact {
    pub fn is_preference(&self) -> bool {
        self.kind == PREF
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostStatus {
    Draft,
    Scheduled,
    Publishing,
    Posted,
}

impl PostStatus {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(Self::Draft),
            "scheduled" => Some(Self::Scheduled),
            "publishing" => Some(Self::Publishing),
            "posted" => Some(Self::Posted),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Scheduled => "scheduled",
            Self::Publishing => "publishing",
            Self::Posted => "posted",
        }
    }

    /// Rascunho ou agendado: ainda pode ser editado, agendado ou publicado.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Draft | Self::Scheduled)
    }

    /// Apenas agendados podem voltar para rascunho.
    pub fn can_revert(self) -> bool {
        self == Self::Scheduled
    }
}

impl std::fmt::Display for PostStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct Post {
    pub id: i64,
    pub content: String,
    pub status: PostStatus,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub posted_at: Option<DateTime<Utc>>,
    /// ID do post no LinkedIn (preenchido quando publicado).
    #[allow(dead_code)]
    pub linkedin_post_id: Option<String>,
    /// Instante em que a reserva de publicação foi feita.
    pub publish_attempt_at: Option<DateTime<Utc>>,
    #[allow(dead_code)]
    pub created_at: DateTime<Utc>,
    #[allow(dead_code)]
    pub updated_at: DateTime<Utc>,
}
