//! An assistant's markdown answer, read into what every app draws its own
//! way: runs of text in one style each, and tables. Anything else keeps its
//! text.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Paragraphs, a blank line between them, and lists, a line an item.
    Text(Vec<Run>),
    /// Rows of cells, the header first.
    Table(Vec<Vec<Vec<Run>>>),
}

/// Text in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub heading: bool,
    /// Where it links to.
    pub link: Option<String>,
}

pub fn to_blocks(markdown: &str) -> Vec<Block> {
    let mut out = Reader::default();
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(tag) => out.start(tag),
            Event::End(tag) => out.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => out.push(&text),
            Event::Code(code) => {
                out.styled(|style| style.code = true);
                out.push(&code);
                out.unstyled();
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => out.push(&text),
            Event::FootnoteReference(name) => out.push(&format!("[{name}]")),
            Event::SoftBreak => out.push(" "),
            Event::HardBreak => out.push("\n"),
            Event::Rule => out.block(),
            Event::TaskListMarker(done) => out.push(if done { "☑ " } else { "☐ " }),
        }
    }
    out.flush();
    out.blocks
}

#[derive(Default)]
struct Reader {
    runs: Vec<Run>,
    style: Style,
    /// The styles to go back to, innermost last.
    outer: Vec<Style>,
    /// The lists open now, innermost last: the next number of an ordered one.
    lists: Vec<Option<u64>>,
    /// A list item or a quote was just opened, so its first paragraph starts
    /// right there rather than after a break.
    opened: bool,
    blocks: Vec<Block>,
    /// The table being read: its rows so far.
    rows: Option<Vec<Vec<Vec<Run>>>>,
}

impl Reader {
    fn push(&mut self, text: &str) {
        self.opened = false;
        match self.runs.last_mut() {
            Some(run) if run.style == self.style => run.text.push_str(text),
            _ => self.runs.push(Run {
                text: text.to_string(),
                style: self.style.clone(),
            }),
        }
    }

    /// Draw what follows as `change` says too, until [`Self::unstyled`].
    fn styled(&mut self, change: impl FnOnce(&mut Style)) {
        self.outer.push(self.style.clone());
        change(&mut self.style);
    }

    fn unstyled(&mut self) {
        self.style = self.outer.pop().unwrap_or_default();
    }

    /// Take `ends` off the end of what's read so far.
    fn trim_end(&mut self, ends: impl Fn(char) -> bool) {
        while let Some(run) = self.runs.last_mut() {
            let kept = run.text.trim_end_matches(&ends).len();
            run.text.truncate(kept);
            if kept > 0 {
                return;
            }
            self.runs.pop();
        }
    }

    /// End the text so far as a block of its own.
    fn flush(&mut self) {
        self.trim_end(char::is_whitespace);
        let runs = std::mem::take(&mut self.runs);
        if !runs.is_empty() {
            self.blocks.push(Block::Text(runs));
        }
    }

