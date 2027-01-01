//! The relation words as a DT64 polyfill, and the table a class method reads
//! them over.
//!
//! # Who owns what
//!
//! | side | classid | supplies |
//! |---|---|---|
//! | consumer | its class `:: 0xF8xx` (for example `0x0902 :: 0xF800`) | ON, WHEN and which word it calls |
//! | this crate | [`RELATION_LENS`], `0x0306 :: 0xF000` | the words: `part_of`, `develops_from`, … |
//!
//! Nothing is registered on an ontology class. A consumer's method lives on the
//! consumer's own class, which its hot plug activated through `ogar-vocab`; the
//! ontology only supplies the relations the method calls. Three steps plug it
//! in:
//!
//! 1. [`declare`] the words in the consumer's `BindStore`;
//! 2. let the consumer's `ClassView` answer [`relation_fields`] as the reading
//!    of its behaviour classid;
//! 3. [`register_activated`] the [`relation_method`] on that classid.
//!
//! With the `quack` feature, [`filter`] turns the method into the Quack filter
//! that answers it over the bound lanes.

use lance_graph_contract::class_view::{WideFieldMask, is_behaviour_lens};
use lance_graph_contract::hotplug::{Activation, ActivationDrift};
use lance_graph_contract::ogar_codebook::{classid_concept, compose_classid};
use lance_graph_contract::ontology::FieldRef;
use lance_graph_contract::set_rules::{Population, Truth};
use lance_graph_dt64::dr::{Frame, FrameRevisions, FrameStore, Scope};
use lance_graph_dt64::{
    AlgebraRef, Arg, BasisDigest, BindStore, ClassSchema, CoordSpace, Effect, Extent, LaneAddr,
    LaneSource, MethodBinding, MethodId, Refusal, SchemaRev, SigRev, ValueDemand,
};
use std::collections::BTreeMap;

use crate::{IS_A, RELATION_BODY_CONCEPT_ID, RELATIONS, by_relation};

/// The lens whose fields are the relation words: `0x0306 :: 0xF000`, the
/// relation class's own polyfill lens.
pub const RELATION_LENS: u32 = compose_classid(RELATION_BODY_CONCEPT_ID, 0xF000);

/// Position of the subject's classid in the relation reading.
pub const SUBJECT_CLASS: u8 = 0;
/// Position of the subject's identity.
pub const SUBJECT: u8 = 1;
/// Position of the relation word.
pub const RELATION: u8 = 2;
/// Position of the object's classid.
pub const OBJECT_CLASS: u8 = 3;
/// Position of the object's identity.
pub const OBJECT: u8 = 4;
/// Position of the method's result: whether the word holds on the row. It is
/// computed, so no source has a lane for it.
pub const HOLDS: u8 = 5;

const LANES: usize = 5;
const FIELDS: [&str; LANES + 1] = [
    "subject_class",
    "subject",
    "relation",
    "object_class",
    "object",
    "holds",
];

/// The reading a relation method is bound against: the fields of a
/// [`RelationTable`] plus the result, in position order. A consumer's
/// `ClassView` returns these from `lens_fields` for its behaviour classid.
#[must_use]
pub fn relation_fields() -> Vec<FieldRef> {
    FIELDS
        .iter()
        .map(|f| FieldRef::new(format!("relation:{f}"), *f))
        .collect()
}

/// The reading of [`RELATION_LENS`]: one field per word, labelled with the
/// relation's name.
#[must_use]
pub fn word_fields() -> Vec<FieldRef> {
    RELATIONS
        .iter()
        .map(|r| FieldRef::new(r.curie, r.name))
        .collect()
}

/// The address of the word for a relation as a source states it, or `None` if
/// the palette does not mint it.
#[must_use]
pub fn word_of(relation: &str) -> Option<AlgebraRef> {
    by_relation(relation).map(|r| AlgebraRef {
        lens: RELATION_LENS,
        word: r.index.0 - IS_A.0,
    })
}

