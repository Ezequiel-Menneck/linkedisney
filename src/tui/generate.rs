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
    models::{DraftContext, Post, PostStatus},
};

use super::editor::{TextEditor, render_editor};
use super::{FOCUS, Flow, THEME, TextScroll, wrapped_paragraph};

const GREETING: &str = "Oi! Vamos criar um post juntos.\n\nMe conta: qual o tema? Sobre o que você quer falar na sua área? Pode jogar um rascunho a gente vai refinando até ficar no ponto.";

enum LeaveDraft {
    Exit,
    Open(Box<Post>),
}

struct PendingReply {
    reply: ai::Reply,
    context: DraftContext,
    new_topic: bool,
}

pub struct GenerateApp {
    cfg: crate::models::Config,
    profile: crate::models::Profile,
    history: Vec<(String, String)>,
    history_scroll: TextScroll,
    input_scroll: TextScroll,
    input: String,
    draft_id: Option<i64>,
    scheduled_source: Option<i64>,
    context: DraftContext,
    variants: Vec<String>,
    selected_variant: usize,
    preview_dirty: bool,
    reviewing: bool,
    review_scroll: TextScroll,
    editor: Option<TextEditor>,
    confirm_replacement: bool,
    status: String,
    busy: bool,
    picker: Option<(Vec<Post>, ListState)>,
    pub(super) toast: super::ToastState,
    leave_draft: Option<LeaveDraft>,
    saved_len: usize,
    pending_rx: Option<std::sync::mpsc::Receiver<Result<PendingReply>>>,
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
            scheduled_source: None,
            context: DraftContext::default(),
            variants: Vec::new(),
            selected_variant: 0,
            preview_dirty: false,
            reviewing: false,
            review_scroll: TextScroll::default(),
            editor: None,
            confirm_replacement: false,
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

    pub(super) fn event_loop(&mut self, term: &mut super::Term) -> Result<Flow> {
        super::with_bracketed_paste(term, |term| self.run_events(term))
    }

