//! A consumer method over stated relations, start to end:
//!
//! hot plug through `ogar-vocab` → an `ActionDef` registered on the consumer's
//! own class `:: 0xF###` in DT64 → bound lanes → Quack.
//!
//! The consumer is a health application that asks where a disease sits. ON is
//! its class, diagnosis (`0x0902`). WHEN is a guard, "the relation is the one
//! at this position". The relation is data from `ogar-ro`'s table; no word is
//! minted for it and nothing is registered on an ontology class.
#![cfg(all(feature = "dt64", feature = "quack"))]

use lance_graph_contract::class_view::{ClassId, ClassView, WideFieldMask};
use lance_graph_contract::hotplug::HotPlug;
use lance_graph_contract::ogar_codebook::compose_classid;
use lance_graph_contract::ontology::{DisplayTemplate, FieldRef};
use lance_graph_dt64::dr::Scope;
use lance_graph_dt64::{
    BindStore, LaneBinding, LaneRefusal, LaneRequest, LaneSource, MethodId, Refusal, RouteAt,
};
use lance_graph_mask_risc::{
    Foreign, LaneRef, Out, Planes, Scratch, execute_into, materialize_rows, words_for,
};
use lance_graph_quack::set::{SetLowered, lower_set};
use lance_graph_quack::{Agg, Cmp, Col, Filter, Query, lower};
use ogar_action_handler::dt64::{CanonicalClasses, TableOutcome, register_defs_with_arms};
use ogar_obo::{Namespace, stated_relations};
use ogar_ro::table::{
    OBJECT, OBJECT_CLASS, RELATION, REV, ROW_ORDER, RelationTable, SUBJECT, SUBJECT_CLASS,
};
use ogar_vocab::arm_ledger::ConsumerArms;
use ogar_vocab::capability_registry::{
    DomainTable, HotplugDrift, entries_from_actions, resolve_hotplug_with,
};
use ogar_vocab::class_ids::DIAGNOSIS;
use ogar_vocab::{ActionDef, KausalSpec};

const READER: Scope = Scope { id: 7 };
const ARM: u16 = 0xF800;
const SITES_OF: u32 = compose_classid(DIAGNOSIS, ARM);
const IDENTITY: &str = "medcare/diagnosis::action_def::sites_of";

const PLUG: HotPlug = HotPlug {
    consumer: "medcare-rs",
    classids: &[DIAGNOSIS],
    covered: &[
        "add_diagnosis",
        "get_diagnosis",
        "list_diagnoses",
        "delete_diagnosis",
        "sites_of",
    ],
};

/// The capability as the consumer's table declares it. Which relation it asks
/// for is filled in from the data ([`sites_of`]).
fn declared() -> Vec<ActionDef> {
    vec![ActionDef::new(IDENTITY, "sites_of", "medcare/diagnosis")]
}
fn entries() -> Vec<(String, u16)> {
    entries_from_actions(&declared())
}
const OWN: DomainTable = DomainTable {
    domain: "medcare-relations",
    expected_executors: &["medcare-rs"],
    entries,
    actions: declared,
};

/// The same def with its WHEN: the `relation` field holds `position`.
fn sites_of(position: u32) -> ActionDef {
    let mut def = declared().remove(0);
    def.reads = ["subject_class", "subject", "object_class", "object"]
        .map(str::to_string)
        .to_vec();
    def.reads.push("relation".to_string());
    def.kausal = Some(KausalSpec::StateGuard {
        guard_field: "relation".to_string(),
        guard_values: vec![position.to_string()],
    });
    def
}

/// Hot plug first; only then is anything registered.
fn plug_in(
    store: &mut BindStore,
    view: &View,
    plug: &HotPlug,
    def: ActionDef,
) -> Result<TableOutcome, HotplugDrift> {
    resolve_hotplug_with(plug.consumer, plug.classids, plug.covered, &[&OWN])?;
    Ok(register_defs_with_arms(
        store,
        view,
        &CanonicalClasses,
        &ConsumerArms::new().with(IDENTITY, ARM),
        OWN.domain,
        &[def],
        REV,
    )
    .expect("DT64 accepts"))
}