/// Declare the relation words in `store`, each taking a subject and an object.
/// Doing it twice is allowed.
///
/// The schema revision is the number of words. Words are only ever added at the
/// end, so a longer palette is a later revision.
///
/// # Errors
///
/// [`Refusal::AlgebraImmutable`] if the store already holds another palette.
pub fn declare(store: &mut BindStore) -> Result<(), Refusal> {
    store.declare_algebra(
        RELATION_LENS,
        words_rev(),
        Extent::DR64_CUBE,
        vec![2; RELATIONS.len()],
    )
}

/// The schema revision [`declare`] binds the words at.
#[must_use]
pub fn words_rev() -> SchemaRev {
    SchemaRev(RELATIONS.len() as u32)
}

/// The schema of [`relation_fields`].
#[must_use]
pub fn relation_schema() -> ClassSchema {
    ClassSchema {
        schema_rev: SchemaRev(1),
        field_count: FIELDS.len(),
        extent: Extent::DR64_CUBE,
    }
}

/// A method that says on which rows `word` holds: `holds := word(subject,
/// object)`. It has no guard; whose relations are asked for is the caller's
/// filter at the call.
#[must_use]
pub fn relation_method(id: MethodId, name: &str, word: AlgebraRef) -> MethodBinding {
    MethodBinding {
        id,
        sig_rev: SigRev(1),
        name: name.to_string(),
        on: WideFieldMask::from_positions(&[]),
        when: None,
        reads: WideFieldMask::from_positions(&[
            SUBJECT_CLASS,
            SUBJECT,
            RELATION,
            OBJECT_CLASS,
            OBJECT,
        ]),
        effects: vec![Effect {
            target: HOLDS,
            algebra: word,
            args: vec![Arg::Field(SUBJECT), Arg::Field(OBJECT)],
        }],
        population: Population::Distinct,
        truth: Truth::TwoValued,
        demand: ValueDemand::Values,
    }
}

/// Why a relation method was not plugged in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlugRefusal {
    /// The consumer's hot plug did not activate the class the method is on.
    NotActivated(ActivationDrift),
    /// The classid's right half is not a behaviour (`0xF000..=0xFFFF`).
    NotABehaviour(u32),
    /// DT64 refused the registration.
    Dt64(Refusal),
}

/// Register `method` on the consumer's behaviour classid, if the consumer's hot
/// plug activated the class on its left side. Otherwise `store` is unchanged.
///
/// # Errors
///
/// [`PlugRefusal`]; an undeclared word is `Dt64(Refusal::UnknownAlgebra)`.
pub fn register_activated<V>(
    activation: &Activation,
    store: &mut BindStore,
    view: &V,
    behaviour: u32,
    method: MethodBinding,
) -> Result<(), PlugRefusal>
where
    V: lance_graph_contract::class_view::ClassView + ?Sized,
{
    if !is_behaviour_lens(behaviour) {
        return Err(PlugRefusal::NotABehaviour(behaviour));
    }
    activation
        .read_mode_for(classid_concept(behaviour))
        .map_err(PlugRefusal::NotActivated)?;
    store
        .register(view, behaviour, relation_schema(), vec![method])
        .map_err(PlugRefusal::Dt64)
}

/// Stated relations as five lanes of equal length, one row per relation.
///
/// Every relation the palette mints has a row with its word. The others are
/// counted by name in [`unnamed`](Self::unnamed), so nothing is lost silently
/// and nothing is filed under a word that means something else.
#[derive(Debug)]
pub struct RelationTable {
    lanes: [Vec<u32>; LANES],
    unnamed: BTreeMap<String, usize>,
    behaviours: Vec<u32>,
    basis: BasisDigest,
    frames: FrameStore,
    scope: Scope,
}

