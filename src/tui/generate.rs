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
    exit_confirm: bool,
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
            history: vec![(
                "assistant".into(),
                "Oi! Vamos criar um post juntos.\n\nMe conta: qual o tema? Sobre o que você quer\
                 falar na sua área? Pode jogar um rascunho a gente vai refinando até ficar no ponto."
                    .into(),
            )],
            history_scroll,
            input_scroll: TextScroll::default(),
            input: String::new(),
            draft_id: None,
            status: String::new(),
            busy: false,
            picker: None,
            toast: None,
            exit_confirm: false,
            saved_len: 1,
            pending_rx: None,
            spinner_tick: 0,
            blink: true,
        })
    }

    pub fn run(mut self) -> Result<()> {
        let mut term = super::setup()?;
        let res = self.event_loop(&mut term);
        super::teardown(term);
        res
    }

    fn event_loop(
        &mut self,
        term: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    ) -> Result<()> {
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
                    Flow::Back | Flow::Exit => return Ok(()),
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
                    let post = sel_state.selected().and_then(|i| posts.get(i)).cloned();
                    if let Some(p) = post {
                        self.history.push(("assistant".into(), p.content.clone()));
                        self.history_scroll.follow_end();
                        if p.status == PostStatus::Posted {
                            // Reutilizar um publicado nunca sobrescreve o original:
                            // salvar cria um novo rascunho com o texto ajustado.
                            self.draft_id = None;
                            super::toast_set(
                                &mut self.toast,
                                format!(
                                    "post publicado #{0} carregado — salvar cria um novo rascunho",
                                    p.id
                                ),
                            );
                        } else {
                            self.draft_id = Some(p.id);
                            super::toast_set(
                                &mut self.toast,
                                format!("rascunho #{0} carregado — peça ajustes à IA", p.id),
                            );
                        }
                    }
                    self.picker = None;
                }
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if !self.exit_confirm
            && k.modifiers.contains(KeyModifiers::SHIFT)
            && self.input_scroll.handle(k.code)
        {
            return Ok(Flow::Continue);
        }
        if !self.exit_confirm && self.history_scroll.handle(k.code) {
            return Ok(Flow::Continue);
        }
        if self.busy {
            super::toast_set(&mut self.toast, "IA pensando... aguarde terminar");
            return Ok(Flow::Continue);
        }
        if self.exit_confirm {
            match k.code {
                KeyCode::Char('s') => {
                    self.save_draft()?;
                    self.exit_confirm = false;
                    return Ok(Flow::Back);
                }
                KeyCode::Char('n') => {
                    self.exit_confirm = false;
                    return Ok(Flow::Back);
                }
                KeyCode::Esc => self.exit_confirm = false,
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        match k.code {
            KeyCode::Esc => {
                // já salvei tudo? sai direto; senão pergunta
                if self.history.len() == self.saved_len {
                    return Ok(Flow::Back);
                }
                self.exit_confirm = true;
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

    fn send(&mut self) -> Result<()> {
        self.input = self.input.trim().to_string();
        if self.input.is_empty() {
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
        self.history.push(("user".into(), self.input.clone()));
        self.history_scroll.follow_end();
        let request = std::mem::take(&mut self.input);
        self.busy = true;
        let cfg = self.cfg.clone();
        let rules = ai::editorial_rules(&self.profile);
        let facts = db::list_facts().unwrap_or_default();
        let prefs: Vec<_> = facts
            .iter()
            .filter(|f| f.is_preference())
            .cloned()
            .collect();
        let mut posts = db::list_posts(&[PostStatus::Posted]).unwrap_or_default();
        posts.extend(
            db::list_posts(&[PostStatus::Draft, PostStatus::Scheduled]).unwrap_or_default(),
        );
        let dossier = ai::build_dossier(
            &self.profile,
            &ai::select_facts(&request, &facts, ai::MAX_FACTS),
            &prefs[..prefs.len().min(ai::MAX_PREFS)],
            &ai::select_examples(&request, &posts, ai::MAX_EXAMPLES),
        );
        let history = self.history.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_rx = Some(rx);
        crate::log::debug("generate: despachando request p/ thread de IA");
        std::thread::spawn(move || {
            let mut res = super::block_on(ai::chat(&cfg, &rules, &dossier, &history, None));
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
                    super::block_on(ai::chat(&cfg, &rules, &dossier, &history, Some(&shorten)));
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
        if !self.busy {
            return;
        }
        let Some(rx) = &self.pending_rx else {
            self.busy = false;
            return;
        };
        match rx.try_recv() {
            Ok(Ok(reply)) => {
                crate::log::debug("poll: resposta recebida, atualizando tela");
                self.history.push(("assistant".into(), reply));
                self.busy = false;
                self.pending_rx = None;
            }
            Ok(Err(e)) => {
                crate::log::debug("poll: erro da IA recebido");
                self.history.pop(); // remove a msg do usuário que falhou
                self.busy = false;
                self.pending_rx = None;
                self.status = format!("erro: {e} — veja .linkedisney/linkedisney.log");
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                crate::log::warn("poll: canal da IA desconectado sem resposta");
                self.busy = false;
                self.pending_rx = None;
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

        let mut lines: Vec<Line> = vec![];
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
        if self.exit_confirm {
            let msg_1 = "Sair sem salvar o rascunho atual?";
            let msg_2 = "S: salvar rascunho   ·   N: sair sem salvar   ·   Esc: continuar aqui";
            let rect = super::centered(area, msg_2.chars().count() as u16 + 2, 4);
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
                    Line::from(msg_2).style(Style::default().bg(FOCUS).fg(Color::Black)),
                ]),
                inner,
            );
            cursor = None;
        }
        if self.picker.is_some() || self.busy || self.exit_confirm {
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
