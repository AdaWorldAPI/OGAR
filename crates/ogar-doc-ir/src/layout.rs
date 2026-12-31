//! `layout` — the **page and corporate-design layer** beside the composition
//! graph ([`crate::compose`]).
//!
//! # Why a separate layer
//!
//! The composition graph carries ONLY document structure, and its node
//! vocabulary is closed (`doc-compose.v1`, five kinds). Presentation is a
//! different concern with a different owner and a different lifetime:
//!
//! - a [`DocTheme`] is a customer's corporate design: page format, named text
//!   styles, which style each role uses, and the running header and footer.
//!   It is document-independent and reused by every report for that customer;
//! - a [`DocLayout`] binds one composed document to a theme: per-node style
//!   overrides, page-break hints, and how a data slot repeats (header row
//!   repeated on every page, grouping by a field position).
//!
//! Nothing here enters [`crate::compose::DocNode`] (the same move as the
//! 2026-09-23 `Table` arm, realized at the resolve layer): `doc-compose.v1`
//! documents load unchanged, and a composition never needs a layout to be
//! valid. Renderers (askama, Typst, ferroreport, Pandoc) LOWER a theme and a
//! layout; neither carries any renderer's syntax: no CSS, no Typst markup, no
//! Word style ids. A target that cannot express a setting drops it during
//! lowering, as a back-end does (`docs/OGAR-AS-IR.md` §3, test 4).
//!
//! # Typed, not a field bag
//!
//! Every setting is a typed value in an integer unit — lengths in tenths of a
//! millimetre ([`Mm10`]), font sizes in tenths of a point ([`Pt10`]), colours
//! as [`Rgb`]. There is no free-form map: a setting the layer cannot name is a
//! gap to add deliberately, not a string to smuggle through
//! (`docs/OGAR-AS-IR.md` §3, test 3). Integer units also keep `Eq` exact, so a
//! theme round-trips through its load gate bit for bit.
//!
//! # The load gates
//!
//! [`theme_from_json`] and [`layout_from_json`] mirror
//! [`crate::compose::from_json`]: closed vocabulary (serde rejects unknown
//! enum values), a version marker, then structural validation. A layout is
//! always validated AGAINST the composition it styles, because its node ids
//! and field positions only mean something there.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::compose::{DocCompose, DocNode, NodeId};

/// Theme version marker. [`theme_from_json`] refuses any other value.
pub const DOC_THEME_VERSION: &str = "doc-theme.v1";

/// Layout version marker. [`layout_from_json`] refuses any other value.
pub const DOC_LAYOUT_VERSION: &str = "doc-layout.v1";

/// A length in tenths of a millimetre (A4 width = `Mm10(2100)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mm10(pub u32);

/// A font size or line width in tenths of a point (10 pt = `Pt10(100)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pt10(pub u16);

/// An sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb {
    /// Red, 0–255.
    pub r: u8,
    /// Green, 0–255.
    pub g: u8,
    /// Blue, 0–255.
    pub b: u8,
}

/// Page orientation. The [`PageFormat`] sizes are always given portrait
/// (width ≤ height); landscape swaps them at lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// Width across, height down, as given.
    Portrait,
    /// The page turned 90°.
    Landscape,
}

/// Page margins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Margins {
    /// Top margin.
    pub top: Mm10,
    /// Right margin.
    pub right: Mm10,
    /// Bottom margin.
    pub bottom: Mm10,
    /// Left margin.
    pub left: Mm10,
}

/// Paper size, orientation and margins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFormat {
    /// Portrait width.
    pub width: Mm10,
    /// Portrait height.
    pub height: Mm10,
    /// Orientation applied at lowering.
    pub orientation: Orientation,
    /// Margins on the oriented page.
    pub margins: Margins,
}

impl PageFormat {
    /// A4 portrait with 20 mm margins.
    pub const A4_PORTRAIT: PageFormat = PageFormat {
        width: Mm10(2100),
        height: Mm10(2970),
        orientation: Orientation::Portrait,
        margins: Margins {
            top: Mm10(200),
            right: Mm10(200),
            bottom: Mm10(200),
            left: Mm10(200),
        },
    };

