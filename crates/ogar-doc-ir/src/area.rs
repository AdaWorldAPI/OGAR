//! `area` — **document areas**: agnostic structure, meaning as a DTO.
//!
//! # The split
//!
//! *Structure is agnostic; meaning is a DTO.*
//!
//! - **Structure** is what every document has, whatever it is: a header band,
//!   a body, a footer band, and positions on the 256×256 page tile. An
//!   [`AreaAddr`] names a top-level region by page, [`Band`] and its ordinal in
//!   reading order within that band. Nothing in it says "letter", "invoice" or
//!   "report".
//! - **Meaning** arrives as data: an [`AreaMap`] binds windows on the page to
//!   a named meaning, the orientation code that meaning carries, and the style
//!   a renderer gives it. A DIN 5008 letter is one such map
//!   ([`DIN5008_LETTER_B_JSON`]); an invoice or a lab report is another, and
//!   none of them adds a type here.
//!
//! This is the Klickwege shape applied to a page. A click is an address (key +
//! ordinal) whose meaning the class resolves; an area is an address (page +
//! band + window) whose meaning the map resolves. The screen (a2ui-rs), the
//! Office projection (`ogar-render-pandoc`) and the causal edges a producer
//! writes all read the SAME resolved reading, so they cannot disagree about
//! what an area is.
//!
//! # The orientation code
//!
//! [`AreaReading::orientation`] is the 3-bit code a producer writes to
//! `CausalEdge64` bits 43..45 for facts read from that area. Its meaning is
//! fixed by the `causal-edge` contract (D-CGW-1: Haspelmath's dative map,
//! `0 = Core`, `1 = Direction`, `2 = Recipient`, `3 = Experiencer`,
//! `4 = Purpose`, `5 = Beneficiary`, `6 = Predicative possessor`,
//! `7 = External possessor`). A map only CHOOSES a code for an area; it never
//! redefines what a code means. This crate stays serde-only, so the code is a
//! `u8` here and the producer that owns `causal-edge` converts it.
//!
//! # The load gate
//!
//! [`area_map_from_json`] mirrors [`crate::from_json`]: a version marker, then
//! [`AreaMap::validate`]. A map with an orientation code outside `0..8`, a
//! style name that would break out of a Pandoc attribute, a duplicate meaning
//! or an inverted window is refused, never repaired.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{BBoxRail, DocPage, Region, RegionKind};

/// Area-map version marker. [`area_map_from_json`] refuses any other value.
pub const DOC_AREA_MAP_VERSION: &str = "doc-area-map.v1";

/// The DIN 5008 business letter, form B (address field 45 mm from the top),
/// as an [`AreaMap`]. Data, not code: the windows are millimetres on an A4
/// page converted to the 256×256 tile (`x = mm / 210 · 256`,
/// `y = mm / 297 · 256`). Form A (address field at 27 mm) is a different map.
pub const DIN5008_LETTER_B_JSON: &str = include_str!("../maps/din5008-letter-b.json");

/// The band of the page a region sits in. Structure only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Band {
    /// Running page header (OCR page furniture top / HTML `<header>`).
    Header,
    /// Everything between header and footer.
    Body,
    /// Running page footer (OCR page furniture bottom / HTML `<footer>`).
    Footer,
}

impl Band {
    /// The band a region kind belongs to. Only the two furniture kinds leave
    /// the body; every content kind is body.
    #[must_use]
    pub const fn of(kind: RegionKind) -> Self {
        match kind {
            RegionKind::Header => Self::Header,
            RegionKind::Footer => Self::Footer,
            RegionKind::Main
            | RegionKind::Nav
            | RegionKind::Table
            | RegionKind::Figure
            | RegionKind::Text => Self::Body,
        }
    }
}

/// The agnostic address of a top-level region: which page, which band, and
/// its ordinal among that band's regions in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AreaAddr {
    /// Zero-based page number ([`DocPage::number`]).
    pub page: u16,
    /// The band.
    pub band: Band,
    /// Ordinal within the band, in reading order.
    pub slot: u16,
}

