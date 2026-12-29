//! `reference_docx` — lower a [`DocTheme`] to the **reference document** that
//! `pandoc --reference-doc` reads.
//!
//! Pandoc takes a customer's corporate design from a reference `.docx`: the
//! named styles (`word/styles.xml`), the page format and margins (the last
//! section's `w:sectPr`) and the running header and footer the section points
//! to. Until now that file was made by hand. This module writes it from the
//! theme, so page format, fonts, colours, rules, header, footer and logo come
//! from OGAR's layout layer, one source for every renderer.
//!
//! # What is written
//!
//! - Pandoc's built-in styles, each carrying the role's theme style when the
//!   role is set: `Normal`, `Body Text` and `First Paragraph` (body), `Title`,
//!   `heading 1`–`heading 6` (a depth past the listed headings uses the last
//!   one), `Compact` (table cells), `Header`, `Footer`, and the `Table` table
//!   style, whose first-row formatting carries the table-header role (Pandoc
//!   marks a table's header row, it gives it no paragraph style of its own).
//!   `Table Caption` is written too, with the body look (no role sets it).
//!   Pandoc does NOT add these to a reference document that lacks them; it
//!   only refers to them, so they are always written.
//! - Every theme style once more under its own name, so
//!   [`crate::emit_styled`] (Pandoc's `custom-style`) finds it.
//! - The section: oriented page size, margins, and header and footer parts
//!   when the theme has them. Brand assets in them are embedded as images.
//!
//! Parts this module does not write (numbering, settings, fonts, document
//! properties) Pandoc takes from its own default reference document.
//!
//! # What is refused
//!
//! An invalid theme, a theme style whose name is one of the built-in names
//! above (it would shadow the role), a header or footer asset the caller does
//! not supply, and an asset that is neither PNG nor JPEG. Nothing is dropped
//! silently.
//!
//! The output is deterministic: the same theme and assets give the same bytes.

use ogar_doc_ir::layout::{
    Align, DocTheme, LayoutError, Line, Mm10, Orientation, PageFurniture, Pt10, TextStyle, Token,
};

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

/// Why no reference document was written.
#[derive(Debug)]
pub enum ReferenceError {
    /// The theme failed [`DocTheme::validate`].
    Theme(LayoutError),
    /// A theme style uses a name the reference document reserves for a role.
    ReservedName(String),
    /// The header or footer names an asset the caller did not supply.
    MissingAsset(String),
    /// The asset's bytes are neither PNG nor JPEG.
    UnsupportedAsset(String),
}

impl core::fmt::Display for ReferenceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Theme(e) => write!(f, "{e}"),
            Self::ReservedName(n) => write!(
                f,
                "theme style `{n}` uses a name the reference document reserves for a role; \
                 rename it and bind it through the role instead"
            ),
            Self::MissingAsset(k) => write!(f, "header or footer asset `{k}` was not supplied"),
            Self::UnsupportedAsset(k) => write!(f, "asset `{k}` is neither PNG nor JPEG"),
        }
    }
}

impl std::error::Error for ReferenceError {}

/// Built-in style names (compared case-insensitively against theme styles).
const RESERVED: &[&str] = &[
    "Normal",
    "Body Text",
    "First Paragraph",
    "Compact",
    "Title",
    "heading 1",
    "heading 2",
    "heading 3",
    "heading 4",
    "heading 5",
    "heading 6",
    "Header",
    "Footer",
    "Table",
    "Table Caption",
];

const HEADING_LEVELS: usize = 6;

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const REL_DOC: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const REL_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const REL_HEADER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header";
const REL_FOOTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer";
const REL_IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>";

