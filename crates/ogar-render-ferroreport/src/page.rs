//! An observed page (`doc.v1`) as a PDF: regions at their place, and a flow.
//!
//! A letter is not a sequence of blocks: its address stands in the window of
//! the envelope. [`ogar_doc_ir::DocIr`] has the place of every region and cell
//! on the page tile, and an [`AreaMap`] says which places mean something. So:
//!
//! - a [`RegionKind::Header`] or [`RegionKind::Footer`] region stands at its box
//!   on every page;
//! - any other region that the map gives a meaning stands at its box on the
//!   first page;
//! - the rest flows, in reading order, from below the last of those to the
//!   bottom margin and over as many pages as it takes. Of its box only the
//!   horizontal extent counts.
//!
//! A cell is as wide as its own box, so columns have the widths that the
//! producer gave them and a cell over several columns needs nothing more. How
//! regions and cells look is in the [`RegionLayout`] hints and the theme, never
//! in the observation.

use super::*;
use ogar_doc_ir::area::{AreaMap, Band as PageBand};
use ogar_doc_ir::layout::{RegionLayout, validate_regions};
use ogar_doc_ir::{BBoxRail, DocIr, Region, RegionKind};

/// What a picture is, by its name.
type Assets<'f, 'a> = &'f dyn Fn(&str) -> Option<BrandAsset<'a>>;

const SHAPE: &str = "shape";
const HEAD: &str = "head";

/// One printed cell: where it is on the page, across, and how it looks.
#[derive(Debug, Clone)]
struct Cell {
    x: f32,
    w: f32,
    look: Look,
    text: String,
}

/// One printed line of cells, or a picture, with the space above it.
#[derive(Debug, Clone, Default)]
struct Row {
    space: f32,
    cells: Vec<Cell>,
    /// A picture and what it is called. Its record has nothing to say, so each
    /// picture is a shape of its own.
    picture: Option<(String, Element)>,
}

/// What a line of a template has of a row: all but the texts.
type Shape = String;

impl Row {
    fn shape(&self) -> Shape {
        let cells = self.cells.iter().map(|c| (c.x, c.w, &c.look));
        let cells: Vec<_> = cells.collect();
        let picture = self.picture.as_ref();
        let picture = picture.map(|(key, p)| (key, p.x, p.width, p.height));
        format!("{:?}{cells:?}{picture:?}", self.space)
    }

    fn height(&self) -> f32 {
        let lines = self.cells.iter().map(|c| c.look.line_height());
        let picture = self.picture.as_ref().map_or(1.0, |(_, p)| p.height);
        lines.fold(picture, f32::max)
    }

    /// The elements of the row at `y`, each showing what `expr` gives.
    fn elements(&self, left: f32, y: f32, tag: Tag, expr: impl Fn(usize) -> Expr) -> Vec<Element> {
        let h = self.height();
        let picture = self.picture.clone().map(|(_, mut p)| {
            p.x -= left;
            p.y = y;
            p
        });
        let cells = self.cells.iter().enumerate();
        let cells = cells.map(|(i, c)| {
            let tag = (self.cells.len() > 1).then_some(tag);
            let mut e = text(c.x - left, c.w, &c.look, expr(i), EvaluationTime::Now, tag);
            e.y = y;
            e.height = h;
            e
        });
        picture.into_iter().chain(cells).collect()
    }
}

/// The page in points, and the text area that everything is kept inside.
struct Sheet {
    width: f32,
    height: f32,
    margins: Margins,
}

impl Sheet {
    /// Left edge and width of a box, inside the side margins.
    fn across(&self, b: &BBoxRail) -> (f32, f32) {
        let at = |x: u16| f32::from(x) / 256.0 * self.width;
        let right = self.width - self.margins.right;
        let from = at(b.tl.x.into()).clamp(self.margins.left, right - 1.0);
        let to = at(u16::from(b.br.x) + 1).clamp(from + 1.0, right.max(from + 1.0));
        (from, to - from)
    }

    /// Top and bottom of a box.
    fn down(&self, b: &BBoxRail) -> (f32, f32) {
        let at = |y: u16| f32::from(y) / 256.0 * self.height;
        (at(b.tl.y.into()), at(u16::from(b.br.y) + 1))
    }
}

/// What the looks of a region's cells are made of.
struct Styles<'a> {
    theme: &'a DocTheme,
    hint: Option<&'a RegionLayout>,
    /// The style that the area map gives the region, if the theme has it.
    of_area: Option<&'a TextStyle>,
}

