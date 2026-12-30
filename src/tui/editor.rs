use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    widgets::{Block, Borders, Clear},
};

use super::{TextScroll, centered, wrapped_paragraph};

pub(super) struct TextEditor {
    pub text: String,
    cursor: usize,
}

impl TextEditor {
    pub fn new(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
        }
    }

    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text: String = text
            .chars()
            .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
            .collect();
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    pub fn handle(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        match key.code {
            KeyCode::Left => {
                if let Some((previous, _)) = self.text[..self.cursor].char_indices().next_back() {
                    self.cursor = previous;
                }
            }
            KeyCode::Right => {
                if let Some(next) = self.text[self.cursor..].chars().next() {
                    self.cursor += next.len_utf8();
                }
            }
            KeyCode::Home => {
                self.cursor = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
            }
            KeyCode::End => {
                self.cursor += self.text[self.cursor..]
                    .find('\n')
                    .unwrap_or(self.text.len() - self.cursor);
            }
            KeyCode::Up => self.move_line(false),
            KeyCode::Down => self.move_line(true),
            KeyCode::Backspace => {
                if let Some((previous, _)) = self.text[..self.cursor].char_indices().next_back() {
                    self.text.drain(previous..self.cursor);
                    self.cursor = previous;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.text.len() {
                    self.text.remove(self.cursor);
                }
            }
            KeyCode::Enter => self.insert("\n"),
            KeyCode::Char(c) => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => return false,
        }
        true
    }

    fn move_line(&mut self, down: bool) {
        let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        let column = self.text[start..self.cursor].chars().count();
        let target = if down {
            self.text[self.cursor..]
                .find('\n')
                .map(|offset| self.cursor + offset + 1)
        } else {
            start
                .checked_sub(1)
                .map(|end| self.text[..end].rfind('\n').map_or(0, |i| i + 1))
        };
        if let Some(start) = target {
            let line = self.text[start..].split('\n').next().unwrap_or_default();
            self.cursor = start
                + line
                    .char_indices()
                    .nth(column)
                    .map_or(line.len(), |(i, _)| i);
        }
    }
}

pub(super) fn render_editor(
    frame: &mut Frame,
    title: &str,
    help: &str,
    editor: &TextEditor,
    scroll: &mut TextScroll,
) {
    let area = frame.area();
    let modal = centered(
        area,
        area.width.saturating_sub(4),
        area.height.saturating_sub(4),
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .title_bottom(help);
    let inner = block.inner(modal);
    let before = &editor.text[..editor.cursor];
    let row = wrapped_paragraph(format!("{before}│"))
        .line_count(inner.width)
        .saturating_sub(1);
    let text = format!("{before}│{}", &editor.text[editor.cursor..]);
    scroll.reveal(row, inner.height);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);
    scroll.render(frame, wrapped_paragraph(text), inner);
}
