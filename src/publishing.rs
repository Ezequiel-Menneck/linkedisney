use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};

use crate::{db, linkedin::PublishError, models::Config};

pub fn send_to_linkedin(cfg: &Config, content: &str) -> Result<String, PublishError> {
    validate_credentials(cfg)?;
    crate::runtime()
        .map_err(|e| PublishError::definitive(e.to_string()))?
        .block_on(crate::linkedin::create_text_post(cfg, content))
}

pub fn validate_credentials(cfg: &Config) -> Result<(), PublishError> {
    if cfg.linkedin_access_token.is_empty() || cfg.linkedin_author_urn.is_empty() {
        return Err(PublishError::definitive(
            "defina LINKEDIN_ACCESS_TOKEN e LINKEDIN_AUTHOR_URN",
        ));
    }
    let expires_at = db::linkedin_token_expiry(&cfg.linkedin_access_token).map_err(|error| {
        PublishError::definitive(format!("falha ao consultar a validade do token: {error:#}"))
    })?;
    if expires_at.is_some_and(|expires_at| expires_at <= Utc::now().timestamp()) {
        return Err(PublishError::definitive(
            "token do LinkedIn vencido; execute login --print-token e atualize LINKEDIN_ACCESS_TOKEN",
        ));
    }
    Ok(())
}

pub fn publish(
    id: i64,
    due_at: Option<DateTime<Utc>>,
    send: impl FnOnce(&str) -> Result<String, PublishError>,
) -> Result<bool> {
    let Some(attempt) = db::reserve_for_publish(id, due_at)
        .with_context(|| format!("falha ao reservar o post #{id}"))?
    else {
        return Ok(false);
    };

    let post =
        db::get_post(id)?.with_context(|| format!("post #{id} desapareceu após a reserva"))?;
    ensure!(
        db::publish_attempt_is_current(id, &attempt.token)?,
        "a reserva do post #{id} mudou antes do envio"
    );

    match send(&post.content) {
        Ok(external_id) => {
            db::confirm_published(id, &attempt.token, &external_id).with_context(|| {
                format!(
                    "post #{id} publicado no LinkedIn como {external_id}, mas falhou ao salvar localmente. NÃO republique"
                )
            })?;
            Ok(true)
        }
        Err(error) if error.is_definitive() => {
            db::release_publish(id, &attempt.token, error.is_invalid_post()).with_context(
                || format!("post #{id} recusado ({error}); falha ao liberar a reserva"),
            )?;
            Err(error).with_context(|| format!("post #{id} recusado"))
        }
        Err(error) => Err(error).with_context(|| {
            format!("resultado incerto no post #{id}; confira o LinkedIn antes de conciliar")
        }),
    }
}

