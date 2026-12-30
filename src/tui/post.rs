use anyhow::Result;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::{
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap},
};

use crate::models::{Post, PostStatus};

use super::{FOCUS, Flow, THEME, TextScroll, modal_line_rows, modal_rect, wrapped_paragraph};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Filter {
    Ready = 0,
    Scheduled = 1,
    Posted = 2,
}

const FILTER_TABS: [&str; 3] = ["Rascunhos", "Agenda", "Publicados"];

pub struct PostApp {
    cfg: crate::models::Config,
    filter: Filter,
    posts: Vec<Post>,
    list: ListState,
    last_run: Option<DateTime<Utc>>,
    pending: Option<(i64, std::thread::JoinHandle<Result<bool>>)>,
    refreshed: std::time::Instant,
    scheduling: Option<String>,
    schedule_target: Option<i64>,
    legacy_recovery_schedule: Option<i64>,
    confirming_action: Option<(i64, &'static str)>,
    detail: Option<Post>,
    editor: Option<(i64, String)>,
    content_scroll: TextScroll,
    editor_confirm: bool,
    pub(super) toast: super::ToastState,
    pub(super) blink: bool,
}

impl PostApp {
    pub fn new() -> Result<Self> {
        Self::with_filter(Filter::Ready)
    }

    pub(super) fn with_filter(filter: Filter) -> Result<Self> {
        let mut app = Self {
            cfg: crate::models::Config::from_env(),
            filter,
            posts: vec![],
            list: ListState::default(),
            last_run: None,
            pending: None,
            refreshed: std::time::Instant::now(),
            scheduling: None,
            schedule_target: None,
            legacy_recovery_schedule: None,
            confirming_action: None,
            detail: None,
            editor: None,
            content_scroll: TextScroll::default(),
            editor_confirm: false,
            toast: None,
            blink: true,
        };
        app.reload()?;
        Ok(app)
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
            self.poll_publication()?;
            if self.filter == Filter::Scheduled
                && self.refreshed.elapsed().as_secs() >= 5
                && self.scheduling.is_none()
                && self.confirming_action.is_none()
                && self.detail.is_none()
                && self.editor.is_none()
            {
                self.reload()?;
            }
            super::toast_active(&mut self.toast);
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
            }
        }
    }

    pub fn handle_event(&mut self, k: KeyEvent) -> Result<Flow> {
        if k.kind != KeyEventKind::Press {
            return Ok(Flow::Continue);
        }
        if self.pending.is_some()
            && (super::is_quit(&k)
                || (matches!(k.code, KeyCode::Esc | KeyCode::Char('q'))
                    && self.editor.is_none()
                    && self.detail.is_none()
                    && self.confirming_action.is_none()
                    && self.scheduling.is_none()))
        {
            super::toast_set(&mut self.toast, "Aguarde a conclusão do envio para sair");
            return Ok(Flow::Continue);
        }
        if super::is_quit(&k) {
            return Ok(Flow::Exit);
        }
        if self.editor_confirm {
            match k.code {
                KeyCode::Char('s') => {
                    if let Some((id, text)) = self.editor.clone() {
                        match crate::db::update_post_content(id, &text) {
                            Ok(()) => {
                                self.editor = None;
                                self.reload()?;
                                super::toast_set(&mut self.toast, format!("post #{id} atualizado"));
                            }
                            Err(e) => super::toast_set(&mut self.toast, e.to_string()),
                        }
                    }
                    self.editor_confirm = false;
                }
                KeyCode::Char('n') | KeyCode::Char('d') => {
                    self.editor = None;
                    self.editor_confirm = false;
                    super::toast_set(&mut self.toast, "alterações descartadas");
                }
                KeyCode::Esc => self.editor_confirm = false,
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if let Some((_id, text)) = &mut self.editor {
            if self.content_scroll.handle(k.code) {
                return Ok(Flow::Continue);
            }
            match k.code {
                KeyCode::Esc => self.editor_confirm = true,
                KeyCode::Enter => {
                    text.push('\n');
                    self.content_scroll.follow_end();
                }
                KeyCode::Backspace => {
                    text.pop();
                    self.content_scroll.follow_end();
                }
                KeyCode::Char(c) => {
                    text.push(c);
                    self.content_scroll.follow_end();
                }
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if let Some(dt_input) = &mut self.scheduling {
            match k.code {
                KeyCode::Enter => {
                    let input = dt_input.clone();
                    self.scheduling = None;
                    if let Some(id) = self.legacy_recovery_schedule.take() {
                        self.recover_legacy_schedule(id, &input)?;
                    } else if let Some(id) = self.schedule_target.take() {
                        self.do_schedule(id, &input)?;
                    }
                }
                KeyCode::Esc => {
                    self.scheduling = None;
                    self.legacy_recovery_schedule = None;
                    self.schedule_target = None;
                }
                KeyCode::Backspace => {
                    dt_input.pop();
                }
                KeyCode::Char(c) => dt_input.push(c),
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if let Some((id, action)) = &self.confirming_action {
            match k.code {
                KeyCode::Enter => {
                    let id = *id;
                    let action = *action;
                    self.confirming_action = None;
                    let from_detail = self.detail.is_some();
                    if action == "post" {
                        self.post_now(id)?;
                        if from_detail {
                            self.detail = None; // conteúdo mudou de status; reabre na lista
                        }
                    } else if action == "activate" || action == "published" {
                        let result = if action == "activate" {
                            crate::db::activate_schedule(id)
                        } else {
                            crate::db::reconcile_published(id, None)
                        };
                        match result {
                            Ok(()) => {
                                let message = if action == "activate" {
                                    "agendamento ativado"
                                } else {
                                    "publicação confirmada localmente"
                                };
                                super::toast_set(&mut self.toast, format!("#{id} · {message}"));
                            }
                            Err(e) => super::toast_set(&mut self.toast, e.to_string()),
                        }
                        self.reload()?;
                    } else if action == "release" {
                        // Reconciliação: libera uma reserva abandonada usando o
                        // status anterior persistido no banco, sem republicar.
                        match crate::db::reconcile_publish(id) {
                            Ok(previous) => super::toast_set(
                                &mut self.toast,
                                format!("#{id} liberado para {previous}"),
                            ),
                            Err(e) => super::toast_set(&mut self.toast, e.to_string()),
                        }
                        if from_detail {
                            self.detail = None;
                        }
                        self.reload()?;
                    } else if action == "release_draft" || action == "release_scheduled" {
                        if action == "release_scheduled" {
                            self.legacy_recovery_schedule = Some(id);
                            self.scheduling = Some(String::new());
                        } else {
                            match crate::db::recover_legacy_publish(id, PostStatus::Draft, None) {
                                Ok(previous) => super::toast_set(
                                    &mut self.toast,
                                    format!("#{id} recuperado como {previous}"),
                                ),
                                Err(e) => super::toast_set(&mut self.toast, e.to_string()),
                            }
                            if from_detail {
                                self.detail = None;
                            }
                            self.reload()?;
                        }
                    } else {
                        let result = if action == "delete_draft" {
                            crate::db::delete_draft(id)
                        } else {
                            crate::db::delete_post(id)
                        };
                        match result {
                            Ok(()) => {
                                self.detail = None;
                                let kind = if action == "delete_draft" {
                                    "Rascunho"
                                } else {
                                    "Post"
                                };
                                super::toast_set(&mut self.toast, format!("{kind} #{id} excluído"));
                            }
                            Err(e) => super::toast_set(&mut self.toast, e.to_string()),
                        }
                        self.reload()?;
                    }
                }
                KeyCode::Char('d') if *action == "release" => {
                    self.confirming_action = Some((*id, "release_draft"));
                }
                KeyCode::Char('s') if *action == "release" => {
                    self.confirming_action = Some((*id, "release_scheduled"));
                }
                _ => self.confirming_action = None,
            }
            return Ok(Flow::Continue);
        }
        let target = self
            .detail
            .as_ref()
            .map(|p| p.id)
            .or_else(|| self.selected_id());
        if self
            .pending
            .as_ref()
            .is_some_and(|(id, _)| Some(*id) == target)
            && matches!(
                k.code,
                KeyCode::Char('u' | 'v' | 'd' | 'D' | 'e' | 's' | 'p' | 'a')
            )
        {
            super::toast_set(&mut self.toast, "Envio em andamento");
            return Ok(Flow::Continue);
        }
        if self.detail.is_some() {
            if self.content_scroll.handle(k.code) {
                return Ok(Flow::Continue);
            }
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.detail = None,
                KeyCode::Char('d' | 'D') => {
                    if let Some(draft) = self
                        .detail
                        .as_ref()
                        .filter(|p| p.status == PostStatus::Draft)
                    {
                        self.confirming_action = Some((draft.id, "delete_draft"));
                    }
                }
                KeyCode::Char('p') => {
                    if let Some(d) = self.detail.clone() {
                        if d.status.is_open() {
                            self.confirming_action = Some((d.id, "post"));
                        } else {
                            super::toast_set(
                                &mut self.toast,
                                "post já publicado — não pode publicar de novo",
                            );
                        }
                    }
                }
                KeyCode::Char('e') => {
                    if let Some(d) = self.detail.clone() {
                        if d.status.is_open() {
                            self.editor = Some((d.id, d.content.clone()));
                            self.content_scroll.follow_end();
                            self.detail = None;
                        } else {
                            super::toast_set(
                                &mut self.toast,
                                "post publicado não pode ser editado",
                            );
                        }
                    }
                }
                KeyCode::Char('u') => {
                    if let Some(d) = self.detail.clone() {
                        if d.status == PostStatus::Publishing {
                            self.confirming_action = Some((d.id, "release"));
                        } else {
                            super::toast_set(
                                &mut self.toast,
                                "só posts com publicação incerta podem ser liberados",
                            );
                        }
                    }
                }
                KeyCode::Char('c') => {
                    if let Some(d) = self.detail.clone() {
                        if super::copy_to_clipboard(&d.content) {
                            super::toast_set(
                                &mut self.toast,
                                format!(
                                    "post #{0} copiado ({1} chars)",
                                    d.id,
                                    crate::models::count_chars(&d.content)
                                ),
                            );
                        } else {
                            super::toast_set(&mut self.toast, "sem clipboard disponível");
                        }
                    }
                }
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(Flow::Back),
            KeyCode::Tab | KeyCode::Right => {
                self.filter = match self.filter {
                    Filter::Ready => Filter::Scheduled,
                    Filter::Scheduled => Filter::Posted,
                    Filter::Posted => Filter::Ready,
                };
                self.reload()?;
            }
            KeyCode::Left => {
                self.filter = match self.filter {
                    Filter::Ready => Filter::Posted,
                    Filter::Scheduled => Filter::Ready,
                    Filter::Posted => Filter::Scheduled,
                };
                self.reload()?;
            }
            KeyCode::Down => {
                let n = self.posts.len();
                if n > 0 {
                    let i = (self.list.selected().unwrap_or(0) + 1).min(n - 1);
                    self.list.select(Some(i));
                }
            }
            KeyCode::Up => {
                let i = self.list.selected().unwrap_or(0).saturating_sub(1);
                self.list.select(Some(i));
            }
            KeyCode::Enter => {
                self.detail = self
                    .list
                    .selected()
                    .and_then(|i| self.posts.get(i))
                    .cloned();
                self.content_scroll = TextScroll::default();
            }
            KeyCode::Char('p') => {
                if let Some(p) = self.selected_post() {
                    if p.status.is_open() {
                        self.confirming_action = Some((p.id, "post"));
                    } else {
                        super::toast_set(
                            &mut self.toast,
                            "post já publicado — não pode publicar de novo",
                        );
                    }
                }
            }
            KeyCode::Char('s') => {
                if let Some(p) = self.selected_post() {
                    if p.status.is_open() {
                        self.schedule_target = Some(p.id);
                        self.scheduling = Some(String::new());
                    } else {
                        super::toast_set(
                            &mut self.toast,
                            "post já publicado — não pode ser agendado",
                        );
                    }
                }
            }
            KeyCode::Char('e') => {
                if let Some(p) = self.selected_post() {
                    if p.status.is_open() {
                        self.editor = Some((p.id, p.content.clone()));
                        self.content_scroll.follow_end();
                    } else {
                        super::toast_set(&mut self.toast, "post publicado não pode ser editado");
                    }
                }
            }
            KeyCode::Char('a') => {
                if let Some(p) = self
                    .selected_post()
                    .filter(|p| p.status == PostStatus::Scheduled && !p.schedule_active)
                {
                    self.confirming_action = Some((p.id, "activate"));
                }
            }
            KeyCode::Char('v') => {
                if let Some(p) = self
                    .selected_post()
                    .filter(|p| p.status == PostStatus::Publishing)
                {
                    self.confirming_action = Some((p.id, "published"));
                }
            }
            KeyCode::Char('d' | 'D') => {
                if let Some(post) = self.list.selected().and_then(|i| self.posts.get(i)) {
                    match post.status {
                        PostStatus::Draft => {
                            self.confirming_action = Some((post.id, "delete_draft"))
                        }
                        PostStatus::Publishing => super::toast_set(
                            &mut self.toast,
                            "Confira o envio reservado antes de excluir",
                        ),
                        _ => self.confirming_action = Some((post.id, "delete")),
                    }
                }
            }
            KeyCode::Char('u') => {
                if let Some(p) = self.selected_post() {
                    if p.status == PostStatus::Publishing {
                        self.confirming_action = Some((p.id, "release"));
                    } else if p.status.can_revert() {
                        match crate::db::revert_to_draft(p.id) {
                            Ok(()) => {
                                super::toast_set(
                                    &mut self.toast,
                                    format!("#{} voltou para rascunho", p.id),
                                );
                                self.reload()?;
                            }
                            Err(e) => super::toast_set(&mut self.toast, e.to_string()),
                        }
                    } else {
                        super::toast_set(
                            &mut self.toast,
                            "só posts agendados voltam para rascunho",
                        );
                    }
                }
            }
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn selected_id(&self) -> Option<i64> {
        self.list
            .selected()
            .and_then(|i| self.posts.get(i))
            .map(|p| p.id)
    }

    fn selected_post(&self) -> Option<Post> {
        self.list
            .selected()
            .and_then(|i| self.posts.get(i))
            .cloned()
    }

    fn reload(&mut self) -> Result<()> {
        let statuses: &[PostStatus] = match self.filter {
            // Publicações com resultado incerto ficam visíveis aqui para o
            // usuário perceber que o post está reservado (não some da TUI).
            Filter::Ready => &[PostStatus::Draft, PostStatus::Publishing],
            Filter::Scheduled => &[PostStatus::Scheduled, PostStatus::Publishing],
            Filter::Posted => &[PostStatus::Posted],
        };
        let selected = self.selected_id();
        self.posts = crate::db::list_posts(statuses)?;
        if self.filter == Filter::Scheduled {
            self.last_run = crate::db::last_scheduler_run()?;
            self.posts
                .sort_by_key(|p| (p.status != PostStatus::Publishing, p.scheduled_at, p.id));
        }
        self.refreshed = std::time::Instant::now();
        if self.posts.is_empty() {
            self.list.select(None);
        } else {
            let i = self
                .posts
                .iter()
                .position(|p| Some(p.id) == selected)
                .unwrap_or_else(|| self.list.selected().unwrap_or(0).min(self.posts.len() - 1));
            self.list.select(Some(i));
        }
        Ok(())
    }

    fn post_now(&mut self, id: i64) -> Result<()> {
        let cfg = self.cfg.clone();
        self.publish(id, move |content| {
            crate::publishing::send_to_linkedin(&cfg, content)
        })
    }

    fn publish(
        &mut self,
        id: i64,
        send: impl FnOnce(&str) -> Result<String, crate::linkedin::PublishError> + Send + 'static,
    ) -> Result<()> {
        if self.pending.is_some() {
            super::toast_set(&mut self.toast, "Aguarde a conclusão do envio atual");
            return Ok(());
        }
        #[cfg(test)]
        let dir = crate::db::data_dir()?;
        let worker = std::thread::Builder::new()
            .name("publicar".into())
            .spawn(move || {
                #[cfg(test)]
                crate::db::replace_test_data_dir(Some(dir));
                crate::publishing::publish(id, None, send)
            })?;
        self.pending = Some((id, worker));
        Ok(())
    }

    fn poll_publication(&mut self) -> Result<()> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
        {
            self.finish_publication()?;
        }
        Ok(())
    }

    fn finish_publication(&mut self) -> Result<()> {
        let Some((id, worker)) = self.pending.take() else {
            return Ok(());
        };
        let result = worker.join().unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "Envio #{id} interrompido. Confira o LinkedIn antes de conciliar"
            ))
        });
        let message = match result {
            Ok(true) => format!("post #{id} publicado!"),
            Ok(false) => "post indisponível para publicação".into(),
            Err(error) => {
                crate::log::error(&format!("{error:#}"));
                format!("{error:#}")
            }
        };
        super::toast_set(&mut self.toast, message);
        self.reload()
    }

    fn do_schedule(&mut self, id: i64, input: &str) -> Result<()> {
        let Some(dt) = parse_schedule_input(input) else {
            super::toast_set(
                &mut self.toast,
                "data ou hora local inválida ou ambígua; use AAAA-MM-DD HH:MM",
            );
            return Ok(());
        };
        let local = dt.with_timezone(&Local).format("%d/%m/%Y %H:%M %z");
        let message = match crate::db::schedule_post(id, dt) {
            Ok(()) => {
                crate::log::info(&format!(
                    "post #{id} agendado para {local}; envio via run-due"
                ));
                format!("post #{id} agendado para {local} · requer run-due")
            }
            Err(error) => {
                crate::log::error(&format!("falha ao agendar post #{id}: {error:#}"));
                error.to_string()
            }
        };
        super::toast_set(&mut self.toast, message);
        self.reload()?;
        Ok(())
    }

    fn recover_legacy_schedule(&mut self, id: i64, input: &str) -> Result<()> {
        let Some(dt) = parse_schedule_input(input) else {
            super::toast_set(
                &mut self.toast,
                "data ou hora local inválida ou ambígua; use AAAA-MM-DD HH:MM",
            );
            return Ok(());
        };
        if dt <= Utc::now() {
            super::toast_set(&mut self.toast, "escolha um horário futuro");
            return Ok(());
        }
        match crate::db::recover_legacy_publish(id, PostStatus::Scheduled, Some(dt)) {
            Ok(previous) => {
                super::toast_set(&mut self.toast, format!("#{id} recuperado como {previous}"));
                self.detail = None;
            }
            Err(e) => super::toast_set(&mut self.toast, e.to_string()),
        }
        self.reload()?;
        Ok(())
    }

    pub fn render(&mut self, f: &mut ratatui::Frame) -> Option<super::CursorPos> {
        let mut cursor = None;
        let area = f.area();
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(if self.filter == Filter::Scheduled {
                2
            } else {
                0
            }),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

        f.render_widget(
            Tabs::new(FILTER_TABS)
                .select(self.filter as usize)
                .highlight_style(Style::default().fg(THEME).add_modifier(Modifier::BOLD)),
            chunks[0],
        );

        let title = match self.filter {
            Filter::Ready => "Rascunhos prontos",
            Filter::Scheduled => "Agendados · envio via run-due",
            Filter::Posted => "Postados",
        };
        let items: Vec<ListItem> = self
            .posts
            .iter()
            .map(|p| {
                use ratatui::text::Span;
                let first = p
                    .content
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(56)
                    .collect::<String>();
                let status_tag = match p.status {
                    _ if self.pending.as_ref().is_some_and(|(id, _)| *id == p.id) => {
                        Span::styled("[enviando…]", Style::default().fg(THEME))
                    }

                    PostStatus::Scheduled => Span::styled(
                        if p.schedule_active {
                            "[agendada]"
                        } else {
                            "[só local]"
                        },
                        Style::default().fg(super::POSITIVE),
                    ),
                    PostStatus::Posted => Span::styled(
                        format!("{:<9}", "[postado]"),
                        Style::default().fg(super::ACCENT),
                    ),
                    PostStatus::Publishing => {
                        Span::styled("[conferir]", Style::default().fg(FOCUS))
                    }
                    PostStatus::Draft => {
                        Span::styled(format!("{:<9}", "[rascunho]"), Style::default().fg(FOCUS))
                    }
                };
                let (meta, meta_style) = post_meta(p)
                    .unwrap_or_else(|| (String::new(), Style::default().fg(Color::Reset)));
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{:<4}", format!("#{}", p.id)),
                        Style::default().fg(THEME).add_modifier(Modifier::BOLD),
                    ),
                    status_tag,
                    Span::styled(format!(" {:<44}", first), Style::default().fg(Color::Reset)),
                    Span::styled(meta, meta_style),
                ]))
            })
            .collect();
        f.render_stateful_widget(
            List::new(items)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" {title} ")),
                )
                .highlight_style(Style::default().bg(THEME).fg(Color::Black)),
            chunks[2],
            &mut self.list,
        );
        if self.filter == Filter::Scheduled {
            let last = self
                .last_run
                .map(|dt| dt.with_timezone(&Local).format("%d/%m %H:%M").to_string())
                .unwrap_or_else(|| "sem registro".into());
            let now = Utc::now();
            let due = self
                .posts
                .iter()
                .filter(|p| {
                    p.status == PostStatus::Scheduled
                        && p.schedule_active
                        && p.scheduled_at.is_some_and(|at| at <= now)
                })
                .count();
            f.render_widget(
                Paragraph::new(format!(
                    "Último início de run-due · {last}\n{due} envio(s) ativo(s) vencido(s)"
                )),
                chunks[1],
            );
        }
        let selected = self.list.selected().and_then(|i| self.posts.get(i));
        let hint = if let Some((id, _)) = &self.pending {
            format!("Enviando #{id}…")
        } else {
            match selected {
                Some(p) if p.status == PostStatus::Publishing => {
                    "Confira no LinkedIn · V confirmar publicado · U recuperar".into()
                }
                Some(p) if p.status == PostStatus::Scheduled && !p.schedule_active => {
                    "Só local · A ativar agendamento".into()
                }
                _ => String::new(),
            }
        };
        f.render_widget(
            Paragraph::new(hint).style(Style::default().fg(THEME)),
            chunks[3],
        );
        let help = self
            .detail
            .as_ref()
            .map(|p| detail_help(p.status))
            .unwrap_or_else(|| list_help(self.filter));
        f.render_widget(Paragraph::new(help), chunks[4]);

        if let Some(post) = self.detail.clone() {
            self.render_detail(f, &post);
        } else if let Some((id, text)) = self.editor.clone() {
            cursor = self.render_editor_raw(f, id, &text);
        }
        if self.detail.is_some() {
            cursor = None;
        }

        // modais sempre por cima do detalhe/editor
        if let Some(input) = &self.scheduling {
            let caret = if super::blink_on() { "│" } else { "" };
            let prompt = format!(
                "AAAA-MM-DD HH:MM · hora local agora {}",
                Local::now().format("%H:%M %Z")
            );
            let input_line = format!("{input}{caret}");
            let rect = modal_rect(area, &[&prompt, &input_line], 52);
            let block = Block::default()
                .borders(Borders::ALL)
                .title(" agendar ")
                .style(Style::default().fg(FOCUS));
            let inner = block.inner(rect);
            f.render_widget(Clear, rect);
            f.render_widget(block, rect);
            f.render_widget(
                Paragraph::new(vec![Line::from(prompt.as_str()), Line::from(input_line)])
                    .wrap(Wrap { trim: false }),
                inner,
            );
            let (dy, dx) = super::wrapped_end(input, inner.width as usize);
            cursor = Some((
                inner.x + (dx as u16).min(inner.width.saturating_sub(1)),
                inner.y + modal_line_rows(&prompt, inner.width as usize) as u16 + dy as u16,
            ));
        }
        if let Some((id, action)) = &self.confirming_action {
            let msg = match *action {
                "post" => format!(
                    "# publicar o post #{id} no LinkedIn agora? (Enter: sim · qualquer: não)"
                ),
                "activate" => format!(
                    "Ativar agendamento #{id}? Se já venceu, o próximo run-due poderá enviar. Enter confirma."
                ),
                "published" => format!(
                    "Você confirmou a publicação de #{id} no LinkedIn e o envio anterior terminou? Enter marca como publicado localmente."
                ),
                "release" => format!(
                    "# #{id}: se já publicado, use reconcile-published {id}. Libere só após verificar o LinkedIn e encerrar o envio anterior. Enter: restaurar · D/S: destino legado"
                ),
                "release_draft" => format!(
                    "# recuperar #{id} como rascunho? Verifique o LinkedIn; pode duplicar se envio antigo retomar. Enter: sim · outra: cancelar"
                ),
                "release_scheduled" => format!(
                    "# recuperar #{id} como agendado? Verifique o LinkedIn; pode duplicar se envio antigo retomar. Enter: informar data · outra: cancelar"
                ),
                "delete_draft" => super::draft_delete_prompt(*id),
                _ => format!("# apagar o post #{id}? (Enter: sim · qualquer: não)"),
            };
            super::render_confirmation(f, &msg);
        }
        if self.editor_confirm {
            let msg_1 = "Alterações não salvas — o que fazer?";
            let msg_2 = "S: salvar alterações   ·   N: descartar   ·   Esc: continuar editando";
            let rect = modal_rect(area, &[msg_1, msg_2], 64);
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
                ])
                .wrap(Wrap { trim: true }),
                inner,
            );
            cursor = None;
        }
        cursor
    }

    fn render_detail(&mut self, f: &mut ratatui::Frame, post: &Post) {
        let area = f.area();
        let rect = super::centered(
            area,
            area.width.saturating_sub(10),
            area.height.saturating_sub(6),
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" post ##{} · {} ", post.id, post.status))
            .style(Style::default().fg(THEME).add_modifier(Modifier::BOLD));
        let inner = block.inner(rect);
        f.render_widget(Clear, rect);
        f.render_widget(block, rect);
        self.content_scroll
            .render(f, wrapped_paragraph(post.content.as_str()), inner);
    }

    fn render_editor_raw(
        &mut self,
        f: &mut ratatui::Frame,
        id: i64,
        text: &str,
    ) -> Option<super::CursorPos> {
        let area = f.area();
        let rect = super::centered(
            area,
            area.width.saturating_sub(10),
            area.height.saturating_sub(6),
        );
        let send_count = crate::models::count_chars(&crate::linkedin::normalize_commentary(text));
        let warning = if send_count > crate::linkedin::MAX_COMMENTARY_CHARS {
            " · envio acima do limite"
        } else {
            ""
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(
                " post #{id} · {}/{} meta · {}/{} envio{} ",
                crate::models::count_chars(text),
                crate::ai::MAX_POST_CHARS,
                send_count,
                crate::linkedin::MAX_COMMENTARY_CHARS,
                warning,
            ))
            .title_bottom(" ↑/↓ · PgUp/PgDn: rolar · Enter: nova linha · Esc: salvar/descartar ")
            .style(Style::default().fg(FOCUS).add_modifier(Modifier::BOLD));
        let inner = block.inner(rect);
        f.render_widget(Clear, rect);
        f.render_widget(block, rect);
        let caret = if super::blink_on() { "│" } else { " " };
        self.content_scroll
            .render(f, wrapped_paragraph(format!("{text}{caret}")), inner);
        let (dy, dx) = super::wrapped_end(text, inner.width as usize);
        Some((
            inner.x + (dx as u16).min(inner.width.saturating_sub(1)),
            inner.y + (dy as u16).min(inner.height.saturating_sub(1)),
        ))
    }
}

