//! `ogar-render-ferroreport` — the **ferroreport output adapter**: a resolved
//! OGAR document becomes a PDF through ferroreport's in-memory report model.
//!
//! # The shape (Linear EXO-532)
//!
//! A report is an `ogar-doc-ir` composition, resolved once
//! ([`ogar_doc_ir::resolve::resolve_doc`]); ferroreport is one output adapter
//! on the [`ResolvedDoc`], beside askama (HTML), Typst and Pandoc, and reads
//! the same resolved rows. This crate:
//!
//! - builds ferroreport's [`Report`] **in Rust** from the resolved document and
//!   the customer's [`DocTheme`]: no stored template (`.jrxml`, `.ferro`), no
//!   row builder of its own;
//! - fills it with native [`Record`]s through [`Renderer::fill`]: none of
//!   ferroreport's JSON entry points is called;
//! - depends on ferroreport, never the reverse.
//!
//! # How a document becomes a report
//!
//! A report template is a fixed set of bands filled once per record; a
//! resolved document is a sequence of unlike blocks. The lowering turns the
//! blocks into one record stream and the report into one band per block kind:
//!
//! - every heading, text run, table caption and table row is one record, with
//!   a `kind` field naming which detail band prints it (`print_when`);
//! - a table row of `n` cells prints in the detail band laid out for `n`
//!   cells (one band per width the document uses);
//! - each table is a group keyed by its block number, whose header band is the
//!   table's header row, printed again at the top of every page the table
//!   spans.
//!
//! Every value is a string the resolver already formatted
//! ([`ogar_doc_ir::resolve::ResolvedField::value`]): totals and number formats
//! are computed before rendering, never by ferroreport. An empty value stays an
//! empty cell and `-` stays `-`.
//!
//! # A page that was observed
//!
//! [`lower_page`] prints a [`ogar_doc_ir::DocIr`] instead: a page whose regions
//! have a place, as a letter has. What an area map gives a meaning, and the
//! page's header and footer, stand where they are; the rest flows below them.
//!
//! # What the theme sets
//!
//! Page size, orientation and margins; the font, size, weight, slant, colour,
//! alignment and rules of the body, heading, table-header, table-cell, page
//! header and page footer roles; and the running header and footer (text, page
//! number, page count, date, brand images). A role the theme leaves unset uses
//! this crate's defaults (DejaVu Sans, which ferroreport embeds). A font family
//! ferroreport does not have is substituted by the renderer
//! ([`Renderer::font_substitutions`] lists what was substituted).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use ferroreport::expr::Expr;
use ferroreport::expr::parser::BinOp;
use ferroreport::model::{
    Band, BoxStyle, Calculation, Color, Element, ElementKind, EvaluationTime, Field, FontSpec,
    Group, HAlign, ImageElement, Language, LineSpacing, LineStyle, Margins, Mode, OnErrorType,
    Padding, Parameter, Pen, PositionType, ResetType, Rotation, ScaleImage, SplitType, StretchType,
    Tag, TextContent, TextElement, TextStyle as FrStyle, Truncate, VAlign, Variable, WhenNoData,
    WhenResourceMissing,
};
use ferroreport::value::JavaType;
use ferroreport::{Record, Renderer, Report, Value};
use ogar_doc_ir::layout::{
    Align, DocTheme, LayoutError, Line, Mm10, Orientation, PageFormat, PageFurniture, Rgb,
    TextStyle, Token,
};
use ogar_doc_ir::resolve::{ResolvedBlock, ResolvedDoc, ResolvedGrid, SlotOutcome};

/// The bytes and placed size of one brand asset (e.g. the logo).
#[derive(Debug, Clone, Copy)]
pub struct BrandAsset<'a> {
    /// PNG or JPEG file bytes.
    pub bytes: &'a [u8],
    /// Width as placed in the header or footer.
    pub width: Mm10,
    /// Height as placed.
    pub height: Mm10,
}

mod page;
pub use page::{lower_page, page_to_pdf};