/// Write the reference `.docx` for `theme`. `assets` resolves a
/// [`Token::Asset`] key to its bytes and placed size.
///
/// # Errors
///
/// See [`ReferenceError`].
pub fn reference_docx<'a>(
    theme: &DocTheme,
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
) -> Result<Vec<u8>, ReferenceError> {
    theme.validate().map_err(ReferenceError::Theme)?;
    for s in &theme.styles {
        if RESERVED
            .iter()
            .any(|r| r.eq_ignore_ascii_case(s.name.trim()))
        {
            return Err(ReferenceError::ReservedName(s.name.clone()));
        }
    }

    let mut media: Vec<(String, Vec<u8>)> = Vec::new();
    let header = theme
        .header
        .as_ref()
        .map(|f| furniture_part("hdr", "Header", f, assets, &mut media))
        .transpose()?;
    let footer = theme
        .footer
        .as_ref()
        .map(|f| furniture_part("ftr", "Footer", f, assets, &mut media))
        .transpose()?;

    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    parts.push((
        "[Content_Types].xml".into(),
        content_types(header.is_some(), footer.is_some(), &media).into_bytes(),
    ));
    parts.push((
        "_rels/.rels".into(),
        rels(&[("rId1", REL_DOC, "word/document.xml")]).into_bytes(),
    ));
    let mut doc_rels = vec![("rId1", REL_STYLES, "styles.xml")];
    if header.is_some() {
        doc_rels.push(("rId2", REL_HEADER, "header1.xml"));
    }
    if footer.is_some() {
        doc_rels.push(("rId3", REL_FOOTER, "footer1.xml"));
    }
    parts.push((
        "word/_rels/document.xml.rels".into(),
        rels(&doc_rels).into_bytes(),
    ));
    parts.push((
        "word/document.xml".into(),
        document(theme, header.is_some(), footer.is_some()).into_bytes(),
    ));
    parts.push(("word/styles.xml".into(), styles(theme).into_bytes()));
    for (name, part) in [("header1", header), ("footer1", footer)] {
        if let Some((xml, part_rels)) = part {
            parts.push((format!("word/{name}.xml"), xml.into_bytes()));
            if !part_rels.is_empty() {
                let r: Vec<(&str, &str, &str)> = part_rels
                    .iter()
                    .map(|(id, target)| (id.as_str(), REL_IMAGE, target.as_str()))
                    .collect();
                parts.push((format!("word/_rels/{name}.xml.rels"), rels(&r).into_bytes()));
            }
        }
    }
    for (name, bytes) in media {
        parts.push((format!("word/media/{name}"), bytes));
    }
    Ok(zip_stored(&parts))
}

// ── units ────────────────────────────────────────────────────────────────

/// Tenths of a millimetre → twentieths of a point (twips), rounded.
fn twips(v: Mm10) -> u64 {
    (u64::from(v.0) * 1440 + 127) / 254
}

/// Tenths of a millimetre → English Metric Units (1 mm = 36 000 EMU).
fn emu(v: Mm10) -> u64 {
    u64::from(v.0) * 3600
}

/// Tenths of a point → half-points (`w:sz`), rounded, at least 1.
fn half_points(v: Pt10) -> u32 {
    ((u32::from(v.0) + 2) / 5).max(1)
}

/// Tenths of a point → eighths of a point (border `w:sz`), rounded, at least 1.
fn eighth_points(v: Pt10) -> u32 {
    ((u32::from(v.0) * 4 + 2) / 5).max(1)
}

fn hex(c: ogar_doc_ir::layout::Rgb) -> String {
    format!("{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

// ── parts ────────────────────────────────────────────────────────────────

fn content_types(header: bool, footer: bool, media: &[(String, Vec<u8>)]) -> String {
    let mut s = format!(
        "{XML_DECL}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>"
    );
    if media.iter().any(|(n, _)| n.ends_with(".png")) {
        s.push_str("<Default Extension=\"png\" ContentType=\"image/png\"/>");
    }
    if media.iter().any(|(n, _)| n.ends_with(".jpeg")) {
        s.push_str("<Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>");
    }
    s.push_str(
        "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
         <Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>",
    );
    if header {
        s.push_str("<Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>");
    }
    if footer {
        s.push_str("<Override PartName=\"/word/footer1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml\"/>");
    }
    s.push_str("</Types>");
    s
}

fn rels(entries: &[(&str, &str, &str)]) -> String {
    let mut s = format!("{XML_DECL}<Relationships xmlns=\"{REL_NS}\">");
    for (id, ty, target) in entries {
        s.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{ty}\" Target=\"{}\"/>",
            esc(target)
        ));
    }
    s.push_str("</Relationships>");
    s
}

