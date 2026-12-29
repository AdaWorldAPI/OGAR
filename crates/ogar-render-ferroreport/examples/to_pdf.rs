//! Renders a sample resolved document (a heading, text, a field view and a
//! 60-row grid with the raw workbook values blank, `-`, `offen` and `Impl.`)
//! with a branded theme to the PDF named by the first argument. The optional
//! second argument is a PNG or JPEG for the header logo (placed 30 × 10 mm).
//!
//! ```text
//! cargo run -p ogar-render-ferroreport --example to_pdf -- out.pdf [logo.png]
//! ```

use ferroreport::{Renderer, Value};
use ogar_doc_ir::layout::{
    DOC_THEME_VERSION, DocTheme, Line, Margins, Mm10, Orientation, PageFormat, PageFurniture, Pt10,
    Rgb, StyleRoles, TextStyle, Token,
};
use ogar_doc_ir::resolve::{
    GridAxis, ResolvedBlock, ResolvedDoc, ResolvedField, ResolvedGrid, ResolvedSlot, SlotOutcome,
};
use ogar_render_ferroreport::{BrandAsset, to_pdf};

const RED: Rgb = Rgb {
    r: 0xC8,
    g: 0x10,
    b: 0x2E,
};

fn style(name: &str) -> TextStyle {
    TextStyle {
        name: name.into(),
        font_family: None,
        size: None,
        bold: None,
        italic: None,
        color: None,
        align: None,
        border_top: None,
        border_bottom: None,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let out = args.next().ok_or("path for the PDF")?;
    let logo = args.next().map(std::fs::read).transpose()?;

    let months = ["Jan", "Feb", "Mär", "Apr"];
    let raw = ["", "-", "offen", "Impl.", "ok"];
    let rows = 60;
    let grid = ResolvedGrid {
        rows: GridAxis {
            keys: (0..rows).map(|r| vec![r]).collect(),
            labels: (1..=rows).map(|r| vec![format!("K{r:02}")]).collect(),
        },
        columns: GridAxis {
            keys: (0..months.len() as u32).map(|c| vec![c]).collect(),
            labels: months.iter().map(|m| vec![(*m).to_string()]).collect(),
        },
        measures: vec!["status".into()],
        cells: (0..rows as usize)
            .flat_map(|r| (0..months.len()).map(move |c| raw[(r + c) % raw.len()].to_string()))
            .collect(),
    };
    let field = |position, label: &str, value: &str| ResolvedField {
        position,
        depth: 0,
        label: label.into(),
        value: value.into(),
    };
    let doc = ResolvedDoc {
        blocks: vec![
            ResolvedBlock::Heading("Monatsbericht".into()),
            ResolvedBlock::Text("Stand der Berichte je Kunde und Monat.".into()),
            ResolvedBlock::Slot(ResolvedSlot {
                uri: "ogar://report/customer/K18".into(),
                class_view: "customer.card".into(),
                outcome: SlotOutcome::Resolved {
                    class: 1,
                    fields: vec![field(0, "Kunde", "K18"), field(1, "Status", "offen")],
                },
            }),
            ResolvedBlock::Slot(ResolvedSlot {
                uri: "ogar://report/matrix".into(),
                class_view: "matrix.by_month".into(),
                outcome: SlotOutcome::Grid { class: 2, grid },
            }),
        ],
    };

    let mut header = Vec::new();
    if logo.is_some() {
        header.push(Token::Asset("logo".into()));
    }
    header.push(Token::Text("Monatsbericht".into()));
    let theme = DocTheme {
        version: DOC_THEME_VERSION.into(),
        page: PageFormat {
            orientation: Orientation::Portrait,
            margins: Margins {
                top: Mm10(200),
                right: Mm10(150),
                bottom: Mm10(200),
                left: Mm10(150),
            },
            ..PageFormat::A4_PORTRAIT
        },
        styles: vec![
            TextStyle {
                size: Some(Pt10(100)),
                ..style("body")
            },
            TextStyle {
                size: Some(Pt10(180)),
                bold: Some(true),
                color: Some(RED),
                ..style("h1")
            },
            TextStyle {
                bold: Some(true),
                color: Some(RED),
                border_bottom: Some(Line {
                    width: Pt10(10),
                    color: RED,
                }),
                ..style("table header")
            },
            TextStyle {
                size: Some(Pt10(80)),
                color: Some(Rgb {
                    r: 0x55,
                    g: 0x55,
                    b: 0x55,
                }),
                ..style("furniture")
            },
        ],
        roles: StyleRoles {
            body: Some("body".into()),
            headings: vec!["h1".into()],
            table_header: Some("table header".into()),
            page_header: Some("furniture".into()),
            page_footer: Some("furniture".into()),
            ..StyleRoles::default()
        },
        header: Some(PageFurniture { tokens: header }),
        footer: Some(PageFurniture {
            tokens: vec![
                Token::Text("Seite ".into()),
                Token::PageNumber,
                Token::Text(" von ".into()),
                Token::PageCount,
            ],
        }),
    };
    let assets = |key: &str| {
        (key == "logo")
            .then_some(logo.as_deref())
            .flatten()
            .map(|bytes| BrandAsset {
                bytes,
                width: Mm10(300),
                height: Mm10(100),
            })
    };
    let pdf = to_pdf(
        &mut Renderer::new(),
        &doc,
        Some(&theme),
        &assets,
        Value::Null,
    )?;
    std::fs::write(out, pdf)?;
    Ok(())
}