/// Why a document was not lowered or rendered.
#[derive(Debug)]
pub enum Error {
    /// The theme failed [`DocTheme::validate`].
    Theme(LayoutError),
    /// The header or footer names an asset the caller did not supply.
    MissingAsset(String),
    /// A table row is wider than the page can hold at the minimum column width.
    TooWide {
        /// Cells in the row.
        cells: usize,
        /// Text width of the page, in points.
        page_width: f32,
    },
    /// An observed document of more or less than one page was given to be
    /// printed as a page.
    Pages(usize),
    /// ferroreport refused to fill or write the report.
    Render(ferroreport::Error),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Theme(e) => write!(f, "{e}"),
            Self::MissingAsset(k) => write!(f, "header or footer asset `{k}` was not supplied"),
            Self::TooWide { cells, page_width } => write!(
                f,
                "a table row of {cells} cells does not fit a text width of {page_width:.0} pt \
                 at {MIN_COLUMN:.0} pt per cell; use a landscape page or a narrower view"
            ),
            Self::Pages(n) => write!(f, "a document of {n} pages is not one page to print"),
            Self::Render(e) => write!(f, "ferroreport: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ferroreport::Error> for Error {
    fn from(e: ferroreport::Error) -> Self {
        Self::Render(e)
    }
}

/// A lowered document: the report model, its records and its parameters,
/// ready for [`Renderer::fill`].
#[derive(Debug, Clone)]
pub struct Lowered {
    /// The report model, built in Rust.
    pub report: Report,
    /// One record per heading, text, caption and table row, in document order.
    pub records: Vec<Record>,
    /// Report parameters (the render date).
    pub params: HashMap<String, Value>,
}

/// Narrowest table cell, in points. A row that would need narrower cells is
/// refused ([`Error::TooWide`]) instead of printed unreadable.
pub const MIN_COLUMN: f32 = 24.0;

const DEFAULT_FONT: &str = "DejaVu Sans";
const BLOCK: &str = "block";
const KIND: &str = "kind";
const CELLS: &str = "cells";
const HAS_HEADER: &str = "has_header";
const DATE_PARAM: &str = "OGAR_RENDER_DATE";
const PAGE_VAR: &str = "OGAR_PAGE";

/// The record kinds, one detail band each (tables: one per width).
const HEADING: &str = "heading";
const TEXT: &str = "text";
const CAPTION: &str = "caption";
const ROW: &str = "row";

fn cell_field(i: usize) -> String {
    format!("c{i}")
}

fn header_field(i: usize) -> String {
    format!("h{i}")
}

// ── the block stream ─────────────────────────────────────────────────────

/// One presented line of the document before it becomes a record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Presented {
    Heading(String),
    Text(String),
    Caption(String),
    Row {
        header: Option<Vec<String>>,
        cells: Vec<String>,
    },
}

/// The document as presented lines, each with its block number (a table's
/// rows share one; anything else gets its own).
fn lines(doc: &ResolvedDoc) -> Vec<(u32, Presented)> {
    let mut out = Vec::new();
    let mut block = 0u32;
    let mut next = || {
        block += 1;
        block
    };
    for b in &doc.blocks {
        match b {
            ResolvedBlock::Heading(t) => out.push((next(), Presented::Heading(t.clone()))),
            ResolvedBlock::Text(t) => out.push((next(), Presented::Text(t.clone()))),
            ResolvedBlock::Slot(slot) => match &slot.outcome {
                SlotOutcome::Resolved { fields, .. } => {
                    out.push((next(), Presented::Caption(slot.class_view.clone())));
                    let b = next();
                    for f in fields {
                        out.push((
                            b,
                            Presented::Row {
                                header: None,
                                cells: vec![f.label.clone(), f.value.clone()],
                            },
                        ));
                    }
                }
                SlotOutcome::Grid { grid, .. } => {
                    out.push((next(), Presented::Caption(slot.class_view.clone())));
                    let b = next();
                    let (header, rows) = grid_table(grid);
                    for cells in rows {
                        out.push((
                            b,
                            Presented::Row {
                                header: Some(header.clone()),
                                cells,
                            },
                        ));
                    }
                }
                SlotOutcome::Fallback { content_sha256_hex } => out.push((
                    next(),
                    Presented::Text(format!(
                        "unresolved {} — snapshot sha256:{content_sha256_hex}",
                        slot.class_view
                    )),
                )),
                SlotOutcome::Unresolvable => {
                    out.push((
                        next(),
                        Presented::Text(format!("unresolvable: {}", slot.uri)),
                    ));
                }
            },
        }
    }
    out
}

