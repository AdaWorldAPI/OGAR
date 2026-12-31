//! A letter that was observed is printed with every part in its place.

use ferroreport::print::{PrintDocument, PrintItem};
use ferroreport::{Renderer, Value};
use ogar_doc_ir::area::{AreaMap, DIN5008_LETTER_B_JSON, area_map_from_json};
use ogar_doc_ir::layout::{
    Align, CellLayout, DOC_THEME_VERSION, DocTheme, Margins, Mm10, PageFormat, PageFurniture, Pt10,
    RegionLayout, StyleRoles, TextStyle, Token,
};
use ogar_doc_ir::{
    BBoxRail, DOC_IR_VERSION, DocIr, DocPage, Geometry, Provenance, Rail, Region, RegionKind,
    TableCell,
};
use ogar_render_ferroreport::{BrandAsset, Error, lower_page, page_to_pdf};

const LOGO: &[u8] = include_bytes!("logo.png");
/// Points per step of the page tile, across and down.
const X: f32 = 2100.0 * 72.0 / 254.0 / 256.0;
const Y: f32 = 2970.0 * 72.0 / 254.0 / 256.0;

fn bx(x0: u8, y0: u8, x1: u8, y1: u8) -> BBoxRail {
    BBoxRail {
        tl: Rail { x: x0, y: y0 },
        br: Rail { x: x1, y: y1 },
    }
}

fn region(kind: RegionKind, order: u16, bbox: BBoxRail, text: Option<&str>) -> Region {
    Region {
        kind,
        bbox,
        reading_order: order,
        text: text.map(Into::into),
        cells: vec![],
        children: vec![],
    }
}

/// A table whose columns end at `ends`, from `from`.
fn table(order: u16, from: u8, ends: &[u8], rows: &[&[&str]]) -> Region {
    let mut r = region(
        RegionKind::Table,
        order,
        bx(from, 100, ends[ends.len() - 1], 110),
        None,
    );
    for (row, cells) in rows.iter().enumerate() {
        let mut x = from;
        for (col, t) in cells.iter().enumerate() {
            // The last cell of a short row goes to the end.
            let end = if col + 1 == cells.len() {
                ends[ends.len() - 1]
            } else {
                ends[col]
            };
            r.cells.push(TableCell {
                row: row as u8,
                col: col as u8,
                text: (*t).into(),
                bbox: bx(x, 100, end, 110),
                confidence: 255,
            });
            x = end + 1;
        }
    }
    r
}

