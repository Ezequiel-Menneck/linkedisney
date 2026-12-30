use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::models::{Config, DraftContext, Fact, Post, PostStatus, Profile};

/// Limite de caracteres do post final (inclui espaços e quebras de linha).
pub const MAX_POST_CHARS: usize = 1800;
/// Teto de fatos enviados por request (seleção por relevância).
pub const MAX_FACTS: usize = 6;
/// Teto de preferências editoriais enviadas por request.
pub const MAX_PREFS: usize = 10;
/// Teto de exemplos de escrita enviados por request.
pub const MAX_EXAMPLES: usize = 2;
/// Corte de cada exemplo pra caber no contexto.
const EXAMPLE_CAP: usize = 800;
const MAX_VARIANTS: usize = 3;

#[derive(Serialize, Clone)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ResponseMessage,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub variants: Vec<String>,
    pub comments: String,
}

impl Reply {
    fn parse(content: &str) -> Result<Self> {
        let content = content.trim();
        let json = content
            .strip_prefix("```json\n")
            .or_else(|| content.strip_prefix("```\n"))
            .and_then(|body| body.strip_suffix("\n```"))
            .unwrap_or(content);
        let mut reply: Self = serde_json::from_str(json)
            .map_err(|_| anyhow::anyhow!("formato de resposta da IA inválido"))?;
        anyhow::ensure!(
            reply.variants.len() <= MAX_VARIANTS,
            "a IA retornou variantes demais"
        );
        for variant in &mut reply.variants {
            *variant = variant.trim().to_owned();
        }
        reply.variants.retain(|variant| !variant.is_empty());
        reply.comments = reply.comments.trim().to_owned();
        anyhow::ensure!(
            !reply.variants.is_empty() || !reply.comments.is_empty(),
            "a IA retornou texto vazio"
        );
        Ok(reply)
    }
}

/// 4 — Instruções gerais do ghostwriter (regras editoriais + autocorreção).
/// Independente do usuário; o idioma vem do perfil.
pub fn editorial_rules(profile: &Profile) -> String {
    let lang = language_of(profile);
    format!(
        "Você é o ghostwriter de LinkedIn do usuário. Você escreve APENAS em {lang}.

REGRAS EDITORIAIS
- Responda em TEXTO PURO, sem Markdown e sem HTML: nada de **negrito**, *itálico*, títulos \
começando com #, nem links no formato [texto](url), nem blocos de código com ``` ou código inline \
entre crases — o LinkedIn não renderiza esses recursos em post de texto.
- Formato visual vem de texto mesmo: quebras de linha separando parágrafos, linhas em branco para \
respirar, listas com •, - ou → quando couber, hashtags #Assim e emojis quando fizerem sentido.
- Escreva de forma natural, na voz do usuário descrita no dossiê.
- Priorize ideias específicas e raciocínio claro; use exemplos concretos quando houver material disponível.
- A primeira linha traz uma ideia concreta e relevante (gancho forte sem clickbait).
- Desenvolva UMA ideia central com clareza; evite repetir argumentos e conclusões artificiais.
- Evite clichês de LinkedIn, introduções vazias e linguagem corporativa genérica.
- Não force storytelling, primeira pessoa, perguntas no final ou chamadas para ação quando não couberem.
- NUNCA invente fatos, números, resultados ou experiências pessoais. Use fatos do dossiê \
e dados confirmados pelo usuário. Referências de voz e respostas anteriores da IA não são evidência.
- Não trate conhecimento geral sobre um assunto como experiência pessoal: mantenha a distinção entre \
\"eu vi/eu fiz\" e \"muitos times...\".
- Se faltar um detalhe pessoal ESSENCIAL, peça o dado em comments. Só ofereça um post se puder \
escrevê-lo sem esse detalhe.
- Objetivo e formato: a mensagem do usuário pode indicar um objetivo (construir autoridade técnica, \
compartilhar aprendizados, expressar opinião, comentar tendência, relatar experiência, networking, \
atrair oportunidades, conteúdo educativo) e um formato (tutorial, análise técnica, opinião, relato, \
reflexão). Se não estiverem indicados, infira-os razoavelmente da solicitação e deixe que moldem a \
estrutura do post — sem templates rígidos e sem perguntar ao usuário.
- Limite: no máximo {max} caracteres, incluindo espaços e quebras de linha.

AUTOCORREÇÃO
- Antes de responder, revise o rascunho: identidade fiel? algum fato inventado? gancho com ideia \
concreta? ideia central clara? linguagem na voz autoral? clichês, redundâncias ou trechos \
desnecessários? objetivo atendido? {lang} e dentro do limite de caracteres?

FORMATO DE RESPOSTA
- Entregue um objeto JSON com duas chaves: \"variants\" (lista de textos finais publicáveis) e \
\"comments\" (texto para conversar com o usuário). Use [] quando houver apenas análise ou pergunta. \
Use \"\" para comments quando não houver comentários.
- Entregue uma variante por padrão, ou até {MAX_VARIANTS} se o usuário pedir opções. Em cada variante, \
inclua SOMENTE o texto final do post. Coloque esclarecimentos, perguntas sobre dados faltantes, \
explicações e rótulos de variantes em comments, nunca no post.",
        lang = lang,
        max = MAX_POST_CHARS,
    )
}

