//! `ogar-render-pandoc` — the **Office projection**: emit Pandoc Markdown
//! SOURCE from the same [`FieldView`] rows the askama HTML surface and the
//! Typst page render.
//!
//! # One surface, three renderers
//!
//! askama renders a resolved projection as a living screen, `ogar-render-typst`
//! as a page. This crate renders the SAME rows as Pandoc Markdown, which the
//! external `pandoc` program turns into DOCX or ODT. Nothing here queries a
//! domain store; the rows arrive already resolved (the renderer-independence
//! hinge, `docs/DOCIR-COMPOSITION-LAYER.md` §2).
//!
//! # Source text only — no JSON
//!
//! The output is Markdown TEXT, the Pandoc-side twin of Typst source. Pandoc's
//! JSON AST (`-f json`) is never produced: the render path carries no JSON
//! (Linear EXO-532). Run the output with `pandoc -f markdown-smart`: the
//! `smart` extension would turn quotes and dashes in data into typographic
//! ones, and this crate escapes for plain Markdown.
//!
//! # What the corporate design comes from
//!
//! Pandoc takes page format, running header and footer, logo and the
//! definitions of named styles from a **reference document**
//! (`--reference-doc`), a customer's branded `.docx` or `.odt` holding styles
//! only, never content or data. This crate can only REFER to a style by name
//! ([`emit_styled`], Pandoc's `custom-style`) and ask for a page break
//! ([`emit_page_break`]); it sets no font, size or colour itself.
//!
//! The `.docx` reference document is generated from the customer's
//! [`ogar_doc_ir::layout::DocTheme`] by [`reference_docx::reference_docx`], so
//! the corporate design has one source, OGAR's layout layer, for every
//! renderer. Every theme style is written under its own name, which is the
//! name [`emit_styled`] refers to.

pub mod reference_docx;

use ogar_doc_ir::DocPage;
use ogar_doc_ir::area::{AreaMap, resolve};
use ogar_render_askama::FieldView;

/// Escape a text run for literal interpolation into Pandoc Markdown.
///
/// Pandoc Markdown treats a backslash before any ASCII punctuation character
/// as that character literally, so every ASCII punctuation character is
/// escaped: no value can open emphasis, a link, a table cell (`|`), a heading
/// (`#`), a list (`-`, `+`, `*`, `1.`), a block quote (`>`), code, math or raw
/// HTML. Newlines are preserved. A leading space or tab on any line becomes a
/// non-breaking space (`\ `), so indentation in data cannot open a code block.
///
/// Inside table cells use [`escape_cell`], which also folds newlines.
#[must_use]
pub fn escape_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    let mut at_line_start = true;
    for c in s.chars() {
        match c {
            '\n' => {
                out.push('\n');
                at_line_start = true;
            }
            ' ' | '\t' if at_line_start => out.push_str("\\ "),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
                at_line_start = false;
            }
            c => {
                out.push(c);
                at_line_start = false;
            }
        }
    }
    out
}

/// Escape a value for a pipe-table cell. A pipe-table cell is one line, so a
/// line break inside the value becomes a space. That is the one place this
/// crate changes data; [`emit_text`] keeps line breaks.
#[must_use]
pub fn escape_cell(s: &str) -> String {
    escape_markdown(&s.replace("\r\n", " ").replace(['\n', '\r'], " "))
}

/// One table row, `| a | b |`. An empty cell stays empty: a blank value and a
/// value of `-` are different facts and render differently.
fn row(cells: &[String]) -> String {
    let mut out = String::from("|");
    for c in cells {
        out.push(' ');
        out.push_str(&escape_cell(c));
        out.push_str(" |");
    }
    out.push('\n');
    out
}

/// The pipe-table caption line: the title, and the class view in parentheses
/// as projection provenance (which named view produced the rows), like the
/// Typst page's caption suffix.
fn caption(class_view: &str, title: &str) -> String {
    format!(
        ": {} ({})\n",
        escape_markdown(title),
        escape_markdown(class_view)
    )
}

/// Emit one resolved field view as a two-column table of `(label, value)`
/// rows, without a header row (the paged sibling of askama's
/// `<dl class="fieldview-fields">`), followed by its caption. Pandoc reads a
/// pipe table whose header cells are all empty as a table without a header.
#[must_use]
pub fn emit_field_view(class_view: &str, title: &str, fields: &[FieldView]) -> String {
    let mut out = String::from("\n|  |  |\n|:--|:--|\n");
    for f in fields {
        out.push_str(&row(&[f.label.clone(), f.value.clone()]));
    }
    out.push('\n');
    out.push_str(&caption(class_view, title));
    out.push('\n');
    out
}