/// A grid as a header row and body rows: the row label first, then one cell
/// per column (per column × measure when there are several measures). Labels
/// of a multi-dimension axis are joined with `/`, as the other renderers do.
fn grid_table(grid: &ResolvedGrid) -> (Vec<String>, Vec<Vec<String>>) {
    let nm = grid.measures.len();
    let mut header = vec![String::new()];
    for labels in &grid.columns.labels {
        let col = labels.join("/");
        if nm <= 1 {
            header.push(col);
        } else {
            header.extend(grid.measures.iter().map(|m| format!("{col}/{m}")));
        }
    }
    let rows = grid
        .rows
        .labels
        .iter()
        .enumerate()
        .map(|(r, labels)| {
            let mut row = vec![labels.join("/")];
            for c in 0..grid.columns.keys.len() {
                for m in 0..nm.max(1) {
                    row.push(grid.cell(r, c, m).unwrap_or("").to_string());
                }
            }
            row
        })
        .collect();
    (header, rows)
}

// ── units and styles ─────────────────────────────────────────────────────

/// Tenths of a millimetre → points.
fn pt(v: Mm10) -> f32 {
    v.0 as f32 * 72.0 / 254.0
}

fn color(c: Rgb) -> Color {
    Color {
        r: c.r,
        g: c.g,
        b: c.b,
    }
}

fn halign(a: Align) -> HAlign {
    match a {
        Align::Left => HAlign::Left,
        Align::Center => HAlign::Center,
        Align::Right => HAlign::Right,
        Align::Justify => HAlign::Justified,
    }
}

/// A resolved role style: the theme's settings over this crate's defaults.
#[derive(Debug, Clone)]
struct Look {
    font: String,
    size: f32,
    bold: bool,
    italic: bool,
    color: Color,
    halign: HAlign,
    top: Option<Line>,
    bottom: Option<Line>,
}

impl Look {
    fn new(size: f32, bold: bool, theme: Option<&TextStyle>) -> Look {
        let mut l = Look {
            font: DEFAULT_FONT.to_string(),
            size,
            bold,
            italic: false,
            color: Color::BLACK,
            halign: HAlign::Left,
            top: None,
            bottom: None,
        };
        if let Some(s) = theme {
            if let Some(f) = &s.font_family {
                l.font.clone_from(f);
            }
            if let Some(z) = s.size {
                l.size = f32::from(z.0) / 10.0;
            }
            if let Some(b) = s.bold {
                l.bold = b;
            }
            if let Some(i) = s.italic {
                l.italic = i;
            }
            if let Some(c) = s.color {
                l.color = color(c);
            }
            if let Some(a) = s.align {
                l.halign = halign(a);
            }
            l.top = s.border_top;
            l.bottom = s.border_bottom;
        }
        l
    }

    /// The height of one line of this look, with padding.
    fn line_height(&self) -> f32 {
        (self.size * 1.4 + 4.0).ceil()
    }

    fn style(&self) -> FrStyle {
        FrStyle {
            font: FontSpec {
                name: self.font.clone(),
                size: self.size,
                bold: self.bold,
                italic: self.italic,
                underline: false,
                strike: false,
                pdf_font: None,
            },
            halign: self.halign,
            valign: VAlign::Top,
            line_spacing: LineSpacing::Single,
            rotation: Rotation::None,
        }
    }

