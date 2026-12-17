use std::{process::Command, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{Client, Url};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Instant, timeout_at},
};

use crate::models::Config;

const AUTH_URL: &str = "https://www.linkedin.com/oauth/v2/authorization";
const TOKEN_URL: &str = "https://www.linkedin.com/oauth/v2/accessToken";
const USERINFO_URL: &str = "https://api.linkedin.com/v2/userinfo";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
pub const SCOPES: &str = "openid profile email w_member_social";

pub struct LoggedIn {
    pub access_token: String,
    pub author_urn: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: i64,
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
}

fn make_state() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("falha ao gerar state aleatório para o login"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn redirect_uri() -> String {
    std::env::var("LINKEDIN_REDIRECT_URI")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| crate::models::OAUTH_REDIRECT_URI.into())
}

fn open_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let browser = "open";
    #[cfg(target_os = "linux")]
    let browser = "xdg-open";
    #[cfg(target_os = "windows")]
    let browser = "explorer.exe";
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    {
        Command::new(browser)
            .arg(url)
            .spawn()
            .context("falha ao abrir o navegador padrão")?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (url, Command::new);
        bail!("abertura do navegador indisponível nesta plataforma");
    }
}

async fn bind_callback(port: u16) -> Result<TcpListener> {
    TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .with_context(|| format!("não foi possível reservar a porta local {port} para o login"))
}

pub async fn login(cfg: &Config) -> Result<LoggedIn> {
    ensure!(
        cfg.oauth_ready(),
        "defina LINKEDIN_CLIENT_ID e LINKEDIN_CLIENT_SECRET"
    );
    let redirect = redirect_uri();
    let callback =
        Url::parse(&redirect).map_err(|_| anyhow::anyhow!("LINKEDIN_REDIRECT_URI inválida"))?;
    ensure!(
        callback.scheme() == "http"
            && matches!(callback.host_str(), Some("localhost" | "127.0.0.1"))
            && callback.username().is_empty()
            && callback.password().is_none()
            && callback.query().is_none()
            && callback.fragment().is_none(),
        "LINKEDIN_REDIRECT_URI deve ser uma URL HTTP local, sem usuário, senha, query ou fragmento"
    );
    let port = callback
        .port_or_known_default()
        .context("callback sem porta")?;
    ensure!(port != 0, "informe uma porta fixa em LINKEDIN_REDIRECT_URI");
    let listener = bind_callback(port).await?;
    let state = make_state()?;
    let mut auth_url = Url::parse(AUTH_URL)?;
    auth_url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", cfg.li_client_id.trim()),
        ("state", &state),
        ("scope", SCOPES),
    ]);
    let raw_mode = std::env::var("LINKEDIN_REDIRECT_URI_RAW")
        .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    let auth_url = if raw_mode {
        ensure!(
            redirect
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":/._-".contains(&b)),
            "LINKEDIN_REDIRECT_URI_RAW não aceita caracteres reservados no caminho"
        );
        format!("{auth_url}&redirect_uri={redirect}")
    } else {
        auth_url
            .query_pairs_mut()
            .append_pair("redirect_uri", &redirect);
        auth_url.into()
    };

    let deadline = Instant::now() + CALLBACK_TIMEOUT;
    eprintln!("Abrindo navegador para autorizar o LinkedIn. Callback na porta local {port}.");
    open_browser(&auth_url)?;
    let code = wait_callback(&listener, callback.path(), &state, deadline).await?;
    exchange_code(cfg, &redirect, &code, TOKEN_URL, USERINFO_URL).await
}

