use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
};

use crate::{
    ai, db,
    models::{Post, PostStatus},
};

use super::{FOCUS, Flow, THEME, TextScroll, wrapped_paragraph};

const GREETING: &str = "Oi! Vamos criar um post juntos.\n\nMe conta: qual o tema? Sobre o que você quer falar na sua área? Pode jogar um rascunho a gente vai refinando até ficar no ponto.";

enum LeaveDraft {
    Exit,
    Open(Box<Post>),
}

pub struct GenerateApp {
    cfg: crate::models::Config,
    profile: crate::models::Profile,
    history: Vec<(String, String)>,
    history_scroll: TextScroll,
    input_scroll: TextScroll,
    input: String,
    draft_id: Option<i64>,
    status: String,
    busy: bool,
    picker: Option<(Vec<Post>, ListState)>,
    pub(super) toast: super::ToastState,
    leave_draft: Option<LeaveDraft>,
    saved_len: usize,
    pending_rx: Option<std::sync::mpsc::Receiver<anyhow::Result<String>>>,
    spinner_tick: usize,
    pub(super) blink: bool,
}

impl GenerateApp {
    pub fn new() -> Result<Self> {
        let mut history_scroll = TextScroll::default();
        history_scroll.follow_end();
        Ok(Self {
            cfg: crate::models::Config::from_env(),
            profile: db::load_profile()?,
            history: Vec::new(),
            history_scroll,
            input_scroll: TextScroll::default(),
            input: String::new(),
            draft_id: None,
            status: String::new(),
            busy: false,
            picker: None,
            toast: None,
            leave_draft: None,
            saved_len: 0,
            pending_rx: None,
            spinner_tick: 0,
            blink: true,
        })
    }

    pub fn run(mut self) -> Result<()> {
        let mut term = super::setup()?;
        let res = self.event_loop(&mut term);
        super::teardown(term);
        res.map(|_| ())
    }

    pub(super) fn event_loop(
        &mut self,
        term: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    ) -> Result<Flow> {
        loop {
            super::toast_active(&mut self.toast);
            self.poll_ai_response();
            let mut cursor_pos: Option<super::CursorPos> = None;
            term.draw(|f| {
                cursor_pos = self.render(f);
                super::toast_render(&self.toast, f);
            })?;
            let _ = cursor_pos;
            term.hide_cursor()?;
            if let Some(Event::Key(k)) = super::poll_key(super::POLL_TICK)? {
                match self.handle_event(k)? {
                    Flow::Continue => {}
                    flow => return Ok(flow),
                }
            } else {
                self.blink = !self.blink;
                self.spinner_tick = self.spinner_tick.wrapping_add(1);
            }
        }
    }