    fn boxed(&self) -> BoxStyle {
        let mut b = BoxStyle::plain(self.color);
        b.padding = Padding {
            top: 2.0,
            left: 2.0,
            bottom: 2.0,
            right: 2.0,
        };
        let pen = |l: Line| Pen {
            width: f32::from(l.width.0) / 10.0,
            color: color(l.color),
            style: LineStyle::Solid,
        };
        if let Some(l) = self.top {
            b.top = pen(l);
        }
        if let Some(l) = self.bottom {
            b.bottom = pen(l);
        }
        b
    }
}

/// The role looks of a theme (or the defaults without one).
struct Looks {
    heading: Look,
    text: Look,
    caption: Look,
    header_cell: Look,
    cell: Look,
    page_header: Look,
    page_footer: Look,
}

impl Looks {
    fn new(theme: Option<&DocTheme>) -> Looks {
        let style = |name: Option<&String>| {
            theme.and_then(|t| name.and_then(|n| t.styles.iter().find(|s| &s.name == n)))
        };
        let roles = theme.map(|t| &t.roles);
        let body = style(roles.and_then(|r| r.body.as_ref()));
        let mut caption = Look::new(9.0, false, body);
        caption.italic = true;
        caption.top = None;
        caption.bottom = None;
        Looks {
            heading: Look::new(14.0, true, style(roles.and_then(|r| r.headings.first()))),
            text: Look::new(10.0, false, body),
            caption,
            header_cell: Look::new(
                10.0,
                true,
                style(roles.and_then(|r| r.table_header.as_ref())),
            ),
            cell: Look::new(
                10.0,
                false,
                style(roles.and_then(|r| r.table_cell.as_ref())).or(body),
            ),
            page_header: Look::new(
                8.0,
                false,
                style(roles.and_then(|r| r.page_header.as_ref())),
            ),
            page_footer: Look::new(
                8.0,
                false,
                style(roles.and_then(|r| r.page_footer.as_ref())),
            ),
        }
    }
}

// ── elements and bands ───────────────────────────────────────────────────

fn element(x: f32, y: f32, w: f32, h: f32, kind: ElementKind) -> Element {
    Element {
        key: None,
        x,
        y,
        width: w,
        height: h,
        position_type: PositionType::Float,
        stretch_type: StretchType::RelativeToTallestObject,
        mode: Mode::Transparent,
        forecolor: Color::BLACK,
        backcolor: Color::WHITE,
        print_when: None,
        remove_line_when_blank: false,
        print_when_detail_overflows: false,
        print_repeated_values: true,
        print_in_first_whole_band: false,
        print_when_group_changes: None,
        conditional: None,
        tag: None,
        link: None,
        hints: None,
        kind,
    }
}

/// A text element showing `expr`, evaluated at `time`.
fn text(
    x: f32,
    w: f32,
    look: &Look,
    expr: Expr,
    time: EvaluationTime,
    tag: Option<Tag>,
) -> Element {
    let mut e = element(
        x,
        0.0,
        w,
        look.line_height(),
        ElementKind::Text(TextElement {
            content: TextContent::Expression {
                expr: Some(expr),
                pattern: None,
                pattern_expr: None,
                blank_when_null: true,
                evaluation_time: time,
                evaluation_group: None,
            },
            style: look.style(),
            boxed: look.boxed(),
            stretch: true,
            markup: ferroreport::rich::Markup::None,
            truncate: Truncate::default(),
            field: None,
        }),
    );
    e.forecolor = look.color;
    e.tag = tag;
    e
}

fn field(name: &str) -> Expr {
    Expr::Field(name.into())
}

fn lit(s: &str) -> Expr {
    Expr::Lit(Value::Str(Arc::from(s)))
}

fn eq(l: Expr, r: Expr) -> Expr {
    Expr::Binary(BinOp::Eq, Box::new(l), Box::new(r))
}

fn and(l: Expr, r: Expr) -> Expr {
    Expr::And(Box::new(l), Box::new(r))
}

