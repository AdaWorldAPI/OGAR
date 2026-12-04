//! Writes a Pandoc Markdown document with awkward values to stdout, and the
//! expected cell texts to the file named by the first argument, one cell per
//! line, tab-separated by table. Feed the Markdown to
//! `pandoc -f markdown-smart -o out.docx` and compare the DOCX table cells
//! with the expected file: every cell must match exactly.
//!
//! `cargo run -p ogar-render-pandoc --example pandoc_parity -- expected.tsv > in.md`

use ogar_render_askama::FieldView;
use ogar_render_pandoc as pandoc;

fn fv(position: u8, label: &str, value: &str) -> FieldView {
    FieldView {
        position,
        label: label.into(),
        predicate: String::new(),
        value: value.into(),
    }
}

fn main() -> std::io::Result<()> {
    let expected_path = std::env::args()
        .nth(1)
        .expect("path for the expected cells");
    // The four raw values, then data that would be Markdown structure if it
    // were not escaped, then the one documented change: a newline in a cell
    // becomes a space.
    let rows = vec![
        fv(0, "azure", "-"),
        fv(1, "entra", ""),
        fv(2, "mdm", "Impl."),
        fv(3, "cie", "offen"),
        fv(4, "# not a heading", "* not a list"),
        fv(5, "pipe | in label", "a | b"),
        fv(6, "<b>raw</b>", "[link](http://x) `code` $x$"),
        fv(7, "1. item", "> quote"),
        fv(8, "under_score", "**bold** _it_ ~sub~ ^sup^"),
        fv(9, "line break", "first\nsecond"),
    ];
    let header: Vec<String> = ["", "Jan", "Feb"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let grid: Vec<Vec<String>> = vec![
        vec!["K01".into(), "offen".into(), "-".into()],
        vec!["K18".into(), "Impl.".into()],
    ];

    let mut md = String::from("---\ntitle: Pandoc parity\nlang: de-DE\n---\n");
    md.push_str(&pandoc::emit_styled("Heading 1", &pandoc::emit_heading("Kunde K18 #1")).unwrap());
    md.push_str(&pandoc::emit_text(
        "Prosa mit *Sternen* und\nZeilenumbruch.",
    ));
    md.push_str(&pandoc::emit_field_view("matrix_row.status", "K18", &rows));
    md.push_str(&pandoc::emit_page_break());
    md.push_str(&pandoc::emit_grid(
        "matrix.by_month",
        "Matrix",
        &header,
        &grid,
    ));
    print!("{md}");

    let mut expected = String::new();
    for f in &rows {
        expected.push_str(&format!("1\t{}\t{}\n", f.label, f.value.replace('\n', " ")));
    }
    expected.push_str("2\t\tJan\tFeb\n");
    expected.push_str("2\tK01\toffen\t-\n");
    expected.push_str("2\tK18\tImpl.\t\n");
    std::fs::write(expected_path, expected)
}