/// The consumer's view: its behaviour reads the relation table's fields.
struct View(Vec<FieldRef>);
impl ClassView for View {
    fn fields(&self, _: ClassId) -> &[FieldRef] {
        &[]
    }
    fn template(&self, _: ClassId) -> DisplayTemplate {
        DisplayTemplate::Detail
    }
    fn dolce_category_id(&self, _: ClassId) -> u8 {
        0
    }
    fn lens_fields(&self, lens: u32) -> Option<&[FieldRef]> {
        (lens == SITES_OF).then_some(self.0.as_slice())
    }
}

const SOURCE: &str = r#"[Term]
id: MONDO:0005027
relationship: disease_has_location UBERON:0000955 {source="NCIT:C3020"} ! brain
relationship: RO:0004026 UBERON:0001016 ! nervous system
relationship: disease_has_feature HP:0001250 ! seizure

[Term]
id: MONDO:0005249
relationship: disease_has_location UBERON:0002048 ! lung

[Term]
id: UBERON:0005027
relationship: part_of UBERON:0000955
relationship: disease_has_location UBERON:0000178
"#;

/// Bind the registered method's fields to the table's lanes.
fn bind(
    store: &mut BindStore,
    view: &View,
    table: &RelationTable,
) -> Result<LaneBinding, LaneRefusal> {
    let version = store.route(3, SITES_OF).expect("routed");
    let reference = store
        .method_ref(SITES_OF, MethodId(u32::from(ARM)))
        .expect("bound");
    let reads = store.admit(&reference).expect("admitted").reads.clone();
    let frame = table.frames().seal();
    store.bind_lanes(
        view,
        table.frames(),
        table,
        LaneRequest {
            route: RouteAt {
                position: 3,
                version,
            },
            rev: REV,
            fields: &reads,
            frame: &frame,
            scope: READER,
            selection: ROW_ORDER,
        },
    )
}

/// The objects of the rows on which the registered method's WHEN holds for one
/// subject.
fn objects(
    store: &mut BindStore,
    view: &View,
    table: &RelationTable,
    subject: (u32, u32),
) -> Vec<u32> {
    let bound = bind(store, view, table).expect("the method's fields bind to the table's lanes");
    let reference = store
        .method_ref(SITES_OF, MethodId(u32::from(ARM)))
        .expect("bound");
    let method = store.admit(&reference).expect("admitted").clone();
    let lanes: Vec<LaneRef<'_>> = bound
        .borrow_all(store, view, table.frames(), table)
        .expect("checked")
        .map(|l| LaneRef::U32(l.expect("held").1))
        .collect();

    let when = method.when.expect("the method has a guard");
    let SetLowered::Filter(guard) = lower_set(&when.expr, when.logic).expect("lowers") else {
        panic!("the guard names one relation")
    };
    // All five fields are bound, so lane `k` is field `k`. No lane holds NULL.
    let guard = guard.where_true(&[0, 1, 2, 3, 4], &[]).expect("supplied");
    let eq = |field: u8, v| Filter::cmp(Col(u16::from(field)), Cmp::EqU32(v));
    let program = lower(&Query {
        filter: Filter::and([guard, eq(SUBJECT_CLASS, subject.0), eq(SUBJECT, subject.1)]),
        agg: Agg::Rows,
    })
    .expect("lowers");
    let mut out = vec![0u64; words_for(table.rows())];
    let mut scratch = Scratch::for_program(&program, table.rows()).expect("fits");
    let planes = Planes {
        n_rows: table.rows(),
        masks: &[],
        lanes: &lanes,
    };
    execute_into(
        &program,
        &planes,
        &Foreign::NONE,
        &mut scratch,
        Out::Mask(&mut out),
    )
    .expect("runs");
    let object = table.lane(OBJECT).expect("stored");
    materialize_rows(&out, table.rows())
        .into_iter()
        .map(|r| object[r])
        .collect()
}

fn table() -> RelationTable {
    RelationTable::new(&stated_relations(SOURCE), 0, &[SITES_OF], READER)
}

