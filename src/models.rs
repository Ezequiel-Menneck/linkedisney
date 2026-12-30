use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default)]
pub struct Config {
    pub ai_api_key: String,
    pub ai_base_url: String,
    pub ai_model: String,
    pub li_client_id: String,
    pub li_client_secret: String,
    pub linkedin_access_token: String,
    pub linkedin_author_urn: String,
    /// Versão mensal da API REST do LinkedIn (ex: "202608"); window devida.
    pub li_api_version: String,
}

pub const OAUTH_REDIRECT_URI: &str = "http://localhost:6555/callback";

/// Versão mensal da API REST do LinkedIn (YYYYMM). Cada versão vive ~12 meses;
/// com um ano de janela, bump a cada ~6 meses. Ajuste via env LINKEDIN_API_VERSION.
pub const LINKEDIN_API_VERSION_DEFAULT: &str = "202608";

impl Config {
    pub fn from_env() -> Self {
        fn nonempty(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .filter(|value| !value.trim().is_empty())
        }

        Self {
            ai_api_key: nonempty("AI_API_KEY")
                .or_else(|| nonempty("OPENAI_API_KEY"))
                .unwrap_or_default(),
            ai_base_url: nonempty("AI_BASE_URL")
                .unwrap_or_else(|| "https://api.openai.com/v1".into()),
            ai_model: nonempty("AI_MODEL").unwrap_or_else(|| "gpt-4o-mini".into()),
            li_client_id: nonempty("LINKEDIN_CLIENT_ID").unwrap_or_default(),
            li_client_secret: nonempty("LINKEDIN_CLIENT_SECRET").unwrap_or_default(),
            linkedin_access_token: nonempty("LINKEDIN_ACCESS_TOKEN").unwrap_or_default(),
            linkedin_author_urn: nonempty("LINKEDIN_AUTHOR_URN").unwrap_or_default(),
            li_api_version: nonempty("LINKEDIN_API_VERSION")
                .unwrap_or_else(|| LINKEDIN_API_VERSION_DEFAULT.into()),
        }
    }

    pub fn ai_ready(&self) -> bool {
        !self.ai_api_key.trim().is_empty() && !self.ai_base_url.trim().is_empty()
    }

    pub fn oauth_ready(&self) -> bool {
        !self.li_client_id.trim().is_empty() && !self.li_client_secret.trim().is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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

impl Profile {
    pub fn has_editorial_context(&self) -> bool {
        [
            &self.role,
            &self.bio,
            &self.industry,
            &self.audience,
            &self.topics,
            &self.tone,
            &self.voice_prefs,
            &self.goals,
        ]
        .iter()
        .any(|value| !value.trim().is_empty())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DraftContext {
    pub briefing: String,
    pub fact_ids: Vec<i64>,
}

/// Registro da base de conhecimento pessoal (sempre fornecido pelo usuário).
#[derive(Debug, Clone)]
pub struct Fact {
    pub id: i64,
    /// Fato, preferência editorial ou referência de voz.
    pub kind: String,
    pub content: String,
    /// Temas associados, separados por vírgula.
    pub topics: String,
}

pub const FACT: &str = "fact";
pub const PREF: &str = "preference";
pub const VOICE_EXAMPLE: &str = "voice_example";

impl Fact {
    pub fn is_preference(&self) -> bool {
        self.kind == PREF
    }

    pub fn is_voice_example(&self) -> bool {
        self.kind == VOICE_EXAMPLE
    }

    pub fn is_factual(&self) -> bool {
        !self.is_preference() && !self.is_voice_example()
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
    pub schedule_active: bool,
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

/// Conta valores escalares Unicode, incluindo quebras de linha.
pub fn count_chars(text: &str) -> usize {
    text.chars().count()
}
