//! An assistant's markdown answer (`ari_desktop_core::markdown`) in WinUI's
//! text: words, headings and code each in a block, and tables as grids.

use ari_desktop_core::markdown::{Block, Run, to_blocks};
use url::Url;
use windows_reactor::{
    Border, FontWeight, Grid, GridLength, ImageSource, Menu, MenuExt, RichText, RichTextBlock,
    RichTextHyperlink, RichTextInline, RichTextRun, ScrollView, ScrollingContentOrientation,
    StackPanel, TextBlock, TextWrapping, ThemeBrush, Thickness, View,
};

/// `markdown` drawn, with `menu` on its text.
pub fn view(markdown: &str, menu: &Menu) -> View {
    let children: Vec<View> = to_blocks(markdown)
        .into_iter()
        .flat_map(|block| match block {
            Block::Text(runs) => pieces(runs)
                .into_iter()
                .map(|piece| draw(piece, menu))
                .collect(),
            Block::Table(rows) => vec![table(&rows, menu)],
        })
        .collect();
    StackPanel::new().spacing(8.0).children(children).into()
}

/// Part of an answer in one kind of text block. WinUI's rich text has bold
/// and italics within a line and nothing else, so what needs another size or
/// font is a block of its own.
#[derive(Debug, PartialEq)]
enum Piece {
    Words(Vec<Run>),
    Heading(String),
    Code(String),
}

fn pieces(runs: Vec<Run>) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for (index, run) in runs.iter().enumerate() {
        let alone = index
            .checked_sub(1)
            .is_none_or(|before| runs[before].text.ends_with('\n'))
            && runs
                .get(index + 1)
                .is_none_or(|after| after.text.starts_with('\n'));
        match pieces.last_mut() {
            Some(Piece::Heading(text)) if run.style.heading => text.push_str(&run.text),
            _ if run.style.heading => pieces.push(Piece::Heading(run.text.clone())),
            _ if run.style.code && alone => pieces.push(Piece::Code(run.text.clone())),
            Some(Piece::Words(words)) => words.push(run.clone()),
            _ => pieces.push(Piece::Words(vec![run.clone()])),
        }
    }
    // The blocks are apart already, so the line breaks around them go.
    for piece in &mut pieces {
        if let Piece::Words(words) = piece {
            if let Some(first) = words.first_mut() {
                first.text = first.text.trim_start_matches('\n').to_string();
            }
            if let Some(last) = words.last_mut() {
                last.text.truncate(last.text.trim_end_matches('\n').len());
            }
            words.retain(|run| !run.text.is_empty());
        }
    }
    pieces.retain(|piece| *piece != Piece::Words(Vec::new()));
    pieces
}