/// Address every top-level region of a page. Regions are taken in
/// [`Region::reading_order`]; ties keep their stored order.
#[must_use]
pub fn addresses(page: &DocPage) -> Vec<(AreaAddr, &Region)> {
    let mut order: Vec<&Region> = page.regions.iter().collect();
    order.sort_by_key(|r| r.reading_order);
    let mut next = [0u16; 3];
    order
        .into_iter()
        .map(|r| {
            let band = Band::of(r.kind);
            let i = band as usize;
            let slot = next[i];
            next[i] = next[i].saturating_add(1);
            (
                AreaAddr {
                    page: page.number,
                    band,
                    slot,
                },
                r,
            )
        })
        .collect()
}

/// One meaning bound to a place on the page. The DTO half of the split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaReading {
    /// The meaning's name, unique within the map (e.g. `recipient_address`).
    pub meaning: String,
    /// Restrict to one band; `None` matches a region in any band. A scan
    /// rarely classifies a letterhead as page furniture, so a letter map
    /// usually leaves this open and relies on the window.
    #[serde(default)]
    pub band: Option<Band>,
    /// The window on the page tile. A region matches when the centre of its
    /// box lies inside, edges included.
    pub window: BBoxRail,
    /// The `CausalEdge64` bits 43..45 code for facts read here (`0..8`).
    pub orientation: u8,
    /// The style a renderer gives the area (a Pandoc reference-document style
    /// name, a CSS class, a skin slot).
    pub style: String,
}

impl AreaReading {
    /// Does this reading select `region`?
    #[must_use]
    pub fn selects(&self, region: &Region) -> bool {
        if self.band.is_some_and(|b| b != Band::of(region.kind)) {
            return false;
        }
        let (cx, cy) = centre(&region.bbox);
        let w = &self.window;
        (w.tl.x..=w.br.x).contains(&cx) && (w.tl.y..=w.br.y).contains(&cy)
    }
}

/// A named set of readings: one document type's meaning over the agnostic
/// structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaMap {
    /// Must equal [`DOC_AREA_MAP_VERSION`].
    pub version: String,
    /// The map's name (e.g. `din5008-letter-b`).
    pub name: String,
    /// Readings, tried in order; the first that selects a region wins.
    pub readings: Vec<AreaReading>,
}

/// Why a map was refused.
#[derive(Debug)]
pub enum AreaMapError {
    /// Malformed JSON or an unknown [`Band`].
    Json(serde_json::Error),
    /// The version marker was not [`DOC_AREA_MAP_VERSION`].
    WrongVersion(String),
    /// A structural rule failed; the message names it.
    Invalid(String),
}

impl core::fmt::Display for AreaMapError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Json(e) => write!(f, "area map JSON rejected: {e}"),
            Self::WrongVersion(v) => {
                write!(
                    f,
                    "area map version `{v}` unsupported (reads `{DOC_AREA_MAP_VERSION}`)"
                )
            }
            Self::Invalid(m) => write!(f, "area map invalid: {m}"),
        }
    }
}

impl std::error::Error for AreaMapError {}

impl AreaMap {
    /// Check the map against its structural rules.
    ///
    /// # Errors
    ///
    /// [`AreaMapError::WrongVersion`] or [`AreaMapError::Invalid`].
    pub fn validate(&self) -> Result<(), AreaMapError> {
        if self.version != DOC_AREA_MAP_VERSION {
            return Err(AreaMapError::WrongVersion(self.version.clone()));
        }
        if self.name.trim().is_empty() {
            return Err(AreaMapError::Invalid("empty map name".into()));
        }
        let mut seen = BTreeSet::new();
        for r in &self.readings {
            if r.meaning.trim().is_empty() {
                return Err(AreaMapError::Invalid("empty meaning".into()));
            }
            if !seen.insert(r.meaning.as_str()) {
                return Err(AreaMapError::Invalid(format!(
                    "duplicate meaning `{}`",
                    r.meaning
                )));
            }
            if r.orientation >= 8 {
                return Err(AreaMapError::Invalid(format!(
                    "`{}`: orientation {} is outside the 3-bit code space",
                    r.meaning, r.orientation
                )));
            }
            if r.style.trim().is_empty() || r.style.contains(['"', '\n', '\r', '\\']) {
                return Err(AreaMapError::Invalid(format!(
                    "`{}`: style name is empty or contains a quote, backslash or line break",
                    r.meaning
                )));
            }
            if r.window.tl.x > r.window.br.x || r.window.tl.y > r.window.br.y {
                return Err(AreaMapError::Invalid(format!(
                    "`{}`: inverted window",
                    r.meaning
                )));
            }
        }
        Ok(())
    }

