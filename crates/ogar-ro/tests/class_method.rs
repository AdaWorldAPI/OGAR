//! The whole path of one consumer method: hot plug, class `:: F###`, relation
//! word, bound lanes, Quack.
//!
//! The consumer is a health application asking where a disease sits. The
//! method is registered on its own class, `0x0902 :: 0xF800` (diagnosis), and
//! calls the relation word `disease_has_location`. No ontology class takes part
//! in the registration.

use lance_graph_contract::canonical_node::ReadMode;
use lance_graph_contract::class_view::{ClassId, ClassView};
use lance_graph_contract::hotplug::{Activation, ActivationDrift, CapabilityAuthority, HotPlug};
use lance_graph_contract::ogar_codebook::compose_classid;
use lance_graph_contract::ontology::{DisplayTemplate, FieldRef};
use lance_graph_dt64::dr::Scope;
use lance_graph_dt64::{BindStore, LaneRequest, LaneSource, MethodId, Refusal, RouteAt};
use lance_graph_mask_risc::{
    Foreign, LaneRef, Out, Planes, Scratch, execute_into, materialize_rows, words_for,
};
use lance_graph_quack::{Agg, Cmp, Col, Filter, Query, lower};
use ogar_obo::{Namespace, stated_relations};
use ogar_ro::lens::{
    OBJECT, PlugRefusal, RELATION_LENS, ROW_ORDER, RelationTable, SUBJECT, SUBJECT_CLASS, declare,
    filter, register_activated, relation_fields, relation_method, word_fields, word_of, words_rev,
};
use ogar_vocab::ActionDef;
use ogar_vocab::capability_registry::{
    DomainTable, HotplugDrift, entries_from_actions, resolve_hotplug_with,
};
use ogar_vocab::class_ids::DIAGNOSIS;

const READER: Scope = Scope { id: 7 };
/// The consumer's behaviour: diagnosis, first consumer arm.
const SITES_OF: u32 = compose_classid(DIAGNOSIS, 0xF800);

/// The capability the consumer brings itself.
fn own_actions() -> Vec<ActionDef> {
    vec![ActionDef::new(
        "medcare/diagnosis::action_def::sites_of",
        "sites_of",
        "medcare/diagnosis",
    )]
}
fn own_entries() -> Vec<(String, u16)> {
    entries_from_actions(&own_actions())
}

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

/// The contract's socket over `ogar-vocab`'s resolution, as
/// `lance-graph-ogar`'s `OgarAuthority` does it.
struct Authority;
impl CapabilityAuthority for Authority {
    fn activate(&self, plug: &HotPlug) -> Result<Activation, ActivationDrift> {
        let own = DomainTable {
            domain: "medcare-relations",
            expected_executors: &["medcare-rs"],
            entries: own_entries,
            actions: own_actions,
        };
        let (concepts, capabilities) =
            resolve_hotplug_with(plug.consumer, plug.classids, plug.covered, &[&own]).map_err(
                |d| match d {
                    HotplugDrift::UnknownClassid(id) => ActivationDrift::UnknownClassid(id),
                    HotplugDrift::NoCapabilitiesFor(id) => ActivationDrift::NoCapabilitiesFor(id),
                    HotplugDrift::UnexpectedConsumer(c) => ActivationDrift::UnexpectedConsumer(c),
                    HotplugDrift::Uncovered(c) => ActivationDrift::Uncovered(c),
                    HotplugDrift::Undeclared(c) => ActivationDrift::Undeclared(c),
                },
            )?;
        Ok(Activation::new(
            concepts.iter().map(|&(n, id)| (n.into(), id)).collect(),
            capabilities,
            plug.classids
                .iter()
                .map(|&id| (id, ReadMode::PLUG_AND_PLAY_V3))
                .collect(),
        ))
    }
}

/// The consumer's view: it declares the relation reading for its behaviours.
struct View {
    reading: Vec<FieldRef>,
    words: Vec<FieldRef>,
}
impl View {
    fn new() -> View {
        View {
            reading: relation_fields(),
            words: word_fields(),
        }
    }
}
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
        match lens {
            RELATION_LENS => Some(&self.words),
            l if l & 0xF000 == 0xF000 => Some(&self.reading),
            _ => None,
        }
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
"#;

fn sites_of_method() -> lance_graph_dt64::MethodBinding {
    relation_method(
        MethodId(0xF800),
        "sites_of",
        word_of("disease_has_location").expect("minted"),
    )
}