#[test]
fn a_plugged_consumer_method_answers_over_stated_relations() {
    let (table, mut store) = (table(), BindStore::new());
    let view = View(table.fields());
    let at = table.position("disease_has_location").expect("stated");
    let outcome = plug_in(&mut store, &view, &PLUG, sites_of(at)).expect("green");
    let row = outcome.registered().next().expect("registered");
    assert_eq!((row.on, row.arm, row.behaviour), (DIAGNOSIS, ARM, SITES_OF));
    assert_eq!(store.class_count(), 1, "nothing else is registered");

    let mondo = Namespace::Mondo.render_classid(0);
    // Both spellings of the relation, and the line with a source note; not the
    // seizure. The Uberon row with the same number belongs to another class.
    assert_eq!(
        objects(&mut store, &view, &table, (mondo, 5027)),
        [955, 1016]
    );
    assert_eq!(objects(&mut store, &view, &table, (mondo, 5249)), [2048]);
    assert!(objects(&mut store, &view, &table, (mondo, 1)).is_empty());

    let all = [SUBJECT_CLASS, SUBJECT, RELATION, OBJECT_CLASS, OBJECT];
    let method = store
        .method_ref(SITES_OF, MethodId(u32::from(ARM)))
        .expect("bound");
    assert_eq!(
        store.admit(&method).expect("admitted").reads,
        WideFieldMask::from_positions(&all)
    );
}

/// The relation is data: one that the palette does not name is asked for the
/// same way, without a new word.
#[test]
fn a_relation_outside_the_palette_needs_no_word() {
    let (table, mut store) = (table(), BindStore::new());
    let view = View(table.fields());
    assert!(ogar_ro::by_relation("disease_has_feature").is_none());
    let at = table.position("disease_has_feature").expect("stated");
    plug_in(&mut store, &view, &PLUG, sites_of(at)).expect("green");
    let mondo = Namespace::Mondo.render_classid(0);
    assert_eq!(objects(&mut store, &view, &table, (mondo, 5027)), [1250]);
}

#[test]
fn a_plug_that_does_not_cover_its_method_registers_nothing() {
    let (table, mut store) = (table(), BindStore::new());
    let view = View(table.fields());
    let at = table.position("disease_has_location").expect("stated");
    let forgot = HotPlug {
        covered: &PLUG.covered[..4],
        ..PLUG
    };
    assert_eq!(
        plug_in(&mut store, &view, &forgot, sites_of(at)),
        Err(HotplugDrift::Uncovered("sites_of".into()))
    );
    assert_eq!(store.class_count(), 0);

    // A registered behaviour never changes: the same arm with another relation
    // is refused.
    plug_in(&mut store, &view, &PLUG, sites_of(at)).expect("green");
    let other = table.position("part_of").expect("stated");
    let again = register_defs_with_arms(
        &mut store,
        &view,
        &CanonicalClasses,
        &ConsumerArms::new().with(IDENTITY, ARM),
        OWN.domain,
        &[sites_of(other)],
        REV,
    );
    assert!(matches!(
        again,
        Err(ogar_action_handler::dt64::TableRefusal::Dt64 {
            refusal: Refusal::BehaviourImmutable(SITES_OF),
            ..
        })
    ));
}

/// A new relation moves the positions after it. The method registered over the
/// old positions must not read the new table: its guard would name another
/// relation. New rows over the same relations are fine.
#[test]
fn a_table_with_other_positions_does_not_bind() {
    let (old, mut store) = (table(), BindStore::new());
    let view = View(old.fields());
    let at = old.position("disease_has_feature").expect("stated");
    plug_in(&mut store, &view, &PLUG, sites_of(at)).expect("green");
    let rebuilt = |more: &str| {
        let source = format!("{SOURCE}\n[Term]\nid: MONDO:0000002\nrelationship: {more}\n");
        RelationTable::new(&stated_relations(&source), 0, &[SITES_OF], READER)
    };

    let more_rows = rebuilt("disease_has_feature HP:0000001");
    assert_eq!(more_rows.rows(), old.rows() + 1);
    assert!(bind(&mut store, &view, &more_rows).is_ok());

    let moved = rebuilt("aaa HP:0000001");
    assert_eq!(
        moved.relation(at),
        Some("aaa"),
        "the guard's position moved"
    );
    let refused = Some(LaneRefusal::SourceBasis { class: SITES_OF });
    assert_eq!(bind(&mut store, &view, &moved).err(), refused);
}