    /// The first reading that selects `region`, if any.
    #[must_use]
    pub fn reading_for(&self, region: &Region) -> Option<&AreaReading> {
        self.readings.iter().find(|r| r.selects(region))
    }
}

/// The load gate for an [`AreaMap`].
///
/// # Errors
///
/// [`AreaMapError::Json`] on malformed JSON, otherwise whatever
/// [`AreaMap::validate`] reports.
pub fn area_map_from_json(s: &str) -> Result<AreaMap, AreaMapError> {
    let map: AreaMap = serde_json::from_str(s).map_err(AreaMapError::Json)?;
    map.validate()?;
    Ok(map)
}

/// One top-level region with its address and, if the map binds one, its
/// meaning. A region no reading selects keeps `reading: None`: it is plain
/// structure, orientation `Core`, default style.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedArea<'a> {
    /// The agnostic address.
    pub addr: AreaAddr,
    /// The region.
    pub region: &'a Region,
    /// The meaning the map binds, if any.
    pub reading: Option<&'a AreaReading>,
}

impl ResolvedArea<'_> {
    /// The orientation code for facts read from this area (`0` = Core when
    /// the map binds no meaning).
    #[must_use]
    pub fn orientation(&self) -> u8 {
        self.reading.map_or(0, |r| r.orientation)
    }
}

/// Resolve every top-level region of a page against a map, in reading order.
#[must_use]
pub fn resolve<'a>(map: &'a AreaMap, page: &'a DocPage) -> Vec<ResolvedArea<'a>> {
    addresses(page)
        .into_iter()
        .map(|(addr, region)| ResolvedArea {
            addr,
            region,
            reading: map.reading_for(region),
        })
        .collect()
}