fn band(height: f32, print_when: Option<Expr>, elements: Vec<Element>) -> Band {
    Band {
        height,
        split_type: SplitType::Stretch,
        print_when,
        elements,
    }
}

fn is_kind(kind: &str) -> Expr {
    eq(field(KIND), lit(kind))
}

fn is_row_of(n: usize) -> Expr {
    and(
        is_kind(ROW),
        eq(field(CELLS), Expr::Lit(Value::Int(n as i32))),
    )
}

/// A row of `n` equal cells across `width`, showing the fields `name(i)`.
fn cells_band(
    n: usize,
    width: f32,
    look: &Look,
    name: fn(usize) -> String,
    tag: Tag,
    print_when: Expr,
) -> Band {
    let w = width / n as f32;
    let elements = (0..n)
        .map(|i| {
            text(
                i as f32 * w,
                w,
                look,
                field(&name(i)),
                EvaluationTime::Now,
                Some(tag),
            )
        })
        .collect();
    band(look.line_height(), Some(print_when), elements)
}

/// A picture as large as its box allows, keeping its shape.
fn picture(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    key: &str,
    asset: &BrandAsset,
    halign: HAlign,
) -> Element {
    let mut img = element(
        x,
        y,
        w,
        h,
        ElementKind::Image(ImageElement {
            expr: Some(Expr::Lit(Value::Bytes(Arc::from(asset.bytes)))),
            real: None,
            tooltip: Some(lit(key)),
            scale: ScaleImage::RetainShape,
            halign,
            valign: VAlign::Middle,
            boxed: BoxStyle::plain(Color::BLACK),
            on_error: OnErrorType::Error,
        }),
    );
    img.position_type = PositionType::Fix;
    img.stretch_type = StretchType::NoStretch;
    img
}

/// A running header or footer band: brand images first, left to right, then
/// one text element with every other token, which shows the page count by
/// being evaluated once the report is done.
fn furniture_band<'a>(
    f: &PageFurniture,
    width: f32,
    look: &Look,
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
) -> Result<Band, Error> {
    let mut elements = Vec::new();
    let mut x = 0.0f32;
    let mut height = look.line_height();
    let mut parts: Vec<Expr> = Vec::new();
    let mut late = false;
    for t in &f.tokens {
        match t {
            Token::Text(s) => parts.push(lit(s)),
            Token::PageNumber => parts.push(Expr::Var(PAGE_VAR.into())),
            Token::PageCount => {
                parts.push(Expr::Var("PAGE_NUMBER".into()));
                late = true;
            }
            Token::Date => parts.push(Expr::Param(DATE_PARAM.into())),
            Token::Asset(key) => {
                let a = assets(key).ok_or_else(|| Error::MissingAsset(key.clone()))?;
                let (w, h) = (pt(a.width), pt(a.height));
                let img = picture(x, 0.0, w, h, key, &a, HAlign::Left);
                elements.push(img);
                x += w + 6.0;
                height = height.max(h);
            }
        }
    }
    if !parts.is_empty() {
        let expr = parts
            .into_iter()
            .reduce(|l, r| Expr::Binary(BinOp::Add, Box::new(l), Box::new(r)))
            .expect("non-empty");
        // `+` on a string and a number concatenates; a leading number is
        // turned into text by starting from an empty string.
        let expr = Expr::Binary(BinOp::Add, Box::new(lit("")), Box::new(expr));
        // `Auto`: every variable is read at its own reset time, so the
        // page-reset copy gives the current page and `PAGE_NUMBER` (reset at
        // report end) the total — JasperReports' "page X of Y" in one field.
        let time = if late {
            EvaluationTime::Auto
        } else {
            EvaluationTime::Now
        };
        let mut e = text(x, (width - x).max(MIN_COLUMN), look, expr, time, None);
        e.position_type = PositionType::Fix;
        e.stretch_type = StretchType::NoStretch;
        elements.push(e);
    }
    Ok(band(height, None, elements))
}

