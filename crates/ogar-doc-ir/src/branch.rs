//! `branch` — the competing readings of one area, and how they were decided.
//!
//! A producer that reads facts from an area of a page may hold several
//! competing readings of the same fact, each in its own thought-git lane
//! (`0..64`; W0 is main, W1..=63 live). A resolver lands one lane or leaves the
//! conflict open. [`AreaBranches`] records one such conflict against the area's
//! agnostic address ([`crate::area::AreaAddr`]), so a producer (the paperless
//! consistency pass) and a renderer (the a2ui page skin's branch overlay) share
//! one record without depending on each other.
//!
//! One record is one conflict. An area can carry several, one per fact in
//! doubt. The outcome is recorded as the resolver decided it; a consumer shows
//! it and never re-ranks the offers.

use serde::{Deserialize, Serialize};

use crate::area::AreaAddr;

/// The thought-git lane space is six bits: lanes `0..64`.
pub const LANES: u8 = 64;

/// One competing reading, held in one lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchOffer {
    /// The thought-git lane (`0..64`; 0 is main).
    pub lane: u8,
    /// What the lane offers, as shown to a reader.
    pub label: String,
    /// The lane's belief F byte (frequency); 0 when the lane has no evidence.
    pub frequency: u8,
    /// The lane's belief C byte (confidence); 0 when the lane has no evidence.
    pub confidence: u8,
}

/// How the resolver decided a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum BranchOutcome {
    /// This lane's value landed.
    Landed {
        /// The landed lane.
        lane: u8,
    },
    /// No lane was strictly ahead and believed in; the conflict stays open.
    Open,
}

/// One conflict over facts read from one area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaBranches {
    /// The area, addressed as `area::addresses` addresses it.
    pub addr: AreaAddr,
    /// The competing lanes.
    pub offers: Vec<BranchOffer>,
    /// The resolver's outcome.
    pub outcome: BranchOutcome,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::area::Band;

    #[test]
    fn a_record_round_trips_through_json() {
        let r = AreaBranches {
            addr: AreaAddr {
                page: 0,
                band: Band::Body,
                slot: 3,
            },
            offers: vec![BranchOffer {
                lane: 2,
                label: "grass".into(),
                frequency: 175,
                confidence: 191,
            }],
            outcome: BranchOutcome::Landed { lane: 2 },
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(
            json.contains(r#""outcome":{"kind":"landed","lane":2}"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<AreaBranches>(&json).unwrap(), r);
        let open: BranchOutcome = serde_json::from_str(r#"{"kind":"open"}"#).unwrap();
        assert_eq!(open, BranchOutcome::Open);
    }
}
