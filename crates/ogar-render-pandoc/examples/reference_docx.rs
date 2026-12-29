//! Writes a reference `.docx` generated from a sample [`DocTheme`] to the path
//! in the first argument, and a Markdown document that uses it to stdout. The
//! optional second argument is a PNG or JPEG for the header logo (placed
//! 30 × 10 mm); without it the header carries text only.
//!
//! ```text
//! cargo run -p ogar-render-pandoc --example reference_docx -- ref.docx [logo.png] > in.md
//! pandoc -f markdown-smart in.md --reference-doc=ref.docx -o out.docx
//! ```
//!
//! `out.docx` then has the theme's page format, styles, header and footer.

use ogar_doc_ir::layout::{
    Align, DOC_THEME_VERSION, DocTheme, Line, Margins, Mm10, Orientation, PageFormat,
    PageFurniture, Pt10, Rgb, StyleRoles, TextStyle, Token,
};
use ogar_render_pandoc as pandoc;
use ogar_render_pandoc::reference_docx::{BrandAsset, reference_docx};

const RED: Rgb = Rgb {
    r: 0xC8,
    g: 0x10,
    b: 0x2E,
};

fn style(name: &str) -> TextStyle {
    TextStyle {
        name: name.into(),
        font_family: Some("Aptos".into()),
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
    let out = args.next().ok_or("path for the reference .docx")?;
    let logo = args.next().map(std::fs::read).transpose()?;

    let mut header = vec![Token::Text("Monatsbericht  ".into())];
    if logo.is_some() {
        header.push(Token::Asset("logo".into()));
    }
    let theme = DocTheme {
        version: DOC_THEME_VERSION.into(),
        page: PageFormat {
            orientation: Orientation::Landscape,
            margins: Margins {
                top: Mm10(250),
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
                size: Some(Pt10(240)),
                bold: Some(true),
                color: Some(RED),
                ..style("document title")
            },
            TextStyle {
                size: Some(Pt10(160)),
                bold: Some(true),
                color: Some(RED),
                border_bottom: Some(Line {
                    width: Pt10(10),
                    color: RED,
                }),
                ..style("h1")
            },
            TextStyle {
                size: Some(Pt10(120)),
                bold: Some(true),
                ..style("h2")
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
            TextStyle {
                italic: Some(true),
                align: Some(Align::Right),
                ..style("note")
            },
        ],
        roles: StyleRoles {
            body: Some("body".into()),
            title: Some("document title".into()),
            headings: vec!["h1".into(), "h2".into()],
            table_header: Some("table header".into()),
            table_cell: Some("body".into()),
            page_header: Some("furniture".into()),
            page_footer: Some("furniture".into()),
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
    std::fs::write(&out, reference_docx(&theme, &assets)?)?;

    let header_row: Vec<String> = ["", "Jan", "Feb", "Mär"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let rows: Vec<Vec<String>> = (1..=40)
        .map(|k| {
            vec![
                format!("K{k:02}"),
                "offen".into(),
                "-".into(),
                "Impl.".into(),
            ]
        })
        .collect();
    let mut md = String::from("---\ntitle: Monatsbericht\nlang: de-DE\n---\n");
    md.push_str(&pandoc::emit_heading("Übersicht"));
    md.push_str(&pandoc::emit_text("Stand der Berichte je Kunde und Monat."));
    md.push_str(&pandoc::emit_heading_at(2, "Matrix"));
    md.push_str(&pandoc::emit_grid(
        "matrix.by_month",
        "Matrix",
        &header_row,
        &rows,
    ));
    md.push_str(
        &pandoc::emit_styled("note", &pandoc::emit_text("Leere Zellen: nicht gemeldet."))
            .ok_or("style name refused")?,
    );
    print!("{md}");
    Ok(())
}
