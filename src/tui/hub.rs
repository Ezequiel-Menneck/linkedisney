use anyhow::Result;
use chrono::{Local, Utc};
use crossterm::event::{Event, KeyCode, KeyEventKind};
use ratatui::{
    layout::{Constraint, Layout, Margin},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
};

use super::{ConfigureApp, Flow, GenerateApp, PostApp, THEME, Term, post::Filter};
use crate::{db, models::Post};

pub struct HubApp {
    drafts: Vec<Post>,
    list: ListState,
    next: Option<Post>,
    counts: (usize, usize, usize),
    workspace: String,
    help: bool,
}

impl HubApp {
    pub fn new() -> Result<Self> {
        let dir = db::data_dir()?;
        let workspace = if dir.ends_with(".linkedisney") {
            dir.parent()
                .and_then(|p| p.file_name())
                .and_then(|p| p.to_str())
                .unwrap_or("local")
        } else {
            "padrão"
        };
        let mut app = Self {
            drafts: Vec::new(),
            list: ListState::default(),
            next: None,
            counts: (0, 0, 0),
            workspace: workspace.to_owned(),
            help: false,
        };
        app.refresh()?;
        Ok(app)
    }

    fn refresh(&mut self) -> Result<()> {
        let selected = self.selected().map(|post| post.id);
        self.drafts = db::recent_drafts()?;
        self.next = db::next_scheduled_post(Utc::now())?;
        self.counts = db::dashboard_counts()?;
        self.list.select(
            self.drafts
                .iter()
                .position(|post| Some(post.id) == selected)
                .or_else(|| (!self.drafts.is_empty()).then_some(0)),
        );
        Ok(())
    }

    fn selected(&self) -> Option<&Post> {
        self.list.selected().and_then(|i| self.drafts.get(i))
    }

    pub fn run(mut self) -> Result<()> {
        let mut term = super::setup()?;
        let result = self.event_loop(&mut term);
        super::teardown(term);
        result
    }

    fn event_loop(&mut self, term: &mut Term) -> Result<()> {
        let mut refreshed = std::time::Instant::now();
        loop {
            if refreshed.elapsed() >= std::time::Duration::from_secs(10) {
                self.refresh()?;
                refreshed = std::time::Instant::now();
            }
            term.draw(|f| self.render(f))?;
            let Some(Event::Key(k)) = super::poll_key(std::time::Duration::from_secs(1))? else {
                continue;
            };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            if super::is_quit(&k) {
                return Ok(());
            }
            if self.help {
                self.help = false;
                continue;
            }
            let flow = match k.code {
                KeyCode::Esc | KeyCode::Char('q') => return Ok(()),
                KeyCode::Up => {
                    self.list.select_previous();
                    continue;
                }
                KeyCode::Down => {
                    self.list.select_next();
                    continue;
                }
                KeyCode::Char('?') => {
                    self.help = true;
                    continue;
                }
                KeyCode::Char('2') => PostApp::with_filter(Filter::Ready)?.event_loop(term)?,
                KeyCode::Char('3') => PostApp::with_filter(Filter::Scheduled)?.event_loop(term)?,
                KeyCode::Char('4') => PostApp::with_filter(Filter::Posted)?.event_loop(term)?,
                KeyCode::Char('5') => ConfigureApp::new()?.event_loop(term)?,
                KeyCode::Enter | KeyCode::Char('n' | 'N') => {
                    let mut app = GenerateApp::new()?;
                    if k.code == KeyCode::Enter
                        && let Some(post) = self.selected().cloned()
                    {
                        app.open_post(post);
                    }
                    app.event_loop(term)?
                }
                _ => continue,
            };
            if matches!(flow, Flow::Exit) {
                return Ok(());
            }
            self.refresh()?;
            refreshed = std::time::Instant::now();
        }
    }