fn centre(b: &BBoxRail) -> (u8, u8) {
    let mid = |a: u8, c: u8| ((u16::from(a) + u16::from(c)) / 2) as u8;
    (mid(b.tl.x, b.br.x), mid(b.tl.y, b.br.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rail;

    fn bx(x0: u8, y0: u8, x1: u8, y1: u8) -> BBoxRail {
        BBoxRail {
            tl: Rail { x: x0, y: y0 },
            br: Rail { x: x1, y: y1 },
        }
    }

    fn region(kind: RegionKind, order: u16, b: BBoxRail, text: &str) -> Region {
        Region {
            kind,
            bbox: b,
            reading_order: order,
            text: Some(text.into()),
            cells: Vec::new(),
            children: Vec::new(),
        }
    }

    fn din() -> AreaMap {
        area_map_from_json(DIN5008_LETTER_B_JSON).expect("the shipped map loads")
    }

    /// A form-B letter as a scan sees it: letterhead, address field,
    /// information block, subject line, body, footer.
    fn letter() -> DocPage {
        DocPage {
            number: 0,
            width: 2480,
            height: 3508,
            regions: vec![
                region(RegionKind::Text, 0, bx(30, 8, 220, 30), "Muster GmbH"),
                region(
                    RegionKind::Text,
                    1,
                    bx(28, 45, 110, 72),
                    "Frau Erika Beispiel",
                ),
                region(
                    RegionKind::Text,
                    2,
                    bx(160, 46, 236, 70),
                    "Ihr Zeichen: AB-12",
                ),
                region(RegionKind::Text, 3, bx(28, 84, 200, 92), "Rechnung 4711"),
                region(
                    RegionKind::Text,
                    4,
                    bx(28, 105, 228, 200),
                    "Sehr geehrte Frau ...",
                ),
                region(RegionKind::Footer, 5, bx(28, 240, 228, 252), "Bank, IBAN"),
            ],
        }
    }

    #[test]
    fn the_shipped_letter_map_binds_each_din_area() {
        let map = din();
        let page = letter();
        let got: Vec<(Option<&str>, u8)> = resolve(&map, &page)
            .iter()
            .map(|a| (a.reading.map(|r| r.meaning.as_str()), a.orientation()))
            .collect();
        assert_eq!(
            got,
            vec![
                (Some("sender"), 0),
                (Some("recipient_address"), 2),
                (Some("reference_block"), 6),
                (Some("subject"), 4),
                (None, 0),
                (Some("page_footer"), 0),
            ]
        );
    }

    #[test]
    fn the_body_has_no_meaning_and_reads_as_core() {
        let map = din();
        let page = letter();
        let body = &resolve(&map, &page)[4];
        assert!(body.reading.is_none());
        assert_eq!(body.orientation(), 0);
        assert_eq!(body.addr.band, Band::Body);
    }

    #[test]
    fn addresses_count_slots_per_band_in_reading_order() {
        let mut page = letter();
        page.regions.reverse(); // stored order no longer matches reading order
        let addrs: Vec<AreaAddr> = addresses(&page).into_iter().map(|(a, _)| a).collect();
        assert_eq!(
            addrs[0],
            AreaAddr {
                page: 0,
                band: Band::Body,
                slot: 0
            }
        );
        assert_eq!(
            addrs[4],
            AreaAddr {
                page: 0,
                band: Band::Body,
                slot: 4
            }
        );
        assert_eq!(
            addrs[5],
            AreaAddr {
                page: 0,
                band: Band::Footer,
                slot: 0
            }
        );
    }

    #[test]
    fn a_band_restriction_excludes_other_bands() {
        let map = din();
        let footer = map
            .readings
            .iter()
            .find(|r| r.meaning == "page_footer")
            .unwrap();
        assert_eq!(
            footer.band, None,
            "the shipped footer reading is window-only"
        );
        let mut banded = footer.clone();
        banded.band = Some(Band::Footer);
        let body_text = region(RegionKind::Text, 0, bx(28, 240, 228, 252), "x");
        let furniture = region(RegionKind::Footer, 0, bx(28, 240, 228, 252), "x");
        assert!(!banded.selects(&body_text));
        assert!(banded.selects(&furniture));
    }

    #[test]
    fn the_window_is_inclusive_and_tested_on_the_centre() {
        let r = AreaReading {
            meaning: "m".into(),
            band: None,
            window: bx(10, 10, 20, 20),
            orientation: 0,
            style: "s".into(),
        };
        assert!(r.selects(&region(RegionKind::Text, 0, bx(0, 0, 20, 20), "edge")));
        assert!(!r.selects(&region(RegionKind::Text, 0, bx(0, 0, 18, 18), "outside")));
    }

    #[test]
    fn the_load_gate_refuses_what_it_must() {
        let ok = din();
        let bad = |f: &dyn Fn(&mut AreaMap)| {
            let mut m = ok.clone();
            f(&mut m);
            m.validate().is_err()
        };
        assert!(bad(&|m| m.version = "doc-area-map.v0".into()));
        assert!(bad(&|m| m.readings[0].orientation = 8));
        assert!(bad(&|m| m.readings[0].style = "a\"b".into()));
        assert!(bad(
            &|m| m.readings[1].meaning = m.readings[0].meaning.clone()
        ));
        assert!(bad(&|m| m.readings[0].window = bx(9, 0, 8, 0)));
        assert!(ok.validate().is_ok());
        assert!(area_map_from_json(r#"{"version":"doc-area-map.v1","name":"x","readings":[{"meaning":"m","band":"sidebar","window":{"tl":{"x":0,"y":0},"br":{"x":1,"y":1}},"orientation":0,"style":"s"}]}"#).is_err());
    }
}