fn theme() -> DocTheme {
    let style = |name: &str, bold| TextStyle {
        name: name.into(),
        font_family: None,
        size: Some(Pt10(90)),
        bold: Some(bold),
        italic: None,
        color: None,
        align: None,
        border_top: None,
        border_bottom: None,
    };
    let mut page = PageFormat::A4_PORTRAIT;
    page.margins = Margins {
        top: Mm10(450),
        right: Mm10(150),
        bottom: Mm10(350),
        left: Mm10(190),
    };
    DocTheme {
        version: DOC_THEME_VERSION.into(),
        page,
        styles: vec![style("plain", false), style("strong", true)],
        roles: StyleRoles {
            body: Some("plain".into()),
            table_header: Some("strong".into()),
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
    }
}

/// The parts of an invoice; `lines` are its lines.
fn letter(lines: usize) -> (DocIr, Vec<RegionLayout>) {
    let mut logo = region(RegionKind::Header, 0, bx(140, 5, 236, 36), None);
    logo.children = vec![region(
        RegionKind::Figure,
        0,
        bx(140, 5, 236, 36),
        Some("logo"),
    )];
    let address = region(
        RegionKind::Text,
        1,
        bx(24, 44, 120, 74),
        Some("Café Beispiel\nProbeallee 5\n10000 Potsdam"),
    );
    let mut about = table(
        2,
        156,
        &[200, 236],
        &[
            &["Fälligkeit der ganzen Rechnung", "01.12.2026"],
            &["Rechnungsnr.", "RE/2026/00015"],
            &["Referenz", "R 1"],
        ],
    );
    about.bbox = bx(156, 44, 236, 74);
    let title = region(RegionKind::Text, 3, bx(24, 100, 236, 110), Some("Rechnung"));
    let texts: Vec<[String; 3]> = (1..=lines)
        .map(|n| [format!("Ware {n}"), format!("{n},00"), format!("{n}0,00 €")])
        .collect();
    let mut rows: Vec<Vec<&str>> = vec![vec!["Beschreibung", "Menge", "Betrag"]];
    rows.extend(texts.iter().map(|t| t.iter().map(|s| &**s).collect()));
    rows.push(vec!["Ein Abschnitt über alle Spalten"]);
    let rows: Vec<&[&str]> = rows.iter().map(|r| &r[..]).collect();
    let main = table(4, 24, &[160, 200, 236], &rows);
    let sums = table(
        5,
        160,
        &[200, 236],
        &[&["Netto", "1 €"], &["Gesamt", "2 €"]],
    );
    let foot = region(
        RegionKind::Footer,
        6,
        bx(24, 235, 236, 250),
        Some("IBAN: DE00"),
    );
    let doc = DocIr {
        version: DOC_IR_VERSION.into(),
        source: Provenance::Dom,
        geometry: Geometry::DomOrder,
        content_sha256: [0; 32],
        mime: "text/html".into(),
        pages: vec![DocPage {
            number: 0,
            width: 210,
            height: 297,
            regions: vec![logo, address, about, title, main, sums, foot],
        }],
        fields: vec![],
    };
    let right = |col| CellLayout {
        col: Some(col),
        align: Some(Align::Right),
        ..CellLayout::default()
    };
    let hints = vec![
        RegionLayout {
            region: 4,
            header_row: true,
            cells: vec![right(1), right(2)],
            ..RegionLayout::default()
        },
        RegionLayout {
            region: 5,
            space_before: Some(Mm10(50)),
            cells: vec![
                right(1),
                CellLayout {
                    row: Some(1),
                    style: Some("strong".into()),
                    ..CellLayout::default()
                },
            ],
            ..RegionLayout::default()
        },
    ];
    (doc, hints)
}

/// The shipped letter map without its subject, which flows here.
fn map() -> AreaMap {
    let mut map = area_map_from_json(DIN5008_LETTER_B_JSON).unwrap();
    map.readings.retain(|r| r.meaning != "subject");
    map
}

fn logo(key: &str) -> Option<BrandAsset<'static>> {
    (key == "logo").then_some(BrandAsset {
        bytes: LOGO,
        width: Mm10(400),
        height: Mm10(200),
    })
}

fn printed(doc: &DocIr, hints: &[RegionLayout]) -> PrintDocument {
    let l = lower_page(doc, &map(), &theme(), hints, &logo, Value::Null).unwrap();
    Renderer::new()
        .fill(&l.report, &l.records, l.params)
        .unwrap()
}

/// Every text of a page: `(left, top, width, height, text)`.
fn texts(doc: &PrintDocument, page: usize) -> Vec<(f32, f32, f32, f32, String)> {
    fn walk(items: &[PrintItem], out: &mut Vec<(f32, f32, f32, f32, String)>) {
        for i in items {
            if let PrintItem::Cell(c, _) = i {
                out.push((c.x, c.y, c.w, c.h, c.text.clone()));
            }
        }
    }
    let mut out = vec![];
    walk(&doc.pages[page].items, &mut out);
    out
}