fn parse_schedule_input(input: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(input.trim(), "%Y-%m-%d %H:%M")
        .ok()
        .and_then(|ndt| Local.from_local_datetime(&ndt).single())
        .map(|dt| dt.with_timezone(&Utc))
}

/// Data exibida na lista: publicados mostram a data real de publicação;
/// agendados mostram a data agendada. A data agendada nunca se sobrepõe à real.
fn post_meta(post: &Post) -> Option<(String, Style)> {
    let fmt = |d: &DateTime<Utc>| d.with_timezone(&Local).format("%d/%m %H:%M").to_string();
    match post.status {
        PostStatus::Posted => post
            .posted_at
            .as_ref()
            .map(|d| (format!(" ✓ {}", fmt(d)), Style::default().fg(super::ACCENT))),
        PostStatus::Scheduled => post.scheduled_at.as_ref().map(|d| {
            (
                format!(" → {}", fmt(d)),
                Style::default().fg(super::POSITIVE),
            )
        }),
        PostStatus::Publishing => post
            .publish_attempt_at
            .as_ref()
            .map(|d| (format!(" ⟳ {}", fmt(d)), Style::default().fg(FOCUS))),
        PostStatus::Draft => None,
    }
}

fn list_help(filter: Filter) -> String {
    match filter {
        Filter::Ready => super::help_line(&[
            ("↑/↓", "navegar"),
            ("Enter", "detalhar (C copia)"),
            ("P", "postar"),
            ("S", "agendar"),
            ("E", "editar"),
            ("D", "excluir"),
            ("Tab", "filtro"),
        ]),
        Filter::Scheduled => super::help_line(&[
            ("↑/↓", "navegar"),
            ("Enter", "detalhar (C copia)"),
            ("P", "postar"),
            ("S", "reagendar"),
            ("E", "editar"),
            ("D", "excluir"),
            ("U", "voltar p/ rascunho"),
            ("Tab", "filtro"),
        ]),
        Filter::Posted => super::help_line(&[
            ("↑/↓", "navegar"),
            ("Enter", "detalhar (C copia)"),
            ("D", "excluir"),
            ("Tab", "filtro"),
        ]),
    }
}

