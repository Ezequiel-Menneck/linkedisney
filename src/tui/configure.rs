use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Block, Borders, Paragraph, Tabs},
};

use crate::{
    db,
    models::{Config, FACT, Fact, PREF, Profile},
};

use super::{FOCUS, Flow, THEME, TextScroll, wrapped_paragraph};

const TABS: [&str; 4] = ["Perfil", "IA", "LinkedIn", "Base"];

const PROFILE_FIELDS: [&str; 10] = [
    "nome",
    "cargo/título",
    "bio",
    "indústria",
    "público-alvo",
    "temas que domina",
    "tom de voz",
    "idioma",
    "preferências de voz",
    "objetivos",
];

const AI_FIELDS: [&str; 2] = ["base url", "modelo"];

const LI_FIELDS: [&str; 1] = ["author urn"];

pub struct ConfigureApp {
    profile: Profile,
    cfg: Config,
    tab: usize,
    field: usize,
    first_field: usize,
    field_scroll: TextScroll,
    editing: bool,
    /// aba Base: registros de conhecimento + estado de edição/lista
    facts: Vec<Fact>,
    fact_sel: usize,
    base_scroll: TextScroll,
    reveal_fact: bool,
    fact_edit: Option<(usize, bool)>, // (índice, editando temas?)
    fact_new: bool,
    status: String,
    pub(super) toast: super::ToastState,
    pub(super) blink: bool,
}

impl ConfigureApp {
    pub fn new() -> Result<Self> {
        Ok(Self {
            profile: db::load_profile()?,
            cfg: Config::from_env(),
            tab: 0,
            field: 0,
            first_field: 0,
            field_scroll: TextScroll::default(),
            editing: false,
            facts: db::list_facts()?,
            fact_sel: 0,
            base_scroll: TextScroll::default(),
            reveal_fact: true,
            fact_edit: None,
            fact_new: false,
            status: String::new(),
            toast: None,
            blink: true,
        })
    }

    pub fn run(mut self) -> Result<()> {
        let mut term = super::setup()?;
        let res = self.event_loop(&mut term);
        super::teardown(term);
        res?;
        println!("salvo em {}", db::db_path()?.display());
        Ok(())
    }