    /// The page size as laid out: `(width, height)` after orientation.
    #[must_use]
    pub fn oriented(&self) -> (Mm10, Mm10) {
        match self.orientation {
            Orientation::Portrait => (self.width, self.height),
            Orientation::Landscape => (self.height, self.width),
        }
    }
}

/// Horizontal text alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    /// Flush left.
    Left,
    /// Centred.
    Center,
    /// Flush right.
    Right,
    /// Justified.
    Justify,
}

/// A rule line (a border side).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// Stroke width.
    pub width: Pt10,
    /// Stroke colour.
    pub color: Rgb,
}

/// A named text style. Every setting is optional: an unset setting falls back
/// to the renderer's default, never to another style (no inheritance chain in
/// v1 — a style says everything it sets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextStyle {
    /// The style's name, unique within its theme (e.g. `"heading-1"`).
    pub name: String,
    /// Font family name (e.g. `"Aptos"`); resolved by the renderer.
    #[serde(default)]
    pub font_family: Option<String>,
    /// Font size.
    #[serde(default)]
    pub size: Option<Pt10>,
    /// Bold.
    #[serde(default)]
    pub bold: Option<bool>,
    /// Italic.
    #[serde(default)]
    pub italic: Option<bool>,
    /// Text colour.
    #[serde(default)]
    pub color: Option<Rgb>,
    /// Paragraph alignment.
    #[serde(default)]
    pub align: Option<Align>,
    /// Rule above the block.
    #[serde(default)]
    pub border_top: Option<Line>,
    /// Rule below the block (e.g. under a table header row).
    #[serde(default)]
    pub border_bottom: Option<Line>,
}

/// Which theme style each structural role uses. A role left unset uses the
/// renderer's default for that role.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleRoles {
    /// Body text (paragraphs).
    #[serde(default)]
    pub body: Option<String>,
    /// The document title (the root's first heading).
    #[serde(default)]
    pub title: Option<String>,
    /// Section headings by depth: index 0 = top-level sections. Deeper
    /// sections than listed use the last entry.
    #[serde(default)]
    pub headings: Vec<String>,
    /// The header row of a data table.
    #[serde(default)]
    pub table_header: Option<String>,
    /// The body cells of a data table.
    #[serde(default)]
    pub table_cell: Option<String>,
    /// The running page header.
    #[serde(default)]
    pub page_header: Option<String>,
    /// The running page footer.
    #[serde(default)]
    pub page_footer: Option<String>,
}

/// One piece of running header or footer content. The vocabulary is closed:
/// a renderer handles every token or refuses the theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "token", content = "value")]
pub enum Token {
    /// Literal text.
    Text(String),
    /// The current page number.
    PageNumber,
    /// The total page count.
    PageCount,
    /// The render date, formatted by the renderer's locale.
    Date,
    /// A brand asset (e.g. the logo) by key. The theme names it; the bytes
    /// live in the customer's asset store, never in the theme.
    Asset(String),
}

/// A running header or footer: one line of tokens, styled by its role.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFurniture {
    /// Tokens in reading order.
    pub tokens: Vec<Token>,
}

/// A customer's corporate design — reusable across every document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocTheme {
    /// Must equal [`DOC_THEME_VERSION`]; [`theme_from_json`] enforces it.
    pub version: String,
    /// Paper, orientation, margins.
    pub page: PageFormat,
    /// The named styles.
    pub styles: Vec<TextStyle>,
    /// Which style each role uses.
    #[serde(default)]
    pub roles: StyleRoles,
    /// Running header on every page.
    #[serde(default)]
    pub header: Option<PageFurniture>,
    /// Running footer on every page.
    #[serde(default)]
    pub footer: Option<PageFurniture>,
}