pub fn run_due(
    ids: Vec<i64>,
    now: DateTime<Utc>,
    mut send: impl FnMut(&str) -> Result<String, PublishError>,
    mut report: impl FnMut(i64, Result<bool>),
) -> Result<()> {
    for id in ids {
        report(id, publish(id, Some(now), &mut send));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        sync::mpsc,
        thread,
        time::Duration,
    };

    use chrono::TimeDelta;

    use super::*;
    use crate::{
        db::test_support::TestDb,
        linkedin::create_text_post_at,
        models::{Config, PostStatus},
    };

    const ACCEPTED: &str =
        "HTTP/1.1 201 Created\r\nx-restli-id: urn:li:share:42\r\nContent-Length: 0\r\n\r\n";

    fn fake_api(
        respond: impl FnOnce(TcpStream) + Send + 'static,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/rest/posts", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = BufReader::new(stream);
            let mut line = String::new();
            request.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /rest/posts "));
            let mut body_len = None;
            loop {
                line.clear();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, len)) = line.trim().split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    body_len = Some(len.trim().parse().unwrap());
                }
            }
            let mut body = vec![0; body_len.unwrap()];
            request.read_exact(&mut body).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["commentary"], "conteúdo");
            respond(request.into_inner());
        });
        (url, server)
    }

    fn send(url: &str, timeout: Duration) -> impl Fn(&str) -> Result<String, PublishError> + '_ {
        let cfg = Config {
            linkedin_access_token: "token-de-teste".into(),
            linkedin_author_urn: "urn:li:person:fixture".into(),
            li_api_version: "202608".into(),
            ..Config::default()
        };
        move |content| {
            crate::runtime()
                .unwrap()
                .block_on(create_text_post_at(&cfg, content, url, timeout))
        }
    }

    #[test]
    fn blocks_expired_token_and_leaves_the_post_available() {
        let _db = TestDb::new("expired_linkedin_token");
        let id = db::insert_post("conteúdo").unwrap();
        let token = "token-vencido";
        let expires_at = Utc::now() - TimeDelta::seconds(1);
        db::save_linkedin_token_expiry(token, expires_at).unwrap();
        assert_eq!(
            db::linkedin_token_expiry(token).unwrap(),
            Some(expires_at.timestamp())
        );
        assert_eq!(db::linkedin_token_expiry("outro-token").unwrap(), None);

        let cfg = Config {
            linkedin_access_token: token.into(),
            linkedin_author_urn: "urn:li:person:fixture".into(),
            ..Config::default()
        };
        // Conteúdo vazio impede qualquer requisição mesmo se a validação do token regredir.
        let error = publish(id, None, |_| send_to_linkedin(&cfg, "")).unwrap_err();
        assert!(format!("{error:#}").contains("token do LinkedIn vencido"));
        assert_eq!(db::get_post(id).unwrap().unwrap().status, PostStatus::Draft);
    }

    #[test]
    fn due_runner_sends_once_at_due_time_with_overlapping_instances() {
        let _db = TestDb::new("due_overlap");
        let dir = db::db_path().unwrap().parent().unwrap().to_owned();
        let id = db::insert_post("conteúdo").unwrap();
        let due = Utc::now() + TimeDelta::hours(1);
        db::schedule_post(id, due).unwrap();

        run_due(
            db::due_post_ids(due - TimeDelta::seconds(1)).unwrap(),
            due - TimeDelta::seconds(1),
            |_| panic!("envio antecipado"),
            |_, _| panic!("post ainda não venceu"),
        )
        .unwrap();

        let (received, pending) = mpsc::channel();
        let (resume, response) = mpsc::channel();
        let (url, server) = fake_api(move |mut stream| {
            received.send(()).unwrap();
            response.recv_timeout(Duration::from_secs(5)).unwrap();
            stream.write_all(ACCEPTED.as_bytes()).unwrap();
        });

        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                db::replace_test_data_dir(Some(dir));
                run_due(
                    db::due_post_ids(due).unwrap(),
                    due,
                    send(&url, Duration::from_secs(5)),
                    |post_id, result| {
                        assert_eq!(post_id, id);
                        assert!(result.unwrap());
                    },
                )
                .unwrap();
            });
            pending.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                db::get_post(id).unwrap().unwrap().status,
                PostStatus::Publishing
            );
            run_due(
                db::due_post_ids(due).unwrap(),
                due,
                |_| panic!("envio duplicado"),
                |_, _| panic!("reserva ignorada"),
            )
            .unwrap();
            assert!(!publish(id, None, |_| panic!("envio manual duplicado")).unwrap());
            resume.send(()).unwrap();
            worker.join().unwrap();
        });
        server.join().unwrap();

        run_due(
            db::due_post_ids(due + TimeDelta::seconds(1)).unwrap(),
            due + TimeDelta::seconds(1),
            |_| panic!("reenvio"),
            |_, _| panic!("post já publicado"),
        )
        .unwrap();
        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Posted);
        assert_eq!(post.linkedin_post_id.as_deref(), Some("urn:li:share:42"));
    }

    #[test]
    fn invalid_post_pauses_schedule_and_preserves_date() {
        let _db = TestDb::new("invalid_due");
        let id = db::insert_post("conteúdo").unwrap();
        let due = Utc::now() + TimeDelta::hours(1);
        db::schedule_post(id, due).unwrap();
        let (url, server) = fake_api(|mut stream| {
            stream.write_all(b"HTTP/1.1 422 Unprocessable Entity\r\nx-request-id: trace-42\r\nContent-Length: 8\r\n\r\nsigiloso").unwrap();
        });
        let err = publish(id, Some(due), send(&url, Duration::from_secs(5))).unwrap_err();
        server.join().unwrap();
        let message = format!("{err:#}");
        assert!(message.contains("trace-42"));
        assert!(!message.contains("sigiloso"));
        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.scheduled_at, Some(due));
        assert!(!post.schedule_active);
        assert!(db::due_post_ids(due).unwrap().is_empty());
    }

    #[test]
    fn timeout_after_request_keeps_reservation() {
        let _db = TestDb::new("publish_timeout");
        let id = db::insert_post("conteúdo").unwrap();
        let (url, server) = fake_api(|mut stream| {
            // Após ler o corpo inteiro, mantém a conexão aberta até o cliente desistir.
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
        let error = publish(id, None, send(&url, Duration::from_secs(1))).unwrap_err();
        server.join().unwrap();
        assert!(format!("{error:#}").contains("tempo limite"));
        assert_eq!(
            db::get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
        assert!(!publish(id, None, |_| panic!("reenvio após timeout")).unwrap());
    }

    #[test]
    fn accepted_without_id_requires_local_reconciliation() {
        let _db = TestDb::new("publish_missing_id");
        let id = db::insert_post("conteúdo").unwrap();
        let (url, server) = fake_api(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        let error = publish(id, None, send(&url, Duration::from_secs(5))).unwrap_err();
        server.join().unwrap();
        assert!(format!("{error:#}").contains("x-restli-id"));
        assert_eq!(
            db::get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
        assert!(!publish(id, None, |_| panic!("reenvio sem ID")).unwrap());

        db::reconcile_published(id, None).unwrap();
        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Posted);
        assert!(post.linkedin_post_id.is_none());
    }

    #[test]
    fn accepted_with_local_write_failure_keeps_reservation() {
        let _db = TestDb::new("publish_confirmation_failure");
        let id = db::insert_post("conteúdo").unwrap();
        db::connect()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_confirmation BEFORE UPDATE OF status ON posts
             WHEN NEW.status = 'posted' BEGIN SELECT RAISE(ABORT, 'falha de escrita'); END;",
            )
            .unwrap();
        let (url, server) = fake_api(|mut stream| stream.write_all(ACCEPTED.as_bytes()).unwrap());
        let error = publish(id, None, send(&url, Duration::from_secs(5))).unwrap_err();
        server.join().unwrap();
        let message = format!("{error:#}");
        assert!(message.contains("urn:li:share:42"));
        assert!(message.contains("NÃO republique"));
        assert_eq!(
            db::get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
        assert!(!publish(id, None, |_| panic!("reenvio após aceite")).unwrap());
    }
}
