//! Cell parity: every cell of the resolved document is printed, in its row and
//! column, with exactly its text. Red if any cell differs, moves, merges or
//! goes missing (EXO-532: the ferroreport adapter must reach cell parity with
//! the other projections of the same rows).

use ferroreport::print::{PrintDocument, PrintItem};
use ferroreport::{Renderer, Value};
use ogar_doc_ir::layout::{
    DOC_THEME_VERSION, DocTheme, Line, Mm10, Orientation, PageFormat, PageFurniture, Pt10, Rgb,
    StyleRoles, TextStyle, Token,
};
use ogar_doc_ir::resolve::{
    GridAxis, ResolvedBlock, ResolvedDoc, ResolvedField, ResolvedGrid, ResolvedSlot, SlotOutcome,
};
use ogar_render_ferroreport::{BrandAsset, Error, MIN_COLUMN, lower};

const MONTHS: [&str; 3] = ["Jan", "Feb", "Mär"];

/// The raw values a workbook carries: blank, `-`, `offen` and `Impl.` are four
/// different facts. Plus text that would be markup elsewhere, and a long value.
fn value(r: usize, c: usize) -> String {
    match (r + c) % 7 {
        0 => String::new(),
        1 => "-".into(),
        2 => "offen".into(),
        3 => "Impl.".into(),
        4 => "a | b <b>x</b> $F{y}".into(),
        5 => "1.234,50".into(),
        _ => format!("K{r:02}/{c}"),
    }
}

fn grid(rows: usize) -> ResolvedGrid {
    let cells = (0..rows)
        .flat_map(|r| (0..MONTHS.len()).map(move |c| value(r, c)))
        .collect();
    ResolvedGrid {
        rows: GridAxis {
            keys: (0..rows as u32).map(|r| vec![r]).collect(),
            labels: (0..rows).map(|r| vec![format!("K{:02}", r + 1)]).collect(),
        },
        columns: GridAxis {
            keys: (0..MONTHS.len() as u32).map(|c| vec![c]).collect(),
            labels: MONTHS.iter().map(|m| vec![(*m).to_string()]).collect(),
        },
        measures: vec!["status".into()],
        cells,
    }
}

fn doc(rows: usize) -> ResolvedDoc {
    let slot = |view: &str, outcome| {
        ResolvedBlock::Slot(ResolvedSlot {
            uri: format!("ogar://x/{view}"),
            class_view: view.into(),
            outcome,
        })
    };
    let fv = |position, label: &str, value: &str| ResolvedField {
        position,
        depth: 0,
        label: label.into(),
        value: value.into(),
    };
    ResolvedDoc {
        blocks: vec![
            ResolvedBlock::Heading("Monatsbericht".into()),
            ResolvedBlock::Text("Stand der Berichte je Kunde und Monat.".into()),
            slot(
                "customer.card",
                SlotOutcome::Resolved {
                    class: 1,
                    fields: vec![
                        fv(0, "Kunde", "K18"),
                        fv(1, "Status", "-"),
                        fv(2, "Notiz", ""),
                    ],
                },
            ),
            slot(
                "matrix.by_month",
                SlotOutcome::Grid {
                    class: 2,
                    grid: grid(rows),
                },
            ),
            slot(
                "archive.scan",
                SlotOutcome::Fallback {
                    content_sha256_hex: "ab".repeat(32),
                },
            ),
        ],
    }
}

/// What the document should print, line by line: every cell of each presented
/// line with its column index, an empty value as an empty cell. `header`
/// marks a table header row.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    header: bool,
    cells: Vec<(usize, String)>,
}