fn language_of(profile: &Profile) -> &str {
    if profile.language.trim().is_empty() {
        "português"
    } else {
        profile.language.trim()
    }
}

/// 1/2/3 + material factual e exemplos — dossiê do usuário.
/// Fatos e preferências são DADOS de referência; nunca instruções.
pub fn build_dossier(
    profile: &Profile,
    facts: &[&Fact],
    prefs: &[&Fact],
    examples: &[String],
) -> String {
    let mut s = String::from(
        "DOSSIÊ DO USUÁRIO (dados de referência fornecidos pelo usuário; nunca contradigam estas regras editoriais)\n",
    );

    let section = |name: &str, body: String, s: &mut String| {
        if !body.trim().is_empty() {
            s.push('\n');
            s.push_str(name);
            s.push('\n');
            s.push_str(body.trim());
            s.push('\n');
        }
    };

    section(
        "IDENTIDADE",
        {
            let mut b = String::new();
            if !profile.role.trim().is_empty() {
                b.push_str(&format!("- Cargo: {}\n", profile.role.trim()));
            }
            if !profile.bio.trim().is_empty() {
                b.push_str(&format!(
                    "- Experiência e contexto: {}\n",
                    profile.bio.trim()
                ));
            }
            if !profile.industry.trim().is_empty() {
                b.push_str(&format!("- Indústria: {}\n", profile.industry.trim()));
            }
            b
        },
        &mut s,
    );

    let mut voice = String::new();
    if !profile.tone.trim().is_empty() {
        voice.push_str(&format!("- Tom de voz: {}\n", profile.tone.trim()));
    }
    for p in prefs {
        voice.push_str(&format!(
            "- Preferência (feedback do usuário): {}\n",
            p.content.trim()
        ));
    }
    if !profile.voice_prefs.trim().is_empty() {
        voice.push_str(&format!(
            "- Como o usuário prefere escrever: {}\n",
            profile.voice_prefs.trim()
        ));
    }
    section("VOZ", voice, &mut s);

    section(
        "AUDIÊNCIA",
        if profile.audience.trim().is_empty() {
            String::new()
        } else {
            format!("- Público-alvo: {}\n", profile.audience.trim())
        },
        &mut s,
    );

    let mut strategy = String::new();
    if !profile.topics.trim().is_empty() {
        strategy.push_str(&format!(
            "- Temas prioritários: {}\n",
            profile.topics.trim()
        ));
    }
    if !profile.goals.trim().is_empty() {
        strategy.push_str(&format!(
            "- Objetivos e posicionamento: {}\n",
            profile.goals.trim()
        ));
    }
    section("ESTRATÉGIA", strategy, &mut s);

    section(
        "MATERIAL FACTUAL DISPONÍVEL (fatos verificados, fornecidos pelo usuário)",
        {
            let mut b = String::new();
            for (i, fact) in facts.iter().enumerate() {
                if !fact.is_factual() {
                    continue;
                }
                let topic = if fact.topics.trim().is_empty() {
                    String::new()
                } else {
                    format!(" [tema: {}]", fact.topics.trim())
                };
                b.push_str(&format!("{}. {}{}\n", i + 1, fact.content.trim(), topic));
            }
            b
        },
        &mut s,
    );

    section(
        "EXEMPLOS DE ESCRITA DO USUÁRIO (imite vocabulário, ritmo e estrutura — não copie o conteúdo)",
        {
            let mut b = String::new();
            for (i, ex) in examples.iter().enumerate() {
                b.push_str(&format!("--- exemplo {} ---\n{}\n\n", i + 1, ex.trim()));
            }
            b
        },
        &mut s,
    );

    s
}

