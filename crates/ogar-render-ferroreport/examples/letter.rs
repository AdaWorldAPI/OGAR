//! Print an observed page: `letter <doc.v1.json> <doc-theme.v1.json>
//! <hints.json> <out.pdf> [<logo.png>]`. The places are those of the DIN 5008
//! letter, form B; the hints are a list of `RegionLayout`. A logo is what the
//! page's figure `logo` shows, 40 × 20 mm at most.

use std::error::Error;

use ferroreport::{Renderer, Value};
use ogar_doc_ir::area::{DIN5008_LETTER_B_JSON, area_map_from_json};
use ogar_doc_ir::layout::{Mm10, RegionLayout, theme_from_json};
use ogar_render_ferroreport::{BrandAsset, page_to_pdf};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [doc, theme, hints, out, rest @ ..] = &args[..] else {
        return Err("letter <doc.json> <theme.json> <hints.json> <out.pdf> [<logo.png>]".into());
    };
    let doc = ogar_doc_ir::from_json(&std::fs::read_to_string(doc)?)?;
    let theme = theme_from_json(&std::fs::read_to_string(theme)?)?;
    let hints: Vec<RegionLayout> = serde_json::from_str(&std::fs::read_to_string(hints)?)?;
    let logo = rest.first().map(std::fs::read).transpose()?;
    let assets = |key: &str| {
        let bytes = logo.as_deref().filter(|_| key == "logo")?;
        Some(BrandAsset {
            bytes,
            width: Mm10(400),
            height: Mm10(200),
        })
    };
    let map = area_map_from_json(DIN5008_LETTER_B_JSON)?;
    let mut renderer = Renderer::new();
    let pdf = page_to_pdf(
        &mut renderer,
        &doc,
        &map,
        &theme,
        &hints,
        &assets,
        Value::Null,
    )?;
    std::fs::write(out, pdf)?;
    Ok(())
}
