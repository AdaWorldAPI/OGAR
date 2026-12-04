//! SAP capability surface — the **lance-graph-sap authoritative action table**.
//!
//! This module declares the SAP capabilities the `lance-graph-sap` consumer
//! (in AdaWorldAPI/lance-graph) executes, one [`ActionDef`] per capability.
//! Every capability has the same subject concept, `sap_polyfill` (`0x020D`,
//! [`crate::class_ids::SAP_POLYFILL`]). It registers in
//! [`crate::capability_registry::domain_tables`] through the generic
//! [`crate::capability_registry::entries_from_actions`] derive, the same path
//! the other domain tables use.
//!
//! # Hand-authored for one consumer
//!
//! The table is hand-authored for one consumer, `lance-graph-sap`. The SAP
//! side of each capability is the SIMAF ABAP source the consumer was pinned
//! from; it is not derived here, and no SAP evidence is committed here.
//!
//! | capability | SAP side |
//! |---|---|
//! | `record_time_entry` | CATS insert (`BAPI_CATIMESHEETMGR_INSERT`) |
//! | `read_entry` | read an FI document (`BKPF` header, `BSEG` items) |
//! | `emit_row` | hand a bound row to a named sink (the consumer's hash sinks) |
//!
//! # Why the subject is the seat
//!
//! Same rule as [`crate::erp_actions`]: the shared concepts SAP records are
//! read under — `commercial_document` (`0x0202`), `billable_work_entry`
//! (`0x0103`), … — must keep answering `NoCapabilitiesFor` for every other
//! consumer, so the consumer plugs them for their reading only and the
//! capabilities stay on its own seat. No capability in this table is declared
//! on any concept other than `sap_polyfill`.
//!
//! # Name-only ActionDefs (empty effect facts)
//!
//! `reads`/`writes` are left empty, as in [`crate::erp_actions`]: the hot-plug
//! join keys on capability name and subject classid alone, and no effect facts
//! are invented here.

use crate::{ActionDef, ActionSubject, KausalSpec};

/// Every SAP capability name, in table order — the `const`-evaluable
/// fingerprint of [`sap_actions`] (same role as
/// [`crate::erp_actions::ERP_ACTION_NAMES`]).
pub const SAP_ACTION_NAMES: &[&str] = &[
    // sap_polyfill (0x020D)
    "record_time_entry",
    "read_entry",
    "emit_row",
];

const _: () = assert!(SAP_ACTION_NAMES.len() == 3);

/// Build one [`ActionDef`] for a SAP capability. `subject_concept` MUST be a
/// name minted in [`crate::class_ids::ALL`] under the `0x02XX` (Commerce)
/// domain — enforced by this module's tests, same fuse shape as
/// `erp_actions::erp_action_def`.
fn sap_action_def(capability: &'static str, subject_concept: &'static str) -> ActionDef {
    let object_class = format!("ogit-erp/{subject_concept}");
    let identity = format!("{object_class}::action_def::{capability}");
    ActionDef {
        identity,
        predicate: capability.to_owned(),
        object_class,
        default_subject: ActionSubject::User,
        // Invoked by the consumer as an external cause with no OGAR-side
        // precondition to guard on, matching `KausalSpec::External`'s doc
        // (same as erp and healthcare).
        kausal: Some(KausalSpec::External),
        ..ActionDef::default()
    }
}

/// The lance-graph-sap SAP capability surface — the **authoritative OGAR
/// action table** for the SAP consumer. One [`ActionDef`] per capability, in
/// [`SAP_ACTION_NAMES`] order, all on the `sap_polyfill` seat (`0x020D`).
#[must_use]
pub fn sap_actions() -> Vec<ActionDef> {
    const SUBJECT_OF: &[(&str, &str)] = &[
        ("record_time_entry", "sap_polyfill"),
        ("read_entry", "sap_polyfill"),
        ("emit_row", "sap_polyfill"),
    ];
    SUBJECT_OF
        .iter()
        .map(|&(capability, subject)| sap_action_def(capability, subject))
        .collect()
}

/// The executors the authority EXPECTS to register against this table:
/// `lance-graph-sap`, the consumer crate in AdaWorldAPI/lance-graph.
pub const SAP_EXPECTED_EXECUTORS: &[&str] = &["lance-graph-sap"];

/// The distinct subject classids this table binds (canon-high concept ids):
/// the `sap_polyfill` seat only. A registering consumer must activate exactly
/// this set.
pub const SAP_SUBJECT_CLASSIDS: &[u16] = &[crate::class_ids::SAP_POLYFILL];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{canonical_concept_domain, class_ids};
    use std::collections::BTreeSet;

    fn subject_concept_of(def: &ActionDef) -> &str {
        def.object_class
            .strip_prefix("ogit-erp/")
            .expect("every SAP ActionDef.object_class starts with `ogit-erp/`")
    }

    #[test]
    fn table_length_matches_const_name_fingerprint() {
        let actions = sap_actions();
        assert_eq!(actions.len(), SAP_ACTION_NAMES.len());
        for (def, name) in actions.iter().zip(SAP_ACTION_NAMES) {
            assert_eq!(&def.predicate, name);
        }
    }

    #[test]
    fn capability_names_are_unique() {
        let actions = sap_actions();
        let names: BTreeSet<&str> = actions.iter().map(|d| d.predicate.as_str()).collect();
        assert_eq!(names.len(), actions.len());
    }

    /// Every def's subject resolves to `0x020D` in the Commerce domain — and
    /// NOT to the ERP seat, though three capability names are shared with
    /// the ERP table.
    #[test]
    fn every_subject_is_the_sap_seat_not_the_erp_seat() {
        for def in &sap_actions() {
            let concept = subject_concept_of(def);
            assert_eq!(concept, "sap_polyfill", "{}: wrong subject", def.predicate);
            let id = crate::canonical_concept_id(concept)
                .unwrap_or_else(|| panic!("{}: `{concept}` is not minted", def.predicate));
            assert_eq!(id, 0x020D);
            assert_eq!(id, class_ids::SAP_POLYFILL);
            assert_ne!(id, class_ids::ERP_POLYFILL);
            assert_eq!(canonical_concept_domain(id), crate::ConceptDomain::Commerce);
        }
        assert_eq!(SAP_SUBJECT_CLASSIDS, &[0x020D]);
    }

    /// Shared capability NAMES still give distinct identities: the ERP and SAP
    /// defs of `read_entry` are two behaviours on two seats.
    #[test]
    fn shared_names_do_not_share_identities_with_the_erp_table() {
        let erp: BTreeSet<String> = crate::erp_actions::erp_actions()
            .into_iter()
            .map(|d| d.identity)
            .collect();
        for def in sap_actions() {
            assert!(
                !erp.contains(&def.identity),
                "{}: identity collides with the ERP table",
                def.identity
            );
        }
    }

    #[test]
    fn every_action_declares_external_kausal_and_user_subject() {
        for def in sap_actions() {
            assert_eq!(def.kausal, Some(KausalSpec::External));
            assert_eq!(def.default_subject, ActionSubject::User);
        }
    }

    /// Name-only by design (module doc): no invented effect facts.
    #[test]
    fn actions_are_name_only() {
        for def in sap_actions() {
            assert!(def.reads.is_empty(), "{}: unexpected reads", def.predicate);
            assert!(
                def.writes.is_empty(),
                "{}: unexpected writes",
                def.predicate
            );
        }
    }
}