impl<'a> Styles<'a> {
    fn named(&self, name: &str) -> Option<&'a TextStyle> {
        self.theme.styles.iter().find(|s| s.name == name)
    }

    /// The look of a cell, or of a region that is a text (`cell` is `None`).
    fn look(&self, cell: Option<(u8, u8)>) -> Look {
        let roles = &self.theme.roles;
        let header =
            cell.is_some_and(|(row, _)| row == 0) && self.hint.is_some_and(|h| h.header_row);
        let role = match cell {
            Some(_) if header => roles.table_header.as_ref(),
            Some(_) => roles.table_cell.as_ref().or(roles.body.as_ref()),
            None => roles.body.as_ref(),
        };
        let own = self.hint.and_then(|h| h.style.as_ref());
        let mut style = own.and_then(|n| self.named(n)).or(self.of_area);
        if header || style.is_none() {
            style = role.and_then(|n| self.named(n));
        }
        let mut align = None;
        if let (Some((row, col)), Some(hint)) = (cell, self.hint) {
            for c in &hint.cells {
                if c.row.is_some_and(|r| r != row) || c.col.is_some_and(|n| n != col) {
                    continue;
                }
                style = c.style.as_ref().and_then(|n| self.named(n)).or(style);
                align = c.align.or(align);
            }
        }
        let mut look = Look::new(10.0, header, style);
        if let Some(a) = align {
            look.halign = halign(a);
        }
        look
    }
}

/// The rows of a region: those of its cells, or its text, then its children's.
/// With `assets` its pictures are rows too, each as large as its asset says and
/// no wider than its box. Without, they stand at their places ([`pictures`]).
fn rows<'a>(
    region: &Region,
    sheet: &Sheet,
    styles: &Styles,
    assets: Option<Assets<'_, 'a>>,
) -> Result<Vec<Row>, Error> {
    let mut out = Vec::new();
    let mut cells: Vec<_> = region.cells.iter().collect();
    cells.sort_by_key(|c| (c.row, c.col));
    for of_row in cells.chunk_by(|a, b| a.row == b.row) {
        let cells = of_row.iter().map(|c| {
            let (x, w) = sheet.across(&c.bbox);
            Cell {
                x,
                w,
                look: styles.look(Some((c.row, c.col))),
                text: c.text.clone(),
            }
        });
        out.push(Row {
            cells: cells.collect(),
            ..Row::default()
        });
    }
    let (x, w) = sheet.across(&region.bbox);
    match (region.kind, &region.text, assets) {
        (RegionKind::Figure, Some(key), Some(assets)) => {
            let asset = assets(key).ok_or_else(|| Error::MissingAsset(key.clone()))?;
            let (own, h) = (pt(asset.width).max(1.0), pt(asset.height));
            let (w, h) = (own.min(w), h * (w / own).min(1.0));
            let e = picture(x, 0.0, w, h, key, &asset, HAlign::Left);
            out.push(Row {
                picture: Some((key.clone(), e)),
                ..Row::default()
            });
        }
        (RegionKind::Figure, ..) | (_, None, _) => {}
        (_, Some(t), _) => {
            let look = styles.look(None);
            let text = t.clone();
            out.push(Row {
                cells: vec![Cell { x, w, look, text }],
                ..Row::default()
            });
        }
    }
    for child in &region.children {
        out.extend(rows(child, sheet, styles, assets)?);
    }
    Ok(out)
}

/// The pictures of a region, each at its own box.
fn pictures<'a>(
    region: &Region,
    sheet: &Sheet,
    assets: Assets<'_, 'a>,
    out: &mut Vec<Element>,
) -> Result<(), Error> {
    if let (RegionKind::Figure, Some(key)) = (region.kind, &region.text) {
        let asset = assets(key).ok_or_else(|| Error::MissingAsset(key.clone()))?;
        let (x, w) = sheet.across(&region.bbox);
        let (top, bottom) = sheet.down(&region.bbox);
        // As large as the asset says, and never larger than its place.
        let h = (bottom - top).min(pt(asset.height));
        out.push(picture(x, top, w, h, key, &asset, HAlign::Right));
    }
    for child in &region.children {
        pictures(child, sheet, assets, out)?;
    }
    Ok(())
}

/// Elements that stand together: what is in them moves nothing outside.
fn frame(x: f32, y: f32, w: f32, h: f32, children: Vec<Element>) -> Element {
    let boxed = BoxStyle::plain(Color::BLACK);
    let mut e = element(x, y, w, h, ElementKind::Frame { children, boxed });
    e.stretch_type = StretchType::NoStretch;
    e
}