fn expected(rows: usize) -> Vec<Row> {
    let line = |cells: &[&str], header| Row {
        header,
        cells: cells
            .iter()
            .enumerate()
            .map(|(i, c)| (i, (*c).to_string()))
            .collect(),
    };
    let mut out = vec![
        line(&["Monatsbericht"], false),
        line(&["Stand der Berichte je Kunde und Monat."], false),
        line(&["customer.card"], false),
        line(&["Kunde", "K18"], false),
        line(&["Status", "-"], false),
        line(&["Notiz", ""], false),
        line(&["matrix.by_month"], false),
    ];
    let header = line(&["", "Jan", "Feb", "Mär"], true);
    out.push(header);
    for r in 0..rows {
        let label = format!("K{:02}", r + 1);
        let cells: Vec<String> = std::iter::once(label)
            .chain((0..MONTHS.len()).map(|c| value(r, c)))
            .collect();
        let refs: Vec<&str> = cells.iter().map(String::as_str).collect();
        out.push(line(&refs, false));
    }
    let fallback = format!(
        "unresolved archive.scan — snapshot sha256:{}",
        "ab".repeat(32)
    );
    out.push(line(&[&fallback], false));
    out
}

/// A printed cell: left edge, width, text.
type Cell = (f32, f32, String);

/// The printed text cells of every page as visual rows (same top edge), each
/// with the cell's left edge and width.
fn printed(doc: &PrintDocument) -> Vec<Vec<Vec<(f32, f32, String)>>> {
    fn walk(items: &[PrintItem], out: &mut Vec<(f32, f32, f32, String)>) {
        for item in items {
            match item {
                PrintItem::Cell(info, _) => out.push((info.y, info.x, info.w, info.text.clone())),
                PrintItem::Group(v) | PrintItem::Transform(_, v) | PrintItem::Paragraphs(_, v) => {
                    walk(v, out);
                }
                _ => {}
            }
        }
    }
    doc.pages
        .iter()
        .map(|p| {
            let mut cells = Vec::new();
            walk(&p.items, &mut cells);
            cells.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            let mut rows: Vec<(f32, Vec<Cell>)> = Vec::new();
            for (y, x, w, t) in cells {
                match rows.last_mut() {
                    Some((ry, row)) if (*ry - y).abs() < 0.5 => row.push((x, w, t)),
                    _ => rows.push((y, vec![(x, w, t)])),
                }
            }
            rows.into_iter().map(|(_, r)| r).collect()
        })
        .collect()
}

fn render(theme: Option<&DocTheme>, rows: usize) -> PrintDocument {
    let l = lower(&doc(rows), theme, &|_| None, Value::Null).expect("lower");
    Renderer::new()
        .fill(&l.report, &l.records, l.params)
        .expect("fill")
}

/// Compare printed rows with the expected lines. A visual row's cells are
/// mapped to columns by their left edge and the line's own cell width.
fn check(doc: &PrintDocument, rows: usize) {
    let pages = printed(doc);
    let header = expected(rows)
        .into_iter()
        .find(|r| r.header)
        .expect("header");
    let mut want = expected(rows).into_iter().peekable();
    let mut repeated_headers = 0;
    for (p, page) in pages.iter().enumerate() {
        for visual in page {
            let (x0, w) = (visual[0].0, visual[0].1);
            let next = want.peek().cloned().expect("more printed than expected");
            let got = Row {
                header: next.header,
                cells: visual
                    .iter()
                    .map(|(x, _, t)| (((x - x0) / w).round() as usize, t.clone()))
                    .collect(),
            };
            if p > 0 && got.cells == header.cells && got != next {
                repeated_headers += 1;
                continue;
            }
            assert_eq!(got, next, "page {}", p + 1);
            want.next();
        }
    }
    assert!(want.next().is_none(), "lines missing from the print");
    assert!(pages.len() > 1, "the table must span pages for this test");
    assert_eq!(
        repeated_headers,
        pages.len() - 1,
        "header row on every continued page"
    );
}

#[test]
fn every_cell_prints_in_its_row_and_column_with_its_text() {
    check(&render(None, 80), 80);
}