    pub fn handle_event(&mut self, k: KeyEvent) -> Result<Flow> {
        if k.kind != KeyEventKind::Press {
            return Ok(Flow::Continue);
        }
        if super::is_quit(&k) {
            return Ok(Flow::Exit);
        }
        if let Some((posts, sel_state)) = &mut self.picker {
            match k.code {
                KeyCode::Esc => self.picker = None,
                KeyCode::Down => {
                    let n = posts.len();
                    if n > 0 {
                        sel_state.select(Some((sel_state.selected().unwrap_or(0) + 1) % n));
                    }
                }
                KeyCode::Up => {
                    let n = posts.len();
                    if n > 0 {
                        sel_state.select(Some((sel_state.selected().unwrap_or(0) + n - 1) % n));
                    }
                }
                KeyCode::Enter => {
                    let post = sel_state.selected().map(|i| posts.swap_remove(i));
                    self.picker = None;
                    if let Some(post) = post
                        && self.draft_id != Some(post.id)
                    {
                        if self.has_unsaved_changes() {
                            self.leave_draft = Some(LeaveDraft::Open(Box::new(post)));
                        } else {
                            self.open_post(post);
                        }
                    }
                }
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if self.leave_draft.is_none()
            && k.modifiers.contains(KeyModifiers::SHIFT)
            && self.input_scroll.handle(k.code)
        {
            return Ok(Flow::Continue);
        }
        if self.leave_draft.is_none() && self.history_scroll.handle(k.code) {
            return Ok(Flow::Continue);
        }
        if self.busy {
            super::toast_set(&mut self.toast, "IA pensando... aguarde terminar");
            return Ok(Flow::Continue);
        }
        if self.leave_draft.is_some() {
            match k.code {
                KeyCode::Char('s' | 'n') => {
                    if k.code == KeyCode::Char('s')
                        && let Err(error) = self.save_draft()
                    {
                        super::toast_set(&mut self.toast, format!("falha ao salvar: {error:#}"));
                        return Ok(Flow::Continue);
                    }
                    match self.leave_draft.take() {
                        Some(LeaveDraft::Exit) => return Ok(Flow::Back),
                        Some(LeaveDraft::Open(post)) => self.open_post(*post),
                        None => {}
                    }
                }
                KeyCode::Esc => self.leave_draft = None,
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        match k.code {
            KeyCode::Esc => {
                if !self.has_unsaved_changes() {
                    return Ok(Flow::Back);
                }
                self.leave_draft = Some(LeaveDraft::Exit);
            }
            KeyCode::Enter => self.send()?,
            KeyCode::Char('f') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.save_draft()?
            }
            KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let posts = db::list_posts(&[PostStatus::Draft, PostStatus::Scheduled])?
                    .into_iter()
                    .chain(db::list_posts(&[PostStatus::Posted])?)
                    .collect::<Vec<_>>();
                if posts.is_empty() {
                    self.status = "nenhum rascunho salvo ainda".into();
                } else {
                    self.picker = Some((posts, ListState::default().with_selected(Some(0))));
                }
            }
            KeyCode::Backspace => {
                self.input.pop();
                self.input_scroll.follow_end();
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.push(c);
                self.input_scroll.follow_end();
            }
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn has_unsaved_changes(&self) -> bool {
        self.history.len() != self.saved_len || !self.input.is_empty()
    }

    pub(super) fn open_post(&mut self, post: Post) {
        self.history = vec![("assistant".into(), post.content)];
        self.saved_len = self.history.len();
        self.input.clear();
        self.status.clear();
        self.history_scroll.follow_end();
        self.input_scroll.follow_end();
        let message = if post.status == PostStatus::Posted {
            self.draft_id = None;
            format!(
                "post publicado #{} carregado · salvar cria um rascunho",
                post.id
            )
        } else {
            self.draft_id = Some(post.id);
            format!("rascunho #{} carregado", post.id)
        };
        super::toast_set(&mut self.toast, message);
    }

    fn build_dossier(&self) -> Result<String> {
        let facts = db::list_facts()?;
        let prefs: Vec<_> = facts
            .iter()
            .filter(|f| f.is_preference())
            .cloned()
            .collect();
        let mut posts = db::list_posts(&[PostStatus::Posted])?;
        posts.extend(db::list_posts(&[PostStatus::Draft, PostStatus::Scheduled])?);
        let dossier = ai::build_dossier(
            &self.profile,
            &ai::select_facts(&self.input, &facts, ai::MAX_FACTS),
            &prefs[..prefs.len().min(ai::MAX_PREFS)],
            &ai::select_examples(&self.input, &posts, ai::MAX_EXAMPLES),
        );
        Ok(dossier)
    }

    fn send(&mut self) -> Result<()> {
        if self.input.trim().is_empty() {
            return Ok(());
        }
        if self.busy {
            super::toast_set(&mut self.toast, "IA ainda está respondendo — aguarde");
            return Ok(());
        }
        if !self.cfg.ai_ready() {
            super::toast_set(
                &mut self.toast,
                "Chave de IA ausente. Defina AI_API_KEY no .env e reabra.",
            );
            return Ok(());
        }
        let dossier = match self.build_dossier() {
            Ok(dossier) => dossier,
            Err(error) => {
                self.status = format!("falha ao ler o contexto: {error:#}");
                return Ok(());
            }
        };
        self.history
            .push(("user".into(), std::mem::take(&mut self.input)));
        self.history_scroll.follow_end();
        self.busy = true;
        let cfg = self.cfg.clone();
        let rules = ai::editorial_rules(&self.profile);
        let history = self.history.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_rx = Some(rx);
        crate::log::debug("generate: despachando request p/ thread de IA");
        std::thread::spawn(move || {
            let runtime = match crate::runtime() {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = tx.send(Err(error));
                    return;
                }
            };
            let mut res = runtime.block_on(ai::chat(&cfg, &rules, &dossier, &history, None));
            // validação determinística: limite de caracteres regenerado em código
            if let Ok(first) = &res
                && !ai::fits_limit(first)
            {
                crate::log::warn(&format!(
                    "resposta excedeu {} chars ({}) — regenerando reduzida",
                    ai::MAX_POST_CHARS,
                    crate::models::count_chars(first)
                ));
                let shorten = ai::shorten_request(first);
                let retry =
                    runtime.block_on(ai::chat(&cfg, &rules, &dossier, &history, Some(&shorten)));
                match retry {
                    Ok(second) if ai::fits_limit(&second) => res = Ok(second),
                    Ok(second) => {
                        crate::log::warn(&format!(
                            "regeneração ainda excedeu a meta ({} caracteres)",
                            crate::models::count_chars(&second)
                        ));
                        if crate::models::count_chars(&second) < crate::models::count_chars(first) {
                            res = Ok(second);
                        }
                    }
                    Err(e) => {
                        crate::log::error(&format!(
                            "regeneração do limite falhou: {e:#} — usando 1ª resposta"
                        ));
                    }
                }
            }
            match &res {
                Ok(_) => crate::log::debug("generate: resposta da IA chegou"),
                Err(e) => crate::log::error(&format!("generate: falha da IA: {e:#}")),
            }
            let _ = tx.send(res);
        });
        Ok(())
    }

    /// Coleta a resposta da IA (thread de fundo) — chamado a cada tick do loop.
    pub(super) fn poll_ai_response(&mut self) {
        use std::sync::mpsc::TryRecvError;

        let Some(rx) = &self.pending_rx else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("conexão com a tarefa da IA encerrada"))
            }
        };
        self.pending_rx = None;
        self.busy = false;
        match result {
            Ok(reply) => {
                self.history.push(("assistant".into(), reply));
                self.status.clear();
            }
            Err(error) => {
                if let Some((_, request)) = self.history.pop() {
                    self.input = request;
                    self.input_scroll.follow_end();
                }
                self.status = format!("erro: {error} · revise a mensagem e tente novamente");
            }
        }
    }