/// A region at its place: its rows one below the other in a frame of its own, so
/// that a cell of two lines moves those below it and nothing beside it. Each row
/// is a frame too: it is as high as its highest cell, and moves as a whole.
fn placed(region: &Region, sheet: &Sheet, rows: &[Row]) -> Option<Element> {
    let (top, bottom) = sheet.down(&region.bbox);
    let (left, width) = sheet.across(&region.bbox);
    let mut children = Vec::new();
    let mut y = 0.0;
    for row in rows {
        let texts = |i: usize| lit(&row.cells[i].text);
        let cells = row.elements(left, 0.0, Tag::DataCell, texts);
        children.push(frame(0.0, y, width, row.height(), cells));
        y += row.height();
    }
    let mut e = frame(left, top, width, y.max(bottom - top), children);
    e.position_type = PositionType::Fix;
    (!rows.is_empty()).then_some(e)
}

fn int(name: &str, value: usize) -> Expr {
    eq(field(name), Expr::Lit(Value::Int(value as i32)))
}

/// One band per shape, printed for the records that `by` names it for.
fn bands(shapes: &[Row], by: &str, name: fn(usize) -> String, tag: Tag) -> Vec<Band> {
    let of = |(i, row): (usize, &Row)| {
        let elements = row.elements(0.0, row.space, tag, |c| field(&name(c)));
        let mut b = band(row.space + row.height(), Some(int(by, i + 1)), elements);
        b.split_type = SplitType::Prevent;
        b
    };
    shapes.iter().enumerate().map(of).collect()
}

/// The number of a row's shape, from 1.
fn number(shapes: &mut Vec<Row>, row: &Row) -> usize {
    let shape = row.shape();
    let known = shapes.iter().position(|s| s.shape() == shape);
    1 + known.unwrap_or_else(|| {
        shapes.push(row.clone());
        shapes.len() - 1
    })
}