fn detail_help(status: PostStatus) -> String {
    let actions = match status {
        PostStatus::Posted => super::help_line(&[("C", "copiar"), ("Esc", "fechar detalhe")]),
        PostStatus::Publishing => super::help_line(&[
            ("C", "copiar"),
            ("U", "liberar reserva"),
            ("Esc", "fechar detalhe"),
        ]),
        PostStatus::Draft => super::help_line(&[
            ("C", "copiar"),
            ("P", "postar"),
            ("E", "editar"),
            ("D", "excluir"),
            ("Esc", "fechar detalhe"),
        ]),
        _ => super::help_line(&[
            ("C", "copiar"),
            ("P", "postar"),
            ("E", "editar"),
            ("Esc", "fechar detalhe"),
        ]),
    };
    format!("↑/↓ · PgUp/PgDn: rolar  ·  {actions}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::db::test_support::TestDb;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Rect;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn detail_and_editor_scroll_wrapped_post() {
        use ratatui::{Terminal, backend::TestBackend};

        let _db = TestDb::new("post_scroll");
        db::insert_post(&format!("INÍCIO {} FINAL", "texto ".repeat(50))).unwrap();
        let mut app = PostApp::new().unwrap();
        let mut terminal = Terminal::new(TestBackend::new(40, 15)).unwrap();
        let mut screen = |app: &mut PostApp| {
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

        app.handle_event(key(KeyCode::Enter)).unwrap();
        screen(&mut app);
        app.handle_event(key(KeyCode::End)).unwrap();
        assert!(screen(&mut app).contains("FINAL"));
        app.handle_event(key(KeyCode::Char('e'))).unwrap();
        assert!(screen(&mut app).contains("FINAL"));
        app.handle_event(key(KeyCode::Home)).unwrap();
        assert!(!screen(&mut app).contains("FINAL"));
        app.handle_event(key(KeyCode::Char('!'))).unwrap();
        assert!(screen(&mut app).contains("FINAL!"));
    }

    #[test]
    fn modal_rect_fits_small_terminal_and_wraps_content() {
        let area = Rect::new(0, 0, 24, 8);
        let msg = "texto comprido para validar a quebra do modal em terminais estreitos";
        let rect = modal_rect(area, &[msg], 64);
        assert!(rect.width <= area.width);
        assert!(rect.height <= area.height);
        assert!(rect.width >= 3);
        assert!(rect.height > 3);
    }

    #[test]
    fn editor_counts_unicode_characters_instead_of_utf8_bytes() {
        let _db = TestDb::new("post_editor_unicode");
        let id = db::insert_post("rascunho").unwrap();
        let mut app = PostApp::new().unwrap();
        app.editor = Some((id, "é".repeat(3000)));
        app.handle_event(key(KeyCode::Enter)).unwrap();
        app.handle_event(key(KeyCode::Char('🙂'))).unwrap();
        assert_eq!(
            crate::models::count_chars(&app.editor.as_ref().unwrap().1),
            3002
        );
        app.handle_event(key(KeyCode::Backspace)).unwrap();
        app.handle_event(key(KeyCode::Backspace)).unwrap();
        let (_, content) = app.editor.as_ref().unwrap();
        assert_eq!(crate::models::count_chars(content), 3000);
    }

    fn publish(id: i64, external_id: &str) {
        let attempt = db::reserve_for_publish(id, None).unwrap().expect("reserva");
        db::confirm_published(id, &attempt.token, external_id).unwrap();
    }

    fn posted_post(id: i64) -> Post {
        Post {
            id,
            content: "publicado".into(),
            status: PostStatus::Posted,
            schedule_active: false,
            scheduled_at: Some(Utc::now() - chrono::Duration::hours(1)),
            posted_at: Some(Utc::now()),
            linkedin_post_id: Some("urn:li:share:1".into()),
            publish_attempt_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn posted_meta_prefers_posted_date_over_scheduled() {
        let post = posted_post(1);
        let (meta, _) = post_meta(&post).expect("deve mostrar data");
        assert!(
            meta.starts_with(" ✓"),
            "esperava data real de publicação: {meta}"
        );
        assert!(!meta.contains('→'));
    }

    #[test]
    fn posted_shortcuts_are_restricted() {
        let _db = TestDb::new("post_posted_shortcuts");

        let id = db::insert_post("publicado").unwrap();
        db::schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        publish(id, "urn:li:share:9");

        let mut app = PostApp::new().unwrap();
        app.filter = Filter::Posted;
        app.reload().unwrap();
        app.list.select(Some(0));

        for c in ['p', 's', 'e', 'u'] {
            app.handle_event(key(KeyCode::Char(c))).unwrap();
            assert!(app.confirming_action.is_none(), "{c} abriu confirmação");
            assert!(app.scheduling.is_none(), "{c} abriu agendamento");
            assert!(app.editor.is_none(), "{c} abriu editor");
        }

        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Posted);
        assert!(post.scheduled_at.is_none());
    }

    #[test]
    fn posted_detail_shortcuts_are_restricted() {
        let _db = TestDb::new("post_posted_detail");

        let id = db::insert_post("publicado").unwrap();
        publish(id, "urn:li:share:3");

        let mut app = PostApp::new().unwrap();
        app.filter = Filter::Posted;
        app.reload().unwrap();
        app.list.select(Some(0));

        app.handle_event(key(KeyCode::Enter)).unwrap();
        assert!(app.detail.is_some());

        for c in ['p', 'e'] {
            app.handle_event(key(KeyCode::Char(c))).unwrap();
            assert!(app.confirming_action.is_none(), "{c} abriu confirmação");
            assert!(app.editor.is_none(), "{c} abriu editor");
            assert!(app.detail.is_some(), "{c} fechou o detalhe");
        }
    }

    #[test]
    fn scheduled_shortcuts_revert_to_draft() {
        let _db = TestDb::new("post_scheduled_shortcuts");

        let id = db::insert_post("agendado").unwrap();
        db::schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();

        let mut app = PostApp::new().unwrap();
        app.filter = Filter::Scheduled;
        app.reload().unwrap();
        app.list.select(Some(0));

        app.handle_event(key(KeyCode::Char('u'))).unwrap();

        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Draft);
        assert!(post.scheduled_at.is_none());
    }

    #[test]
    fn draft_deletion_from_list_and_detail_requires_confirmation() {
        let _db = TestDb::new("post_delete_draft");
        let older = db::insert_post("rascunho anterior").unwrap();
        let newer = db::insert_post("rascunho recente").unwrap();
        let mut app = PostApp::new().unwrap();
        assert_eq!(app.selected_id(), Some(newer));
        app.handle_event(key(KeyCode::Char('d'))).unwrap();
        app.handle_event(key(KeyCode::Esc)).unwrap();
        assert!(db::get_post(newer).unwrap().is_some());

        app.handle_event(key(KeyCode::Enter)).unwrap();
        app.handle_event(key(KeyCode::Char('D'))).unwrap();
        app.handle_event(key(KeyCode::Enter)).unwrap();
        assert!(db::get_post(newer).unwrap().is_none());
        assert!(app.detail.is_none());
        assert_eq!(app.selected_id(), Some(older));

        app.handle_event(key(KeyCode::Char('d'))).unwrap();
        app.handle_event(key(KeyCode::Enter)).unwrap();
        assert!(db::get_post(older).unwrap().is_none());
        assert_eq!(app.selected_id(), None);
    }

    #[test]
    fn draft_shortcuts_open_expected_flows() {
        let _db = TestDb::new("post_draft_shortcuts");

        let id = db::insert_post("rascunho").unwrap();

        let mut app = PostApp::new().unwrap();
        app.filter = Filter::Ready;
        app.reload().unwrap();
        app.list.select(Some(0));

        app.handle_event(key(KeyCode::Char('p'))).unwrap();
        assert_eq!(app.confirming_action, Some((id, "post")));
        app.confirming_action = None;

        app.handle_event(key(KeyCode::Char('s'))).unwrap();
        assert!(app.scheduling.is_some());
        app.scheduling = None;

        app.handle_event(key(KeyCode::Char('e'))).unwrap();
        assert!(app.editor.as_ref().is_some_and(|(eid, _)| *eid == id));
    }

    #[test]
    fn editor_is_preserved_when_save_fails() {
        let _db = TestDb::new("post_editor_failure");

        let id = db::insert_post("rascunho").unwrap();
        // reserva torna o post não editável, forçando falha no UPDATE
        assert!(db::reserve_for_publish(id, None).unwrap().is_some());

        let mut app = PostApp::new().unwrap();
        app.editor = Some((id, "texto que não pode ser perdido".into()));
        app.editor_confirm = true;

        app.handle_event(key(KeyCode::Char('s'))).unwrap();

        let (eid, text) = app.editor.clone().expect("editor deve continuar aberto");
        assert_eq!(eid, id);
        assert_eq!(text, "texto que não pode ser perdido");
        assert!(!app.editor_confirm);
    }

    #[test]
    fn stale_tui_does_not_publish_reserved_post() {
        let _db = TestDb::new("post_stale");

        let id = db::insert_post("rascunho").unwrap();
        let mut app = PostApp::new().unwrap();
        app.filter = Filter::Ready;
        app.reload().unwrap();
        app.list.select(Some(0));

        // outra instância reserva o post antes desta confirmar
        assert!(db::reserve_for_publish(id, None).unwrap().is_some());

        let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sent = called.clone();
        app.publish(id, move |_| {
            sent.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok("urn:li:share:dup".into())
        })
        .unwrap();

        app.finish_publication().unwrap();
        assert!(
            !called.load(std::sync::atomic::Ordering::SeqCst),
            "não deve chamar a API quando a reserva falhou"
        );
        assert_eq!(
            db::get_post(id).unwrap().unwrap().status,
            PostStatus::Publishing
        );
    }

    #[test]
    fn publishing_post_can_be_reconciled_back_to_previous_status() {
        let _db = TestDb::new("post_reconcile");

        let id = db::insert_post("em voo").unwrap();
        db::schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        // tentativa de resultado incerto: post fica reservado em `publishing`
        assert_eq!(
            db::reserve_for_publish(id, None)
                .unwrap()
                .map(|attempt| attempt.previous),
            Some(PostStatus::Scheduled)
        );
        // envelhece a tentativa para permitir a reconciliação manual
        let conn = db::connect().unwrap();
        conn.execute(
            "UPDATE posts SET publish_attempt_at = ?1 WHERE id = ?2",
            rusqlite::params![
                (Utc::now() - chrono::Duration::minutes(10)).to_rfc3339(),
                id
            ],
        )
        .unwrap();

        let mut app = PostApp::new().unwrap();
        app.filter = Filter::Ready;
        app.reload().unwrap();
        app.list.select(Some(0));

        app.handle_event(key(KeyCode::Char('u'))).unwrap();
        assert_eq!(app.confirming_action, Some((id, "release")));

        app.handle_event(key(KeyCode::Enter)).unwrap();

        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Scheduled);
        assert_eq!(post.publish_attempt_at, None);
        assert!(!post.schedule_active);
    }

    #[test]
    fn pending_send_allows_navigation_and_keeps_reservation_until_done() {
        let _db = TestDb::new("post_background");
        let id = db::insert_post("Publicar").unwrap();
        let mut app = PostApp::new().unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        app.publish(id, move |_| {
            wait.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            Ok("urn:li:share:accepted".into())
        })
        .unwrap();
        assert!(matches!(
            app.handle_event(key(KeyCode::Esc)).unwrap(),
            Flow::Continue
        ));
        app.handle_event(key(KeyCode::Right)).unwrap();
        assert!(app.filter == Filter::Scheduled);
        app.poll_publication().unwrap();
        assert!(app.pending.is_some());
        release.send(()).unwrap();
        app.finish_publication().unwrap();
        assert_eq!(
            db::get_post(id).unwrap().unwrap().status,
            PostStatus::Posted
        );
        assert!(matches!(
            app.handle_event(key(KeyCode::Esc)).unwrap(),
            Flow::Back
        ));
    }

    #[test]
    fn agenda_reads_runner_and_requires_confirmation_to_activate() {
        let _db = TestDb::new("agenda_health");
        let id = db::insert_post("Agendado").unwrap();
        db::schedule_post(id, Utc::now() + chrono::Duration::days(1)).unwrap();
        db::connect()
            .unwrap()
            .execute("UPDATE posts SET schedule_active=0 WHERE id=?1", [id])
            .unwrap();
        let mut app = PostApp::with_filter(Filter::Scheduled).unwrap();
        assert!(app.last_run.is_none());
        db::record_scheduler_run(Utc::now()).unwrap();
        app.handle_event(key(KeyCode::Char('a'))).unwrap();
        assert!(!db::get_post(id).unwrap().unwrap().schedule_active);
        app.handle_event(key(KeyCode::Enter)).unwrap();
        assert!(db::get_post(id).unwrap().unwrap().schedule_active);
        assert!(app.last_run.is_some());
    }

    #[test]
    fn definitive_api_failure_restores_previous_status() {
        let _db = TestDb::new("post_definitive");

        let id = db::insert_post("conteúdo").unwrap();
        db::schedule_post(id, Utc::now() + chrono::Duration::hours(1)).unwrap();

        let mut app = PostApp::new().unwrap();
        app.publish(id, |_| {
            Err(crate::linkedin::PublishError::definitive("rejeitado"))
        })
        .unwrap();
        app.finish_publication().unwrap();

        let post = db::get_post(id).unwrap().unwrap();
        assert_eq!(post.status, PostStatus::Scheduled);
        assert!(post.scheduled_at.is_some());
    }

    #[test]
    fn linkedin_success_with_db_failure_warns_not_to_republish() {
        let _db = TestDb::new("post_success_db_fail");

        let id = db::insert_post("conteúdo").unwrap();
        let mut app = PostApp::new().unwrap();

        app.publish(id, |_| {
            // simula o banco local sumindo antes da confirmação (não é possível
            // excluir um post em `publishing`, então removemos o arquivo)
            std::fs::remove_file(db::db_path().unwrap()).unwrap();
            Ok("urn:li:share:1".into())
        })
        .unwrap();
        app.finish_publication().unwrap();

        assert!(
            app.toast
                .as_ref()
                .map(|(msg, _)| msg.contains("NÃO republique"))
                .unwrap_or(false),
            "deve avisar para não republicar"
        );
    }
}