    fn save_draft(&mut self) -> Result<()> {
        let Some((_, last)) = self.history.iter().rev().find(|(r, _)| r == "assistant") else {
            self.saved_len = self.history.len();
            return Ok(());
        };
        match self.draft_id {
            Some(id) => {
                db::update_post_content(id, last)?;
                super::toast_set(&mut self.toast, format!("rascunho #{id} atualizado"));
            }
            None => {
                let id = db::insert_post(last)?;
                self.draft_id = Some(id);
                super::toast_set(
                    &mut self.toast,
                    format!("salvo como rascunho #{id} (veja em Post)"),
                );
            }
        }
        self.saved_len = self.history.len();
        Ok(())
    }

    pub fn render(&mut self, f: &mut ratatui::Frame) -> Option<super::CursorPos> {
        let mut cursor = None;
        let area = f.area();
        let chat = Rect {
            height: area.height.saturating_sub(6),
            ..area
        };
        let profile_line = if self.profile.name.is_empty() {
            "perfil não configurado — rode Configure antes (seus posts sairão genéricos)"
                .to_string()
        } else {
            format!(
                "{} · {} · tom: {}",
                self.profile.name, self.profile.role, self.profile.tone
            )
        };
        let block = Block::default().borders(Borders::ALL).title(format!(
            " Generate  {profile_line}  |  rascunho: {} ",
            self.draft_id
                .map(|d| format!("#{d}"))
                .unwrap_or_else(|| "—".into())
        ));
        let inner = block.inner(chat);
        f.render_widget(block, chat);

        let mut lines: Vec<Line> = if self.history.is_empty() {
            Text::from(GREETING).lines
        } else {
            Vec::new()
        };
        for (role, msg) in &self.history {
            let color = if role == "user" {
                THEME
            } else {
                super::POSITIVE
            };
            lines.push(Line::from(""));
            let label = if role == "user" {
                "você".into()
            } else {
                let count = crate::models::count_chars(msg);
                let warning = if ai::fits_limit(msg) {
                    ""
                } else {
                    " · acima da meta editorial"
                };
                format!("IA · {count}/{} caracteres{warning}", ai::MAX_POST_CHARS)
            };
            lines.push(
                Line::from(label).style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
            );
            for l in Text::from(msg.as_str()) {
                lines.push(l);
            }
        }
        // spinner enquanto a IA responde
        if self.busy {
            lines.push(Line::from(""));
            lines.push(
                Line::from(format!("IA está escrevendo {}", super::spinner_char())).style(
                    Style::default()
                        .fg(super::POSITIVE)
                        .add_modifier(Modifier::BOLD),
                ),
            );
        }
        self.history_scroll
            .render(f, wrapped_paragraph(lines), inner);

        let bottom = Rect {
            y: chat.y + chat.height,
            height: area.height - chat.height,
            ..area
        };
        let chunks = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).split(bottom);
        let status = if self.status.is_empty() {
            super::help_line(&[
                ("↑/↓ · PgUp/PgDn", "histórico"),
                ("Enter", "enviar"),
                ("Ctrl+O", "abrir rascunho"),
                ("Ctrl+F", "salvar"),
                ("Esc", "voltar"),
            ])
        } else {
            self.status.clone()
        };
        f.render_widget(Paragraph::new(status), chunks[0]);
        let caret = if self.blink && !self.busy { "│" } else { " " };
        let input_block = Block::default()
            .borders(Borders::ALL)
            .title(" fale com a IA (Enter envia) ")
            .title_bottom(" Shift+PgUp/PgDn: rolar entrada ");
        let input_inner = input_block.inner(chunks[1]);
        f.render_widget(input_block, chunks[1]);
        self.input_scroll.render(
            f,
            wrapped_paragraph(format!("{}{}", self.input, caret)),
            input_inner,
        );
        if !self.input.is_empty() {
            let w = input_inner.width as usize;
            let (dy, dx) = super::wrapped_end(&self.input, w);
            cursor = Some((
                input_inner.x + (dx as u16).min(input_inner.width.saturating_sub(1)),
                input_inner.y + (dy as u16).min(input_inner.height.saturating_sub(1)),
            ));
        }