    pub(super) fn event_loop(
        &mut self,
        term: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    ) -> Result<Flow> {
        loop {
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
        if super::is_quit(&k) {
            self.save()?;
            return Ok(Flow::Exit);
        }
        let n_fields = self.fields_len();
        if self.editing {
            if self.field_scroll.handle(k.code) {
                return Ok(Flow::Continue);
            }
            match k.code {
                KeyCode::Esc => {
                    self.editing = false;
                    self.field_scroll = TextScroll::default();
                }
                KeyCode::Enter => {
                    self.editing = false;
                    self.field = (self.field + 1) % n_fields;
                    self.field_scroll = TextScroll::default();
                }
                KeyCode::Backspace => {
                    self.value_mut().pop();
                    self.field_scroll.follow_end();
                }
                KeyCode::Char(c)
                    if !k
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    self.value_mut().push(c);
                    self.field_scroll.follow_end();
                }
                KeyCode::Char('s')
                    if k.modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    self.save()?;
                    super::toast_set(&mut self.toast, "salvo!");
                }
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        if self.tab == 3 {
            return self.handle_base(k);
        }
        if matches!(
            k.code,
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End
        ) {
            self.field_scroll.handle(k.code);
            return Ok(Flow::Continue);
        }
        let previous_field = (self.tab, self.field);
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                self.save()?;
                return Ok(Flow::Back);
            }
            KeyCode::Char('s')
                if k.modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                self.save()?;
                super::toast_set(&mut self.toast, "salvo!");
            }
            KeyCode::Enter if self.tab == 0 => {
                self.editing = true;
                self.field_scroll.follow_end();
            }
            KeyCode::Tab | KeyCode::Right => {
                self.tab = (self.tab + 1) % TABS.len();
                self.field = 0;
            }
            KeyCode::Left => {
                self.tab = (self.tab + TABS.len() - 1) % TABS.len();
                self.field = 0;
            }
            KeyCode::Down => self.field = (self.field + 1) % n_fields,
            KeyCode::Up => self.field = (self.field + n_fields - 1) % n_fields,
            _ => {}
        }
        if (self.tab, self.field) != previous_field {
            self.field_scroll = TextScroll::default();
        }
        Ok(Flow::Continue)
    }

    /// Aba Base: navega lista de registros, adiciona/edita/exclui fatos e preferências.
    fn handle_base(&mut self, k: KeyEvent) -> Result<Flow> {
        let reading = matches!(
            k.code,
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End
        );
        if (reading || self.fact_edit.is_some()) && self.base_scroll.handle(k.code) {
            self.reveal_fact = false;
            return Ok(Flow::Continue);
        }
        self.reveal_fact = true;
        if let Some((idx, topics_mode)) = self.fact_edit {
            let fact = match self.facts.get_mut(idx) {
                Some(f) => f,
                None => {
                    self.fact_edit = None;
                    return Ok(Flow::Continue);
                }
            };
            let target = if topics_mode {
                &mut fact.topics
            } else {
                &mut fact.content
            };
            match k.code {
                KeyCode::Esc => {
                    if self.fact_new {
                        self.facts.remove(idx);
                        self.fact_sel = self.fact_sel.min(self.facts.len().saturating_sub(1));
                        self.fact_new = false;
                    }
                    self.fact_edit = None;
                }
                KeyCode::Enter => {
                    let fact = self.facts[idx].clone();
                    if self.fact_new {
                        let id = db::insert_fact(&fact.kind, &fact.content, &fact.topics)?;
                        self.facts[idx].id = id;
                        self.fact_new = false;
                        super::toast_set(&mut self.toast, "registro adicionado à base");
                    } else {
                        db::update_fact(fact.id, &fact.content, &fact.topics)?;
                        super::toast_set(&mut self.toast, "registro da base atualizado");
                    }
                    self.fact_edit = None;
                }
                KeyCode::Backspace => {
                    target.pop();
                }
                KeyCode::Char(c)
                    if !k
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    target.push(c);
                }
                _ => {}
            }
            return Ok(Flow::Continue);
        }
        let n = self.facts.len();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                self.save()?;
                return Ok(Flow::Back);
            }
            KeyCode::Char('a') => {
                self.facts.push(Fact {
                    id: 0,
                    kind: FACT.into(),
                    content: String::new(),
                    topics: String::new(),
                });
                self.fact_sel = self.facts.len() - 1;
                self.fact_edit = Some((self.fact_sel, false));
                self.fact_new = true;
            }
            KeyCode::Char('p') => {
                self.facts.push(Fact {
                    id: 0,
                    kind: PREF.into(),
                    content: String::new(),
                    topics: String::new(),
                });
                self.fact_sel = self.facts.len() - 1;
                self.fact_edit = Some((self.fact_sel, false));
                self.fact_new = true;
            }
            KeyCode::Char('t') if n > 0 => self.fact_edit = Some((self.fact_sel, true)),
            KeyCode::Char('d') if n > 0 => {
                let fact = self.facts.remove(self.fact_sel);
                if fact.id != 0 {
                    db::delete_fact(fact.id)?;
                }
                self.fact_sel = self.fact_sel.min(self.facts.len().saturating_sub(1));
                super::toast_set(&mut self.toast, "registro excluído da base");
            }
            KeyCode::Enter if n > 0 => self.fact_edit = Some((self.fact_sel, false)),
            KeyCode::Tab | KeyCode::Right => {
                self.tab = (self.tab + 1) % TABS.len();
                self.field = 0;
            }
            KeyCode::Left => {
                self.tab = (self.tab + TABS.len() - 1) % TABS.len();
                self.field = 0;
            }
            KeyCode::Down if n > 0 => self.fact_sel = (self.fact_sel + 1) % n,
            KeyCode::Up if n > 0 => self.fact_sel = (self.fact_sel + n - 1) % n,
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn fields_len(&self) -> usize {
        match self.tab {
            0 => PROFILE_FIELDS.len(),
            1 => AI_FIELDS.len(),
            _ => LI_FIELDS.len(),
        }
    }

    fn value_mut(&mut self) -> &mut String {
        match self.field {
            0 => &mut self.profile.name,
            1 => &mut self.profile.role,
            2 => &mut self.profile.bio,
            3 => &mut self.profile.industry,
            4 => &mut self.profile.audience,
            5 => &mut self.profile.topics,
            6 => &mut self.profile.tone,
            7 => &mut self.profile.language,
            8 => &mut self.profile.voice_prefs,
            _ => &mut self.profile.goals,
        }
    }

    fn value(&self) -> String {
        match self.tab {
            0 => match self.field {
                0 => self.profile.name.clone(),
                1 => self.profile.role.clone(),
                2 => self.profile.bio.clone(),
                3 => self.profile.industry.clone(),
                4 => self.profile.audience.clone(),
                5 => self.profile.topics.clone(),
                6 => self.profile.tone.clone(),
                7 => self.profile.language.clone(),
                8 => self.profile.voice_prefs.clone(),
                _ => self.profile.goals.clone(),
            },
            1 => match self.field {
                0 => self.cfg.ai_base_url.clone(),
                _ => self.cfg.ai_model.clone(),
            },
            _ => self.cfg.linkedin_author_urn.clone(),
        }
    }

    fn save(&self) -> Result<()> {
        db::save_profile(&self.profile)
    }

    pub fn render(&mut self, f: &mut ratatui::Frame) -> Option<super::CursorPos> {
        if self.tab == 3 {
            return self.render_base(f);
        }
        let mut cursor = None;
        let area = f.area();
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

        f.render_widget(
            Tabs::new(TABS)
                .select(self.tab)
                .highlight_style(Style::default().fg(THEME).add_modifier(Modifier::BOLD)),
            chunks[0],
        );

        let (names, values): (Vec<String>, Vec<String>) = {
            let names: Vec<String> = match self.tab {
                0 => PROFILE_FIELDS.iter().map(|s| (*s).to_string()).collect(),
                1 => AI_FIELDS.iter().map(|s| (*s).to_string()).collect(),
                _ => LI_FIELDS.iter().map(|s| (*s).to_string()).collect(),
            };
            let mut vals = Vec::new();
            let saved_field = self.field;
            for i in 0..names.len() {
                self.field = i;
                let v = self.value();
                vals.push(if self.editing && i == saved_field {
                    let caret = if super::blink_on() { "│" } else { "" };
                    format!("> {v}{caret}")
                } else {
                    v
                });
            }
            self.field = saved_field;
            (names, vals)
        };

        let visible = usize::from((chunks[1].height / 3).max(1)).min(names.len());
        self.first_field = self
            .first_field
            .clamp((self.field + 1).saturating_sub(visible), self.field)
            .min(names.len() - visible);
        for (row, i) in (self.first_field..self.first_field + visible).enumerate() {
            let name = &names[i];
            let val = &values[i];
            let field_area = Rect {
                y: chunks[1].y + row as u16 * 3,
                height: chunks[1].height.min(3),
                ..chunks[1]
            };
            let selected = i == self.field && self.editing;
            let title = format!(" {name} ");
            let block =
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .style(if i == self.field {
                        Style::default().fg(FOCUS).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Reset)
                    });
            let inner = block.inner(field_area);
            f.render_widget(block, field_area);
            if i == self.field {
                self.field_scroll
                    .render(f, wrapped_paragraph(val.as_str()), inner);
            } else {
                f.render_widget(wrapped_paragraph(val.as_str()), inner);
            }
            if selected {
                let content_len = val.chars().count();
                let (dy, dx) = super::wrapped_end(val, inner.width as usize);
                cursor = Some((
                    inner.x + (dx as u16).min(inner.width.saturating_sub(1)),
                    inner.y + (dy as u16).min(2),
                ));
                let _ = (content_len, cursor);
            }
        }

        let hint = match self.tab {
            0 => "informe aqui quem você é — a IA usa esses campos para gerar seus posts",
            1 => "configure a IA no .env",
            2 => "configure o LinkedIn no .env",
            _ => "",
        };
        let status = if self.status.is_empty() {
            hint.to_string()
        } else {
            self.status.clone()
        };
        let controls = if self.tab == 0 {
            super::help_line(&[
                ("←/→", "tab"),
                ("↑/↓", "campo"),
                ("PgUp/PgDn", "texto"),
                ("Enter", "editar"),
                ("Ctrl+S", "salvar"),
                ("Esc", "salvar e voltar"),
            ])
        } else {
            super::help_line(&[
                ("←/→", "tab"),
                ("↑/↓", "campo"),
                ("PgUp/PgDn", "texto"),
                ("Esc", "voltar"),
            ])
        };
        f.render_widget(Paragraph::new(format!("{controls}   {status}")), chunks[2]);
        cursor
    }
}

