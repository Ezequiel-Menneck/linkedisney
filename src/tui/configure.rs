use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Block, Borders, Paragraph, Tabs},
};

use crate::{
    db,
    models::{Config, FACT, Fact, PREF, Profile, VOICE_EXAMPLE},
};

use super::editor::{TextEditor, render_editor};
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

const PROFILE_HINTS: [&str; 10] = [
    "Nome exibido no terminal.",
    "Ex.: engenheira de software em uma equipe de plataforma.",
    "Ex.: mantenho serviços distribuídos e ajudo times a adotar Rust.",
    "Ex.: fintech.",
    "Ex.: devs plenos que mantêm APIs em produção.",
    "Ex.: Rust, observabilidade e incidentes em produção.",
    "Ex.: direto, didático e informal.",
    "Ex.: português brasileiro.",
    "Ex.: frases curtas, exemplos concretos, emoji só quando couber.",
    "Ex.: compartilhar aprendizados técnicos e ampliar a rede na área.",
];

const AI_FIELDS: [&str; 2] = ["base url", "modelo"];

const LI_FIELDS: [&str; 1] = ["author urn"];

struct FactEdit {
    index: Option<usize>,
    kind: String,
    content: TextEditor,
    topics: TextEditor,
    editing_topics: bool,
}

impl FactEdit {
    fn active(&mut self) -> &mut TextEditor {
        if self.editing_topics {
            &mut self.topics
        } else {
            &mut self.content
        }
    }
}

pub struct ConfigureApp {
    profile: Profile,
    saved_profile: Profile,
    cfg: Config,
    tab: usize,
    field: usize,
    first_field: usize,
    field_scroll: TextScroll,
    profile_edit: Option<TextEditor>,
    edit_scroll: TextScroll,
    /// aba Base: registros de conhecimento + estado de edição/lista
    facts: Vec<Fact>,
    fact_sel: usize,
    base_scroll: TextScroll,
    reveal_fact: bool,
    fact_edit: Option<FactEdit>,
    pub(super) toast: super::ToastState,
    pub(super) blink: bool,
}

impl ConfigureApp {
    pub fn new() -> Result<Self> {
        let profile = db::load_profile()?;
        Ok(Self {
            saved_profile: profile.clone(),
            profile,
            cfg: Config::from_env(),
            tab: 0,
            field: 0,
            first_field: 0,
            field_scroll: TextScroll::default(),
            profile_edit: None,
            edit_scroll: TextScroll::default(),
            facts: db::list_facts()?,
            fact_sel: 0,
            base_scroll: TextScroll::default(),
            reveal_fact: true,
            fact_edit: None,
            toast: None,
            blink: true,
        })
    }

    pub fn run(mut self) -> Result<()> {
        let mut term = super::setup()?;
        let res = self.event_loop(&mut term);
        super::teardown(term);
        res?;
        Ok(())
    }

    pub(super) fn event_loop(&mut self, term: &mut super::Term) -> Result<Flow> {
        super::with_bracketed_paste(term, |term| self.run_events(term))
    }

    fn run_events(&mut self, term: &mut super::Term) -> Result<Flow> {
        loop {
            super::toast_active(&mut self.toast);
            term.draw(|f| {
                self.render(f);
                super::toast_render(&self.toast, f);
            })?;
            term.hide_cursor()?;
            match super::poll_key(super::POLL_TICK)? {
                Some(Event::Key(k)) => match self.handle_event(k)? {
                    Flow::Continue => {}
                    flow => return Ok(flow),
                },
                Some(Event::Paste(text)) => {
                    if let Some(editor) = &mut self.profile_edit {
                        editor.insert(&text);
                    } else if let Some(edit) = &mut self.fact_edit {
                        edit.active().insert(&text);
                    }
                }
                _ => self.blink = !self.blink,
            }
        }
    }

