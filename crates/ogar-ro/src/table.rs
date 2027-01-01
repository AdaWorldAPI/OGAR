//! Stated relations as data: one table, each relation at its own position.
//!
//! # A relation is a row value, never a word
//!
//! What a relation means to a consumer is the consumer's behaviour: a method on
//! its own class (`0x0902 :: 0xF800`) whose WHEN says "the relation is the one
//! at this position". So nothing here is registered, no word is minted per
//! relation, and no ontology class takes part. The table supplies the lanes the
//! method reads and the position its guard names
//! ([`position`](RelationTable::position)).
//!
//! Every stated relation gets a position, whether or not the palette
//! ([`RELATIONS`]) names it, so none of them loses its identity. The palette's
//! relations come first, in palette order; the others follow in the order of
//! their names.
//!
//! # A position belongs to one vocabulary
//!
//! A source that states a new relation moves the positions after it. So the
//! `relation` field's identity names every relation in position order, and with
//! it the basis DT64 witnesses at registration. A method registered over other
//! positions does not bind (`LaneRefusal::SourceBasis`); it is registered anew
//! as a behaviour of its own. Rows may change freely.
//!
//! # Plugging it in
//!
//! 1. The consumer's hot plug activates its class through `ogar-vocab`.
//! 2. Its `ClassView` answers the table's [`fields`](RelationTable::fields) as
//!    the reading of the behaviour classid.
//! 3. `ogar-action-handler`'s `dt64` converter registers the method: an
//!    `ActionDef` with a `StateGuard` on the `relation` field.
//! 4. The guard is bound to this table ([`LaneSource`]) and runs in Quack.
//!
//! `ogar-action-handler`'s `tests/relation_method.rs` does all four.

use lance_graph_contract::ontology::FieldRef;
use lance_graph_dt64::dr::{Frame, FrameRevisions, FrameStore, Scope};
use lance_graph_dt64::{BasisDigest, CoordSpace, LaneAddr, LaneSource, SchemaRev};
use ogar_obo::StatedRelation;
use std::collections::BTreeSet;

use crate::{RELATIONS, by_relation};

/// Field position of the subject's classid.
pub const SUBJECT_CLASS: u8 = 0;
/// Field position of the subject's identity.
pub const SUBJECT: u8 = 1;
/// Field position of the relation, as its position in the table.
pub const RELATION: u8 = 2;
/// Field position of the object's classid.
pub const OBJECT_CLASS: u8 = 3;
/// Field position of the object's identity.
pub const OBJECT: u8 = 4;

const LANES: usize = 5;
const FIELDS: [&str; LANES] = [
    "subject_class",
    "subject",
    "relation",
    "object_class",
    "object",
];

/// The schema revision of a table's [`fields`](RelationTable::fields).
pub const REV: SchemaRev = SchemaRev(1);

/// The row order of a [`RelationTable`].
pub const ROW_ORDER: CoordSpace = CoordSpace {
    population: 1,
    coordinates: 1,
};

fn fields_over(relations: &[String]) -> Vec<FieldRef> {
    let mut fields: Vec<FieldRef> = FIELDS
        .iter()
        .map(|f| FieldRef::new(format!("relation:{f}"), *f))
        .collect();
    // No relation contains a space: each is one token of its source line.
    fields[usize::from(RELATION)].predicate_iri =
        format!("relation:relation {}", relations.join(" "));
    fields
}

/// Stated relations as five lanes of equal length, one row per relation.
#[derive(Debug)]
pub struct RelationTable {
    lanes: [Vec<u32>; LANES],
    /// The relation at each position, as it is asked for.
    relations: Vec<String>,
    behaviours: Vec<u32>,
    basis: BasisDigest,
    frames: FrameStore,
    scope: Scope,
}