    /// Start a paragraph: a blank line after the one before, or a line break
    /// inside a list.
    fn block(&mut self) {
        if self.opened || self.runs.is_empty() {
            return;
        }
        self.trim_end(|c| c == '\n');
        self.push(if self.lists.is_empty() { "\n\n" } else { "\n" });
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.block(),
            Tag::Heading { .. } => {
                self.block();
                self.styled(|style| style.heading = true);
            }
            Tag::BlockQuote(_) => {
                self.block();
                self.styled(|style| style.italic = true);
                self.opened = true;
            }
            Tag::CodeBlock(_) => {
                self.block();
                self.styled(|style| style.code = true);
            }
            Tag::List(first) => {
                if self.lists.is_empty() {
                    self.block();
                }
                self.lists.push(first);
            }
            Tag::Item => {
                let mid_line = |run: &Run| !run.text.ends_with('\n');
                if self.runs.last().is_some_and(mid_line) {
                    self.push("\n");
                }
                let depth = self.lists.len().saturating_sub(1);
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => "• ".to_string(),
                };
                self.push(&"    ".repeat(depth));
                self.push(&marker);
                self.opened = true;
            }
            Tag::Table(_) => {
                self.flush();
                self.rows = Some(Vec::new());
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(rows) = &mut self.rows {
                    rows.push(Vec::new());
                }
            }
            Tag::Emphasis => self.styled(|style| style.italic = true),
            Tag::Strong => self.styled(|style| style.bold = true),
            Tag::Strikethrough => self.styled(|style| style.strikethrough = true),
            Tag::Link { dest_url, .. } => {
                self.styled(|style| style.link = Some(dest_url.to_string()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::CodeBlock => {
                self.trim_end(|c| c == '\n');
                self.unstyled();
            }
            TagEnd::Heading(_)
            | TagEnd::BlockQuote(_)
            | TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link => self.unstyled(),
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::TableCell => {
                self.trim_end(char::is_whitespace);
                let cell = std::mem::take(&mut self.runs);
                if let Some(row) = self.rows.as_mut().and_then(|rows| rows.last_mut()) {
                    row.push(cell);
                }
            }
            TagEnd::Table => {
                if let Some(rows) = self.rows.take() {
                    self.blocks.push(Block::Table(rows));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Run {
        Run {
            text: text.to_string(),
            style: Style::default(),
        }
    }

    fn styled(text: &str, change: impl FnOnce(&mut Style)) -> Run {
        let mut run = plain(text);
        change(&mut run.style);
        run
    }

    /// The runs of an answer with no table in it.
    fn runs(markdown: &str) -> Vec<Run> {
        match &to_blocks(markdown)[..] {
            [Block::Text(runs)] => runs.clone(),
            other => panic!("expected text and nothing else, got {other:?}"),
        }
    }

    #[test]
    fn emphasis_strong_and_code() {
        assert_eq!(
            runs("Use **bold**, *italics* and `code`."),
            [
                plain("Use "),
                styled("bold", |s| s.bold = true),
                plain(", "),
                styled("italics", |s| s.italic = true),
                plain(" and "),
                styled("code", |s| s.code = true),
                plain("."),
            ]
        );
    }

    #[test]
    fn a_style_inside_another_keeps_both() {
        assert_eq!(
            runs("**bold and *both***"),
            [
                styled("bold and ", |s| s.bold = true),
                styled("both", |s| {
                    s.bold = true;
                    s.italic = true;
                }),
            ]
        );
    }

    #[test]
    fn paragraphs_are_a_blank_line_apart() {
        assert_eq!(runs("One.\n\nTwo."), [plain("One.\n\nTwo.")]);
    }

    #[test]
    fn a_soft_break_is_a_space() {
        assert_eq!(runs("One\nline."), [plain("One line.")]);
    }

    #[test]
    fn html_is_shown_as_text() {
        assert_eq!(runs("a <b>tag</b>"), [plain("a <b>tag</b>")]);
    }

    #[test]
    fn a_bulleted_list() {
        assert_eq!(
            runs("Pick one:\n\n- tea\n- coffee"),
            [plain("Pick one:\n\n• tea\n• coffee")]
        );
    }

    #[test]
    fn a_numbered_list_counts_from_its_first_number() {
        assert_eq!(
            runs("3. three\n4. four\n5. five"),
            [plain("3. three\n4. four\n5. five")]
        );
    }

    #[test]
    fn a_loose_list_keeps_each_item_on_its_own_line() {
        assert_eq!(runs("- one\n\n- two"), [plain("• one\n• two")]);
    }

    #[test]
    fn a_nested_list_is_indented() {
        assert_eq!(
            runs("- fruit\n  - apple\n- veg"),
            [plain("• fruit\n    • apple\n• veg")]
        );
    }

    #[test]
    fn a_heading_is_marked_and_apart() {
        assert_eq!(
            runs("## Pasta\n\nBoil it."),
            [styled("Pasta", |s| s.heading = true), plain("\n\nBoil it.")]
        );
    }

    #[test]
    fn a_code_block_keeps_its_lines() {
        assert_eq!(
            runs("Run:\n\n```\ncargo build\ncargo test\n```\n\nDone."),
            [
                plain("Run:\n\n"),
                styled("cargo build\ncargo test", |s| s.code = true),
                plain("\n\nDone."),
            ]
        );
    }

    #[test]
    fn a_link_keeps_its_address() {
        assert_eq!(
            runs("See [the docs](https://heyari.dev/?a=1&b=2)."),
            [
                plain("See "),
                styled("the docs", |s| {
                    s.link = Some("https://heyari.dev/?a=1&b=2".to_string());
                }),
                plain("."),
            ]
        );
    }

    #[test]
    fn a_table_is_its_own_block_with_its_rows_and_cells() {
        assert_eq!(
            to_blocks(
                "Presidents:\n\n| Name | Elected |\n|---|---|\n| **Chirac** | 1995 |\n\nThat is all."
            ),
            [
                Block::Text(vec![plain("Presidents:")]),
                Block::Table(vec![
                    vec![vec![plain("Name")], vec![plain("Elected")]],
                    vec![
                        vec![styled("Chirac", |s| s.bold = true)],
                        vec![plain("1995")]
                    ],
                ]),
                Block::Text(vec![plain("That is all.")]),
            ]
        );
    }

    #[test]
    fn a_quote_is_in_italics() {
        assert_eq!(
            runs("> Be kind."),
            [styled("Be kind.", |s| s.italic = true)]
        );
    }
}