impl ConfigureApp {
    fn render_base(&mut self, f: &mut ratatui::Frame) -> Option<super::CursorPos> {
        let cursor: Option<super::CursorPos> = None;
        let area = f.area();
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

        f.render_widget(
            Tabs::new(TABS)
                .select(self.tab)
                .highlight_style(Style::default().fg(THEME).add_modifier(Modifier::BOLD)),
            chunks[0],
        );

        let block = Block::default()
            .borders(Borders::ALL)
            .title(match self.fact_edit {
                Some((_, true)) => " temas do registro (Enter confirma, Esc cancela) ",
                Some((_, false)) => " conteúdo do registro (Enter confirma, Esc cancela) ",
                None => " base de conhecimento: matéria-prima factual e preferências editoriais ",
            });
        let inner = block.inner(chunks[1]);
        f.render_widget(block, chunks[1]);

        let mut lines: Vec<Line> = vec![];
        let mut wrapped_rows = 0;
        let mut selected_row = 0;
        if self.facts.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(
                "  nada aqui ainda — A adiciona um fato, P adiciona uma preferência",
            ));
        }
        for (i, fact) in self.facts.iter().enumerate() {
            let tag = if fact.is_preference() {
                "pref "
            } else {
                "fato "
            };
            let caret = if super::blink_on() { "│" } else { " " };
            let content_caret = if self.fact_edit == Some((i, false)) {
                caret
            } else {
                ""
            };
            let topics_caret = if self.fact_edit == Some((i, true)) {
                caret
            } else {
                ""
            };
            let content_style = if self.fact_edit.is_some_and(|(selected, _)| i == selected) {
                Style::default().fg(FOCUS).add_modifier(Modifier::BOLD)
            } else if i == self.fact_sel {
                Style::default().bg(THEME).fg(Color::Black)
            } else {
                Style::default()
            };
            let content = Text::from(format!(" {tag} {}{content_caret}", fact.content));
            let topics = (!fact.topics.is_empty() || !topics_caret.is_empty())
                .then(|| Text::from(format!("      temas: {}{topics_caret}", fact.topics)));
            for (topics_mode, text) in
                std::iter::once((false, content)).chain(topics.map(|text| (true, text)))
            {
                if self.reveal_fact && i <= self.fact_sel {
                    if i == self.fact_sel && !topics_mode {
                        selected_row = wrapped_rows;
                    }
                    wrapped_rows += wrapped_paragraph(text.clone()).line_count(inner.width);
                    if self.fact_edit == Some((i, topics_mode)) {
                        selected_row = wrapped_rows.saturating_sub(1);
                    }
                }
                lines.extend(text.into_iter().map(|line| line.style(content_style)));
            }
        }
        if self.reveal_fact {
            self.base_scroll.reveal(selected_row, inner.height);
        }
        self.base_scroll.render(f, wrapped_paragraph(lines), inner);

        let extra = match self.fact_edit {
            Some(_) => " (Enter confirma · Esc cancela)",
            None => "",
        };
        let status = super::help_line(&[
            ("↑/↓ · PgUp/PgDn", "navegar"),
            ("A", "novo fato"),
            ("P", "nova preferência"),
            ("Enter", "editar conteúdo"),
            ("T", "editar temas"),
            ("D", "excluir"),
            ("Esc", "salvar e voltar"),
        ]) + extra;
        f.render_widget(Paragraph::new(status), chunks[2]);
        cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::TestDb;
    use crossterm::event::KeyModifiers;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn configure_keeps_offscreen_fields_and_facts_reachable() {
        let _db = TestDb::new("configure_scroll");
        for _ in 0..10 {
            db::insert_fact(FACT, "registro anterior", "").unwrap();
        }
        db::insert_fact(FACT, "ÚLTIMO REGISTRO", "").unwrap();
        let mut app = ConfigureApp::new().unwrap();
        let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
        let mut screen = |app: &mut ConfigureApp| {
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
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        assert!(!screen(&mut app).contains(" objetivos "));
        app.handle_event(key(KeyCode::Up)).unwrap();
        assert!(screen(&mut app).contains(" objetivos "));
        app.handle_event(key(KeyCode::Left)).unwrap();
        screen(&mut app);
        app.handle_event(key(KeyCode::End)).unwrap();
        assert!(screen(&mut app).contains("ÚLTIMO REGISTRO"));
        app.handle_event(key(KeyCode::Home)).unwrap();
        assert!(!screen(&mut app).contains("ÚLTIMO REGISTRO"));
    }
}