fn document(theme: &DocTheme, header: bool, footer: bool) -> String {
    let p = &theme.page;
    let (w, h) = p.oriented();
    let m = &p.margins;
    let orient = match p.orientation {
        Orientation::Portrait => "",
        Orientation::Landscape => " w:orient=\"landscape\"",
    };
    let mut refs = String::new();
    if header {
        refs.push_str("<w:headerReference w:type=\"default\" r:id=\"rId2\"/>");
    }
    if footer {
        refs.push_str("<w:footerReference w:type=\"default\" r:id=\"rId3\"/>");
    }
    format!(
        "{XML_DECL}<w:document xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\"><w:body><w:p/>\
         <w:sectPr>{refs}<w:pgSz w:w=\"{}\" w:h=\"{}\"{orient}/>\
         <w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" \
         w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>",
        twips(w),
        twips(h),
        twips(m.top),
        twips(m.right),
        twips(m.bottom),
        twips(m.left),
        twips(m.top) / 2,
        twips(m.bottom) / 2,
    )
}

fn border(side: &str, line: Line) -> String {
    format!(
        "<w:{side} w:val=\"single\" w:sz=\"{}\" w:space=\"1\" w:color=\"{}\"/>",
        eighth_points(line.width),
        hex(line.color)
    )
}

/// `w:pPr` content (borders, alignment) of a style.
fn ppr(s: &TextStyle) -> String {
    let mut out = String::new();
    if s.border_top.is_some() || s.border_bottom.is_some() {
        out.push_str("<w:pBdr>");
        if let Some(l) = s.border_top {
            out.push_str(&border("top", l));
        }
        if let Some(l) = s.border_bottom {
            out.push_str(&border("bottom", l));
        }
        out.push_str("</w:pBdr>");
    }
    if let Some(a) = s.align {
        let v = match a {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
            Align::Justify => "both",
        };
        out.push_str(&format!("<w:jc w:val=\"{v}\"/>"));
    }
    out
}

/// `w:rPr` content (font, weight, slant, colour, size) of a style, in schema order.
fn rpr(s: &TextStyle) -> String {
    let mut out = String::new();
    if let Some(f) = &s.font_family {
        let f = esc(f);
        out.push_str(&format!(
            "<w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:eastAsia=\"{f}\" w:cs=\"{f}\"/>"
        ));
    }
    if let Some(b) = s.bold {
        let v = if b { "" } else { " w:val=\"0\"" };
        out.push_str(&format!("<w:b{v}/><w:bCs{v}/>"));
    }
    if let Some(i) = s.italic {
        let v = if i { "" } else { " w:val=\"0\"" };
        out.push_str(&format!("<w:i{v}/><w:iCs{v}/>"));
    }
    if let Some(c) = s.color {
        out.push_str(&format!("<w:color w:val=\"{}\"/>", hex(c)));
    }
    if let Some(z) = s.size {
        let hp = half_points(z);
        out.push_str(&format!("<w:sz w:val=\"{hp}\"/><w:szCs w:val=\"{hp}\"/>"));
    }
    out
}

fn wrap(tag: &str, inner: &str) -> String {
    if inner.is_empty() {
        String::new()
    } else {
        format!("<w:{tag}>{inner}</w:{tag}>")
    }
}

/// One paragraph style. `extra_ppr` comes first inside `w:pPr` (outline level, spacing).
fn para_style(
    id: &str,
    name: &str,
    based_on: Option<&str>,
    extra_ppr: &str,
    look: Option<&TextStyle>,
    default: bool,
) -> String {
    let def = if default { " w:default=\"1\"" } else { "" };
    let based = based_on.map_or(String::new(), |b| format!("<w:basedOn w:val=\"{b}\"/>"));
    let (p, r) = look.map_or((String::new(), String::new()), |s| (ppr(s), rpr(s)));
    format!(
        "<w:style w:type=\"paragraph\"{def} w:styleId=\"{id}\"><w:name w:val=\"{}\"/>{based}\
         <w:qFormat/>{}{}</w:style>",
        esc(name),
        wrap("pPr", &format!("{extra_ppr}{p}")),
        wrap("rPr", &r),
    )
}