impl RelationTable {
    /// Lay out `stated` under the classids of `app_prefix`, serving the
    /// behaviour classids `behaviours` to the readers of `scope`. Rows are
    /// sorted, and a relation stated twice is one row.
    #[must_use]
    pub fn new(
        stated: &[StatedRelation],
        app_prefix: u16,
        behaviours: &[u32],
        scope: Scope,
    ) -> RelationTable {
        let others: BTreeSet<&str> = stated
            .iter()
            .filter(|r| by_relation(&r.relation).is_none())
            .map(|r| r.relation.as_str())
            .collect();
        let relations: Vec<String> = RELATIONS
            .iter()
            .map(|r| r.name)
            .chain(others)
            .map(str::to_string)
            .collect();
        let mut rows: Vec<[u32; LANES]> = stated
            .iter()
            .filter_map(|r| {
                Some([
                    r.subject.namespace().render_classid(app_prefix),
                    r.subject.num,
                    position_in(&relations, &r.relation)?,
                    r.object.namespace().render_classid(app_prefix),
                    r.object.num,
                ])
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        RelationTable {
            lanes: core::array::from_fn(|k| rows.iter().map(|r| r[k]).collect()),
            basis: BasisDigest::of_basis(&fields_over(&relations)),
            relations,
            behaviours: behaviours.to_vec(),
            frames: FrameStore::new(FrameRevisions {
                source: 1,
                relation_map: 1,
                coordinates: 1,
            }),
            scope,
        }
    }

    /// The reading of a behaviour over this table: its fields in position
    /// order. A consumer's `ClassView` returns them from `lens_fields`. The
    /// `relation` field's identity includes which relation each position is.
    #[must_use]
    pub fn fields(&self) -> Vec<FieldRef> {
        fields_over(&self.relations)
    }

    /// The position of a relation, by CURIE or name; what a method's guard
    /// compares the `relation` field with. `None` if no row states it and the
    /// palette does not name it.
    #[must_use]
    pub fn position(&self, relation: &str) -> Option<u32> {
        position_in(&self.relations, relation)
    }

    /// The relation at a position.
    #[must_use]
    pub fn relation(&self, position: u32) -> Option<&str> {
        self.relations
            .get(usize::try_from(position).ok()?)
            .map(String::as_str)
    }

    /// Number of rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.lanes[0].len()
    }

    /// The lane at a field position.
    #[must_use]
    pub fn lane(&self, field: u8) -> Option<&[u32]> {
        self.lanes.get(usize::from(field)).map(Vec::as_slice)
    }
}

/// Palette relations sit at their palette offset, the others after them.
fn position_in(relations: &[String], relation: &str) -> Option<u32> {
    let name = by_relation(relation).map_or(relation, |r| r.name);
    let at = relations.iter().position(|r| r == name)?;
    u32::try_from(at).ok()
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
        (rev == REV && self.behaviours.contains(&class)).then_some(self.basis)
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

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "[Term]\n\
id: MONDO:0005027\n\
relationship: disease_has_location UBERON:0000955\n\
relationship: RO:0004026 UBERON:0000955\n\
relationship: predisposes_towards MONDO:0000001\n\
relationship: disease_has_feature HP:0001250\n";

    #[test]
    fn every_relation_has_its_own_position_and_one_relation_has_one() {
        let t = RelationTable::new(&ogar_obo::stated_relations(SOURCE), 0, &[], Scope { id: 1 });
        // Written twice in two ways, one row.
        assert_eq!(t.rows(), 3);
        let at = t.position("disease_has_location").expect("stated");
        assert_eq!(t.position("RO:0004026"), Some(at));
        assert_eq!(t.relation(at), Some("disease_has_location"));
        // Two relations the palette does not name keep apart.
        let (a, b) = (
            t.position("disease_has_feature").expect("stated"),
            t.position("predisposes_towards").expect("stated"),
        );
        assert_ne!(a, b);
        let mut used = t.lane(RELATION).expect("a lane").to_vec();
        used.sort_unstable();
        let mut want = [at, a, b];
        want.sort_unstable();
        assert_eq!(used, want);
        // The palette's relations sit at their palette offset.
        assert_eq!(t.position("is_a"), Some(0));
        assert_eq!(t.position("part_of"), Some(1));
        assert_eq!(t.position("never_stated"), None);
    }
}
