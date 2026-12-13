//! The Odoo consumer's capability table: Odoo's own `account.move` behaviour,
//! on the shared concept `commercial_document` (`0x0202`).
//!
//! odoo-rs (`od-ontology`) is the consumer that lands Odoo's methods on DT64
//! as `commercial_document :: F###` polyfill methods. The capability set
//! starts with the one operation that has recorded evidence:
//! `action_post`, posting a draft journal entry, which erp-rs checks
//! step by step against observations recorded on Odoo 19.0 (commit
//! `9cd6f090`). The evidence stays in the consumer repos.
//!
//! # Why the subject is `commercial_document`
//!
//! `account.move` is `commercial_document` in the canon (Odoo's port maps
//! `account_move` to `0x0202`), and Odoo's behaviour is the behaviour of that
//! shared concept, so it lands on the concept itself rather than on an
//! Odoo-only seat. Until this table, `commercial_document` carried no
//! capability and was plugged for its reading alone. Other consumers keep
//! that: erp-rs plugs `0x0202` for its reading and executes its own
//! capabilities on the `erp_polyfill` seat (`0x020C`). A consumer that is not
//! this table's executor gets `UnexpectedConsumer` from the join for `0x0202`,
//! which lance-graph-ogar routes as a reading-only canon storage domain.
//!
//! # Name-only ActionDefs (empty effect facts)
//!
//! `reads`/`writes` are left empty, as in [`crate::erp_actions`]: the hot-plug
//! join keys on capability name and subject classid alone, and no effect
//! facts are invented here. The effect facts ruff harvests from Odoo's source
//! stay in odoo-rs.

use crate::{ActionDef, ActionSubject, KausalSpec};

/// Every Odoo capability name, in table order.
pub const ODOO_ACTION_NAMES: &[&str] = &["action_post"];

const _: () = assert!(ODOO_ACTION_NAMES.len() == 1);

/// Build one [`ActionDef`] for an Odoo capability on `commercial_document`.
fn odoo_action_def(capability: &'static str) -> ActionDef {
    let object_class = "ogit-erp/commercial_document".to_string();
    let identity = format!("{object_class}::action_def::{capability}");
    ActionDef {
        identity,
        predicate: capability.to_owned(),
        object_class,
        default_subject: ActionSubject::User,
        // Invoked by the odoo-rs host as an external cause; the guards
        // (draft state, lines, balance) are the consumer's registration's,
        // not declared here.
        kausal: Some(KausalSpec::External),
        ..ActionDef::default()
    }
}

/// The odoo-rs capability surface — the authoritative OGAR action table for
/// the Odoo consumer. One [`ActionDef`] per capability, in
/// [`ODOO_ACTION_NAMES`] order, all on `commercial_document` (`0x0202`).
///
/// | capability | meaning |
/// |---|---|
/// | `action_post` | posts a draft journal entry (Odoo `account.move.action_post`) |
#[must_use]
pub fn odoo_actions() -> Vec<ActionDef> {
    ODOO_ACTION_NAMES
        .iter()
        .map(|&c| odoo_action_def(c))
        .collect()
}

/// The executors the authority expects to register against this table:
/// `od-ontology`, the consumer crate in AdaWorldAPI/odoo-rs.
pub const ODOO_EXPECTED_EXECUTORS: &[&str] = &["od-ontology"];

/// The distinct subject classids this table binds: `commercial_document`.
pub const ODOO_SUBJECT_CLASSIDS: &[u16] = &[crate::class_ids::COMMERCIAL_DOCUMENT];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{canonical_concept_domain, class_ids};

    #[test]
    fn table_matches_its_name_fingerprint() {
        let actions = odoo_actions();
        assert_eq!(actions.len(), ODOO_ACTION_NAMES.len());
        for (def, name) in actions.iter().zip(ODOO_ACTION_NAMES) {
            assert_eq!(&def.predicate, name);
        }
    }

    #[test]
    fn every_subject_is_commercial_document() {
        for def in odoo_actions() {
            let concept = def
                .object_class
                .strip_prefix("ogit-erp/")
                .expect("ogit-erp/ prefix");
            assert_eq!(concept, "commercial_document");
            let id = crate::canonical_concept_id(concept).expect("minted");
            assert_eq!(id, class_ids::COMMERCIAL_DOCUMENT);
            assert_eq!(canonical_concept_domain(id), crate::ConceptDomain::Commerce);
        }
        assert_eq!(ODOO_SUBJECT_CLASSIDS, &[0x0202]);
    }

    #[test]
    fn actions_are_external_and_name_only() {
        for def in odoo_actions() {
            assert_eq!(def.kausal, Some(KausalSpec::External));
            assert_eq!(def.default_subject, ActionSubject::User);
            assert!(def.reads.is_empty() && def.writes.is_empty());
        }
    }
}