fn find(texts: &[(f32, f32, f32, f32, String)], what: &str) -> (f32, f32, f32, f32) {
    let found: Vec<_> = texts.iter().filter(|t| t.4 == what).collect();
    assert_eq!(found.len(), 1, "{what:?} is there once in {texts:#?}");
    (found[0].0, found[0].1, found[0].2, found[0].3)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

#[test]
fn what_has_a_meaning_stands_in_its_place_and_the_rest_flows_below() {
    let (doc, hints) = letter(3);
    let doc = printed(&doc, &hints);
    assert_eq!(doc.pages.len(), 1);
    let t = texts(&doc, 0);
    let address = find(&t, "Café Beispiel\nProbeallee 5\n10000 Potsdam");
    assert!(
        near(address.0, 24.0 * X) && near(address.1, 44.0 * Y),
        "{address:?}"
    );
    let label = find(&t, "Fälligkeit der ganzen Rechnung");
    assert!(
        near(label.0, 156.0 * X) && near(label.1, 44.0 * Y),
        "{label:?}"
    );
    // It takes two lines, and what is below it makes room.
    let number = find(&t, "RE/2026/00015");
    assert!(number.1 >= label.1 + label.3 - 0.1, "{label:?} {number:?}");
    // By no more than it takes, and the lines after it are as high as ever.
    let last = find(&t, "Referenz");
    assert!(near(number.1, label.1 + label.3), "{label:?} {number:?}");
    assert!(
        near(last.1, number.1 + number.3) && number.3 < 20.0,
        "{number:?} {last:?}"
    );
    let title = find(&t, "Rechnung");
    assert!(near(title.1, 75.0 * Y), "right below the areas: {title:?}");
    let foot = find(&t, "IBAN: DE00");
    assert!(near(foot.1, 235.0 * Y), "{foot:?}");
}

#[test]
fn a_column_is_as_wide_as_its_cells_and_a_cell_can_have_several() {
    let (doc, hints) = letter(3);
    let doc = printed(&doc, &hints);
    let t = texts(&doc, 0);
    let (name, count, sum) = (find(&t, "Ware 2"), find(&t, "2,00"), find(&t, "20,00 €"));
    assert!(near(name.2, 137.0 * X) && near(count.2, 40.0 * X) && near(sum.2, 36.0 * X));
    assert!(near(count.0, 161.0 * X) && near(sum.0, 201.0 * X));
    assert!(name.1 == count.1 && count.1 == sum.1, "one line");
    assert!(near(
        find(&t, "Ein Abschnitt über alle Spalten").2,
        213.0 * X
    ));
    // The space above the sums, above the first of them only.
    let (last, net, all) = (
        find(&t, "Ein Abschnitt über alle Spalten"),
        find(&t, "Netto"),
        find(&t, "Gesamt"),
    );
    assert!(near(net.1 - last.1 - last.3, 50.0 * 72.0 / 254.0));
    assert!(near(all.1, net.1 + net.3));
}

#[test]
fn a_long_letter_has_its_header_footer_and_columns_on_every_page() {
    let (doc, hints) = letter(120);
    let doc = printed(&doc, &hints);
    let n = doc.pages.len();
    assert!(n >= 3, "{n} pages");
    let mut lines = vec![];
    for page in 0..n {
        let t = texts(&doc, page);
        find(&t, "IBAN: DE00");
        find(&t, &format!("Seite {} von {n}", page + 1));
        let address = t.iter().any(|t| t.4.starts_with("Café"));
        assert_eq!(address, page == 0, "the address is on the first page only");
        if t.iter().any(|t| t.4.starts_with("Ware")) {
            find(&t, "Menge");
        }
        let (top, bottom) = (450.0 * 72.0 / 254.0, 2620.0 * 72.0 / 254.0);
        for l in t.iter().filter(|t| t.4.starts_with("Ware")) {
            assert!(l.1 >= top - 0.1 && l.1 + l.3 <= bottom + 0.1, "{l:?}");
            lines.push(l.4.clone());
        }
    }
    let all: Vec<String> = (1..=120).map(|n| format!("Ware {n}")).collect();
    assert_eq!(lines, all, "every line once, in order");
}

#[test]
fn a_table_that_goes_on_has_no_second_header() {
    let (mut doc, mut hints) = letter(3);
    let mut more = table(4, 24, &[160, 200, 236], &[&["Ware 4", "4,00", "40,00 €"]]);
    more.reading_order = 5;
    let regions = &mut doc.pages[0].regions;
    regions[5].reading_order = 6;
    regions[6].reading_order = 7;
    regions.insert(5, more);
    hints[1].region = 6;
    hints.push(RegionLayout {
        region: 5,
        continues: true,
        ..RegionLayout::default()
    });
    let t = texts(&printed(&doc, &hints), 0);
    find(&t, "Menge");
    let (before, after) = (
        find(&t, "Ein Abschnitt über alle Spalten"),
        find(&t, "Ware 4"),
    );
    assert!(near(after.1, before.1 + before.3));
}

#[test]
fn a_letter_with_nothing_that_flows_is_still_a_page() {
    let (mut doc, _) = letter(1);
    doc.pages[0]
        .regions
        .retain(|r| matches!(r.reading_order, 1 | 6));
    let t = texts(&printed(&doc, &[]), 0);
    assert_eq!(t.len(), 3, "address, footer, number of the page: {t:?}");
}

#[test]
fn a_pdf_is_made_and_what_does_not_fit_is_refused() {
    let (doc, hints) = letter(3);
    let pdf = |doc: &DocIr, hints: &[RegionLayout], assets: &dyn Fn(&str) -> _| {
        page_to_pdf(
            &mut Renderer::new(),
            doc,
            &map(),
            &theme(),
            hints,
            assets,
            Value::Null,
        )
    };
    assert!(pdf(&doc, &hints, &logo).unwrap().starts_with(b"%PDF"));
    let none = pdf(&doc, &hints, &|_| None);
    assert!(matches!(none, Err(Error::MissingAsset(k)) if k == "logo"));
    let mut wrong = hints.clone();
    wrong[0].region = 1;
    assert!(matches!(pdf(&doc, &wrong, &logo), Err(Error::Theme(_))));
    let mut two = doc.clone();
    two.pages.push(two.pages[0].clone());
    assert!(matches!(pdf(&two, &hints, &logo), Err(Error::Pages(2))));
}

#[test]
fn nothing_stands_in_the_side_margins() {
    let (mut doc, hints) = letter(1);
    let regions = &mut doc.pages[0].regions;
    regions[3].bbox = bx(0, 100, 255, 110);
    let t = texts(&printed(&doc, &hints), 0);
    let title = find(&t, "Rechnung");
    let mm = 72.0 / 25.4;
    assert!(near(title.0, 19.0 * mm) && near(title.2, (210.0 - 19.0 - 15.0) * mm));
}

#[test]
fn a_picture_flows_with_the_rest() {
    let (mut doc, hints) = letter(1);
    let regions = &mut doc.pages[0].regions;
    let figure = |order, x1| {
        region(
            RegionKind::Figure,
            order,
            bx(24, 100, x1, 110),
            Some("logo"),
        )
    };
    // One on its own, and one inside a region that flows; the second has half
    // the width that the asset says.
    regions[3].children = vec![figure(0, 200)];
    regions.push(figure(7, 47));
    let printed_doc = printed(&doc, &hints);
    let mut sizes = vec![];
    for i in &printed_doc.pages[0].items {
        if let PrintItem::Element(e) = i
            && near(e.x, 24.0 * X)
            && e.alt.as_deref() == Some("logo")
        {
            sizes.push((e.y, e.w, e.h));
        }
    }
    let mm = 72.0 / 25.4;
    assert_eq!(sizes.len(), 2, "{sizes:?}");
    assert!(near(sizes[0].1, 40.0 * mm) && near(sizes[0].2, 20.0 * mm));
    assert!(near(sizes[1].1, 24.0 * X) && near(sizes[1].2, 24.0 * X / 2.0));
    let t = texts(&printed_doc, 0);
    let (title, line) = (find(&t, "Rechnung"), find(&t, "Ware 1"));
    assert!(sizes[0].0 >= title.1 + title.3 - 0.1 && line.1 >= sizes[0].0 + sizes[0].2 - 0.1);
    // The logo of the header is there, so it is the figure that flows which is
    // refused, on its own and inside another region.
    for nested in [true, false] {
        let mut doc = doc.clone();
        let regions = &mut doc.pages[0].regions;
        let figure = if nested {
            &mut regions[3].children[0]
        } else {
            regions.last_mut().unwrap()
        };
        figure.text = Some("nowhere".into());
        let missing = lower_page(&doc, &map(), &theme(), &hints, &logo, Value::Null);
        assert!(matches!(missing, Err(Error::MissingAsset(key)) if key == "nowhere"));
    }
}