fn styles(theme: &DocTheme) -> String {
    let by_name = |n: &Option<String>| {
        n.as_ref()
            .and_then(|n| theme.styles.iter().find(|s| &s.name == n))
    };
    let r = &theme.roles;
    let body = by_name(&r.body);
    let mut s = format!(
        "{XML_DECL}<w:styles xmlns:w=\"{W_NS}\"><w:docDefaults><w:rPrDefault><w:rPr/></w:rPrDefault>\
         <w:pPrDefault><w:pPr><w:spacing w:after=\"120\"/></w:pPr></w:pPrDefault></w:docDefaults>"
    );
    // Normal carries the body look too, so text Pandoc puts in Normal-based
    // styles (headings, header, footer) inherits the body font.
    s.push_str(&para_style("Normal", "Normal", None, "", body, true));
    s.push_str(&para_style(
        "BodyText",
        "Body Text",
        Some("Normal"),
        "",
        body,
        false,
    ));
    s.push_str(&para_style(
        "FirstParagraph",
        "First Paragraph",
        Some("BodyText"),
        "",
        None,
        false,
    ));
    s.push_str(&para_style(
        "Compact",
        "Compact",
        Some("BodyText"),
        "<w:spacing w:before=\"36\" w:after=\"36\"/>",
        by_name(&r.table_cell),
        false,
    ));
    s.push_str(&para_style(
        "Title",
        "Title",
        Some("Normal"),
        "<w:keepNext/><w:keepLines/>",
        by_name(&r.title),
        false,
    ));
    for level in 1..=HEADING_LEVELS {
        let look = r
            .headings
            .get(level - 1)
            .or(r.headings.last())
            .and_then(|n| theme.styles.iter().find(|s| &s.name == n));
        s.push_str(&para_style(
            &format!("Heading{level}"),
            &format!("heading {level}"),
            Some("Normal"),
            &format!(
                "<w:keepNext/><w:keepLines/><w:spacing w:before=\"240\" w:after=\"120\"/><w:outlineLvl w:val=\"{}\"/>",
                level - 1
            ),
            look,
            false,
        ));
    }
    s.push_str(&para_style(
        "Header",
        "Header",
        Some("Normal"),
        "",
        by_name(&r.page_header),
        false,
    ));
    s.push_str(&para_style(
        "Footer",
        "Footer",
        Some("Normal"),
        "",
        by_name(&r.page_footer),
        false,
    ));
    // Pandoc captions every table; the theme has no caption role, so the
    // style exists with the body look and keeps the caption with its table.
    s.push_str(&para_style(
        "TableCaption",
        "Table Caption",
        Some("BodyText"),
        "<w:keepNext/>",
        None,
        false,
    ));

    // The table style. Pandoc tags the header row as the table's first row.
    let head = by_name(&r.table_header);
    let mut first_row = String::new();
    if let Some(h) = head {
        // Rules go on the header cells, not the paragraphs, so they span the row.
        let mut rules = String::new();
        if let Some(l) = h.border_top {
            rules.push_str(&border("top", l));
        }
        if let Some(l) = h.border_bottom {
            rules.push_str(&border("bottom", l));
        }
        let unruled = TextStyle {
            border_top: None,
            border_bottom: None,
            ..h.clone()
        };
        first_row = format!(
            "<w:tblStylePr w:type=\"firstRow\">{}{}{}</w:tblStylePr>",
            wrap("pPr", &ppr(&unruled)),
            wrap("rPr", &rpr(h)),
            wrap("tcPr", &wrap("tcBorders", &rules)),
        );
    }
    s.push_str(&format!(
        "<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"Table\"><w:name w:val=\"Table\"/>\
         <w:tblPr><w:tblCellMar><w:left w:w=\"108\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/>\
         </w:tblCellMar></w:tblPr>{first_row}</w:style>"
    ));

    // Every theme style under its own name, for `custom-style`.
    for (i, st) in theme.styles.iter().enumerate() {
        s.push_str(&para_style(
            &format!("OgarStyle{i}"),
            &st.name,
            Some("BodyText"),
            "",
            Some(st),
            false,
        ));
    }
    s.push_str("</w:styles>");
    s
}

