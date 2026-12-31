//! An assistant's markdown answer (`ari_desktop_core::markdown`) as widgets:
//! text in Pango markup, in the label's own font, and tables as grids.

use ari_desktop_core::markdown::{Block, Run, to_blocks};
use gtk4::glib::markup_escape_text;
use gtk4::prelude::*;

/// `markdown` drawn: a label per stretch of text, a grid per table.
pub fn widget(markdown: &str, max_width_chars: i32) -> gtk4::Box {
    let column = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    for block in to_blocks(markdown) {
        match block {
            Block::Text(runs) => {
                let label = label(&to_pango(&runs));
                label.set_max_width_chars(max_width_chars);
                column.append(&label);
            }
            Block::Table(rows) => column.append(&table(&rows)),
        }
    }
    column
}

fn label(markup: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(markup)
        .use_markup(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .xalign(0.0)
        .selectable(true)
        .build()
}

fn table(rows: &[Vec<Vec<Run>>]) -> gtk4::Grid {
    let grid = gtk4::Grid::builder()
        .column_spacing(24)
        .row_spacing(6)
        .halign(gtk4::Align::Start)
        .build();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0) as i32;
    let mut y = 0;
    for (index, row) in rows.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            let cell = label(&to_pango(cell));
            if index == 0 {
                cell.add_css_class("heading");
            }
            grid.attach(&cell, x as i32, y, 1, 1);
        }
        y += 1;
        if index == 0 {
            grid.attach(
                &gtk4::Separator::new(gtk4::Orientation::Horizontal),
                0,
                y,
                columns,
                1,
            );
            y += 1;
        }
    }
    grid
}

/// `runs` as Pango markup.
fn to_pango(runs: &[Run]) -> String {
    runs.iter()
        .map(|run| {
            let style = &run.style;
            let mut markup = markup_escape_text(&run.text).to_string();
            if let Some(link) = &style.link {
                markup = format!("<a href=\"{}\">{markup}</a>", markup_escape_text(link));
            }
            for (on, tag) in [
                (style.code, "tt"),
                (style.strikethrough, "s"),
                (style.italic, "i"),
                (style.bold, "b"),
            ] {
                if on {
                    markup = format!("<{tag}>{markup}</{tag}>");
                }
            }
            if style.heading {
                markup = format!("<span weight=\"bold\" size=\"larger\">{markup}</span>");
            }
            markup
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The markup of an answer with no table in it.
    fn markup(markdown: &str) -> String {
        match &to_blocks(markdown)[..] {
            [Block::Text(runs)] => to_pango(runs),
            other => panic!("expected text and nothing else, got {other:?}"),
        }
    }

    #[test]
    fn each_style_has_its_tag() {
        assert_eq!(
            markup("Use **bold**, *italics*, ~~struck~~ and `code`."),
            "Use <b>bold</b>, <i>italics</i>, <s>struck</s> and <tt>code</tt>."
        );
        assert_eq!(markup("**bold *and***"), "<b>bold </b><b><i>and</i></b>");
    }

    #[test]
    fn markup_characters_in_the_text_are_escaped() {
        assert_eq!(markup("1 < 2 & \"3\""), "1 &lt; 2 &amp; &quot;3&quot;");
    }

    #[test]
    fn a_heading_is_bold_and_larger() {
        assert_eq!(
            markup("## Pasta\n\nBoil it."),
            "<span weight=\"bold\" size=\"larger\">Pasta</span>\n\nBoil it."
        );
    }

    #[test]
    fn a_link_keeps_its_address() {
        assert_eq!(
            markup("See [the docs](https://heyari.dev/?a=1&b=2)."),
            "See <a href=\"https://heyari.dev/?a=1&amp;b=2\">the docs</a>."
        );
    }
}