/// The rows of `table` on which the registered method holds for one subject.
fn objects(
    store: &mut BindStore,
    view: &View,
    table: &RelationTable,
    subject: (u32, u32),
) -> Vec<u32> {
    let version = store.route(3, SITES_OF).expect("routed");
    let reference = store.method_ref(SITES_OF, MethodId(0xF800)).expect("bound");
    let method = store.admit(&reference).expect("admitted").clone();
    let frame = table.frames().seal();
    let bound = store
        .bind_lanes(
            view,
            table.frames(),
            table,
            LaneRequest {
                route: RouteAt {
                    position: 3,
                    version,
                },
                rev: ogar_ro::lens::relation_schema().schema_rev,
                fields: &method.reads,
                frame: &frame,
                scope: READER,
                selection: ROW_ORDER,
            },
        )
        .expect("the method's fields bind to the table's lanes");
    let lanes: Vec<LaneRef<'_>> = bound
        .borrow_all(store, view, table.frames(), table)
        .expect("checked")
        .map(|l| LaneRef::U32(l.expect("held").1))
        .collect();
    let eq = |field: u8, v| Filter::cmp(Col(u16::from(field)), Cmp::EqU32(v));
    let program = lower(&Query {
        filter: Filter::and([
            filter(&method).expect("a relation method"),
            eq(SUBJECT_CLASS, subject.0),
            eq(SUBJECT, subject.1),
        ]),
        agg: Agg::Rows,
    })
    .expect("lowers");
    let mut out = vec![0u64; words_for(table.rows())];
    let mut scratch = Scratch::for_program(&program, table.rows()).expect("fits");
    execute_into(
        &program,
        &Planes {
            n_rows: table.rows(),
            masks: &[],
            lanes: &lanes,
        },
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

#[test]
fn a_consumer_method_on_its_own_class_reads_a_relation_word_through_quack() {
    let activation = Authority.activate(&PLUG).expect("the plug is green");
    let view = View::new();
    let mut store = BindStore::new();
    declare(&mut store).expect("declared");
    declare(&mut store).expect("declaring twice is allowed");
    register_activated(&activation, &mut store, &view, SITES_OF, sites_of_method())
        .expect("plugged in");

    let table = RelationTable::new(&stated_relations(SOURCE), 0, &[SITES_OF], READER);
    let mondo = Namespace::Mondo.render_classid(0);
    // Both spellings of the relation, and the line with a source note. Not the
    // Uberon row, which has the same number as the disease.
    assert_eq!(
        objects(&mut store, &view, &table, (mondo, 5027)),
        [955, 1016]
    );
    assert_eq!(objects(&mut store, &view, &table, (mondo, 5249)), [2048]);
    assert!(objects(&mut store, &view, &table, (mondo, 1)).is_empty());

    // A relation without a word is reported, not filed under another one.
    assert_eq!(table.rows(), 4);
    assert_eq!(
        table.unnamed().iter().collect::<Vec<_>>(),
        [(&"disease_has_feature".to_string(), &1)]
    );

    // The word knows who calls it, and its label comes from the view.
    let word = word_of("RO:0004026").expect("minted");
    assert_eq!(store.users_of(word), [(SITES_OF, MethodId(0xF800))]);
    let words = store
        .resolve_algebra(&view, RELATION_LENS, words_rev())
        .expect("declared");
    assert_eq!(
        words.fields[usize::from(word.word)].label,
        "disease_has_location"
    );
}

#[test]
fn nothing_is_registered_without_an_activation_a_behaviour_arm_or_the_words() {
    let activation = Authority.activate(&PLUG).expect("green");
    let view = View::new();
    let mut store = BindStore::new();

    // The words were not declared.
    assert!(matches!(
        register_activated(&activation, &mut store, &view, SITES_OF, sites_of_method()),
        Err(PlugRefusal::Dt64(Refusal::UnknownAlgebra { .. }))
    ));
    declare(&mut store).expect("declared");

    // A class the plug did not name. The disease ontology is one of them.
    let mondo = Namespace::Mondo.concept_id();
    assert_eq!(
        register_activated(
            &activation,
            &mut store,
            &view,
            compose_classid(mondo, 0xF800),
            sites_of_method()
        ),
        Err(PlugRefusal::NotActivated(ActivationDrift::NoReadingFor(
            mondo
        )))
    );
    // A data class is not a behaviour.
    let data = compose_classid(DIAGNOSIS, 0x0005);
    assert_eq!(
        register_activated(&activation, &mut store, &view, data, sites_of_method()),
        Err(PlugRefusal::NotABehaviour(data))
    );
    assert_eq!(store.class_count(), 0);

    // A consumer that forgets to cover its own capability does not activate.
    let forgot = HotPlug {
        covered: &PLUG.covered[..4],
        ..PLUG
    };
    assert_eq!(
        Authority.activate(&forgot),
        Err(ActivationDrift::Uncovered("sites_of".into()))
    );
}

#[test]
fn a_relation_has_one_word_and_involved_in_is_not_is_a() {
    assert_eq!(word_of("part_of"), word_of("BFO:0000050"));
    assert_ne!(word_of("part_of"), word_of("has_part"));
    assert!(word_of("is_a").is_some());
    assert_eq!(word_of("RO:0002331"), None, "RO calls this `involved_in`");
    assert_eq!(word_of("disease_has_feature"), None);
}