/// How a data slot is laid out when it yields many rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotLayout {
    /// Repeat the table's header row at the top of every page it spans.
    #[serde(default)]
    pub repeat_header: bool,
    /// Group rows by this field position (a heading and break per group).
    /// The position must be one the slot's masks select.
    #[serde(default)]
    pub group_by: Option<u16>,
}

/// Presentation hints for one composition node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeLayout {
    /// The node these hints apply to.
    pub node: NodeId,
    /// A theme style overriding the node's role style.
    #[serde(default)]
    pub style: Option<String>,
    /// Start this node on a new page.
    #[serde(default)]
    pub break_before: bool,
    /// Table hints; only for an [`DocNode::ObjectSlot`] node.
    #[serde(default)]
    pub slot: Option<SlotLayout>,
}

/// Binds one composed document to a theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocLayout {
    /// Must equal [`DOC_LAYOUT_VERSION`]; [`layout_from_json`] enforces it.
    pub version: String,
    /// The theme the document uses.
    pub theme: DocTheme,
    /// Per-node hints; at most one entry per node.
    #[serde(default)]
    pub nodes: Vec<NodeLayout>,
}

/// How the cells of one observed region are printed. `row` and `col` select
/// them; an unset one selects every row or column. Of several hints that select
/// a cell, the last one that sets a property has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellLayout {
    /// The row ([`crate::TableCell::row`]).
    #[serde(default)]
    pub row: Option<u8>,
    /// The column ([`crate::TableCell::col`]).
    #[serde(default)]
    pub col: Option<u8>,
    /// A theme style.
    #[serde(default)]
    pub style: Option<String>,
    /// Alignment over that of the style.
    #[serde(default)]
    pub align: Option<Align>,
}

/// Presentation hints for one top-level region of an observed page
/// ([`crate::DocPage::regions`]). The observation says what is where
/// ([`crate::Region::bbox`], [`crate::TableCell::bbox`]) and never how it looks;
/// that is said here, beside it, as [`NodeLayout`] does for a composition.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionLayout {
    /// Index into the page's regions.
    pub region: u16,
    /// A theme style overriding the region's own.
    #[serde(default)]
    pub style: Option<String>,
    /// Space above the region when it follows another one.
    #[serde(default)]
    pub space_before: Option<Mm10>,
    /// Row 0 of a table is its header, on every page that the table spans.
    #[serde(default)]
    pub header_row: bool,
    /// This table goes on with the one before it, under the same header. A
    /// table with more rows than a `u8` addresses is several regions.
    #[serde(default)]
    pub continues: bool,
    /// Styles and alignment of cells.
    #[serde(default)]
    pub cells: Vec<CellLayout>,
}

/// Why the layout layer refused an input.
#[derive(Debug)]
pub enum LayoutError {
    /// Malformed JSON or an off-vocabulary enum value.
    Json(serde_json::Error),
    /// The version marker was not the one this module reads.
    WrongVersion {
        /// The version the input carried.
        found: String,
        /// The version this module accepts.
        expected: &'static str,
    },
    /// A theme or layout that is structurally invalid; the reason names it.
    Invalid(String),
}

impl core::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Json(e) => write!(f, "doc layout JSON rejected (closed vocabulary): {e}"),
            Self::WrongVersion { found, expected } => write!(
                f,
                "version `{found}` unsupported (this module reads `{expected}`; \
                 a new version is a deliberate migration, not a silent reshape)"
            ),
            Self::Invalid(reason) => write!(f, "doc layout rejected: {reason}"),
        }
    }
}

impl std::error::Error for LayoutError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(e) => Some(e),
            _ => None,
        }
    }
}

fn invalid(reason: String) -> LayoutError {
    LayoutError::Invalid(reason)
}