    fn render(&mut self, f: &mut ratatui::Frame) {
        let area = f.area().inner(Margin::new(1, 0));
        let accent = Style::default().fg(THEME).add_modifier(Modifier::BOLD);
        let muted = Style::default().add_modifier(Modifier::DIM);
        let compact = area.width < 70;
        let [header, tabs, body, agenda, footer] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(if compact { 2 } else { 1 }),
            Constraint::Min(2),
            Constraint::Length(3),
            Constraint::Length(if self.help {
                if compact { 8 } else { 4 }
            } else if compact {
                2
            } else {
                1
            }),
        ])
        .areas(area);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("linkedisney", accent),
                Span::styled(format!("    workspace · {}", self.workspace), muted),
            ]))
            .block(Block::default().borders(Borders::BOTTOM)),
            header,
        );
        let (drafts, schedules, pending) = self.counts;
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("Hoje", accent.add_modifier(Modifier::UNDERLINED)),
                Span::raw(format!(
                    "   2 Rascunhos ({drafts})   3 Agenda ({schedules})   4 Publicados   5 Perfil"
                )),
            ]))
            .wrap(Wrap { trim: true }),
            tabs,
        );
        let body = body.inner(Margin::new(0, u16::from(body.height >= 6)));
        let mut list_area = body;
        if !compact {
            let [left, right] =
                Layout::horizontal([Constraint::Percentage(47), Constraint::Fill(1)])
                    .spacing(3)
                    .areas(body);
            list_area = left;
            let preview = self.selected().map(|p| p.content.as_str()).unwrap_or("");
            f.render_widget(
                Paragraph::new(preview)
                    .wrap(Wrap { trim: false })
                    .block(Block::default().title(Line::styled("Prévia", accent))),
                right,
            );
        }
        let block = Block::default().title(Line::styled("Continuar escrevendo", accent));
        if self.drafts.is_empty() {
            f.render_widget(
                Paragraph::new("N  Escrever o primeiro post").block(block),
                list_area,
            );
        } else {
            let items = self.drafts.iter().map(|p| {
                ListItem::new(vec![
                    Line::from(p.content.lines().next().unwrap_or_default()),
                    Line::styled(
                        format!(
                            "  Editado em {}",
                            p.updated_at.with_timezone(&Local).format("%d/%m às %H:%M")
                        ),
                        muted,
                    ),
                ])
            });
            f.render_stateful_widget(
                List::new(items)
                    .block(block)
                    .highlight_symbol("▸ ")
                    .highlight_style(accent),
                list_area,
                &mut self.list,
            );
        }
        let next = self
            .next
            .as_ref()
            .and_then(|p| {
                Some(format!(
                    "{}   {}",
                    p.scheduled_at?.with_timezone(&Local).format("%d/%m %H:%M"),
                    p.content.lines().next().unwrap_or_default()
                ))
            })
            .unwrap_or_else(|| "Nenhum envio futuro ativo".into());
        let mut lines = vec![Line::from(next)];
        if pending > 0 {
            lines.push(Line::styled(
                format!("{pending} envio(s) reservado(s) · 3 Agenda para conferir"),
                accent,
            ));
        }
        f.render_widget(
            Paragraph::new(lines)
                .block(Block::default().title(Line::styled("Próximo na agenda", accent))),
            agenda,
        );
        let help = if self.help {
            "2  Gerenciar rascunhos    3  Conferir agendamentos e envios\n4  Ver publicados    5  Configurar perfil e conexões\nEsc  Voltar de uma tela    Q  Sair de Hoje\nQualquer tecla fecha a ajuda"
        } else {
            "↑↓ selecionar   Enter continuar   N novo post   ? atalhos"
        };
        f.render_widget(Paragraph::new(help).wrap(Wrap { trim: true }), footer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn screen(app: &mut HubApp, width: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(width, 22)).unwrap();
        term.draw(|f| app.render(f)).unwrap();
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn home_previews_selected_draft_and_next_active_schedule() {
        let _db = db::test_support::TestDb::new("home_preview");
        let mut app = HubApp::new().unwrap();
        assert!(screen(&mut app, 90).contains("Escrever o primeiro post"));

        let draft = db::insert_post("Meu rascunho\nTexto da prévia").unwrap();
        let now = Utc::now();
        let paused = db::insert_post("Agendamento pausado").unwrap();
        db::schedule_post(paused, now + chrono::Duration::hours(1)).unwrap();
        db::connect()
            .unwrap()
            .execute("UPDATE posts SET schedule_active=0 WHERE id=?1", [paused])
            .unwrap();
        let active = db::insert_post("Próximo envio ativo").unwrap();
        db::schedule_post(active, now + chrono::Duration::hours(2)).unwrap();
        app.refresh().unwrap();
        assert_eq!(app.selected().unwrap().id, draft);
        let wide = screen(&mut app, 90);
        assert!(wide.contains("Texto da prévia") && wide.contains("Próximo envio ativo"));
        assert!(!wide.contains("Agendamento pausado"));
        let compact = screen(&mut app, 44);
        assert!(compact.contains("Meu rascunho") && !compact.contains("Texto da prévia"));
    }
}