async fn exchange_code(
    cfg: &Config,
    redirect: &str,
    code: &str,
    token_url: &str,
    userinfo_url: &str,
) -> Result<LoggedIn> {
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let resp = client
        .post(token_url)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("client_id", cfg.li_client_id.trim()),
            ("client_secret", cfg.li_client_secret.trim()),
        ])
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("falha ao trocar o código pelo token do LinkedIn"))?;
    ensure!(
        resp.status().is_success(),
        "LinkedIn recusou a troca do código (HTTP {})",
        resp.status()
    );
    let token: TokenResponse = resp
        .json()
        .await
        .map_err(|_| anyhow::anyhow!("resposta de token inválida do LinkedIn"))?;
    let lifetime = TimeDelta::try_seconds(token.expires_in)
        .filter(|lifetime| *lifetime > TimeDelta::zero())
        .context("LinkedIn retornou um token sem validade futura")?;
    let expires_at = Utc::now()
        .checked_add_signed(lifetime)
        .context("expiração do token fora do intervalo")?;
    ensure!(
        !token.access_token.trim().is_empty(),
        "LinkedIn retornou um token vazio"
    );

    let resp = client
        .get(userinfo_url)
        .bearer_auth(&token.access_token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("falha ao consultar a conta no LinkedIn"))?;
    ensure!(
        resp.status().is_success(),
        "LinkedIn recusou a consulta da conta (HTTP {})",
        resp.status()
    );
    let user: UserInfo = resp
        .json()
        .await
        .map_err(|_| anyhow::anyhow!("resposta de conta inválida do LinkedIn"))?;
    ensure!(
        !user.sub.trim().is_empty(),
        "LinkedIn retornou uma conta sem identificador"
    );
    ensure!(
        expires_at > Utc::now(),
        "token do LinkedIn expirou durante o login; faça um novo login"
    );

    Ok(LoggedIn {
        access_token: token.access_token,
        author_urn: format!("urn:li:person:{}", user.sub),
        expires_at,
    })
}

enum Callback {
    OtherRoute,
    Invalid,
    Denied,
    Authorized(String),
}

fn parse_callback(line: &[u8], route: &str, expected_state: &str) -> Callback {
    let Ok(line) = std::str::from_utf8(line) else {
        return Callback::Invalid;
    };
    if !line.ends_with("\r\n") {
        return Callback::Invalid;
    }
    let mut parts = line.split_ascii_whitespace();
    let (Some("GET"), Some(target), Some("HTTP/1.0" | "HTTP/1.1"), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Callback::Invalid;
    };
    if target.contains('#') {
        return Callback::Invalid;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != route {
        return Callback::OtherRoute;
    }

    let Ok(url) = Url::parse(&format!("http://localhost/?{query}")) else {
        return Callback::Invalid;
    };
    let (mut state, mut code, mut error) = (None, None, None);
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "state" => &mut state,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return Callback::Invalid;
        }
    }
    if state.as_deref() != Some(expected_state) {
        return Callback::Invalid;
    }
    match (code, error) {
        (Some(code), None) if !code.trim().is_empty() => Callback::Authorized(code.into_owned()),
        (None, Some(error)) if !error.trim().is_empty() => Callback::Denied,
        _ => Callback::Invalid,
    }
}