/// The row order of a [`RelationTable`].
pub const ROW_ORDER: CoordSpace = CoordSpace {
    population: 1,
    coordinates: 1,
};

impl RelationTable {
    /// Lay out `stated` under the classids of `app_prefix`, serving the
    /// behaviours in `behaviours` and the readers of `scope`. Rows are sorted
    /// and a relation stated twice is one row.
    #[must_use]
    pub fn new(
        stated: &[ogar_obo::StatedRelation],
        app_prefix: u16,
        behaviours: &[u32],
        scope: Scope,
    ) -> RelationTable {
        let mut unnamed = BTreeMap::new();
        let mut rows: Vec<[u32; LANES]> = Vec::with_capacity(stated.len());
        for r in stated {
            match word_of(&r.relation) {
                Some(w) => rows.push([
                    r.subject.namespace().render_classid(app_prefix),
                    r.subject.num,
                    u32::from(w.word),
                    r.object.namespace().render_classid(app_prefix),
                    r.object.num,
                ]),
                None => *unnamed.entry(r.relation.clone()).or_insert(0) += 1,
            }
        }
        rows.sort_unstable();
        rows.dedup();
        RelationTable {
            lanes: core::array::from_fn(|k| rows.iter().map(|r| r[k]).collect()),
            unnamed,
            behaviours: behaviours.to_vec(),
            basis: BasisDigest::of_basis(&relation_fields()),
            frames: FrameStore::new(FrameRevisions {
                source: 1,
                relation_map: 1,
                coordinates: 1,
            }),
            scope,
        }
    }

    /// Number of rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.lanes[0].len()
    }

    /// The lane at a field position, or `None` past the stored fields.
    #[must_use]
    pub fn lane(&self, field: u8) -> Option<&[u32]> {
        self.lanes.get(usize::from(field)).map(Vec::as_slice)
    }

    /// Stated relations that have no word, with how often each was stated.
    #[must_use]
    pub fn unnamed(&self) -> &BTreeMap<String, usize> {
        &self.unnamed
    }
}

impl LaneSource for RelationTable {
    type Lane<'a> = &'a [u32];

    fn lane_of(&self, class: u32, rev: SchemaRev, field: u8, frame: &Frame) -> Option<LaneAddr> {
        self.frames.check(frame).ok()?;
        self.basis(class, rev)?;
        (usize::from(field) < LANES).then_some(LaneAddr {
            space: ROW_ORDER,
            lane: u16::from(field),
            scope: self.scope,
        })
    }

    fn basis(&self, class: u32, rev: SchemaRev) -> Option<BasisDigest> {
        (rev == relation_schema().schema_rev && self.behaviours.contains(&class))
            .then_some(self.basis)
    }

    fn borrow(&self, addr: &LaneAddr) -> Option<&[u32]> {
        if addr.space != ROW_ORDER {
            return None;
        }
        self.lanes.get(usize::from(addr.lane)).map(Vec::as_slice)
    }

    fn frames(&self) -> &FrameStore {
        &self.frames
    }
}

/// The Quack filter that answers `method`: the rows whose relation is the word
/// it calls. Lane `k` of the program is field position `k`, which holds for
/// every [`relation_method`], since it reads positions `0..5`.
///
/// `None` if the method is anything but one call of a relation word.
#[cfg(feature = "quack")]
#[must_use]
pub fn filter(method: &MethodBinding) -> Option<lance_graph_quack::Filter> {
    use lance_graph_quack::{Cmp, Col, Filter};
    match (&method.when, method.effects.as_slice()) {
        (None, [e])
            if e.algebra.lens == RELATION_LENS
                && e.target == HOLDS
                && e.args == [Arg::Field(SUBJECT), Arg::Field(OBJECT)] =>
        {
            Some(Filter::cmp(
                Col(u16::from(RELATION)),
                Cmp::EqU32(u32::from(e.algebra.word)),
            ))
        }
        _ => None,
    }
}