    fn run_events(&mut self, term: &mut super::Term) -> Result<Flow> {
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
            match super::poll_key(super::POLL_TICK)? {
                Some(Event::Key(k)) => match self.handle_event(k)? {
                    Flow::Continue => {}
                    flow => return Ok(flow),
                },
                Some(Event::Paste(text)) => {
                    if let Some(editor) = &mut self.editor {
                        editor.insert(&text);
                    } else if !self.reviewing
                        && !self.busy
                        && self.picker.is_none()
                        && self.leave_draft.is_none()
                    {
                        self.input.extend(
                            text.chars()
                                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t')),
                        );
                        self.input_scroll.follow_end();
                    }
                }
                _ => {
                    self.blink = !self.blink;
                    self.spinner_tick = self.spinner_tick.wrapping_add(1);
                }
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
        if self.reviewing {
            return self.handle_review(k);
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
                            self.try_open_post(post);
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
                KeyCode::Char('s') => self.open_review(),
                KeyCode::Char('n') => return Ok(self.finish_leave()),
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
            KeyCode::Enter => self.send(false)?,
            KeyCode::Char('t') if k.modifiers.contains(KeyModifiers::CONTROL) => self.send(true)?,
            KeyCode::Char('e' | 'f') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.open_review();
            }
            KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let posts = db::list_posts(&[
                    PostStatus::Draft,
                    PostStatus::Scheduled,
                    PostStatus::Posted,
                ])?;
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
        self.history.len() != self.saved_len || self.preview_dirty || !self.input.is_empty()
    }

    pub(super) fn open_post(&mut self, post: Post) -> Result<()> {
        self.context = db::load_draft_context(post.id)?.unwrap_or_default();
        self.history = vec![("assistant".into(), post.content.clone())];
        self.variants = vec![post.content];
        self.selected_variant = 0;
        self.preview_dirty = false;
        self.saved_len = self.history.len();
        self.input.clear();
        self.status.clear();
        self.history_scroll.follow_end();
        self.input_scroll.follow_end();
        self.draft_id = (post.status == PostStatus::Draft).then_some(post.id);
        self.scheduled_source = (post.status == PostStatus::Scheduled).then_some(post.id);
        let message = match post.status {
            PostStatus::Posted => format!("post publicado #{} · salvar cria um rascunho", post.id),
            PostStatus::Scheduled => {
                format!("post agendado #{} · salvar cria um rascunho", post.id)
            }
            _ => format!("rascunho #{} carregado", post.id),
        };
        super::toast_set(&mut self.toast, message);
        Ok(())
    }

    fn try_open_post(&mut self, post: Post) {
        if let Err(error) = self.open_post(post) {
            super::toast_set(&mut self.toast, format!("falha ao abrir post: {error:#}"));
        }
    }

    fn finish_leave(&mut self) -> Flow {
        match self.leave_draft.take() {
            Some(LeaveDraft::Exit) => Flow::Back,
            Some(LeaveDraft::Open(post)) => {
                self.try_open_post(*post);
                Flow::Continue
            }
            None => Flow::Continue,
        }
    }

    fn build_dossier(&self, new_topic: bool) -> Result<(DraftContext, String)> {
        let records = db::list_facts_by_recency()?;
        let posts = db::list_posts(&[PostStatus::Posted])?;
        let empty = DraftContext::default();
        let (context, selected) = if new_topic {
            (&empty, None)
        } else {
            (
                &self.context,
                self.variants.get(self.selected_variant).map(String::as_str),
            )
        };
        Ok(ai::generation_context(
            &self.profile,
            context,
            &self.input,
            &records,
            &posts,
            selected,
        ))
    }

    fn send(&mut self, new_topic: bool) -> Result<()> {
        if self.input.trim().is_empty() {
            return Ok(());
        }
        if !self.cfg.ai_ready() {
            super::toast_set(
                &mut self.toast,
                "Chave de IA ausente. Defina AI_API_KEY no .env e reabra.",
            );
            return Ok(());
        }
        let (context, dossier) = match self.build_dossier(new_topic) {
            Ok(value) => value,
            Err(error) => {
                self.status = format!("falha ao ler o contexto: {error:#}");
                return Ok(());
            }
        };
        self.history
            .push(("user".into(), std::mem::take(&mut self.input)));
        self.history_scroll.follow_end();
        let cfg = self.cfg.clone();
        let rules = ai::editorial_rules(&self.profile);
        let turns = if new_topic { 1 } else { 16 };
        let history = self.history[self.history.len().saturating_sub(turns)..].to_vec();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("generate-post".into())
            .spawn(move || {
                let reply = crate::runtime()
                    .and_then(|runtime| {
                        runtime.block_on(ai::generate(&cfg, &rules, &dossier, &history))
                    })
                    .map(|reply| PendingReply {
                        reply,
                        context,
                        new_topic,
                    });
                let _ = tx.send(reply);
            });
        match worker {
            Ok(_) => {
                self.busy = true;
                self.pending_rx = Some(rx);
                self.status.clear();
            }
            Err(error) => self.restore_request(&error.into()),
        }
        Ok(())
    }

    /// Coleta a resposta da IA (thread de fundo) a cada tick.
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
            Ok(PendingReply {
                reply,
                context,
                new_topic,
            }) => {
                if new_topic {
                    self.history.drain(..self.history.len().saturating_sub(1));
                    self.saved_len = 0;
                    self.variants.clear();
                    self.selected_variant = 0;
                }
                self.context = context;
                let ai::Reply { variants, comments } = reply;
                if let Some(first) = variants.first() {
                    self.history.push(("assistant".into(), first.clone()));
                    self.selected_variant = 0;
                    self.variants = variants;
                    self.preview_dirty = true;
                }
                if !comments.is_empty() {
                    self.history.push(("comment".into(), comments));
                }
                self.status.clear();
            }
            Err(error) => self.restore_request(&error),
        }
    }

    fn restore_request(&mut self, error: &anyhow::Error) {
        if let Some((_, request)) = self.history.pop() {
            self.input = request;
            self.input_scroll.follow_end();
        }
        crate::log::error(&format!("generate: falha da IA: {error:#}"));
        self.status = format!("erro: {error} · revise a mensagem e tente novamente");
    }

    fn open_review(&mut self) {
        if self.variants.is_empty() {
            super::toast_set(&mut self.toast, "nenhum post disponível para revisar");
            return;
        }
        self.reviewing = true;
        self.review_scroll = TextScroll::default();
    }

    fn handle_review(&mut self, k: KeyEvent) -> Result<Flow> {
        let control = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.confirm_replacement {
            match k.code {
                KeyCode::Char('s' | 'S') => {
                    self.confirm_replacement = false;
                    return Ok(self.commit_review(true));
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => self.confirm_replacement = false,
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if let Some(editor) = &mut self.editor {
            match k.code {
                KeyCode::Esc => self.editor = None,
                KeyCode::Char('s') if control => {
                    let text = editor.text.trim();
                    if text == self.variants[self.selected_variant] {
                        self.editor = None;
                    } else if text.is_empty() {
                        super::toast_set(&mut self.toast, "o post está vazio");
                    } else {
                        self.variants[self.selected_variant] = text.to_owned();
                        self.preview_dirty = true;
                        self.editor = None;
                    }
                }
                _ => {
                    editor.handle(k);
                }
            }
            return Ok(Flow::Continue);
        }
        let last = self.variants.len() - 1;
        let selected = self.selected_variant;
        match k.code {
            KeyCode::Esc => self.reviewing = false,
            KeyCode::Left => {
                self.selected_variant = if selected == 0 { last } else { selected - 1 }
            }
            KeyCode::Right => {
                self.selected_variant = if selected == last { 0 } else { selected + 1 }
            }
            KeyCode::Enter => {
                self.editor = Some(TextEditor::new(self.variants[selected].clone()));
            }
            KeyCode::Char('f') if control => return Ok(self.commit_review(false)),
            KeyCode::Char('r') if control && self.scheduled_source.is_some() => {
                self.confirm_replacement = true;
            }
            key => {
                self.review_scroll.handle(key);
            }
        }
        if self.selected_variant != selected {
            self.preview_dirty = true;
            self.review_scroll = TextScroll::default();
        }
        Ok(Flow::Continue)
    }

    fn commit_review(&mut self, replace_scheduled: bool) -> Flow {
        match self.save_draft(replace_scheduled) {
            Ok(()) => {
                self.reviewing = false;
                self.finish_leave()
            }
            Err(error) => {
                super::toast_set(&mut self.toast, format!("falha ao salvar: {error:#}"));
                Flow::Continue
            }
        }
    }

    fn save_draft(&mut self, replace_scheduled: bool) -> Result<()> {
        let text = self
            .variants
            .get(self.selected_variant)
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("nenhum texto publicável selecionado"))?;
        let target = if replace_scheduled {
            self.scheduled_source.map(|id| (id, PostStatus::Scheduled))
        } else {
            self.draft_id.map(|id| (id, PostStatus::Draft))
        };
        let id = db::save_generated_post(text, &self.context, target)?;
        let message = if replace_scheduled {
            format!("texto do agendado #{id} substituído")
        } else {
            self.draft_id = Some(id);
            self.scheduled_source = None;
            format!("salvo como rascunho #{id}")
        };
        super::toast_set(&mut self.toast, message);
        self.preview_dirty = false;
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
        let profile_line = if self.profile.has_editorial_context() {
            let summary = [
                &self.profile.name,
                &self.profile.role,
                &self.profile.tone,
                &self.profile.audience,
            ]
            .into_iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            if summary.is_empty() {
                "perfil editorial configurado".into()
            } else {
                summary
            }
        } else {
            "perfil editorial inicial · ajuste público, tom e objetivo em Configure".into()
        };
        let block = Block::default().borders(Borders::ALL).title(format!(
            " Generate  {profile_line}  |  {} ",
            self.scheduled_source
                .map(|id| format!("agendado #{id}"))
                .or_else(|| self.draft_id.map(|id| format!("rascunho #{id}")))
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
            let label = match role.as_str() {
                "user" => "você".into(),
                "comment" => "IA · comentário".into(),
                _ => format!("IA · {}", post_counter(msg)),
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
                ("Enter", "enviar"),
                ("Ctrl+T", "novo tema"),
                ("Ctrl+O", "abrir rascunho"),
                ("Ctrl+E/Ctrl+F", "revisar e salvar"),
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
            .title_bottom(" ↑/↓: histórico · Shift+PgUp/PgDn: entrada ");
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
            let msg_2 = "S: revisar e salvar · N: descartar · Esc: cancelar";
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
        if self.reviewing {
            self.render_review(f);
            return None;
        }
        if self.picker.is_some() || self.busy || self.leave_draft.is_some() {
            cursor = None;
        }
        cursor
    }

    fn render_review(&mut self, f: &mut ratatui::Frame) {
        if let Some(editor) = &self.editor {
            let title = format!(" Editar post · {} ", post_counter(&editor.text));
            render_editor(
                f,
                &title,
                " Ctrl+S: aplicar · Esc: cancelar ",
                editor,
                &mut self.review_scroll,
            );
            return;
        }
        let text = &self.variants[self.selected_variant];
        let review_title = format!(
            " Prévia {}/{} · {} ",
            self.selected_variant + 1,
            self.variants.len(),
            post_counter(text)
        );
        let area = f.area();
        let modal = super::centered(
            area,
            area.width.saturating_sub(4),
            area.height.saturating_sub(4),
        );
        let block = Block::default().borders(Borders::ALL).title(review_title);
        let inner = block.inner(modal);
        let help = if self.scheduled_source.is_some() {
            "←/→: variante · Enter: editar · Ctrl+F: salvar cópia · Ctrl+R: substituir agendado · Esc: voltar"
        } else {
            "←/→: variante · Enter: editar · Ctrl+F: salvar rascunho · Esc: voltar"
        };
        let help = wrapped_paragraph(help).style(Style::default().fg(FOCUS));
        let help_rows = help.line_count(inner.width).min(usize::from(inner.height)) as u16;
        let chunks =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(help_rows)]).split(inner);
        f.render_widget(Clear, modal);
        f.render_widget(block, modal);
        self.review_scroll
            .render(f, wrapped_paragraph(text.as_str()), chunks[0]);
        f.render_widget(help, chunks[1]);
        if self.confirm_replacement
            && let Some(id) = self.scheduled_source
        {
            super::render_confirmation(
                f,
                &format!(
                    "Substituir o texto do agendado #{id} e manter o horário? S confirma · Esc cancela"
                ),
            );
        }
    }
}

fn post_counter(text: &str) -> String {
    let count = crate::models::count_chars(text);
    let notice = if ai::fits_limit(text) {
        ""
    } else {
        " · acima da meta editorial"
    };
    format!("{count}/{} caracteres{notice}", ai::MAX_POST_CHARS)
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
        responses: &[&str],
    ) -> std::thread::JoinHandle<Vec<serde_json::Value>> {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        app.cfg.ai_base_url = format!("http://{}", listener.local_addr().unwrap());
        app.cfg.ai_api_key = "chave-ficticia".into();
        let responses: Vec<_> = responses
            .iter()
            .map(|response| (*response).to_owned())
            .collect();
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
                    let content = if response.starts_with('{') {
                        response
                    } else {
                        serde_json::json!({"variants": [response], "comments": ""}).to_string()
                    };
                    ("200 OK", serde_json::json!({
                        "choices": [{"message": {"role": "assistant", "content": content}}]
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
        app.send(false).unwrap();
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
        app.send(false).unwrap();
        wait_reply(&mut app);
        assert_eq!(app.input, "  texto inicial  ");
        assert!(app.history.is_empty());
        assert!(app.status.contains("503"));
        assert!(!app.status.contains("conteudo-sigiloso"));
        let log =
            std::fs::read_to_string(db::prepare_dir().unwrap().join("linkedisney.log")).unwrap();
        assert!(!log.contains("conteudo-sigiloso"));

        app.input = "pedido revisado".into();
        app.send(false).unwrap();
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
        app.open_post(db::get_post(a).unwrap().unwrap()).unwrap();
        app.history
            .push(("user".into(), "instrução privada de A".into()));
        app.variants = vec!["texto A revisado".into()];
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
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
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
        app.send(false).unwrap();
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

        app.variants = vec!["texto reescrito pela IA".into()];
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();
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

        app.variants = vec!["rascunho ajustado".into()];
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();

        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Draft);
        assert_eq!(post.content, "rascunho ajustado");
        assert_eq!(db::list_posts(&[PostStatus::Draft]).unwrap().len(), 1);
    }

    #[test]
    fn refinements_keep_facts_after_reopening_and_can_start_a_new_topic() {
        let _db = TestDb::new("generate_resume_context");
        let fact = db::insert_fact("fact", "Migramos oito serviços", "migração").unwrap();
        let another =
            db::insert_fact("fact", "Extraímos métricas dos logs", "observabilidade").unwrap();
        let mut app = GenerateApp::new().unwrap();
        let server = fake_ai(&mut app, &["primeiro texto", "texto curto"]);
        app.input = "Escreva sobre a migracao".into();
        app.send(false).unwrap();
        wait_reply(&mut app);
        app.input = "Mais curto".into();
        app.send(false).unwrap();
        wait_reply(&mut app);

        for request in server.join().unwrap() {
            let dossier = request["messages"][1]["content"].as_str().unwrap();
            assert!(dossier.contains("Migramos oito serviços"));
            assert!(dossier.contains("Escreva sobre a migracao"));
        }
        app.save_draft(false).unwrap();
        let id = app.draft_id.unwrap();
        assert_eq!(
            db::load_draft_context(id).unwrap().unwrap().fact_ids,
            [fact]
        );

        let mut resumed = GenerateApp::new().unwrap();
        resumed
            .open_post(db::get_post(id).unwrap().unwrap())
            .unwrap();
        let server = fake_ai(&mut resumed, &["revisado", "novo assunto"]);
        resumed.input = "Melhore o gancho".into();
        resumed.send(false).unwrap();
        wait_reply(&mut resumed);
        resumed.input = "Escreva sobre observabilidade".into();
        resumed
            .handle_event(key(KeyCode::Char('t'), KeyModifiers::CONTROL))
            .unwrap();
        wait_reply(&mut resumed);
        let requests = server.join().unwrap();
        let resumed_messages = requests[0]["messages"].as_array().unwrap();
        assert!(
            resumed_messages[1]["content"]
                .as_str()
                .unwrap()
                .contains("Migramos oito serviços")
        );
        let fresh = requests[1]["messages"].as_array().unwrap();
        assert_eq!(fresh.len(), 3);
        let dossier = fresh[1]["content"].as_str().unwrap();
        assert!(dossier.contains("Extraímos métricas dos logs"));
        assert!(!dossier.contains("Migramos oito serviços"));
        assert_eq!(resumed.context.fact_ids, [another]);
    }

    #[test]
    fn saves_only_the_selected_edited_variant_and_never_the_comment() {
        let _db = TestDb::new("generate_preview_variant");
        let mut app = GenerateApp::new().unwrap();
        let server = fake_ai(
            &mut app,
            &[
                r#"{"variants":[],"comments":"Qual foi o resultado?"}"#,
                r#"{"variants":["Opção um","Opção dois"],"comments":"Mais algum detalhe?"}"#,
            ],
        );
        app.input = "Faça um post sobre minha experiência".into();
        app.send(false).unwrap();
        wait_reply(&mut app);
        app.open_review();
        assert!(!app.reviewing);
        assert!(db::list_posts(&[PostStatus::Draft]).unwrap().is_empty());

        app.input = "Foram oito serviços. Sugira duas opções.".into();
        app.send(false).unwrap();
        wait_reply(&mut app);
        server.join().unwrap();
        app.open_review();
        for (code, modifiers) in [
            (KeyCode::Right, KeyModifiers::NONE),
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Char('✓'), KeyModifiers::NONE),
            (KeyCode::Char('s'), KeyModifiers::CONTROL),
            (KeyCode::Char('f'), KeyModifiers::CONTROL),
        ] {
            app.handle_event(key(code, modifiers)).unwrap();
        }
        let saved = db::get_post(app.draft_id.unwrap()).unwrap().unwrap();
        assert_eq!(saved.content, "Opção dois\n✓");
        assert!(
            app.history
                .iter()
                .any(|(role, text)| role == "comment" && text == "Mais algum detalhe?")
        );
    }

    #[test]
    fn shortening_preserves_short_variants_and_original_comments() {
        let _db = TestDb::new("generate_shorten_variants");
        let mut app = GenerateApp::new().unwrap();
        let first = "a".repeat(ai::MAX_POST_CHARS + 1);
        let last = "é".repeat(ai::MAX_POST_CHARS + 2);
        let initial = serde_json::json!({
            "variants": [first, "variante curta", last],
            "comments": "Comentário original"
        })
        .to_string();
        let server = fake_ai(
            &mut app,
            &[
                &initial,
                r#"{"variants":["primeira reduzida","última reduzida"],"comments":"Comentário da revisão"}"#,
            ],
        );
        app.input = "Gere três versões".into();
        app.send(false).unwrap();
        wait_reply(&mut app);
        assert_eq!(server.join().unwrap().len(), 2);
        assert_eq!(
            app.variants,
            ["primeira reduzida", "variante curta", "última reduzida"]
        );
        assert_eq!(app.history.last().unwrap().1, "Comentário original");
    }

    #[test]
    fn scheduled_edits_require_confirmation_and_default_to_a_copy() {
        let _db = TestDb::new("generate_scheduled_review");
        let id = db::insert_post("texto na agenda").unwrap();
        let date = chrono::Utc::now() + Duration::hours(1);
        db::schedule_post(id, date).unwrap();
        let mut app = GenerateApp::new().unwrap();
        app.open_post(db::get_post(id).unwrap().unwrap()).unwrap();
        app.variants[0] = "cópia para revisar".into();
        app.open_review();
        app.handle_event(key(KeyCode::Char('r'), KeyModifiers::CONTROL))
            .unwrap();
        app.handle_event(key(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();
        let copy = db::get_post(app.draft_id.unwrap()).unwrap().unwrap();
        assert_eq!(copy.content, "cópia para revisar");
        assert_eq!(copy.status, PostStatus::Draft);
        let original = db::get_post(id).unwrap().unwrap();
        assert_eq!(original.content, "texto na agenda");
        assert!(original.schedule_active);

        app.open_post(original).unwrap();
        app.variants[0] = "substituição confirmada".into();
        app.open_review();
        app.handle_event(key(KeyCode::Char('r'), KeyModifiers::CONTROL))
            .unwrap();
        app.handle_event(key(KeyCode::Char('s'), KeyModifiers::NONE))
            .unwrap();
        let updated = db::get_post(id).unwrap().unwrap();
        assert_eq!(updated.content, "substituição confirmada");
        assert_eq!(updated.status, PostStatus::Scheduled);
        assert_eq!(updated.scheduled_at, Some(date));
        assert!(updated.schedule_active);
    }

    #[test]
    fn draft_scheduled_in_another_session_cannot_be_overwritten_as_a_draft() {
        let _db = TestDb::new("generate_concurrently_scheduled");
        let id = db::insert_post("original").unwrap();
        let mut app = GenerateApp::new().unwrap();
        app.open_post(db::get_post(id).unwrap().unwrap()).unwrap();
        db::schedule_post(id, chrono::Utc::now() + Duration::hours(1)).unwrap();
        app.variants[0] = "revisão local".into();
        app.open_review();
        app.handle_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL))
            .unwrap();
        assert!(app.reviewing);
        assert_eq!(app.variants[0], "revisão local");
        assert_eq!(db::get_post(id).unwrap().unwrap().content, "original");
    }
}