async fn wait_callback(
    listener: &TcpListener,
    route: &str,
    state: &str,
    deadline: Instant,
) -> Result<String> {
    loop {
        let (mut stream, _) = timeout_at(deadline, listener.accept())
            .await
            .context("tempo limite aguardando autorização do LinkedIn")??;
        let end = deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let mut line = Vec::new();
        let mut reader = BufReader::new(&mut stream).take(8192);
        let read = async {
            reader.read_until(b'\n', &mut line).await?;
            let mut header = Vec::new();
            loop {
                header.clear();
                match reader.read_until(b'\n', &mut header).await? {
                    0 => return Ok::<_, std::io::Error>(false),
                    _ if header == b"\r\n" => return Ok(true),
                    _ => {}
                }
            }
        };
        let callback = match timeout_at(end, read).await {
            Ok(Ok(true)) => parse_callback(&line, route, state),
            _ => continue,
        };
        let (status, body) = match callback {
            Callback::OtherRoute => ("404 Not Found", "Rota inexistente."),
            Callback::Invalid => (
                "400 Bad Request",
                "Callback inválido. Continue o login no navegador.",
            ),
            Callback::Denied => (
                "403 Forbidden",
                "O LinkedIn recusou a autorização. Volte ao terminal.",
            ),
            Callback::Authorized(_) => (
                "200 OK",
                "Autorização recebida. Volte ao terminal para ver o resultado do login.",
            ),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
            body.len(),
        );
        let _ = timeout_at(end, stream.write_all(response.as_bytes())).await;
        match callback {
            Callback::Authorized(code) => return Ok(code),
            Callback::Denied => bail!(
                "LinkedIn recusou a autorização; confira as permissões do aplicativo e tente novamente"
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    async fn callback_request(addr: std::net::SocketAddr, target: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn refuses_an_occupied_callback_port() {
        let listener = bind_callback(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let err = bind_callback(port).await.unwrap_err();
        assert!(err.to_string().contains(&format!("porta local {port}")));
        assert_eq!(
            err.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AddrInUse
        );
    }

    #[tokio::test]
    async fn callback_only_acknowledges_the_expected_route_and_state() {
        let listener = bind_callback(0).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            wait_callback(
                &listener,
                "/callback",
                "sessao",
                Instant::now() + REQUEST_TIMEOUT,
            )
            .await
        });
        let other = callback_request(addr, "/favicon.ico?code=outro&state=sessao").await;
        assert!(other.starts_with("HTTP/1.1 404"));
        let wrong = callback_request(addr, "/callback?error=access_denied&state=outra").await;
        assert!(wrong.starts_with("HTTP/1.1 400"));
        let ambiguous =
            callback_request(addr, "/callback?code=outro&state=sessao&state=sessao").await;
        assert!(ambiguous.starts_with("HTTP/1.1 400"));

        let ok = callback_request(addr, "/callback?code=sigiloso%2B%2F%3D&state=sessao").await;
        assert!(ok.starts_with("HTTP/1.1 200"));
        assert!(ok.contains("Autorização recebida"));
        assert!(!ok.contains("sigiloso"));
        assert_eq!(server.await.unwrap().unwrap(), "sigiloso+/=");
    }

    #[tokio::test]
    async fn denied_callback_reports_refusal_without_provider_parameters() {
        let listener = bind_callback(0).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (result, response) = tokio::join!(
            wait_callback(
                &listener,
                "/callback",
                "sessao",
                Instant::now() + REQUEST_TIMEOUT
            ),
            callback_request(
                addr,
                "/callback?error=access_denied&error_description=sigiloso&state=sessao"
            )
        );
        let err = result.unwrap_err().to_string();
        assert!(err.contains("recusou"));
        assert!(!err.contains("sigiloso"));
        assert!(response.starts_with("HTTP/1.1 403"));
        assert!(!response.contains("sigiloso"));
    }

    #[tokio::test]
    async fn overall_deadline_applies_even_to_a_stalled_connection() {
        let listener = bind_callback(0).await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        client.write_all(b"GET /callback?").await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            wait_callback(
                &listener,
                "/callback",
                "sessao",
                Instant::now() + Duration::from_millis(50),
            ),
        )
        .await
        .expect("o prazo do callback deve encerrar a espera");
        assert!(result.unwrap_err().to_string().contains("tempo limite"));
    }

    #[tokio::test]
    async fn exchanges_code_and_reads_expiry_from_simulated_linkedin() {
        let listener = bind_callback(0).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for (expected, body) in [
                (
                    "POST /token ",
                    r#"{"access_token":"token-falso","expires_in":3600}"#,
                ),
                ("GET /userinfo ", r#"{"sub":"conta-teste"}"#),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                assert!(line.starts_with(expected));
                let mut length = 0;
                let mut auth = false;
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.trim().split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                        if name.eq_ignore_ascii_case("authorization") {
                            auth = value.trim() == "Bearer token-falso";
                        }
                    }
                }
                assert_eq!(auth, expected.starts_with("GET"));
                let mut request_body = vec![0u8; length];
                reader.read_exact(&mut request_body).await.unwrap();
                if expected.starts_with("POST") {
                    assert!(
                        String::from_utf8(request_body)
                            .unwrap()
                            .contains("code=codigo-teste")
                    );
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let before = Utc::now();
        let login = exchange_code(
            &Config {
                li_client_id: "teste".into(),
                li_client_secret: "segredo-falso".into(),
                ..Config::default()
            },
            "http://localhost/callback",
            "codigo-teste",
            &format!("{base}/token"),
            &format!("{base}/userinfo"),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(login.author_urn, "urn:li:person:conta-teste");
        assert_eq!(login.access_token, "token-falso");
        assert!(login.expires_at >= before + TimeDelta::hours(1));
        assert!(login.expires_at <= Utc::now() + TimeDelta::hours(1));
    }
}
