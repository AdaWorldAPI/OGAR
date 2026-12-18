//! The 34 NARS reasoning recipes' byte range in loco — and the column that
//! says **which calls are masking ops**.
//!
//! This module is NOT a [`Vocabulary`](crate::Vocabulary). The one vocabulary
//! for these bytes is lance-graph's `lance_graph_ogar::recipe_vocab::RecipeVocabulary`
//! (operator ruling 2026-12-18: a recipe takes **one** operand, the focus to
//! think over, resolved against a prefix-scoped attention codebook). A second
//! `impl Vocabulary` here gave Datapath recipes two operands and disagreed
//! with it on the same 34 bytes; it was removed. What stays is what this
//! crate can derive from the catalogue: the byte range, the byte ↔ id map and
//! the execution tier.
//!
//! # The mapping was already data
//!
//! Each [`Recipe`] in `lance_graph_contract::recipes::RECIPES` carries a
//! `bucket`, and the three buckets ARE the three execution tiers. This is not
//! an assignment invented here; it is a column that has been sitting in the
//! catalogue:
//!
//! | `Bucket` | the catalogue's own words | who executes it |
//! |---|---|---|
//! | `Datapath` | *"uniform, branch-free, every-cycle SIMD"* | **the masking ops** |
//! | `Control`  | *"branchy decision at a control point"* | **loco's interpreter** |
//! | `Gate`     | *"a cheap marker that gates whether deeper work fires"* | a predicate, before either |
//!
//! Measured over the real catalogue: **9 Datapath, 19 Control, 6 Gate**. The
//! Datapath nine are literally mask/VSA primitives — #25 `HPM` is *"the
//! substrate: fingerprint cosine/Hamming sweep (SIMD)"*, #19 `ARE` is
//! `A⊗B⊗B=A`, #27 `MPC` is *"bundle = majority-vote-per-bit"*. For those,
//! **a `(function : value)` call IS a masking op**, and [`tier_of`] is how a
//! consumer asks.
//!
//! # Why depending on the contract costs nothing
//!
//! `lance-graph-contract` is itself zero-dep — "a trait-only crate" that "MUST
//! stay dependency-free even of optional path deps". EIGHT OGAR crates already
//! pull it (`ogar-auth`, `ogar-class-view`, `ogar-doc-ir`, `ogar-from-ruff`,
//! `ogar-r2il`, `ogar-rbac`, `ogar-render-askama`, `ogar-render-typst` —
//! counted, not recalled; an earlier draft of this paragraph said four),
//! and `ogar-from-ruff`'s manifest says so in as many words: *"Pulls the
//! ZERO-DEP `lance-graph-contract` only."* This crate's "Zero-dep" description
//! was never an argument against carrying the catalogue.
//!
//! # Byte allocation
//!
//! The 34 occupy `0x90..=0xB1` — `DOMAIN_FLOOR` plus 34. That they overlap
//! `ogar-r2il`'s range is not a collision: a vocabulary is selected by the
//! node's **classid**, so every dialect starts its own bytes at the floor.
//! That is what the registry is for.
//!
//! # What is derived here
//!
//! Read from the catalogue, never chosen here: the code, the name, the
//! bucket, the substrate string, the id→byte mapping. Stack arity, body
//! references and the operand codebook are the vocabulary's answers and live
//! with `RecipeVocabulary`.

use crate::{DOMAIN_FLOOR, FnIndex};
use lance_graph_contract::recipes::{Bucket, RECIPES, Recipe};

/// First byte this vocabulary owns — [`DOMAIN_FLOOR`].
pub const NARS_BASE: u8 = DOMAIN_FLOOR;

/// How many bytes it owns: one per recipe.
pub const NARS_COUNT: u8 = RECIPES.len() as u8;

/// Last byte this vocabulary owns, inclusive.
pub const NARS_LAST: u8 = NARS_BASE + NARS_COUNT - 1;

const _: () = assert!(
    NARS_LAST < 0xFF,
    "the 34 recipes must fit above the domain floor"
);

/// The recipe a byte names, or `None` outside `NARS_BASE..=NARS_LAST`.
///
/// Recipe ids are `1..=34` and the catalogue is id-ascending, so the byte is
/// `NARS_BASE + (id - 1)`. Resolved by INDEX rather than by searching for a
/// matching `id`, and the debug assert below is what keeps those two readings
/// from drifting if the catalogue's order ever stops matching its ids.
#[must_use]
pub fn recipe_at(f: FnIndex) -> Option<&'static Recipe> {
    let i = f.0.checked_sub(NARS_BASE)? as usize;
    let r = RECIPES.get(i)?;
    debug_assert_eq!(
        r.id as usize,
        i + 1,
        "RECIPES is documented as id-ascending; byte↔id resolution relies on it"
    );
    Some(r)
}

/// Which tier executes this byte — the question "is this call a masking op?"
///
/// `Some(Bucket::Datapath)` is a yes.
#[must_use]
pub fn tier_of(f: FnIndex) -> Option<Bucket> {
    recipe_at(f).map(|r| r.bucket)
}

/// Is this call a masking op — i.e. does the Datapath tier execute it?
#[must_use]
pub fn is_mask_op(f: FnIndex) -> bool {
    matches!(tier_of(f), Some(Bucket::Datapath))
}

/// The byte a recipe id (`1..=34`) is addressed by, or `None` out of range.
#[must_use]
pub fn byte_of_id(id: u8) -> Option<FnIndex> {
    (1..=NARS_COUNT)
        .contains(&id)
        .then(|| FnIndex(NARS_BASE + id - 1))
}