/// Emit one resolved two-axis projection as a table with a header row.
/// `header` is the column-header row (its first entry labels the row-header
/// column); each `rows` entry is one presented row: its row label first, then
/// its cells. A short row is padded with empty cells so every row has the
/// header's width. Orientation was chosen by the slot's view before this
/// point, so a rotated table is simply other rows. In DOCX, Pandoc marks the
/// header row to repeat on every page the table spans.
#[must_use]
pub fn emit_grid(class_view: &str, title: &str, header: &[String], rows: &[Vec<String>]) -> String {
    let width = header.len().max(1);
    let pad = |cells: &[String]| {
        let mut v: Vec<String> = cells.iter().take(width).cloned().collect();
        v.resize(width, String::new());
        v
    };
    let mut out = String::from("\n");
    out.push_str(&row(&pad(header)));
    out.push('|');
    out.push_str(&":--|".repeat(width));
    out.push('\n');
    for r in rows {
        out.push_str(&row(&pad(r)));
    }
    out.push('\n');
    out.push_str(&caption(class_view, title));
    out.push('\n');
    out
}

/// Emit an explicit unresolved-slot marker: the snapshot's content address is
/// shown, never silently dropped.
#[must_use]
pub fn emit_fallback(class_view: &str, content_sha256_hex: &str) -> String {
    format!(
        "\n*unresolved {}* — snapshot `sha256:{}`\n\n",
        escape_markdown(class_view),
        content_sha256_hex
            .chars()
            .filter(char::is_ascii_hexdigit)
            .collect::<String>()
    )
}

/// Emit a section heading at `level` (1 = top level, clamped to 1–6).
#[must_use]
pub fn emit_heading_at(level: u8, text: &str) -> String {
    let n = usize::from(level.clamp(1, 6));
    format!("\n{} {}\n\n", "#".repeat(n), escape_markdown(text))
}

/// Emit a top-level section heading.
#[must_use]
pub fn emit_heading(text: &str) -> String {
    emit_heading_at(1, text)
}

/// Emit a plain text run as a paragraph. Line breaks in the text stay line
/// breaks in the paragraph.
#[must_use]
pub fn emit_text(text: &str) -> String {
    let body = escape_markdown(text).replace('\n', "\\\n");
    format!("\n{body}\n\n")
}

/// Wrap an emitted fragment in a named style. Pandoc applies the paragraph
/// style of that name from the reference document (`custom-style`); a name
/// the reference document lacks falls back to Pandoc's default. A style name
/// containing `"` or a line break is refused (`None`) instead of being
/// rewritten, because it would break out of the attribute.
#[must_use]
pub fn emit_styled(style: &str, fragment: &str) -> Option<String> {
    if style.trim().is_empty() || style.contains(['"', '\n', '\r', '\\']) {
        return None;
    }
    Some(format!(
        "\n::: {{custom-style=\"{style}\"}}\n{}\n:::\n\n",
        fragment.trim_matches('\n')
    ))
}

/// Emit a page break before the next block. Pandoc Markdown has no page-break
/// syntax, so this is a raw OOXML paragraph for DOCX output; other output
/// formats drop raw blocks of another format, so the break is DOCX-only.
#[must_use]
pub fn emit_page_break() -> String {
    "\n```{=openxml}\n<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>\n```\n\n".to_string()
}