impl DocTheme {
    /// Validate the theme on its own: page geometry, unique non-empty style
    /// names, sizes that are not zero, roles that name existing styles, and
    /// header/footer tokens that are not empty.
    ///
    /// # Errors
    ///
    /// [`LayoutError::Invalid`] naming the defect.
    pub fn validate(&self) -> Result<(), LayoutError> {
        let p = &self.page;
        if p.width.0 == 0 || p.height.0 == 0 || p.width > p.height {
            return Err(invalid(format!(
                "page size {}×{} (tenths of mm) must be non-zero and given portrait (width ≤ height)",
                p.width.0, p.height.0
            )));
        }
        let (w, h) = p.oriented();
        let m = &p.margins;
        if m.left.0 + m.right.0 >= w.0 || m.top.0 + m.bottom.0 >= h.0 {
            return Err(invalid(format!(
                "margins leave no text area on a {}×{} page",
                w.0, h.0
            )));
        }
        let mut names = BTreeSet::new();
        for s in &self.styles {
            if s.name.trim().is_empty() {
                return Err(invalid("a style has an empty name".to_string()));
            }
            if !names.insert(s.name.as_str()) {
                return Err(invalid(format!("style `{}` is defined twice", s.name)));
            }
            if s.size.is_some_and(|z| z.0 == 0) {
                return Err(invalid(format!("style `{}` has font size 0", s.name)));
            }
            if s.font_family
                .as_deref()
                .is_some_and(|f| f.trim().is_empty())
            {
                return Err(invalid(format!(
                    "style `{}` has an empty font family",
                    s.name
                )));
            }
            for line in [s.border_top, s.border_bottom].into_iter().flatten() {
                if line.width.0 == 0 {
                    return Err(invalid(format!("style `{}` has a rule of width 0", s.name)));
                }
            }
        }
        let r = &self.roles;
        let named = [
            ("body", &r.body),
            ("title", &r.title),
            ("table_header", &r.table_header),
            ("table_cell", &r.table_cell),
            ("page_header", &r.page_header),
            ("page_footer", &r.page_footer),
        ];
        for (role, style) in named {
            if let Some(name) = style
                && !names.contains(name.as_str())
            {
                return Err(invalid(format!(
                    "role `{role}` names unknown style `{name}`"
                )));
            }
        }
        for (depth, name) in r.headings.iter().enumerate() {
            if !names.contains(name.as_str()) {
                return Err(invalid(format!(
                    "heading role at depth {depth} names unknown style `{name}`"
                )));
            }
        }
        for (place, furniture) in [("header", &self.header), ("footer", &self.footer)] {
            for token in furniture.iter().flat_map(|f| &f.tokens) {
                match token {
                    Token::Text(t) | Token::Asset(t) if t.trim().is_empty() => {
                        return Err(invalid(format!(
                            "an empty text or asset token in the {place}"
                        )));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn has_style(&self, name: &str) -> bool {
        self.styles.iter().any(|s| s.name == name)
    }
}

/// Whether a slot's masks select field position `pos`: positions below 64 in
/// the immediate `field_mask`, any position in the wide words (word `w` bit
/// `b` ⇒ position `w·64 + b`, the composition module's wire form).
fn slot_selects(field_mask: u64, wide: &[u64], pos: u16) -> bool {
    let p = usize::from(pos);
    let immediate = p < 64 && field_mask & (1_u64 << p) != 0;
    let in_wide = wide
        .get(p / 64)
        .is_some_and(|w| w & (1_u64 << (p % 64)) != 0);
    immediate || in_wide
}

/// Validate the hints for an observed page against it and the theme: each names
/// an existing region once, the styles exist, cells and headers are hinted only
/// of tables, and a table goes on only with one before it.
///
/// # Errors
///
/// [`LayoutError::Invalid`] naming the defect.
pub fn validate_regions(
    hints: &[RegionLayout],
    page: &crate::DocPage,
    theme: &DocTheme,
) -> Result<(), LayoutError> {
    let is_table = |i: usize| {
        page.regions
            .get(i)
            .is_some_and(|r| r.kind == crate::RegionKind::Table)
    };
    let mut seen = BTreeSet::new();
    for hint in hints {
        let i = usize::from(hint.region);
        if i >= page.regions.len() {
            return Err(invalid(format!(
                "layout hint for region {i}, but the page has {} regions",
                page.regions.len()
            )));
        }
        if !seen.insert(i) {
            return Err(invalid(format!("region {i} has two layout entries")));
        }
        let of_cells = hint.cells.iter().filter_map(|c| c.style.as_ref());
        for style in hint.style.iter().chain(of_cells) {
            if !theme.has_style(style) {
                return Err(invalid(format!("region {i} uses unknown style `{style}`")));
            }
        }
        if (hint.header_row || hint.continues || !hint.cells.is_empty()) && !is_table(i) {
            return Err(invalid(format!(
                "region {i} has table hints but is not a table"
            )));
        }
        if hint.continues && (hint.header_row || i == 0 || !is_table(i - 1)) {
            return Err(invalid(format!(
                "region {i} goes on with a table, but none is before it, or it has its own header"
            )));
        }
    }
    Ok(())
}

impl DocLayout {
    /// Validate the layout against the composition it styles: the theme is
    /// valid, every hinted node exists and is hinted once, every style
    /// override exists, page breaks sit on block nodes, and table hints sit
    /// on data slots that select the grouping field.
    ///
    /// # Errors
    ///
    /// [`LayoutError::Invalid`] naming the defect.
    pub fn validate_against(&self, doc: &DocCompose) -> Result<(), LayoutError> {
        self.theme.validate()?;
        let mut seen = BTreeSet::new();
        for hint in &self.nodes {
            let id = hint.node.0;
            let node = doc.nodes.get(id as usize).ok_or_else(|| {
                invalid(format!(
                    "layout hint for node {id}, but the document has {} nodes",
                    doc.nodes.len()
                ))
            })?;
            if !seen.insert(id) {
                return Err(invalid(format!("node {id} has two layout entries")));
            }
            if let Some(style) = &hint.style
                && !self.theme.has_style(style)
            {
                return Err(invalid(format!("node {id} uses unknown style `{style}`")));
            }
            if hint.break_before && matches!(node, DocNode::Document { .. } | DocNode::Text { .. })
            {
                return Err(invalid(format!(
                    "node {id}: a page break belongs on a section, paragraph or slot, \
                     not on the document root or a text run"
                )));
            }
            if let Some(table) = &hint.slot {
                let DocNode::ObjectSlot { slot } = node else {
                    return Err(invalid(format!(
                        "node {id} has table hints but is not an object slot"
                    )));
                };
                if let Some(pos) = table.group_by
                    && !slot_selects(slot.field_mask, &slot.wide_mask_words, pos)
                {
                    return Err(invalid(format!(
                        "node {id} groups by field position {pos}, which its masks do not select"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// The theme load gate: closed vocabulary, version marker, validation.
///
/// # Errors
///
/// [`LayoutError::Json`], [`LayoutError::WrongVersion`] or
/// [`LayoutError::Invalid`].
pub fn theme_from_json(s: &str) -> Result<DocTheme, LayoutError> {
    let theme: DocTheme = serde_json::from_str(s).map_err(LayoutError::Json)?;
    if theme.version != DOC_THEME_VERSION {
        return Err(LayoutError::WrongVersion {
            found: theme.version,
            expected: DOC_THEME_VERSION,
        });
    }
    theme.validate()?;
    Ok(theme)
}

/// The layout load gate, validated against the composition it styles.
///
/// # Errors
///
/// [`LayoutError::Json`], [`LayoutError::WrongVersion`] (for the layout or its
/// embedded theme) or [`LayoutError::Invalid`].
pub fn layout_from_json(s: &str, doc: &DocCompose) -> Result<DocLayout, LayoutError> {
    let layout: DocLayout = serde_json::from_str(s).map_err(LayoutError::Json)?;
    for (found, expected) in [
        (&layout.version, DOC_LAYOUT_VERSION),
        (&layout.theme.version, DOC_THEME_VERSION),
    ] {
        if found != expected {
            return Err(LayoutError::WrongVersion {
                found: found.clone(),
                expected,
            });
        }
    }
    layout.validate_against(doc)?;
    Ok(layout)
}

/// Serialize a theme (the symmetric egress of [`theme_from_json`]).
///
/// # Errors
///
/// Propagates any `serde_json` serialization error.
pub fn theme_to_json(theme: &DocTheme) -> Result<String, serde_json::Error> {
    serde_json::to_string(theme)
}

/// Serialize a layout (the symmetric egress of [`layout_from_json`]).
///
/// # Errors
///
/// Propagates any `serde_json` serialization error.
pub fn layout_to_json(layout: &DocLayout) -> Result<String, serde_json::Error> {
    serde_json::to_string(layout)
}

#[cfg(test)]
mod tests {
    #[test]
    fn hints_for_an_observed_page_are_checked_against_it() {
        let region = |kind| crate::Region {
            kind,
            bbox: crate::BBoxRail {
                tl: crate::Rail { x: 0, y: 0 },
                br: crate::Rail { x: 255, y: 9 },
            },
            reading_order: 0,
            text: None,
            cells: vec![],
            children: vec![],
        };
        use crate::RegionKind::{Table, Text};
        let page = crate::DocPage {
            number: 0,
            width: 210,
            height: 297,
            regions: vec![region(Text), region(Table), region(Table)],
        };
        let hint = |region| RegionLayout {
            region,
            ..RegionLayout::default()
        };
        let ok = |h: RegionLayout| validate_regions(&[h], &page, &theme()).is_ok();
        let header = |region| RegionLayout {
            header_row: true,
            ..hint(region)
        };
        let goes_on = |region| RegionLayout {
            continues: true,
            ..hint(region)
        };
        let styled = |name: &str| RegionLayout {
            cells: vec![CellLayout {
                style: Some(name.into()),
                ..CellLayout::default()
            }],
            ..hint(1)
        };
        let known = theme().styles[0].name.clone();
        assert!(ok(hint(0)) && ok(header(1)) && ok(goes_on(2)) && ok(styled(&known)));
        assert!(!ok(hint(3)), "no such region");
        assert!(!ok(header(0)), "a text has no header row");
        assert!(!ok(goes_on(1)), "a text is before it");
        assert!(!ok(styled("nowhere")));
        assert!(validate_regions(&[hint(0), hint(0)], &page, &theme()).is_err());
    }

    use super::*;
    use crate::compose::{DOC_COMPOSE_VERSION, ObjectRef, ObjectSlot, ResolutionMode};

    const RED: Rgb = Rgb {
        r: 0xC8,
        g: 0x10,
        b: 0x2E,
    };
    const GREY: Rgb = Rgb {
        r: 0x4A,
        g: 0x4A,
        b: 0x4A,
    };

    fn style(name: &str, size: u16, color: Rgb, bold: bool) -> TextStyle {
        TextStyle {
            name: name.to_string(),
            font_family: Some("Aptos".to_string()),
            size: Some(Pt10(size)),
            bold: Some(bold),
            italic: None,
            color: Some(color),
            align: None,
            border_top: None,
            border_bottom: None,
        }
    }

    /// The probe brand from EXO-532: Aptos 10 grey body, brand-red headings,
    /// a header with logo and company name, a page x of y footer, A4.
    fn theme() -> DocTheme {
        let mut header_row = style("table-header", 100, GREY, true);
        header_row.border_bottom = Some(Line {
            width: Pt10(5),
            color: GREY,
        });
        DocTheme {
            version: DOC_THEME_VERSION.to_string(),
            page: PageFormat::A4_PORTRAIT,
            styles: vec![
                style("body", 100, GREY, false),
                style("title", 200, RED, true),
                style("heading-1", 140, RED, true),
                header_row,
                style("small", 90, GREY, false),
            ],
            roles: StyleRoles {
                body: Some("body".to_string()),
                title: Some("title".to_string()),
                headings: vec!["heading-1".to_string()],
                table_header: Some("table-header".to_string()),
                table_cell: Some("body".to_string()),
                page_header: Some("small".to_string()),
                page_footer: Some("small".to_string()),
            },
            header: Some(PageFurniture {
                tokens: vec![
                    Token::Asset("logo".to_string()),
                    Token::Text("Musterfirma GmbH · Kundenreporting".to_string()),
                ],
            }),
            footer: Some(PageFurniture {
                tokens: vec![
                    Token::Text("Seite ".to_string()),
                    Token::PageNumber,
                    Token::Text(" von ".to_string()),
                    Token::PageCount,
                ],
            }),
        }
    }

    /// One section with a heading and a data slot selecting positions 0, 1
    /// and (wide) 70.
    fn doc() -> DocCompose {
        DocCompose {
            version: DOC_COMPOSE_VERSION.to_string(),
            nodes: vec![
                DocNode::Document {
                    children: vec![NodeId(1)],
                },
                DocNode::Section {
                    heading: Some(NodeId(2)),
                    children: vec![NodeId(3)],
                },
                DocNode::Text {
                    text: "Kunde K18".to_string(),
                },
                DocNode::ObjectSlot {
                    slot: ObjectSlot {
                        target: ObjectRef {
                            app: "report".to_string(),
                            class: "matrix-row".to_string(),
                            id: "K18".to_string(),
                        },
                        class_view: "matrix_row.status_table".to_string(),
                        field_mask: 0b11,
                        wide_mask_words: vec![0, 1 << 6],
                        resolution: ResolutionMode::Live,
                        fallback: None,
                    },
                },
            ],
            root: NodeId(0),
        }
    }

    fn layout() -> DocLayout {
        DocLayout {
            version: DOC_LAYOUT_VERSION.to_string(),
            theme: theme(),
            nodes: vec![
                NodeLayout {
                    node: NodeId(1),
                    style: None,
                    break_before: true,
                    slot: None,
                },
                NodeLayout {
                    node: NodeId(3),
                    style: None,
                    break_before: false,
                    slot: Some(SlotLayout {
                        repeat_header: true,
                        group_by: Some(70),
                    }),
                },
            ],
        }
    }

    /// A named way to break a fixture: the refusal reason must contain the name.
    type Breaker<T> = (&'static str, Box<dyn Fn(&mut T)>);

    fn refused(layout: &DocLayout) -> String {
        match layout.validate_against(&doc()) {
            Err(LayoutError::Invalid(reason)) => reason,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn theme_and_layout_round_trip_through_their_load_gates() {
        let t = theme();
        assert_eq!(theme_from_json(&theme_to_json(&t).unwrap()).unwrap(), t);
        let l = layout();
        let back = layout_from_json(&layout_to_json(&l).unwrap(), &doc()).unwrap();
        assert_eq!(back, l);
    }

    #[test]
    fn a_composition_stays_valid_without_any_layout() {
        // The layer is additive: the composition's own gate never consults it.
        let json = crate::compose::to_json(&doc()).unwrap();
        assert!(crate::compose::from_json(&json).is_ok());
    }

    #[test]
    fn wrong_versions_are_refusals() {
        let mut t = theme();
        t.version = "doc-theme.v2".to_string();
        assert!(matches!(
            theme_from_json(&theme_to_json(&t).unwrap()),
            Err(LayoutError::WrongVersion { .. })
        ));
        let mut l = layout();
        l.theme.version = "doc-theme.v0".to_string();
        assert!(matches!(
            layout_from_json(&layout_to_json(&l).unwrap(), &doc()),
            Err(LayoutError::WrongVersion { .. })
        ));
    }

    #[test]
    fn an_unknown_token_or_alignment_is_a_refusal() {
        let mut v: serde_json::Value =
            serde_json::from_str(&theme_to_json(&theme()).unwrap()).unwrap();
        v["footer"]["tokens"][0] = serde_json::json!({"token": "css", "value": "color:red"});
        assert!(matches!(
            theme_from_json(&v.to_string()),
            Err(LayoutError::Json(_))
        ));
        let mut v: serde_json::Value =
            serde_json::from_str(&theme_to_json(&theme()).unwrap()).unwrap();
        v["styles"][0]["align"] = serde_json::json!("baseline");
        assert!(matches!(
            theme_from_json(&v.to_string()),
            Err(LayoutError::Json(_))
        ));
    }

    #[test]
    fn theme_defects_are_refused_by_name() {
        let cases: Vec<Breaker<DocTheme>> = vec![
            (
                "defined twice",
                Box::new(|t| t.styles.push(style("body", 100, GREY, false))),
            ),
            (
                "unknown style",
                Box::new(|t| t.roles.table_cell = Some("missing".to_string())),
            ),
            (
                "depth 1",
                Box::new(|t| t.roles.headings.push("heading-9".to_string())),
            ),
            (
                "font size 0",
                Box::new(|t| t.styles[0].size = Some(Pt10(0))),
            ),
            (
                "no text area",
                Box::new(|t| t.page.margins.left = Mm10(1950)),
            ),
            ("given portrait", Box::new(|t| t.page.width = Mm10(3000))),
            (
                "rule of width 0",
                Box::new(|t| {
                    t.styles[3].border_bottom = Some(Line {
                        width: Pt10(0),
                        color: GREY,
                    });
                }),
            ),
            (
                "empty text or asset",
                Box::new(|t| {
                    t.header
                        .as_mut()
                        .unwrap()
                        .tokens
                        .push(Token::Asset(" ".to_string()));
                }),
            ),
        ];
        for (needle, break_it) in cases {
            let mut t = theme();
            break_it(&mut t);
            match t.validate() {
                Err(LayoutError::Invalid(reason)) => {
                    assert!(reason.contains(needle), "{needle}: {reason}")
                }
                other => panic!("{needle}: expected a refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn landscape_margins_are_checked_on_the_turned_page() {
        // 120 mm side margins fit a landscape A4 (297 mm across) but not a
        // portrait one (210 mm): the check must use the oriented size.
        let mut t = theme();
        t.page.margins.left = Mm10(1200);
        t.page.margins.right = Mm10(1200);
        assert!(
            t.validate().is_err(),
            "portrait: 240 mm of margins on 210 mm"
        );
        t.page.orientation = Orientation::Landscape;
        assert!(
            t.validate().is_ok(),
            "landscape: 240 mm of margins on 297 mm"
        );
    }

    #[test]
    fn layout_defects_are_refused_by_name() {
        let cases: Vec<Breaker<DocLayout>> = vec![
            (
                "document has 4 nodes",
                Box::new(|l| l.nodes[0].node = NodeId(9)),
            ),
            (
                "two layout entries",
                Box::new(|l| l.nodes[1].node = NodeId(1)),
            ),
            (
                "unknown style",
                Box::new(|l| l.nodes[0].style = Some("missing".to_string())),
            ),
            (
                "not an object slot",
                Box::new(|l| l.nodes[0].slot = Some(SlotLayout::default())),
            ),
            (
                "page break belongs",
                Box::new(|l| {
                    l.nodes.push(NodeLayout {
                        node: NodeId(2),
                        style: None,
                        break_before: true,
                        slot: None,
                    });
                }),
            ),
            (
                "do not select",
                Box::new(|l| {
                    l.nodes[1].slot = Some(SlotLayout {
                        repeat_header: true,
                        group_by: Some(5),
                    });
                }),
            ),
        ];
        for (needle, break_it) in cases {
            let mut l = layout();
            break_it(&mut l);
            let reason = refused(&l);
            assert!(reason.contains(needle), "{needle}: {reason}");
        }
    }

    #[test]
    fn grouping_accepts_immediate_and_wide_positions_the_slot_selects() {
        // Position 1 is selected immediately, 70 through the wide words, 69 by
        // neither: the mask check must read both forms and nothing else.
        for (pos, ok) in [(1, true), (70, true), (69, false), (64, false)] {
            let mut l = layout();
            l.nodes[1].slot = Some(SlotLayout {
                repeat_header: false,
                group_by: Some(pos),
            });
            assert_eq!(l.validate_against(&doc()).is_ok(), ok, "group_by {pos}");
        }
    }
}