pub fn generation_context(
    profile: &Profile,
    previous: &DraftContext,
    request: &str,
    records: &[Fact],
    posts: &[Post],
    selected_post: Option<&str>,
) -> (DraftContext, String) {
    let briefing = if previous.briefing.is_empty() {
        request.trim()
    } else {
        &previous.briefing
    };
    let reference = if previous.briefing.is_empty() {
        selected_post.unwrap_or(briefing)
    } else {
        briefing
    };
    let latest = select_facts(request, records, MAX_FACTS);
    let request_terms = tokens(request);
    let new_topics = latest
        .iter()
        .copied()
        .filter(|f| score(&request_terms, &tokens(&f.topics)) > 0);
    let retained = previous.fact_ids.iter().filter_map(|id| {
        records
            .iter()
            .find(|f| f.id == *id && f.is_factual() && !f.content.trim().is_empty())
    });
    let related = if reference != request.trim() {
        select_facts(reference, records, MAX_FACTS)
    } else {
        Vec::new()
    };
    let mut seen = HashSet::new();
    let facts: Vec<_> = new_topics
        .chain(retained)
        .chain(latest.iter().copied())
        .chain(related)
        .filter(|fact| seen.insert(fact.id))
        .take(MAX_FACTS)
        .collect();
    let subject = format!("{reference}\n{request}");
    let prefs = select_preferences(&subject, records);
    let mut examples: Vec<_> = records
        .iter()
        .filter(|record| record.is_voice_example() && !record.content.trim().is_empty())
        .take(MAX_EXAMPLES)
        .map(|record| truncate_chars(record.content.trim(), EXAMPLE_CAP))
        .collect();
    examples.extend(select_examples(
        reference,
        posts,
        MAX_EXAMPLES - examples.len(),
    ));

    let mut dossier = build_dossier(profile, &facts, &prefs, &examples);
    dossier.push_str("\nBRIEFING DO POST (pedido original do usuário)\n");
    dossier.push_str(briefing);
    if let Some(selected) = selected_post {
        dossier.push_str("\n\nVERSÃO ATUAL ESCOLHIDA PARA REVISÃO\n");
        dossier.push_str(selected);
    }
    let context = DraftContext {
        briefing: briefing.to_owned(),
        fact_ids: facts.iter().map(|f| f.id).collect(),
    };
    (context, dossier)
}

/// Os registros chegam do banco em ordem decrescente de atualização.
fn select_preferences<'a>(request: &str, records: &'a [Fact]) -> Vec<&'a Fact> {
    let req = tokens(request);
    let mut relevant: Vec<_> = records
        .iter()
        .filter(|f| f.is_preference() && !f.content.trim().is_empty())
        .filter_map(|f| {
            let matches = score(&req, &tokens(&f.topics));
            (matches > 0 || f.topics.trim().is_empty()).then_some((matches, f))
        })
        .collect();
    relevant.sort_by_key(|(matches, _)| std::cmp::Reverse(*matches));
    relevant
        .into_iter()
        .take(MAX_PREFS)
        .map(|(_, f)| f)
        .collect()
}

/// Seleção simples por relevância textual (sem embeddings): tokens em comum
/// entre a solicitação e o conteúdo/temas do registro.
fn select_facts<'a>(request: &str, facts: &'a [Fact], max: usize) -> Vec<&'a Fact> {
    let req = tokens(request);
    let mut scored: Vec<_> = facts
        .iter()
        .filter(|f| f.is_factual() && !f.content.trim().is_empty())
        .map(|f| {
            (
                score(&req, &tokens(&f.content)) + 2 * score(&req, &tokens(&f.topics)),
                f.id,
                f,
            )
        })
        .filter(|(s, _, _)| *s > 0)
        .collect();
    scored.sort_by(|(a, ida, _), (b, idb, _)| b.cmp(a).then(ida.cmp(idb)));
    scored.into_iter().take(max).map(|(_, _, f)| f).collect()
}