/// A header or footer part and its image relationships `(rId, target)`.
fn furniture_part<'a>(
    root: &str,
    style: &str,
    f: &PageFurniture,
    assets: &dyn Fn(&str) -> Option<BrandAsset<'a>>,
    media: &mut Vec<(String, Vec<u8>)>,
) -> Result<(String, Vec<(String, String)>), ReferenceError> {
    let mut runs = String::new();
    let mut part_rels = Vec::new();
    for t in &f.tokens {
        match t {
            Token::Text(text) => runs.push_str(&format!(
                "<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r>",
                esc(text)
            )),
            Token::PageNumber => runs.push_str(&field("PAGE", "1")),
            Token::PageCount => runs.push_str(&field("NUMPAGES", "1")),
            Token::Date => runs.push_str(&field("DATE", "")),
            Token::Asset(key) => {
                let a = assets(key).ok_or_else(|| ReferenceError::MissingAsset(key.clone()))?;
                let ext = if a.bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    "png"
                } else if a.bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                    "jpeg"
                } else {
                    return Err(ReferenceError::UnsupportedAsset(key.clone()));
                };
                let n = media.len() + 1;
                let file = format!("image{n}.{ext}");
                media.push((file.clone(), a.bytes.to_vec()));
                let rid = format!("rIdImg{}", part_rels.len() + 1);
                runs.push_str(&inline_image(&rid, n, key, a.width, a.height));
                part_rels.push((rid, format!("media/{file}")));
            }
        }
    }
    let xml = format!(
        "{XML_DECL}<w:{root} xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\" \
         xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
         xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
         <w:p><w:pPr><w:pStyle w:val=\"{style}\"/></w:pPr>{runs}</w:p></w:{root}>"
    );
    Ok((xml, part_rels))
}

fn field(instr: &str, placeholder: &str) -> String {
    format!("<w:fldSimple w:instr=\" {instr} \"><w:r><w:t>{placeholder}</w:t></w:r></w:fldSimple>")
}

fn inline_image(rid: &str, n: usize, key: &str, w: Mm10, h: Mm10) -> String {
    let (cx, cy) = (emu(w), emu(h));
    let key = esc(key);
    format!(
        "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
         <wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{n}\" name=\"{key}\"/>\
         <a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
         <pic:pic><pic:nvPicPr><pic:cNvPr id=\"{n}\" name=\"{key}\"/><pic:cNvPicPr/></pic:nvPicPr>\
         <pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
         <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
         <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>\
         </a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"
    )
}