/// Lower an observed page to a report (see the [module](self) for what stands
/// where). `map` says which places mean something, `hints` how regions look;
/// `assets` has the pictures, those of the theme and those that a
/// [`RegionKind::Figure`] names by its text. `date` is what a [`Token::Date`]
/// shows.
///
/// # Errors
///
/// [`Error::Pages`] unless the document has one page, [`Error::Theme`] for an
/// invalid theme or hints that do not fit the page, [`Error::MissingAsset`].
pub fn lower_page<'a>(
    doc: &DocIr,
    map: &AreaMap,
    theme: &DocTheme,
    hints: &[RegionLayout],
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
    date: Value,
) -> Result<Lowered, Error> {
    let [page] = &doc.pages[..] else {
        return Err(Error::Pages(doc.pages.len()));
    };
    theme.validate().map_err(Error::Theme)?;
    validate_regions(hints, page, theme).map_err(Error::Theme)?;
    let (pw, ph) = theme.page.oriented();
    let m = theme.page.margins;
    let sheet = Sheet {
        width: pt(pw),
        height: pt(ph),
        margins: Margins {
            left: pt(m.left),
            right: pt(m.right),
            top: pt(m.top),
            bottom: pt(m.bottom),
        },
    };

    // What stands at its place is behind every page, or behind the first.
    let mut fixed = Vec::new();
    let mut start = sheet.margins.top;
    let mut shapes: Vec<Row> = Vec::new();
    let mut heads: Vec<Row> = Vec::new();
    let mut records = Vec::new();
    let mut block = 0;
    let mut head: Option<Row> = None;

    let mut order: Vec<usize> = (0..page.regions.len()).collect();
    order.sort_by_key(|&i| page.regions[i].reading_order);
    for i in order {
        let region = &page.regions[i];
        let hint = hints.iter().find(|h| usize::from(h.region) == i);
        let reading = map.reading_for(region);
        let styles = Styles {
            theme,
            hint,
            of_area: reading.and_then(|r| theme.styles.iter().find(|s| s.name == r.style)),
        };
        let furniture = PageBand::of(region.kind) != PageBand::Body;
        if furniture || reading.is_some() {
            let rows = rows(region, &sheet, &styles, None)?;
            let mut elements = Vec::from_iter(placed(region, &sheet, &rows));
            pictures(region, &sheet, assets, &mut elements)?;
            if !furniture {
                let first = Expr::Lit(Value::Int(1));
                for e in &mut elements {
                    e.print_when = Some(eq(Expr::Var("PAGE_NUMBER".into()), first.clone()));
                }
                start = start.max(sheet.down(&region.bbox).1);
            }
            fixed.extend(elements);
            continue;
        }
        let mut rows = rows(region, &sheet, &styles, Some(assets))?;
        if !hint.is_some_and(|h| h.continues) {
            block += 1;
            head = None;
            let space = hint.and_then(|h| h.space_before).map_or(0.0, pt);
            if let Some(first) = rows.first_mut() {
                first.space = space;
            }
            if hint.is_some_and(|h| h.header_row) && !rows.is_empty() {
                head = Some(rows.remove(0));
            }
        }
        // A table with nothing but its header still has its header.
        if rows.is_empty() && head.is_some() && !hint.is_some_and(|h| h.continues) {
            rows.push(Row::default());
        }
        for row in &rows {
            let mut r = Record::new();
            let s = |v: &str| Value::Str(Arc::from(v));
            r.insert(BLOCK.into(), Value::Int(block));
            r.insert(SHAPE.into(), Value::Int(number(&mut shapes, row) as i32));
            let of_head = head.as_ref().map_or(0, |h| number(&mut heads, h));
            r.insert(HEAD.into(), Value::Int(of_head as i32));
            for (i, c) in row.cells.iter().enumerate() {
                r.insert(cell_field(i), s(&c.text));
            }
            for (i, c) in head.iter().flat_map(|h| h.cells.iter().enumerate()) {
                r.insert(header_field(i), s(&c.text));
            }
            records.push(r);
        }
    }

    if records.is_empty() {
        // Without a record there is no page for what stands at its place.
        records.push(Record::from_iter(
            [BLOCK, SHAPE, HEAD].map(|n| (n.into(), Value::Int(0))),
        ));
    }

    let looks = Looks::new(Some(theme));
    let inner = sheet.width - sheet.margins.left - sheet.margins.right;
    let furniture = |f: &Option<PageFurniture>, look: &Look, y: &dyn Fn(f32) -> f32| {
        let Some(f) = f else { return Ok(Vec::new()) };
        let mut b = furniture_band(f, inner, look, assets)?;
        for e in &mut b.elements {
            e.x += sheet.margins.left;
            e.y += y(b.height);
        }
        Ok::<_, Error>(b.elements)
    };
    // The running header ends where the text begins, the running footer begins
    // where it ends.
    fixed.extend(furniture(&theme.header, &looks.page_header, &|h| {
        (sheet.margins.top - h).max(0.0)
    })?);
    let footer = furniture(&theme.footer, &looks.page_footer, &|_| 0.0)?;

    let named = |name: String, class| Field { name, class };
    let mut fields = Vec::from([BLOCK, SHAPE, HEAD].map(|n| named(n.into(), JavaType::Integer)));
    let most = |rows: &[Row]| rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
    fields.extend((0..most(&shapes)).map(|i| named(cell_field(i), JavaType::String)));
    fields.extend((0..most(&heads)).map(|i| named(header_field(i), JavaType::String)));

    let mut background = band(sheet.height, None, fixed);
    background.split_type = SplitType::Prevent;
    let report = Report {
        name: "ogar-page".into(),
        landscape: theme.page.orientation == Orientation::Landscape,
        // The bands have the whole page, and keep the margins themselves: what
        // stands at its place stands in them.
        page_width: sheet.width,
        page_height: sheet.height,
        column_width: sheet.width,
        margins: Margins {
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        },
        fields,
        groups: vec![table_group(bands(
            &heads,
            HEAD,
            header_field,
            Tag::HeaderCell,
        ))],
        background: Some(background),
        // On the first page the flow begins below what stands there.
        title: (start > sheet.margins.top)
            .then(|| band(start - sheet.margins.top, None, Vec::new())),
        page_header: Some(band(sheet.margins.top, None, Vec::new())),
        detail: bands(&shapes, SHAPE, cell_field, Tag::DataCell),
        page_footer: Some(band(sheet.margins.bottom, None, footer)),
        ..empty_report()
    };
    Ok(Lowered {
        report,
        records,
        params: HashMap::from([(DATE_PARAM.to_string(), date)]),
    })
}

/// Lower and render an observed page to PDF with `renderer`.
///
/// # Errors
///
/// See [`lower_page`] and [`Error::Render`].
pub fn page_to_pdf<'a>(
    renderer: &mut Renderer,
    doc: &DocIr,
    map: &AreaMap,
    theme: &DocTheme,
    hints: &[RegionLayout],
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
    date: Value,
) -> Result<Vec<u8>, Error> {
    let l = lower_page(doc, map, theme, hints, assets, date)?;
    let printed = renderer.fill(&l.report, &l.records, l.params)?;
    Ok(renderer.to_pdf(&printed)?)
}