fn draw(piece: Piece, menu: &Menu) -> View {
    match piece {
        Piece::Words(runs) => words(&runs, false).menu(menu.clone()),
        Piece::Heading(text) => TextBlock::new()
            .text(text)
            .font_size(18.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .menu(menu.clone()),
        Piece::Code(text) => TextBlock::new()
            .text(text)
            .font_family("Cascadia Mono, Consolas")
            .font_size(13.0)
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .menu(menu.clone()),
    }
}

fn words(runs: &[Run], bold: bool) -> RichTextBlock {
    let mut inlines = Vec::new();
    for run in runs {
        for (index, line) in run.text.split('\n').enumerate() {
            if index > 0 {
                inlines.push(RichTextInline::LineBreak);
            }
            if line.is_empty() {
                continue;
            }
            inlines.push(match run.style.link.as_deref().and_then(web) {
                Some(uri) => RichTextInline::Hyperlink(RichTextHyperlink {
                    text: line.to_string(),
                    uri,
                }),
                None => RichTextInline::Run(RichTextRun {
                    text: line.to_string(),
                    is_bold: bold || run.style.bold,
                    is_italic: run.style.italic,
                }),
            });
        }
    }
    RichTextBlock::new()
        .paragraphs(RichText::single_paragraph(inlines))
        .text_wrapping(TextWrapping::Wrap)
        .is_text_selection_enabled(true)
}

/// `link` as WinUI opens one, or None for what isn't a web page or an email
/// address: an assistant's words mustn't open a file or start another app.
fn web(link: &str) -> Option<String> {
    let link = Url::parse(link).ok()?;
    if !["http", "https", "mailto"].contains(&link.scheme()) {
        return None;
    }
    // An address WinUI can't read would end Ari.
    ImageSource::uri(link.as_str()).ok()?;
    Some(link.into())
}

/// `rows`, the header first, which scrolls sideways when it's too wide.
fn table(rows: &[Vec<Vec<Run>>], menu: &Menu) -> View {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let cells: Vec<View> = rows
        .iter()
        .enumerate()
        .flat_map(|(y, row)| {
            // Every column, so the line under a short row still goes across.
            (0..columns).map(move |x| {
                let cell = row.get(x).map_or(&[][..], Vec::as_slice);
                Border::new()
                    .grid_row(y as i32)
                    .grid_column(x as i32)
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
                    .padding(Thickness::new(0.0, 7.0, 24.0, 7.0))
                    .content(words(cell, y == 0).max_width(280.0).menu(menu.clone()))
                    .into()
            })
        })
        .collect();
    ScrollView::new()
        .content_orientation(ScrollingContentOrientation::Horizontal)
        .content(
            Grid::new()
                .rows(rows.iter().map(|_| GridLength::Auto))
                .columns((0..columns).map(|_| GridLength::Auto))
                .children(cells),
        )
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pieces of an answer with no table in it.
    fn read(markdown: &str) -> Vec<Piece> {
        match to_blocks(markdown).as_slice() {
            [Block::Text(runs)] => pieces(runs.clone()),
            other => panic!("expected text and nothing else, got {other:?}"),
        }
    }

    fn text(piece: &Piece) -> String {
        match piece {
            Piece::Words(runs) => runs.iter().map(|run| run.text.as_str()).collect(),
            Piece::Heading(text) | Piece::Code(text) => text.clone(),
        }
    }

    #[test]
    fn code_between_paragraphs_is_apart_and_code_in_a_sentence_stays() {
        let pieces = read("Run `cargo` like so:\n\n```\ncargo build\n\ncargo test\n```\n\nDone.");
        assert_eq!(pieces.len(), 3);
        assert_eq!(text(&pieces[0]), "Run cargo like so:");
        assert_eq!(
            pieces[1],
            Piece::Code("cargo build\n\ncargo test".to_string())
        );
        assert_eq!(text(&pieces[2]), "Done.");
    }

    #[test]
    fn a_heading_is_one_piece_whatever_is_in_it() {
        let pieces = read("## Using *cargo*\n\nBoil it.\n\n## Then\n\nEat it.");
        assert_eq!(pieces[0], Piece::Heading("Using cargo".to_string()));
        assert_eq!(text(&pieces[1]), "Boil it.");
        assert_eq!(pieces[2], Piece::Heading("Then".to_string()));
        assert_eq!(pieces.len(), 4);
    }

    #[test]
    fn paragraphs_and_lists_stay_together() {
        let pieces = read("One.\n\n- tea\n- coffee\n\nTwo.");
        assert_eq!(pieces.len(), 1);
        assert_eq!(text(&pieces[0]), "One.\n\n• tea\n• coffee\n\nTwo.");
    }

    #[test]
    fn only_web_pages_and_email_addresses_are_links() {
        assert!(web("https://heyari.dev/?a=1&b=2").is_some());
        assert!(web("mailto:someone@example.com").is_some());
        for link in [
            "file:///C:/Windows",
            "ms-settings:privacy",
            "docs/readme.md",
        ] {
            assert_eq!(web(link), None, "{link}");
        }
    }
}