// ── the container: a ZIP archive with stored (uncompressed) entries ──────

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// A ZIP archive of `parts` in the given order, every entry stored, with a
/// fixed timestamp (1980-01-01) so the bytes are deterministic. Sizes are
/// assumed below 4 GiB (no ZIP64), which a reference document always is.
fn zip_stored(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    const DOS_TIME: u16 = 0;
    const DOS_DATE: u16 = (1 << 5) | 1; // 1980-01-01
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in parts {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_len = name.len() as u16;
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&0u16.to_le_bytes()); // flags
            v.extend_from_slice(&0u16.to_le_bytes()); // method: stored
            v.extend_from_slice(&DOS_TIME.to_le_bytes());
            v.extend_from_slice(&DOS_DATE.to_le_bytes());
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&size.to_le_bytes());
            v.extend_from_slice(&size.to_le_bytes());
            v.extend_from_slice(&name_len.to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes()); // extra length
        };
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        common(&mut central);
        central.extend_from_slice(&0u16.to_le_bytes()); // comment length
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        central.extend_from_slice(&0u32.to_le_bytes()); // external attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = parts.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ogar_doc_ir::layout::{
        DOC_THEME_VERSION, Margins, PageFormat, PageFurniture, Rgb, StyleRoles,
    };

    const RED: Rgb = Rgb {
        r: 0xC8,
        g: 0x10,
        b: 0x2E,
    };
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-not-a-real-image-";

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

    fn theme() -> DocTheme {
        DocTheme {
            version: DOC_THEME_VERSION.into(),
            page: PageFormat::A4_PORTRAIT,
            styles: vec![
                TextStyle {
                    font_family: Some("Aptos".into()),
                    size: Some(Pt10(100)),
                    ..style("body")
                },
                TextStyle {
                    color: Some(RED),
                    bold: Some(true),
                    size: Some(Pt10(160)),
                    ..style("h1")
                },
                TextStyle {
                    italic: Some(true),
                    ..style("h2")
                },
                TextStyle {
                    bold: Some(true),
                    border_bottom: Some(Line {
                        width: Pt10(10),
                        color: RED,
                    }),
                    ..style("th")
                },
                style("note"),
            ],
            roles: StyleRoles {
                body: Some("body".into()),
                headings: vec!["h1".into(), "h2".into()],
                table_header: Some("th".into()),
                ..StyleRoles::default()
            },
            header: Some(PageFurniture {
                tokens: vec![
                    Token::Text("Monatsbericht".into()),
                    Token::Asset("logo".into()),
                ],
            }),
            footer: Some(PageFurniture {
                tokens: vec![
                    Token::PageNumber,
                    Token::Text(" / ".into()),
                    Token::PageCount,
                ],
            }),
        }
    }

    fn logo(key: &str) -> Option<BrandAsset<'static>> {
        (key == "logo").then_some(BrandAsset {
            bytes: PNG,
            width: Mm10(300),
            height: Mm10(100),
        })
    }

    /// Read a stored entry back out of the archive through its central
    /// directory (the path a reader takes), checking the CRC.
    fn entry_bytes(zip: &[u8], want: &str) -> Option<Vec<u8>> {
        let u16_at = |i: usize| u16::from_le_bytes([zip[i], zip[i + 1]]) as usize;
        let u32_at = |i: usize| u32::from_le_bytes(zip[i..i + 4].try_into().unwrap()) as usize;
        let eocd = zip.len() - 22;
        assert_eq!(u32_at(eocd), 0x0605_4b50);
        let (count, mut p) = (u16_at(eocd + 10), u32_at(eocd + 16));
        for _ in 0..count {
            assert_eq!(u32_at(p), 0x0201_4b50);
            let (crc, size, nlen) = (u32_at(p + 16), u32_at(p + 24), u16_at(p + 28));
            let local = u32_at(p + 42);
            let name = std::str::from_utf8(&zip[p + 46..p + 46 + nlen]).unwrap();
            if name == want {
                let data_at = local + 30 + u16_at(local + 26) + u16_at(local + 28);
                let data = &zip[data_at..data_at + size];
                assert_eq!(crc32(data) as usize, crc, "CRC of {name}");
                return Some(data.to_vec());
            }
            p += 46 + nlen;
        }
        None
    }

    fn entry(zip: &[u8], want: &str) -> Option<String> {
        entry_bytes(zip, want).map(|b| String::from_utf8(b).expect("XML part is UTF-8"))
    }

    fn style_xml<'s>(styles: &'s str, id: &str) -> &'s str {
        let start = styles.find(&format!("w:styleId=\"{id}\"")).expect(id);
        let end = styles[start..].find("</w:style>").unwrap();
        &styles[start..start + end]
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn landscape_swaps_the_page_and_margins_land_in_the_section() {
        let mut t = theme();
        t.page.orientation = Orientation::Landscape;
        t.page.margins = Margins {
            top: Mm10(250),
            right: Mm10(150),
            bottom: Mm10(250),
            left: Mm10(150),
        };
        let doc = entry(&reference_docx(&t, &logo).unwrap(), "word/document.xml").unwrap();
        let w = twips(Mm10(2970));
        let h = twips(Mm10(2100));
        assert!(w > h);
        assert!(
            doc.contains(&format!("w:w=\"{w}\" w:h=\"{h}\" w:orient=\"landscape\"")),
            "{doc}"
        );
        assert!(doc.contains(&format!("w:top=\"{}\"", twips(Mm10(250)))));
        assert!(doc.contains(&format!("w:left=\"{}\"", twips(Mm10(150)))));
        let portrait = entry(
            &reference_docx(&theme(), &logo).unwrap(),
            "word/document.xml",
        )
        .unwrap();
        assert!(!portrait.contains("landscape"));
    }

    #[test]
    fn each_role_carries_its_own_style_into_the_built_in() {
        let styles = entry(&reference_docx(&theme(), &logo).unwrap(), "word/styles.xml").unwrap();
        let h1 = style_xml(&styles, "Heading1");
        assert!(h1.contains("C8102E") && h1.contains("<w:b/>"), "{h1}");
        let h2 = style_xml(&styles, "Heading2");
        assert!(h2.contains("<w:i/>") && !h2.contains("C8102E"), "{h2}");
        // A depth past the listed headings uses the last entry.
        assert!(style_xml(&styles, "Heading5").contains("<w:i/>"));
        assert!(style_xml(&styles, "BodyText").contains("Aptos"));
        // An unset role keeps the renderer's default: Title carries no look.
        assert!(!style_xml(&styles, "Title").contains("<w:rPr>"));
        let table = style_xml(&styles, "Table");
        assert!(
            table.contains("firstRow") && table.contains("<w:tcBorders><w:bottom"),
            "{table}"
        );
    }

    #[test]
    fn every_theme_style_is_reachable_by_its_own_name() {
        let styles = entry(&reference_docx(&theme(), &logo).unwrap(), "word/styles.xml").unwrap();
        for name in ["body", "h1", "h2", "th", "note"] {
            assert!(
                styles.contains(&format!("<w:name w:val=\"{name}\"/>")),
                "{name}"
            );
        }
    }

    #[test]
    fn header_and_footer_carry_their_tokens_and_the_logo() {
        let zip = reference_docx(&theme(), &logo).unwrap();
        let header = entry(&zip, "word/header1.xml").unwrap();
        assert!(header.contains("Monatsbericht") && header.contains("r:embed=\"rIdImg1\""));
        let footer = entry(&zip, "word/footer1.xml").unwrap();
        assert!(footer.contains(" PAGE ") && footer.contains(" NUMPAGES "));
        assert!(
            entry(&zip, "word/_rels/header1.xml.rels")
                .unwrap()
                .contains("media/image1.png")
        );
        assert_eq!(entry_bytes(&zip, "word/media/image1.png").unwrap(), PNG);
        assert!(
            entry(&zip, "word/document.xml")
                .unwrap()
                .contains("headerReference")
        );
        // No header in the theme → no header part, no reference.
        let mut t = theme();
        t.header = None;
        let zip = reference_docx(&t, &logo).unwrap();
        assert!(entry(&zip, "word/header1.xml").is_none());
        assert!(
            !entry(&zip, "word/document.xml")
                .unwrap()
                .contains("headerReference")
        );
    }

    #[test]
    fn refusals_are_named_not_dropped() {
        assert!(matches!(
            reference_docx(&theme(), &|_| None),
            Err(ReferenceError::MissingAsset(k)) if k == "logo"
        ));
        let gif = |_: &str| {
            Some(BrandAsset {
                bytes: b"GIF89a",
                width: Mm10(10),
                height: Mm10(10),
            })
        };
        assert!(matches!(
            reference_docx(&theme(), &gif),
            Err(ReferenceError::UnsupportedAsset(_))
        ));
        let mut t = theme();
        t.styles.push(style("Heading 1"));
        assert!(matches!(
            reference_docx(&t, &logo),
            Err(ReferenceError::ReservedName(_))
        ));
        let mut t = theme();
        t.roles.body = Some("missing".into());
        assert!(matches!(
            reference_docx(&t, &logo),
            Err(ReferenceError::Theme(_))
        ));
    }

    #[test]
    fn the_same_theme_gives_the_same_bytes() {
        assert_eq!(
            reference_docx(&theme(), &logo).unwrap(),
            reference_docx(&theme(), &logo).unwrap()
        );
    }

    #[test]
    fn units_convert_by_rounding() {
        assert_eq!(twips(Mm10(2100)), 11906); // A4 width
        assert_eq!(twips(Mm10(2970)), 16838); // A4 height
        assert_eq!(half_points(Pt10(105)), 21);
        assert_eq!(eighth_points(Pt10(10)), 8);
    }
}