// ── the lowering ─────────────────────────────────────────────────────────

/// Lower a resolved document (and optionally a theme) to a ferroreport
/// report, its records and its parameters. `assets` resolves the theme's
/// header and footer brand assets; `date` is what a [`Token::Date`] shows
/// (the lowering reads no clock).
///
/// # Errors
///
/// [`Error::Theme`] for an invalid theme, [`Error::MissingAsset`] for an
/// asset `assets` does not supply, [`Error::TooWide`] for a table row the
/// page cannot hold.
pub fn lower<'a>(
    doc: &ResolvedDoc,
    theme: Option<&DocTheme>,
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
    date: Value,
) -> Result<Lowered, Error> {
    if let Some(t) = theme {
        t.validate().map_err(Error::Theme)?;
    }
    let page = theme.map_or(PageFormat::A4_PORTRAIT, |t| t.page);
    let (pw, ph) = page.oriented();
    let margins = Margins {
        left: pt(page.margins.left),
        right: pt(page.margins.right),
        top: pt(page.margins.top),
        bottom: pt(page.margins.bottom),
    };
    let width = pt(pw) - margins.left - margins.right;
    let looks = Looks::new(theme);

    let lines = lines(doc);
    let widths: BTreeSet<usize> = lines
        .iter()
        .filter_map(|(_, l)| match l {
            Presented::Row { cells, .. } => Some(cells.len()),
            _ => None,
        })
        .collect();
    if let Some(&n) = widths.iter().next_back()
        && width / (n as f32) < MIN_COLUMN
    {
        return Err(Error::TooWide {
            cells: n,
            page_width: width,
        });
    }
    let max_cells = widths.iter().next_back().copied().unwrap_or(0);

    // Fields: block, kind, cells, has_header, c0.., h0...
    let string = |name: String| Field {
        name,
        class: JavaType::String,
    };
    let mut fields = vec![
        Field {
            name: BLOCK.into(),
            class: JavaType::Integer,
        },
        string(KIND.into()),
        Field {
            name: CELLS.into(),
            class: JavaType::Integer,
        },
        Field {
            name: HAS_HEADER.into(),
            class: JavaType::Boolean,
        },
    ];
    fields.extend((0..max_cells.max(1)).map(|i| string(cell_field(i))));
    fields.extend((0..max_cells).map(|i| string(header_field(i))));

    // Detail bands: one per kind, one per table width.
    let block_line = |look: &Look, kind: &str, tag: Option<Tag>| {
        band(
            look.line_height(),
            Some(is_kind(kind)),
            vec![text(
                0.0,
                width,
                look,
                field(&cell_field(0)),
                EvaluationTime::Now,
                tag,
            )],
        )
    };
    let mut detail = vec![
        block_line(&looks.heading, HEADING, Some(Tag::Heading(1))),
        block_line(&looks.text, TEXT, None),
        block_line(&looks.caption, CAPTION, None),
    ];
    for &n in &widths {
        detail.push(cells_band(
            n,
            width,
            &looks.cell,
            cell_field,
            Tag::DataCell,
            is_row_of(n),
        ));
    }

    // One group per table: its header row repeats on every page it spans.
    let header_bands = widths
        .iter()
        .map(|&n| {
            cells_band(
                n,
                width,
                &looks.header_cell,
                header_field,
                Tag::HeaderCell,
                and(is_row_of(n), field(HAS_HEADER)),
            )
        })
        .collect();
    let groups = vec![table_group(header_bands)];

    let furniture = |f: Option<&PageFurniture>, look: &Look| {
        f.map(|f| furniture_band(f, width, look, assets))
            .transpose()
    };
    let page_header = furniture(theme.and_then(|t| t.header.as_ref()), &looks.page_header)?;
    let page_footer = furniture(theme.and_then(|t| t.footer.as_ref()), &looks.page_footer)?;

    let report = Report {
        name: "ogar-document".into(),
        page_width: pt(pw),
        page_height: pt(ph),
        landscape: page.orientation == Orientation::Landscape,
        column_width: width,
        margins,
        fields,
        groups,
        page_header,
        detail,
        page_footer,
        ..empty_report()
    };

    let records = lines
        .into_iter()
        .map(|(block, line)| record(block, line))
        .collect();
    let mut params = HashMap::new();
    params.insert(DATE_PARAM.to_string(), date);
    Ok(Lowered {
        report,
        records,
        params,
    })
}