/// Emit one observed page through an area map: each top-level region's text
/// in reading order, wrapped in the style its area reading names. A region no
/// reading selects is plain text in the reference document's body style.
///
/// The map is the only place a style name comes from, so the screen, the
/// causal edges and this projection read one meaning per area
/// (`ogar_doc_ir::area`). A reading whose style [`emit_styled`] would refuse
/// cannot reach this function: [`AreaMap::validate`] rejects it at load.
/// Regions without text (figures, pure containers) and tables are skipped;
/// tables go through [`emit_grid`].
#[must_use]
pub fn emit_page(page: &DocPage, map: &AreaMap) -> String {
    let mut out = String::new();
    for area in resolve(map, page) {
        let Some(text) = area.region.text.as_deref() else {
            continue;
        };
        let plain = emit_text(text);
        match area.reading.and_then(|r| emit_styled(&r.style, &plain)) {
            Some(styled) => out.push_str(&styled),
            None => out.push_str(&plain),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fv(position: u8, label: &str, value: &str) -> FieldView {
        FieldView {
            position,
            label: label.into(),
            predicate: String::new(),
            value: value.into(),
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn every_ascii_punctuation_character_is_escaped_and_nothing_else() {
        let all: String = (0x21_u8..0x7f).map(char::from).collect();
        let e = escape_markdown(&all);
        for c in all.chars() {
            if c.is_ascii_punctuation() {
                assert!(e.contains(&format!("\\{c}")), "{c} not escaped in {e}");
            }
        }
        assert_eq!(escape_markdown("Kunde K18 ÄÖÜ ß 42"), "Kunde K18 ÄÖÜ ß 42");
    }

    #[test]
    fn data_cannot_open_markdown_structure() {
        // Each value would be a heading, list, quote, code block or table row
        // if written unescaped at the start of a line.
        for (raw, want) in [
            ("# heading", "\\# heading"),
            ("- item", "\\- item"),
            ("1. item", "1\\. item"),
            ("> quote", "\\> quote"),
            ("| a | b |", "\\| a \\| b \\|"),
            ("    code", "\\ \\ \\ \\ code"),
            ("a\n# second line", "a\n\\# second line"),
        ] {
            assert_eq!(escape_markdown(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn blank_and_dash_stay_different_cells() {
        // The raw-value contract: blank, `-`, `offen` and `Impl.` are four
        // different facts, so the four cells must differ in the source.
        let t = emit_field_view(
            "matrix_row.status",
            "K18",
            &[
                fv(0, "azure", "-"),
                fv(1, "entra", ""),
                fv(2, "mdm", "Impl."),
                fv(3, "cie", "offen"),
            ],
        );
        assert!(t.contains("| azure | \\- |\n"), "{t}");
        assert!(t.contains("| entra |  |\n"), "{t}");
        assert!(t.contains("| mdm | Impl\\. |\n"), "{t}");
        assert!(t.contains("| cie | offen |\n"), "{t}");
    }

    #[test]
    fn field_view_is_a_headerless_table_with_provenance_caption() {
        let t = emit_field_view(
            "user.card",
            "Alice",
            &[fv(0, "name", "Alice"), fv(2, "role", "engineer")],
        );
        assert!(t.starts_with("\n|  |  |\n|:--|:--|\n"), "{t}");
        assert!(t.contains(": Alice (user\\.card)\n"), "{t}");
    }

    #[test]
    fn a_cell_cannot_split_its_row() {
        let t = emit_field_view("v", "T", &[fv(0, "note", "a | b\nc")]);
        assert!(t.contains("| note | a \\| b c |\n"), "{t}");
    }

    #[test]
    fn grid_rows_take_the_header_width() {
        let t = emit_grid(
            "r.view",
            "Matrix",
            &s(&["", "c0", "c1"]),
            &[
                s(&["r0", "1", "2"]),
                s(&["r1", "3"]),
                s(&["r2", "4", "5", "extra"]),
            ],
        );
        assert!(t.contains("|  | c0 | c1 |\n|:--|:--|:--|\n"), "{t}");
        assert!(t.contains("| r1 | 3 |  |\n"), "short row padded: {t}");
        assert!(t.contains("| r2 | 4 | 5 |\n"), "long row cut: {t}");
        assert!(!t.contains("extra"));
    }

    #[test]
    fn heading_text_and_fallback() {
        assert_eq!(emit_heading("A & B #1"), "\n# A \\& B \\#1\n\n");
        assert_eq!(emit_heading_at(9, "x"), "\n###### x\n\n");
        assert_eq!(emit_heading_at(0, "x"), "\n# x\n\n");
        assert_eq!(emit_text("line 1\nline 2"), "\nline 1\\\nline 2\n\n");
        let f = emit_fallback("work_package.inline", &"ab".repeat(32));
        assert!(f.contains("unresolved work\\_package\\.inline"), "{f}");
        assert!(f.contains(&format!("`sha256:{}`", "ab".repeat(32))));
        // a non-hex address cannot leave the code span
        assert!(emit_fallback("v", "ab`*x").contains("`sha256:ab`"));
    }

    #[test]
    fn styles_wrap_fragments_and_bad_names_are_refused() {
        let t = emit_styled("heading-1", &emit_text("Kunde K18")).unwrap();
        assert_eq!(t, "\n::: {custom-style=\"heading-1\"}\nKunde K18\n:::\n\n");
        for bad in ["", " ", "x\" onload=\"y", "a\nb", "a\\b"] {
            assert!(emit_styled(bad, "x").is_none(), "{bad:?}");
        }
    }

    #[test]
    fn page_break_is_a_raw_openxml_block() {
        let b = emit_page_break();
        assert!(
            b.contains("```{=openxml}") && b.contains("w:type=\"page\""),
            "{b}"
        );
    }

    #[test]
    fn emit_page_styles_each_bound_area_and_leaves_the_body_plain() {
        use ogar_doc_ir::area::{DIN5008_LETTER_B_JSON, area_map_from_json};
        use ogar_doc_ir::{BBoxRail, Rail, Region, RegionKind};
        let r = |order: u16, x0: u8, y0: u8, x1: u8, y1: u8, text: &str| Region {
            kind: RegionKind::Text,
            bbox: BBoxRail {
                tl: Rail { x: x0, y: y0 },
                br: Rail { x: x1, y: y1 },
            },
            reading_order: order,
            text: Some(text.into()),
            cells: Vec::new(),
            children: Vec::new(),
        };
        let page = DocPage {
            number: 0,
            width: 2480,
            height: 3508,
            regions: vec![
                r(0, 28, 45, 110, 72, "Frau Erika Beispiel"),
                r(1, 28, 84, 200, 92, "Rechnung 4711"),
                r(2, 28, 105, 228, 200, "Sehr geehrte Frau Beispiel"),
            ],
        };
        let map = area_map_from_json(DIN5008_LETTER_B_JSON).unwrap();
        let md = emit_page(&page, &map);
        assert_eq!(
            md,
            "\n::: {custom-style=\"letter-address\"}\nFrau Erika Beispiel\n:::\n\n\
             \n::: {custom-style=\"letter-subject\"}\nRechnung 4711\n:::\n\n\
             \nSehr geehrte Frau Beispiel\n\n"
        );
    }
}