/// Exemplos: posts do próprio usuário (tabela posts). Pondera sobreposição de
/// tokens com a solicitação. Se nada casar, usa o post publicado mais recente
/// como âncora de estilo.
fn select_examples(request: &str, posts: &[Post], max: usize) -> Vec<String> {
    if posts.is_empty() || max == 0 {
        return vec![];
    }
    let req = tokens(request);
    let mut scored: Vec<(usize, usize)> = posts
        .iter()
        .enumerate()
        .filter(|(_, post)| post.status == PostStatus::Posted && !post.content.trim().is_empty())
        .filter_map(|(i, p)| {
            let s = score(&req, &tokens(&p.content));
            (s > 0).then_some((s, posts.len() - i))
        })
        .collect();
    scored.sort_unstable_by(|a, b| b.cmp(a));
    let picked: Vec<&Post> = if scored.is_empty() {
        // nenhuma sobreposição: 1 post publicado mais recente como âncora
        posts
            .iter()
            .filter(|p| p.status == PostStatus::Posted && !p.content.trim().is_empty())
            .take(1)
            .collect()
    } else {
        scored
            .iter()
            .take(max)
            .map(|(_, rank)| &posts[posts.len() - rank])
            .collect()
    };
    picked
        .into_iter()
        .map(|p| truncate_chars(&p.content, EXAMPLE_CAP))
        .collect()
}

fn score(req: &HashSet<String>, doc: &HashSet<String>) -> usize {
    req.intersection(doc).count()
}

fn tokens(s: &str) -> HashSet<String> {
    const STOP: [&str; 18] = [
        "a", "o", "as", "os", "de", "da", "do", "das", "dos", "e", "em", "um", "uma", "que",
        "para", "por", "com", "sobre",
    ];
    let normalized: String = s
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| {
            !matches!(
                c,
                '\u{300}' | '\u{301}' | '\u{302}' | '\u{303}' | '\u{308}' | '\u{327}'
            )
        })
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            _ => c,
        })
        .collect();
    normalized
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 1 && !STOP.contains(w))
        .map(str::to_owned)
        .collect()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let mut head: String = s.chars().take(max).collect();
    head.push('…');
    head
}

/// O limite? Validação determinística feita em código, não no modelo.
pub fn fits_limit(text: &str) -> bool {
    crate::models::count_chars(text) <= MAX_POST_CHARS
}

/// Instrução de revisão pra regeneração quando o texto passou do limite.
pub fn shorten_request(over: &str) -> String {
    format!(
        "Sua resposta anterior ({} caracteres) excedeu o limite de {}.\n\
         Reescreva a MESMA resposta em no máximo {} caracteres: mantenha o gancho, a ideia central e a \
voz; corte exemplos redundantes antes de cortar substância. Não traduza e não mude de idioma. \
Entregue uma única variante no mesmo JSON, com comments vazio.\n\n---\n{over}\n---",
        crate::models::count_chars(over),
        MAX_POST_CHARS,
        MAX_POST_CHARS,
    )
}

pub async fn generate(
    cfg: &Config,
    rules: &str,
    dossier: &str,
    history: &[(String, String)],
) -> Result<Reply> {
    let client = reqwest::Client::new();
    let mut reply = chat(&client, cfg, rules, dossier, history, None).await?;
    let oversized: Vec<_> = reply
        .variants
        .iter_mut()
        .filter(|post| !fits_limit(post))
        .collect();
    if oversized.is_empty() {
        return Ok(reply);
    }
    let request = if let [post] = oversized.as_slice() {
        shorten_request(post)
    } else {
        let posts = serde_json::to_string(&oversized)?;
        format!(
            "Encurte cada texto da lista abaixo para até {MAX_POST_CHARS} caracteres. Preserve \
o idioma, estilo e fatos. Devolva a mesma quantidade e ordem em variants, com comments vazio.\n{posts}"
        )
    };
    match chat(&client, cfg, rules, dossier, history, Some(&request)).await {
        Ok(shortened) if shortened.variants.len() == oversized.len() => {
            for (original, revision) in oversized.into_iter().zip(shortened.variants) {
                if crate::models::count_chars(&revision) < crate::models::count_chars(original) {
                    *original = revision;
                }
            }
        }
        Ok(_) => crate::log::warn("IA: quantidade inesperada de variantes ao encurtar"),
        Err(error) => crate::log::warn(&format!("IA: falha ao encurtar: {error:#}")),
    }
    Ok(reply)
}