        if let Some((posts, sel_state)) = &mut self.picker {
            let modal = super::centered(
                area,
                area.width.saturating_sub(16),
                (posts.len() as u16 + 2).min(area.height.saturating_sub(6)),
            );
            f.render_widget(Clear, modal);
            let items: Vec<ListItem> = posts
                .iter()
                .map(|p| {
                    let first = p
                        .content
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(48)
                        .collect::<String>();
                    ListItem::new(Line::from(format!(
                        " #{:4} [{}] {}",
                        p.id,
                        p.status.as_str(),
                        first
                    )))
                })
                .collect();
            f.render_stateful_widget(
                List::new(items)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title("abrir rascunho (Esc cancela)"),
                    )
                    .highlight_style(Style::default().bg(THEME).fg(Color::Black)),
                modal,
                sel_state,
            );
        }
        if let Some(action) = &self.leave_draft {
            let msg_1 = match action {
                LeaveDraft::Exit => "Sair da conversa atual?",
                LeaveDraft::Open(_) => "Abrir outro rascunho?",
            };
            let msg_2 = "S: salvar post · N: descartar · Esc: cancelar";
            let msg_3 = "Pedidos ainda no campo serão descartados.";
            let rect = super::centered(area, (msg_2.chars().count() as u16 + 2).min(area.width), 6);
            let block = Block::default()
                .borders(Borders::ALL)
                .style(Style::default().bg(FOCUS).fg(Color::Black));
            let inner = block.inner(rect);
            f.render_widget(Clear, rect);
            f.render_widget(block, rect);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(msg_1).style(
                        Style::default()
                            .bg(FOCUS)
                            .fg(Color::Black)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Line::from(msg_2),
                    Line::from(msg_3),
                ])
                .wrap(ratatui::widgets::Wrap { trim: true }),
                inner,
            );
            cursor = None;
        }
        if self.picker.is_some() || self.busy || self.leave_draft.is_some() {
            cursor = None;
        }
        cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::db::test_support::TestDb;
    use chrono::Duration;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn fake_ai(
        app: &mut GenerateApp,
        responses: &[&'static str],
    ) -> std::thread::JoinHandle<Vec<serde_json::Value>> {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        app.cfg.ai_base_url = format!("http://{}", listener.local_addr().unwrap());
        app.cfg.ai_api_key = "chave-ficticia".into();
        let responses = responses.to_vec();
        std::thread::spawn(move || {
            responses.into_iter().map(|response| {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /chat/completions "));
                let mut size = None;
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.trim().split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        size = Some(value.trim().parse().unwrap());
                    }
                }
                let mut body = vec![0; size.unwrap()];
                reader.read_exact(&mut body).unwrap();
                let (status, payload) = if response.is_empty() {
                    ("503 Service Unavailable", "conteudo-sigiloso".into())
                } else {
                    ("200 OK", serde_json::json!({
                        "choices": [{"message": {"role": "assistant", "content": response}}]
                    }).to_string())
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len()).unwrap();
                serde_json::from_slice(&body).unwrap()
            }).collect()
        })
    }

    fn wait_reply(app: &mut GenerateApp) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.busy {
            app.poll_ai_response();
            assert!(
                std::time::Instant::now() < end,
                "a IA simulada não respondeu"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn unreadable_context_preserves_request_before_dispatch() {
        let _db = TestDb::new("generate_bad_context");
        let mut app = GenerateApp::new().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        app.cfg.ai_base_url = format!("http://{}", listener.local_addr().unwrap());
        app.cfg.ai_api_key = "chave-ficticia".into();
        db::connect()
            .unwrap()
            .execute("DROP TABLE facts", [])
            .unwrap();
        app.input = "pedido original".into();
        app.send().unwrap();
        assert!(app.status.contains("falha ao ler o contexto"));
        assert_eq!(app.input, "pedido original");
        assert!(app.history.is_empty() && !app.busy && app.pending_rx.is_none());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn failed_request_can_be_edited_and_retried_without_a_duplicate_turn() {
        let _db = TestDb::new("generate_retry");
        let mut app = GenerateApp::new().unwrap();
        let server = fake_ai(&mut app, &["", "resposta final"]);
        app.input = "  texto inicial  ".into();
        app.send().unwrap();
        wait_reply(&mut app);
        assert_eq!(app.input, "  texto inicial  ");
        assert!(app.history.is_empty());
        assert!(app.status.contains("503"));
        assert!(!app.status.contains("conteudo-sigiloso"));
        let log =
            std::fs::read_to_string(db::prepare_dir().unwrap().join("linkedisney.log")).unwrap();
        assert!(!log.contains("conteudo-sigiloso"));

        app.input = "pedido revisado".into();
        app.send().unwrap();
        wait_reply(&mut app);
        assert!(app.status.is_empty());
        assert_eq!(app.history.len(), 2);
        let requests = server.join().unwrap();
        let turns = requests[1]["messages"].as_array().unwrap();
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[2]["content"], "pedido revisado");
    }

    #[test]
    fn disconnected_worker_restores_editable_input() {
        let _db = TestDb::new("generate_disconnected");
        let mut app = GenerateApp::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        app.pending_rx = Some(rx);
        app.busy = true;
        app.history.push(("user".into(), "pedido".into()));
        drop(tx);

        app.poll_ai_response();
        assert_eq!(app.input, "pedido");
        assert!(!app.busy);
        assert!(app.history.is_empty());
        assert!(!app.status.is_empty());
    }

    #[test]
    fn switching_drafts_can_save_the_old_draft_and_starts_a_separate_chat() {
        let _db = TestDb::new("generate_switch");
        let a = db::insert_post("texto A").unwrap();
        let b = db::insert_post("texto B").unwrap();
        let mut app = GenerateApp::new().unwrap();
        app.open_post(db::get_post(a).unwrap().unwrap());
        app.history
            .push(("user".into(), "instrução privada de A".into()));
        app.history
            .push(("assistant".into(), "texto A revisado".into()));
        app.input = "pedido ainda no campo de A".into();

        let pick_b = |app: &mut GenerateApp| {
            app.picker = Some((
                vec![db::get_post(b).unwrap().unwrap()],
                ListState::default().with_selected(Some(0)),
            ));
            app.handle_event(key(KeyCode::Enter, KeyModifiers::NONE))
                .unwrap();
        };
        pick_b(&mut app);
        app.handle_event(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.draft_id, Some(a));
        assert_eq!(app.input, "pedido ainda no campo de A");

        pick_b(&mut app);
        app.handle_event(key(KeyCode::Char('s'), KeyModifiers::NONE))
            .unwrap();
        assert_eq!(
            db::get_post(a).unwrap().unwrap().content,
            "texto A revisado"
        );
        assert_eq!(app.draft_id, Some(b));
        assert!(app.input.is_empty());
        assert!(!app.has_unsaved_changes());

        let server = fake_ai(&mut app, &["B revisado"]);
        app.input = "reformular encerramento".into();
        app.send().unwrap();
        wait_reply(&mut app);
        let requests = server.join().unwrap();
        let turns = requests[0]["messages"].as_array().unwrap();
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[2]["content"], "texto B");
        assert_eq!(turns[3]["content"], "reformular encerramento");

        app.picker = Some((
            vec![db::get_post(a).unwrap().unwrap()],
            ListState::default().with_selected(Some(0)),
        ));
        app.handle_event(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_event(key(KeyCode::Char('n'), KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.draft_id, Some(a));
        assert_eq!(
            app.history,
            [("assistant".into(), "texto A revisado".into())]
        );
        assert_eq!(db::get_post(b).unwrap().unwrap().content, "texto B");
    }

    #[test]
    fn wrapped_history_can_be_read_while_waiting_for_ai() {
        use ratatui::{Terminal, backend::TestBackend};

        let _db = TestDb::new("generate_scroll");
        let mut app = GenerateApp::new().unwrap();
        app.history = vec![(
            "assistant".into(),
            format!("INÍCIO {} FINAL", "texto ".repeat(50)),
        )];
        app.busy = true;
        let mut terminal = Terminal::new(TestBackend::new(32, 15)).unwrap();
        let mut screen = |app: &mut GenerateApp| {
            terminal
                .draw(|frame| {
                    app.render(frame);
                })
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };

        assert!(screen(&mut app).contains("FINAL"));
        app.handle_event(key(KeyCode::Home, KeyModifiers::NONE))
            .unwrap();
        assert!(screen(&mut app).contains("INÍCIO"));
        app.history
            .push(("assistant".into(), "RESPOSTA NOVA".into()));
        assert!(screen(&mut app).contains("INÍCIO"));
        app.handle_event(key(KeyCode::End, KeyModifiers::NONE))
            .unwrap();
        assert!(screen(&mut app).contains("RESPOSTA NOVA"));
    }

    #[test]
    fn reusing_posted_creates_new_draft_and_preserves_original() {
        let _db = TestDb::new("generate_reuse");

        let original_id = db::insert_post("texto publicado original").unwrap();
        db::schedule_post(original_id, chrono::Utc::now() + Duration::hours(2)).unwrap();
        let attempt = db::reserve_for_publish(original_id, None)
            .unwrap()
            .expect("reserva");
        db::confirm_published(original_id, &attempt.token, "urn:li:share:123").unwrap();
        let original = db::get_post(original_id).unwrap().unwrap();

        let mut app = GenerateApp::new().unwrap();
        app.handle_event(key(KeyCode::Char('o'), KeyModifiers::CONTROL))
            .unwrap();
        assert!(app.picker.is_some());
        app.handle_event(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(app.picker.is_none());
        assert_eq!(
            app.draft_id, None,
            "publicado não deve ser o alvo da edição"
        );

        app.history
            .push(("assistant".into(), "texto reescrito pela IA".into()));
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();

        let new_id = app.draft_id.expect("salvar deve criar um novo rascunho");
        assert_ne!(new_id, original_id);

        let new_post = db::get_post(new_id).unwrap().unwrap();
        assert_eq!(new_post.status, PostStatus::Draft);
        assert_eq!(new_post.content, "texto reescrito pela IA");
        assert!(new_post.linkedin_post_id.is_none());

        let after = db::get_post(original_id).unwrap().unwrap();
        assert_eq!(after.content, "texto publicado original");
        assert_eq!(after.status, PostStatus::Posted);
        assert_eq!(after.linkedin_post_id, original.linkedin_post_id);
        assert_eq!(after.posted_at, original.posted_at);
    }

    #[test]
    fn reusing_draft_updates_the_same_post() {
        let _db = TestDb::new("generate_draft");
        let id = db::insert_post("rascunho original").unwrap();

        let mut app = GenerateApp::new().unwrap();
        app.handle_event(key(KeyCode::Char('o'), KeyModifiers::CONTROL))
            .unwrap();
        app.handle_event(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.draft_id, Some(id));

        app.history
            .push(("assistant".into(), "rascunho ajustado".into()));
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();

        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Draft);
        assert_eq!(post.content, "rascunho ajustado");
        assert_eq!(db::list_posts(&[PostStatus::Draft]).unwrap().len(), 1);
    }
}