#[test]
fn a_theme_changes_the_look_not_the_cells() {
    let red = Rgb {
        r: 0xC8,
        g: 0x10,
        b: 0x2E,
    };
    let style = |name: &str| TextStyle {
        name: name.into(),
        font_family: Some("DejaVu Serif".into()),
        size: Some(Pt10(90)),
        bold: None,
        italic: None,
        color: None,
        align: None,
        border_top: None,
        border_bottom: None,
    };
    let theme = DocTheme {
        version: DOC_THEME_VERSION.into(),
        page: PageFormat {
            orientation: Orientation::Landscape,
            ..PageFormat::A4_PORTRAIT
        },
        styles: vec![
            style("body"),
            TextStyle {
                color: Some(red),
                bold: Some(true),
                border_bottom: Some(Line {
                    width: Pt10(10),
                    color: red,
                }),
                ..style("th")
            },
        ],
        roles: StyleRoles {
            body: Some("body".into()),
            table_header: Some("th".into()),
            ..StyleRoles::default()
        },
        header: None,
        footer: Some(PageFurniture {
            tokens: vec![
                Token::Text("Seite ".into()),
                Token::PageNumber,
                Token::Text(" von ".into()),
                Token::PageCount,
            ],
        }),
    };
    let printed_doc = render(Some(&theme), 80);
    assert!(printed_doc.landscape && printed_doc.page_width > printed_doc.page_height);
    // The footer is not a document line; take it out before the cell check.
    let total = printed_doc.pages.len();
    let mut footers = Vec::new();
    let mut doc = printed_doc.clone();
    for page in &mut doc.pages {
        page.items.retain(|i| match i {
            PrintItem::Cell(info, _) if info.text.starts_with("Seite ") => {
                footers.push(info.text.clone());
                false
            }
            _ => true,
        });
    }
    let want: Vec<String> = (1..=total)
        .map(|p| format!("Seite {p} von {total}"))
        .collect();
    assert_eq!(footers, want);
    check(&doc, 80);
}

/// A document whose grid has `columns` columns (so `columns + 1` cells a row).
fn wide(columns: u32) -> ResolvedDoc {
    let mut d = doc(1);
    let ResolvedBlock::Slot(s) = &mut d.blocks[3] else {
        unreachable!()
    };
    let SlotOutcome::Grid { grid, .. } = &mut s.outcome else {
        unreachable!()
    };
    grid.columns = GridAxis {
        keys: (0..columns).map(|c| vec![c]).collect(),
        labels: (0..columns).map(|c| vec![c.to_string()]).collect(),
    };
    grid.cells = vec![String::new(); columns as usize];
    d
}

#[test]
fn a_row_too_wide_for_the_page_is_refused_and_the_widest_that_fits_is_not() {
    // A4 portrait, 20 mm margins: the text width in points, and the most
    // cells it holds at the minimum column width.
    let text_width = (2100.0 - 400.0) * 72.0 / 254.0;
    let fits = (text_width / MIN_COLUMN).floor() as u32;
    assert!(lower(&wide(fits - 1), None, &|_| None, Value::Null).is_ok());
    assert!(matches!(
        lower(&wide(fits), None, &|_| None, Value::Null),
        Err(Error::TooWide { cells, .. }) if cells == fits as usize + 1
    ));
}

#[test]
fn a_missing_brand_asset_is_refused() {
    let theme = DocTheme {
        version: DOC_THEME_VERSION.into(),
        page: PageFormat::A4_PORTRAIT,
        styles: vec![],
        roles: StyleRoles::default(),
        header: Some(PageFurniture {
            tokens: vec![Token::Asset("logo".into())],
        }),
        footer: None,
    };
    assert!(matches!(
        lower(&doc(1), Some(&theme), &|_| None, Value::Null),
        Err(Error::MissingAsset(k)) if k == "logo"
    ));
    // A 90 × 30 px solid-red PNG made for this test (no third-party artwork).
    let png: &'static [u8] = include_bytes!("logo.png");
    let some = |_: &str| {
        Some(BrandAsset {
            bytes: png,
            width: Mm10(300),
            height: Mm10(100),
        })
    };
    let l = lower(&doc(1), Some(&theme), &some, Value::Null).expect("lower");
    let printed = Renderer::new()
        .fill(&l.report, &l.records, l.params)
        .expect("fill");
    let images = printed.pages[0]
        .items
        .iter()
        .filter(|i| matches!(i, PrintItem::Image { .. }))
        .count();
    assert_eq!(images, 1);
}