/// The group of a table: its header row again on every page it spans.
fn table_group(header: Vec<Band>) -> Group {
    Group {
        name: BLOCK.into(),
        expression: Some(field(BLOCK)),
        start_new_page: false,
        start_new_column: false,
        reprint_header_on_each_page: true,
        min_height_to_start_new_page: 0.0,
        header,
        footer: Vec::new(),
    }
}

/// A report with nothing in it but the date and the number of the page.
fn empty_report() -> Report {
    Report {
        name: String::new(),
        resource_bundle: None,
        when_resource_missing: WhenResourceMissing::default(),
        language: Language::Java,
        page_width: 0.0,
        page_height: 0.0,
        landscape: false,
        column_width: 0.0,
        column_count: 1,
        column_spacing: 0.0,
        margins: Margins {
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        },
        when_no_data: WhenNoData::BlankPage,
        title_new_page: false,
        summary_new_page: false,
        summary_with_page_header_and_footer: false,
        float_column_footer: false,
        parameters: vec![Parameter {
            name: DATE_PARAM.into(),
            class: JavaType::Date,
            default: None,
        }],
        fields: Vec::new(),
        variables: vec![Variable {
            name: PAGE_VAR.into(),
            class: JavaType::Integer,
            calculation: Calculation::Nothing,
            reset: ResetType::Page,
            increment: ResetType::None,
            expression: Some(Expr::Var("PAGE_NUMBER".into())),
            initial: None,
        }],
        groups: Vec::new(),
        background: None,
        title: None,
        page_header: None,
        column_header: None,
        detail: Vec::new(),
        column_footer: None,
        page_footer: None,
        last_page_footer: None,
        summary: None,
        no_data: None,
        datasets: Vec::new(),
        query: None,
        uses_data_source: false,
        horizontal: false,
        pdf: Default::default(),
        office: Default::default(),
        ignore_pagination: false,
        warnings: Vec::new(),
    }
}

fn record(block: u32, line: Presented) -> Record {
    let mut r = Record::new();
    let s = |v: &str| Value::Str(Arc::from(v));
    r.insert(BLOCK.into(), Value::Int(block as i32));
    let (kind, cells, header) = match line {
        Presented::Heading(t) => (HEADING, vec![t], None),
        Presented::Text(t) => (TEXT, vec![t], None),
        Presented::Caption(t) => (CAPTION, vec![t], None),
        Presented::Row { header, cells } => (ROW, cells, header),
    };
    r.insert(KIND.into(), s(kind));
    r.insert(CELLS.into(), Value::Int(cells.len() as i32));
    r.insert(HAS_HEADER.into(), Value::Bool(header.is_some()));
    for (i, c) in cells.iter().enumerate() {
        r.insert(cell_field(i), s(c));
    }
    for (i, h) in header.iter().flatten().enumerate() {
        r.insert(header_field(i), s(h));
    }
    r
}

/// Lower and render a resolved document to PDF with `renderer` (which carries
/// locale, registered fonts and PDF options).
///
/// # Errors
///
/// See [`lower`] and [`Error::Render`].
pub fn to_pdf<'a>(
    renderer: &mut Renderer,
    doc: &ResolvedDoc,
    theme: Option<&DocTheme>,
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
    date: Value,
) -> Result<Vec<u8>, Error> {
    let l = lower(doc, theme, assets, date)?;
    let printed = renderer.fill(&l.report, &l.records, l.params)?;
    Ok(renderer.to_pdf(&printed)?)
}