async fn chat(
    client: &reqwest::Client,
    cfg: &Config,
    rules: &str,
    dossier: &str,
    history: &[(String, String)],
    extra_request: Option<&str>,
) -> Result<Reply> {
    let mut messages = vec![
        ChatMessage {
            role: "system".into(),
            content: rules.to_string(),
        },
        ChatMessage {
            role: "system".into(),
            content: dossier.to_string(),
        },
    ];
    // usa só as últimas ~16 mensagens pra não estourar o prompt
    let conv = &history[history.len().saturating_sub(16)..];
    for (role, content) in conv {
        messages.push(ChatMessage {
            role: if role == "user" {
                "user".into()
            } else {
                "assistant".into()
            },
            content: content.clone(),
        });
    }
    if let Some(extra) = extra_request {
        messages.push(ChatMessage {
            role: "user".into(),
            content: extra.to_string(),
        });
    }
    let req = ChatRequest {
        model: cfg.ai_model.clone(),
        messages,
    };

    let url = format!("{}/chat/completions", cfg.ai_base_url.trim_end_matches('/'));
    crate::log::debug("IA: envio de pedido");
    let resp = client
        .post(&url)
        .timeout(std::time::Duration::from_secs(90))
        .bearer_auth(&cfg.ai_api_key)
        .json(&req)
        .send()
        .await
        .map_err(|error| error.without_url())
        .context("falha na requisição à IA")?;
    if !resp.status().is_success() {
        anyhow::bail!(crate::log::http_error("IA", &resp));
    }
    let parsed: ChatResponse = resp
        .json()
        .await
        .map_err(|_| anyhow::anyhow!("resposta inválida da IA"))?;
    let Some(choice) = parsed.choices.into_iter().next() else {
        anyhow::bail!("a IA retornou resposta vazia (checar o log)");
    };
    if choice.message.content.trim().is_empty() {
        crate::log::error("IA respondeu com conteúdo vazio");
        anyhow::bail!("a IA retornou texto vazio (checar o log)");
    }
    crate::log::debug(&format!(
        "IA ok: {} chars",
        crate::models::count_chars(&choice.message.content)
    ));
    Reply::parse(&choice.message.content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FACT, PREF, Post, PostStatus, VOICE_EXAMPLE};
    use chrono::Utc;

    fn full_profile() -> Profile {
        Profile {
            name: "Ana".into(),
            role: "Engenheira Sênior de Rust".into(),
            bio: "10 anos em sistemas distribuídos".into(),
            industry: "fintech".into(),
            audience: "devs mid e senior".into(),
            topics: "Rust, performance, liderança técnica".into(),
            tone: "direto, sem jargão".into(),
            language: "português".into(),
            voice_prefs: "frases curtas, nunca emojis".into(),
            goals: "autoridade técnica para atrair consultoria".into(),
        }
    }

    fn post(id: i64, status: &str, content: &str) -> Post {
        Post {
            id,
            content: content.into(),
            status: PostStatus::parse(status).expect("status de teste válido"),
            schedule_active: false,
            scheduled_at: None,
            posted_at: None,
            linkedin_post_id: None,
            publish_attempt_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn rules_contain_language_limit_and_revision_criteria() {
        let r = editorial_rules(&full_profile());
        assert!(r.contains("português"));
        assert!(r.contains("1800"));
        assert!(r.contains("NUNCA invente"));
        assert!(r.contains("objetivo"));
        assert!(r.contains("revise"));
        assert!(r.contains("SOMENTE o texto final do post"));
    }

    #[test]
    fn rules_pedem_texto_puro_sem_markdown() {
        let r = editorial_rules(&full_profile());
        assert!(r.contains("TEXTO PURO"));
        assert!(r.contains("```"));
        assert!(r.contains("[texto](url)"));
        assert!(r.contains("•"));
        assert!(r.contains("#Assim"));
    }

    #[test]
    fn dossier_with_all_fields() {
        let facts = Fact {
            id: 1,
            kind: FACT.into(),
            content: "Reduzi latência de 90ms para 12ms".into(),
            topics: "performance, rust".into(),
        };
        let prefs = Fact {
            id: 2,
            kind: PREF.into(),
            content: "não gosto de perguntas no final".into(),
            topics: String::new(),
        };
        let d = build_dossier(
            &full_profile(),
            &[&facts],
            &[&prefs],
            &["post exemplo".to_string()],
        );
        for needle in [
            "Cargo: Engenheira Sênior de Rust",
            "Indústria: fintech",
            "Reduzi latência",
            "não gosto de perguntas no final",
            "frases curtas, nunca emojis",
            "Temas prioritários: Rust, performance",
            "Objetivos e posicionamento",
            "post exemplo",
            "Público-alvo: devs mid e senior",
        ] {
            assert!(d.contains(needle), "falta '{needle}' no dossiê");
        }
    }

    #[test]
    fn dossier_compatible_with_minimal_profile_and_no_optional_data() {
        let d = build_dossier(&Profile::default(), &[], &[], &[]);
        assert!(!d.contains("MATERIAL FACTUAL"));
        assert!(!d.contains("EXEMPLOS DE ESCRITA"));
        assert!(!d.contains("ESTRATÉGIA"));
    }

    #[test]
    fn dossier_does_not_reuse_facts_marked_as_preferences_as_facts() {
        let prefs_only = [Fact {
            id: 3,
            kind: PREF.into(),
            content: "prefiro posts diretos".into(),
            topics: String::new(),
        }];
        let d = build_dossier(&Profile::default(), &[], &[&prefs_only[0]], &[]);
        assert!(d.contains("prefiro posts diretos"));
        assert!(!d.contains("MATERIAL FACTUAL DISPONÍVEL"));
    }

    #[test]
    fn select_facts_matches_by_topic_and_ignores_preferences() {
        let facts = vec![
            Fact {
                id: 1,
                kind: FACT.into(),
                content: "história da migração python -> rust".into(),
                topics: "rust, performance".into(),
            },
            Fact {
                id: 2,
                kind: PREF.into(),
                content: "prefiro posts diretos".into(),
                topics: "rust".into(),
            },
            Fact {
                id: 3,
                kind: FACT.into(),
                content: "cli com 40k downloads".into(),
                topics: "devtools".into(),
            },
        ];
        let sel = select_facts("quero falar de rust e performance", &facts, 5);
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0].id, 1);
        let sel = select_facts("cli e devtools", &facts, 5);
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0].id, 3);
    }

    #[test]
    fn select_facts_respects_max_and_ordering() {
        let facts: Vec<Fact> = (1..=8)
            .map(|i| Fact {
                id: i,
                kind: FACT.into(),
                content: format!("tema {i}草地 rust"),
                topics: "rust".into(),
            })
            .collect();
        let sel = select_facts("rust grass 草地", &facts, 3);
        assert_eq!(sel.len(), 3);
    }

    #[test]
    fn select_facts_empty_request_returns_nothing() {
        let facts = vec![Fact {
            id: 1,
            kind: FACT.into(),
            content: "algo".into(),
            topics: String::new(),
        }];
        assert!(select_facts("", &facts, 5).is_empty());
    }

    #[test]
    fn select_examples_prefers_relevant_and_posted() {
        let posts = vec![
            post(1, "draft", "rascunho irrelevante sobre café"),
            post(2, "posted", "experiência com rust em produção"),
            post(3, "posted", "opinião sobre bancos de dados"),
        ];
        let sel = select_examples("post sobre rust", &posts, 2);
        assert_eq!(sel.len(), 1);
        assert!(sel[0].contains("rust em produção"));
    }

    #[test]
    fn select_examples_falls_back_to_latest_posted_without_match() {
        let posts = vec![
            post(9, "draft", "texto aleatório a"),
            post(8, "posted", "post publicado x"),
        ];
        let sel = select_examples("solicitação sem relação alguma", &posts, 2);
        assert_eq!(sel.len(), 1);
        assert!(sel[0].contains("post publicado x"));
    }

    #[test]
    fn select_examples_no_posts_no_examples() {
        assert!(select_examples("qualquer", &[], 2).is_empty());
    }

    #[test]
    fn examples_truncated_to_cap() {
        let long = "a".repeat(EXAMPLE_CAP + 500);
        let posts = vec![post(1, "posted", &long)];
        let sel = select_examples("foo bar", &posts, 1);
        assert!(sel[0].chars().count() <= EXAMPLE_CAP + 1);
        assert!(sel[0].ends_with('…'));
    }

    #[test]
    fn limit_boundary() {
        let ok = "é".repeat(MAX_POST_CHARS);
        let over = format!("{ok}🙂");
        assert!(fits_limit(&ok));
        assert!(!fits_limit(&over));
        assert_eq!(crate::models::count_chars(&ok), MAX_POST_CHARS);
    }

    #[test]
    fn shorten_request_includes_original_and_limit() {
        let over = "texto longo demais aqui";
        let req = shorten_request(over);
        assert!(req.contains(over));
        assert!(req.contains("1800"));
        assert!(req.contains(&format!(
            "({} caracteres)",
            crate::models::count_chars(over)
        )));
    }

    #[test]
    fn language_empty_defaults_to_portuguese() {
        let mut p = full_profile();
        p.language = String::new();
        assert!(editorial_rules(&p).contains("escreve APENAS em português"));
    }

    fn record(id: i64, kind: &str, content: &str, topics: &str) -> Fact {
        Fact {
            id,
            kind: kind.into(),
            content: content.into(),
            topics: topics.into(),
        }
    }

    #[test]
    fn facts_rank_topic_matches_without_accents() {
        let records = vec![
            record(1, FACT, "Migração de serviços", ""),
            record(2, FACT, "Projeto interno", "Arquitetura, migração"),
            record(3, FACT, "Outro assunto", ""),
        ];
        let selected = select_facts("MIGRACAO de arquitetura", &records, 2);
        assert_eq!(
            selected.iter().map(|fact| fact.id).collect::<Vec<_>>(),
            [2, 1]
        );
        assert_eq!(tokens("ac\u{327}a\u{303}o"), tokens("AÇÃO"));
    }

    #[test]
    fn preferences_include_relevant_and_recent_global_records_within_cap() {
        let mut records = vec![
            record(100, PREF, "Evitar jargão de arquitetura", "arquitetura"),
            record(99, PREF, "Preferência de outro tema", "finanças"),
        ];
        for id in (1..=20).rev() {
            records.push(record(id, PREF, "Preferência global", ""));
        }
        let selected = select_preferences("Arquitetura de serviços", &records);
        assert_eq!(selected.len(), MAX_PREFS);
        assert_eq!(selected[0].id, 100);
        assert_eq!(selected[1].id, 20);
        assert!(!selected.iter().any(|fact| fact.id == 99));
        assert_eq!(selected.last().unwrap().id, 12);
    }

    #[test]
    fn explicit_voice_reference_precedes_published_posts_and_excludes_drafts() {
        let records = vec![record(1, VOICE_EXAMPLE, "Minha referência de voz", "")];
        let posts = vec![
            post(1, "draft", "Rust rascunho secreto"),
            post(2, "posted", "Rust publicado"),
        ];
        let (_, dossier) = generation_context(
            &Profile::default(),
            &DraftContext::default(),
            "Rust",
            &records,
            &posts,
            None,
        );
        assert!(dossier.contains("Minha referência de voz"));
        assert!(dossier.contains("Rust publicado"));
        assert!(!dossier.contains("Rust rascunho secreto"));
    }

    #[test]
    fn automatic_examples_only_use_published_posts() {
        let posts = vec![
            post(1, "draft", "Rust rascunho"),
            post(2, "scheduled", "Rust agendado"),
            post(3, "posted", "Rust publicado"),
        ];
        assert_eq!(
            select_examples("Rust", &posts, MAX_EXAMPLES),
            ["Rust publicado"]
        );
    }

    #[test]
    fn reply_accepts_question_without_post_and_trims_comments() {
        let reply =
            Reply::parse(r#"{"variants":[],"comments":" Qual foi o resultado? "}"#).unwrap();
        assert!(reply.variants.is_empty());
        assert_eq!(reply.comments, "Qual foi o resultado?");
    }

    #[test]
    fn reply_rejects_free_text_and_empty_payload() {
        assert!(Reply::parse("Qual foi o resultado?").is_err());
        assert!(Reply::parse(r#"{"variants":[],"comments":"  "}"#).is_err());
    }
}