    pub fn handle_event(&mut self, k: KeyEvent) -> Result<Flow> {
        if k.kind != KeyEventKind::Press {
            return Ok(Flow::Continue);
        }
        if super::is_quit(&k) {
            return Ok(self.leave(Flow::Exit));
        }
        let n_fields = self.fields_len();
        if let Some(editor) = &mut self.profile_edit {
            match k.code {
                KeyCode::Esc => self.profile_edit = None,
                KeyCode::Enter
                    if k.modifiers
                        .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
                {
                    editor.insert("\n");
                }
                KeyCode::Enter => {
                    self.apply_profile_edit();
                    self.field = (self.field + 1) % n_fields;
                    self.field_scroll = TextScroll::default();
                }
                KeyCode::Char('s') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.apply_profile_edit();
                    self.save_with_feedback();
                }
                _ => {
                    editor.handle(k);
                }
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
                return Ok(self.leave(Flow::Back));
            }
            KeyCode::Char('s')
                if k.modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                self.save_with_feedback();
            }
            KeyCode::Enter if self.tab == 0 => {
                self.profile_edit = Some(TextEditor::new(self.value(self.field).to_owned()));
                self.edit_scroll = TextScroll::default();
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

    fn handle_base(&mut self, k: KeyEvent) -> Result<Flow> {
        self.reveal_fact = true;
        if let Some(edit) = &mut self.fact_edit {
            match k.code {
                KeyCode::Esc => self.fact_edit = None,
                KeyCode::Tab => {
                    edit.editing_topics = !edit.editing_topics;
                    self.edit_scroll = TextScroll::default();
                }
                KeyCode::Enter
                    if k.modifiers
                        .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
                {
                    edit.active().insert("\n");
                }
                KeyCode::Enter => self.commit_fact(),
                _ => {
                    edit.active().handle(k);
                }
            }
            return Ok(Flow::Continue);
        }
        if matches!(
            k.code,
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End
        ) {
            self.base_scroll.handle(k.code);
            self.reveal_fact = false;
            return Ok(Flow::Continue);
        }
        let n = self.facts.len();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(self.leave(Flow::Back)),
            KeyCode::Char('s') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.save_with_feedback()
            }
            KeyCode::Char('a') => self.new_fact(FACT),
            KeyCode::Char('p') => self.new_fact(PREF),
            KeyCode::Char('r') => self.new_fact(VOICE_EXAMPLE),
            KeyCode::Char('d') if n > 0 => match db::delete_fact(self.facts[self.fact_sel].id) {
                Ok(()) => {
                    self.facts.remove(self.fact_sel);
                    self.fact_sel = self.fact_sel.min(self.facts.len().saturating_sub(1));
                    super::toast_set(&mut self.toast, "registro excluído da base");
                }
                Err(error) => {
                    super::toast_set(&mut self.toast, format!("falha ao excluir: {error:#}"))
                }
            },
            KeyCode::Enter | KeyCode::Char('t') if n > 0 => {
                let record = &self.facts[self.fact_sel];
                self.fact_edit = Some(FactEdit {
                    index: Some(self.fact_sel),
                    kind: record.kind.clone(),
                    content: TextEditor::new(record.content.clone()),
                    topics: TextEditor::new(record.topics.clone()),
                    editing_topics: k.code == KeyCode::Char('t'),
                });
                self.edit_scroll = TextScroll::default();
            }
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

    fn new_fact(&mut self, kind: &str) {
        self.fact_edit = Some(FactEdit {
            index: None,
            kind: kind.to_owned(),
            content: TextEditor::new(String::new()),
            topics: TextEditor::new(String::new()),
            editing_topics: false,
        });
        self.edit_scroll = TextScroll::default();
    }

    fn commit_fact(&mut self) {
        let Some(edit) = &self.fact_edit else { return };
        let content = edit.content.text.trim();
        let topics = edit.topics.text.trim();
        if content.is_empty() {
            super::toast_set(&mut self.toast, "preencha o conteúdo do registro");
            return;
        }
        let result = if let Some(index) = edit.index {
            let record = &mut self.facts[index];
            db::update_fact(record.id, content, topics).map(|()| {
                record.content = content.to_owned();
                record.topics = topics.to_owned();
            })
        } else {
            db::insert_fact(&edit.kind, content, topics).map(|id| {
                self.facts.push(Fact {
                    id,
                    kind: edit.kind.clone(),
                    content: content.to_owned(),
                    topics: topics.to_owned(),
                });
                self.fact_sel = self.facts.len() - 1;
            })
        };
        match result {
            Ok(()) => {
                self.fact_edit = None;
                super::toast_set(&mut self.toast, "registro salvo na base");
            }
            Err(error) => super::toast_set(&mut self.toast, format!("falha ao salvar: {error:#}")),
        }
    }

    fn apply_profile_edit(&mut self) {
        if let Some(editor) = self.profile_edit.take() {
            *self.value_mut() = editor.text.trim().to_owned();
        }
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

    fn value(&self, field: usize) -> &str {
        match self.tab {
            0 => match field {
                0 => &self.profile.name,
                1 => &self.profile.role,
                2 => &self.profile.bio,
                3 => &self.profile.industry,
                4 => &self.profile.audience,
                5 => &self.profile.topics,
                6 => &self.profile.tone,
                7 => &self.profile.language,
                8 => &self.profile.voice_prefs,
                _ => &self.profile.goals,
            },
            1 => match field {
                0 => &self.cfg.ai_base_url,
                _ => &self.cfg.ai_model,
            },
            _ => &self.cfg.linkedin_author_urn,
        }
    }

    fn save(&mut self) -> Result<()> {
        if self.profile != self.saved_profile {
            db::save_profile(&self.profile)?;
            self.saved_profile.clone_from(&self.profile);
        }
        Ok(())
    }

    fn save_with_feedback(&mut self) {
        match self.save() {
            Ok(()) => super::toast_set(&mut self.toast, "perfil salvo"),
            Err(error) => super::toast_set(
                &mut self.toast,
                format!("falha ao salvar perfil: {error:#}"),
            ),
        }
    }

    fn leave(&mut self, flow: Flow) -> Flow {
        match self.save() {
            Ok(()) => flow,
            Err(error) => {
                super::toast_set(
                    &mut self.toast,
                    format!("falha ao salvar perfil: {error:#}"),
                );
                Flow::Continue
            }
        }
    }

    pub fn render(&mut self, f: &mut ratatui::Frame) {
        if self.tab == 3 {
            self.render_base(f);
            return;
        }
        let area = f.area();
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(area);

        f.render_widget(
            Tabs::new(TABS)
                .select(self.tab)
                .highlight_style(Style::default().fg(THEME).add_modifier(Modifier::BOLD)),
            chunks[0],
        );

        let names: &[&str] = match self.tab {
            0 => &PROFILE_FIELDS,
            1 => &AI_FIELDS,
            _ => &LI_FIELDS,
        };

        let visible = usize::from((chunks[1].height / 3).max(1)).min(names.len());
        self.first_field = self
            .first_field
            .clamp((self.field + 1).saturating_sub(visible), self.field)
            .min(names.len() - visible);
        for (row, i) in (self.first_field..self.first_field + visible).enumerate() {
            let name = &names[i];
            let field_area = Rect {
                y: chunks[1].y + row as u16 * 3,
                height: chunks[1].height.min(3),
                ..chunks[1]
            };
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
                let value = self.value(i).to_owned();
                self.field_scroll.render(f, wrapped_paragraph(value), inner);
            } else {
                f.render_widget(wrapped_paragraph(self.value(i)), inner);
            }
        }

        let hint = match self.tab {
            0 => PROFILE_HINTS[self.field],
            1 => "Somente leitura · configure a IA no .env",
            _ => "Somente leitura · configure o LinkedIn no .env",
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
        f.render_widget(
            Paragraph::new(vec![Line::from(controls), Line::from(hint)]),
            chunks[2],
        );
        if let Some(editor) = &self.profile_edit {
            let title = format!(
                " {} · {} ",
                PROFILE_FIELDS[self.field], PROFILE_HINTS[self.field]
            );
            render_editor(
                f,
                &title,
                " Enter: confirmar · Alt+Enter: nova linha · Esc: cancelar ",
                editor,
                &mut self.edit_scroll,
            );
        }
    }

    fn render_base(&mut self, f: &mut ratatui::Frame) {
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
            .title(" Base de conhecimento ");
        let inner = block.inner(chunks[1]);
        f.render_widget(block, chunks[1]);

        let mut lines: Vec<Line> = vec![];
        let mut wrapped_rows = 0;
        let mut selected_row = 0;
        if self.facts.is_empty() {
            lines.push(Line::from(
                " A: novo fato · P: nova preferência · R: referência de voz",
            ));
        }
        for (i, fact) in self.facts.iter().enumerate() {
            let tag = match fact.kind.as_str() {
                PREF => "pref",
                VOICE_EXAMPLE => "voz ",
                _ => "fato",
            };
            let style = if i == self.fact_sel {
                Style::default().bg(THEME).fg(Color::Black)
            } else {
                Style::default()
            };
            let content = Text::from(format!(" {tag} {}", fact.content));
            let topics = (!fact.topics.is_empty())
                .then(|| Text::from(format!("      temas: {}", fact.topics)));
            if i == self.fact_sel {
                selected_row = wrapped_rows;
            }
            for text in std::iter::once(content).chain(topics) {
                if self.reveal_fact && i < self.fact_sel {
                    wrapped_rows += wrapped_paragraph(text.clone()).line_count(inner.width);
                }
                lines.extend(text.style(style));
            }
        }
        if self.reveal_fact {
            self.base_scroll.reveal(selected_row, inner.height);
        }
        self.base_scroll.render(f, wrapped_paragraph(lines), inner);

        let status = super::help_line(&[
            ("A", "novo fato"),
            ("P", "nova preferência"),
            ("R", "referência de voz"),
            ("Enter", "editar"),
            ("T", "temas"),
            ("D", "excluir"),
        ]);
        f.render_widget(Paragraph::new(status), chunks[2]);
        if let Some(edit) = &self.fact_edit {
            let (title, editor) = if edit.editing_topics {
                (
                    " Temas · separe por vírgulas. Preferências sem temas valem para todos os posts. ",
                    &edit.topics,
                )
            } else {
                (" Conteúdo do registro ", &edit.content)
            };
            render_editor(
                f,
                title,
                " Tab: trocar campo · Enter: salvar · Alt+Enter: nova linha · Esc: cancelar ",
                editor,
                &mut self.edit_scroll,
            );
        }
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

    fn press(app: &mut ConfigureApp, code: KeyCode) {
        app.handle_event(KeyEvent::new(code, KeyModifiers::NONE))
            .expect("evento de configuração");
    }

    #[test]
    fn escape_cancels_profile_field_before_leaving() {
        let _db = TestDb::new("configure_cancel_profile");
        let profile = Profile {
            name: "Ana".into(),
            ..Profile::default()
        };
        db::save_profile(&profile).unwrap();
        let mut app = ConfigureApp::new().unwrap();

        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Char('e'));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.profile.name, "Ana");
        press(&mut app, KeyCode::Esc);
        assert_eq!(db::load_profile().unwrap().name, "Ana");
    }

    #[test]
    fn escape_cancels_existing_fact_content_and_topics() {
        let _db = TestDb::new("configure_cancel_fact");
        db::insert_fact(FACT, "Migrei serviços", "Rust").unwrap();
        let mut app = ConfigureApp::new().unwrap();
        press(&mut app, KeyCode::Left);

        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('!'));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('!'));
        press(&mut app, KeyCode::Esc);

        assert_eq!(app.facts[0].content, "Migrei serviços");
        assert_eq!(app.facts[0].topics, "Rust");
        let facts = db::list_facts().unwrap();
        assert_eq!(facts[0].content, "Migrei serviços");
        assert_eq!(facts[0].topics, "Rust");
    }

    #[test]
    fn voice_example_saves_content_and_topics_together() {
        let _db = TestDb::new("configure_voice_example");
        let mut app = ConfigureApp::new().unwrap();
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Char('r'));
        for character in "Escrevo com exemplos.".chars() {
            press(&mut app, KeyCode::Char(character));
        }
        press(&mut app, KeyCode::Tab);
        for character in "Rust".chars() {
            press(&mut app, KeyCode::Char(character));
        }
        press(&mut app, KeyCode::Enter);

        let facts = db::list_facts().unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].kind, VOICE_EXAMPLE);
        assert_eq!(facts[0].content, "Escrevo com exemplos.");
        assert_eq!(facts[0].topics, "Rust");
    }
}
