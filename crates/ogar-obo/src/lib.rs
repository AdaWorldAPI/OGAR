//! # ogar-obo — the OBO-core reference bake
//!
//! Parses the OBO Foundry biological-ontology core — **MONDO** (disease),
//! **HPO** (phenotype/symptom), **Uberon** (anatomy), **PATO** (quality),
//! **RO** (relations) — into a canonical **512-byte SoA `NodeRow` buffer**
//! that the lance-graph loader reads **zero-copy**, plus the OWL-EL
//! completion subset the OBO EL profile actually exercises (see [`reason`]).
//!
//! ## Why here (and why zero PHI)
//!
//! OBO is public CC-BY / CC0 reference vocabulary — the biological *backbone*
//! every clinical consumer attaches to. It lives in OGAR (the public
//! producer / codebook) next to [`ogar_vocab`], `ogar-fma`, `ogar-cpic`, and
//! carries **no patient data and no consumer-private codebook** — a consumer
//! wires it exactly as it wires `ogar-fma`. The Anatomy-vs-Health firewall
//! ([`ogar_vocab`] `canonical_concept` docs) holds: the OBO reference lives in
//! the public `0x03` Ontology domain, never the `0x09` Health PHI domain.
//!
//! ## The loader connection is a BYTE-LAYOUT contract, not a code dep
//!
//! This crate stays lean (deps: `ogar-vocab` only). It emits the exact
//! little-endian 512-byte `NodeRow` geometry
//! (`lance_graph_contract::canonical_node`): `key(16) | edges(16) |
//! value(480)`. lance-graph's `node_rows_from_le_bytes` reads those bytes
//! back as `&[NodeRow]` with no deserialize — so byte compatibility, verified
//! by fixture ([`tests`] + a lance-graph-side load test), IS the connection.
//! No cross-repo compile coupling.
//!
//! ```text
//!   key (16, LE)                            edges (16)         value (480)
//!   ┌────────┬────┬────┬────┬──────┬──────┐ ┌──────────────┐  ┌─────────────┐
//!   classid  HEEL HIP  TWIG family identity 12 in + 4 out     tenant slab
//!   u32(4)   u16  u16  u16  u24(3) u24(3)   1 byte per slot   (EntityType…)
//!   └────────┴────┴────┴────┴──────┴──────┘ └──────────────┘  └─────────────┘
//! ```
//!
//! The CURIE numeric id (`MONDO:0007739` → `7739`) is the node's 24-bit
//! **identity**; the namespace is the **classid** (canon-high `concept<<16 |
//! app`). All OBO numeric ids fit in 24 bits (< 16.7 M).

#![deny(missing_docs)]

pub mod crosswalk;
pub mod edges;
pub mod layout;
#[cfg(feature = "rdf")]
pub mod rdf;
pub mod reason;
pub mod registry;
/// RF2 snapshot reader — the one parser for SNOMED release-format files
/// (active filter, snapshot uniqueness, column integrity). Consumers never
/// hand-roll this.
pub mod rf2;
pub mod spine;

/// Row stride of the canonical SoA node — `key(16) + edges(16) + value(480)`.
/// Mirrors `lance_graph_contract::canonical_node::NODE_ROW_STRIDE`.
pub const NODE_ROW_STRIDE: usize = 512;
/// Byte offset of the edge block within a row.
pub const EDGES_OFFSET: usize = 16;
/// Byte offset of the value slab within a row.
pub const VALUE_OFFSET: usize = 32;
/// `EntityType` value-tenant offset **within the 480-byte value slab** — a
/// `u16` recording this node's OBO namespace so a reader can group by
/// ontology without decoding the classid.
///
/// **Derived from the per-class LE contract** ([`layout::OBO_CORE_ROW`]),
/// never an independent literal: this bake's carve is a DECLARED per-class
/// reading (it differs from the generic default tenant carve on purpose —
/// see [`layout`] for the drift history and the declaration that retired it).
pub const ENTITY_TYPE_SLAB_OFFSET: usize = layout::OBO_CORE_ROW.entity_type.slab_off;

/// The five OBO-core namespaces this bake carries.
///
/// # S3 of the staging migration (2026-08-31): the writer emits the DOMAIN tree
///
/// Since the `0x90..0x9A` domain-reference-tree mint (#292), the retired `0x03`
/// Ontology block is a TERMINAL address space: writers emit the domain form
/// (`disease::mondo = 0x9101`, HIGH byte = compartment, LOW byte = the
/// vocabulary's old `0x03` lo byte carried 1:1), and the legacy `0x03NN`
/// concept stays READABLE ([`Namespace::from_concept_id`] accepts both forms).
/// PATO and RO deliberately do NOT move: PATO's home is the fusion-or-facet
/// question (it is a quality axis, not a domain) and RO is the predicate
/// namespace — neither has a row in the domain table, so both keep their
/// legacy concept until that is decided.
///
/// **The variant ORDER is a wire contract and never re-sorts:** `ns as u8`
/// (0 MONDO · 1 HP · 2 UBERON · 3 PATO · 4 RO) is the category byte baked
/// into `value[96]` of every row and the `TermId.ns` ordinal. The ids below
/// are therefore no longer monotone in enum order — that property belonged
/// to the retired block, not to the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    /// MONDO — disease (`0x9101` = `disease::mondo`; legacy `0x0301` readable).
    Mondo,
    /// HPO — human phenotype / clinical symptom (`0x9202` =
    /// `phenomenology::hpo`; legacy `0x0302` readable).
    Hpo,
    /// Uberon — anatomy spine (`0x9303` = `anatomy::uberon`; legacy `0x0303`
    /// readable). Cross-references FMA (`ogar-fma`, `0x0A` Anatomy) by edge,
    /// not by shared domain byte; `0x93` is the anatomy ALIAS block — the
    /// upstream authority stays `0x0A`, which is why no `ConceptDomain::0x93`
    /// variant exists (a deliberate hole, pinned by ogar-vocab's own test).
    Uberon,
    /// PATO — phenotypic quality (`0x0304`, deliberately NOT migrated — see
    /// the enum doc).
    Pato,
    /// RO — relations ontology (predicate classes; `0x0305`, deliberately NOT
    /// migrated — see the enum doc). Predicates ride the [`Predicate`] byte
    /// palette on edges, not as node classids, but RO term nodes are still
    /// baked for completeness.
    Ro,
}

impl Namespace {
    /// **Every OBO-core namespace, in concept-id order.**
    ///
    /// **Scope, stated precisely: this is `OBO_CORE`, not the `0x03` domain.**
    /// The Ontology domain has three claimants and this array is one of them —
    /// [`registry::OBO_CORE`] (`0x0301..=0x0305`, mirrored by this enum),
    /// [`registry::META_STUDY_SPINE`] (`0x0340..=0x0347` — BFO / COB / IAO /
    /// OBI / OBCS / SEPIO / ECO / FBbi), and `ogar_ro::RELATION_BODY_CONCEPT_ID`
    /// (`0x0306`, in a crate this one cannot see: the dependency runs
    /// `ogar-ro` → `ogar-obo`). A caller that needs the whole domain asks the
    /// shared codebook (`concepts_in_domain(ConceptDomain::Ontology)`, 14
    /// rows since the mint); iterating `ALL` and calling it "the ontology"
    /// would miss nine of fourteen concepts.
    ///
    /// That distinction is not pedantry — `META_STUDY_SPINE` was once minted
    /// **over** `0x0306` and nothing failed, because no enumeration spanned the
    /// domain. It was found by hand-enumerating during an unrelated audit; the
    /// guard that now catches it lives in `ogar-ro`, the only side that can see
    /// both.
    ///
    /// # Why this still exists next to the shared codebook
    ///
    /// The 2026-08-22 mint put 14 Ontology rows into `ogar_vocab::CODEBOOK`;
    /// #290 REVERSED that (operator ruling: plug-and-play — OBO concepts live
    /// in their producer, never in the shared codebook), so
    /// `concepts_in_domain(ConceptDomain::Ontology)` is EMPTY again and this
    /// array is once more the discovery surface for the core five. (This
    /// paragraph has now flipped twice; the codebook state, not this prose,
    /// is authoritative — measured 2026-08-31: zero `0x03xx` and zero
    /// `0x034x` shared rows.) This array remains the TYPED five-namespace
    /// subset — the `OBO_CORE` band as `Namespace` variants, for callers
    /// that want the enum (CURIE prefixes, per-namespace dispatch), not a
    /// `(name, id)` row scan.
    ///
    /// Without an enumeration a consumer has three bad options: repeat the list
    /// locally (the re-implementation [`from_concept_id`](Self::from_concept_id)
    /// already warns about), scan the whole `0x03` block calling
    /// `from_concept_id` on all 256 slots, or compute the ids by arithmetic
    /// from the variant order. The third is the one that was found downstream:
    /// `0x0300 | (ns as u32 + 1)` happens to be right only because the five
    /// variants are declared in the same order as five contiguous ids, and it
    /// invents a `0x0306` for any ordinal past the end.
    ///
    /// Ordered by [`concept_id`](Self::concept_id) so a caller iterating this
    /// walks the core band in address order. It is also the enum order
    /// [`registry::OBO_CORE`] is pinned against, and
    /// `registry::tests::obo_core_matches_the_shipped_enum` consumes THIS array
    /// rather than repeating it — the duplicate that test used to carry is what
    /// promoting it to a public const removes.
    pub const ALL: [Namespace; 5] = [
        Namespace::Mondo,
        Namespace::Hpo,
        Namespace::Uberon,
        Namespace::Pato,
        Namespace::Ro,
    ];

    /// The OBO CURIE prefix (`"MONDO"`, `"HP"`, `"UBERON"`, `"PATO"`, `"RO"`).
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Namespace::Mondo => "MONDO",
            Namespace::Hpo => "HP",
            Namespace::Uberon => "UBERON",
            Namespace::Pato => "PATO",
            Namespace::Ro => "RO",
        }
    }

    /// Parse an OBO CURIE prefix to a namespace.
    #[must_use]
    pub fn from_prefix(p: &str) -> Option<Self> {
        Some(match p {
            "MONDO" => Namespace::Mondo,
            "HP" => Namespace::Hpo,
            "UBERON" => Namespace::Uberon,
            "PATO" => Namespace::Pato,
            "RO" => Namespace::Ro,
            _ => return None,
        })
    }

    /// The canonical hi-u16 **concept id** (`0xDDCC`, domain `DD` · slot `CC`)
    /// this namespace routes on — the public-reference assignment. All five
    /// OBO namespaces live in the `0x03` **Ontology** domain (public reference,
    /// firewall-separated from `0x09` Health PHI). The domain is reserved in
    /// [`ogar_vocab`] as `ConceptDomain::Ontology` with **zero shared CODEBOOK
    /// rows** — these concept ids are authoritative here, kept plug-and-play so
    /// only consumers that dep `ogar-obo` compile them (ERP / project consumers
    /// never pull them in).
    #[must_use]
    pub const fn concept_id(self) -> u16 {
        match self {
            Namespace::Mondo => 0x9101,
            Namespace::Hpo => 0x9202,
            Namespace::Uberon => 0x9303,
            Namespace::Pato => 0x0304,
            Namespace::Ro => 0x0305,
        }
    }

    /// The full V3 render classid under a consumer's app prefix — canon-high
    /// `(concept as u32) << 16 | app_prefix`. Identical idiom to
    /// `ogar_fma::FmaStructure::render_classid` and `ogar_vocab::render_classid`.
    #[must_use]
    pub const fn render_classid(self, app_prefix: u16) -> u32 {
        ((self.concept_id() as u32) << 16) | (app_prefix as u32)
    }

    /// The inverse of [`Namespace::concept_id`] — resolve a classid's hi-u16
    /// concept back to the OBO namespace, or `None` outside the core five.
    ///
    /// The **single home** of the classid↔namespace reading (the render-classid
    /// carve is canon-high `concept << 16 | app_prefix`, so the concept is
    /// `(classid >> 16) as u16`). Consumers must derive through this rather
    /// than re-arithmetic the carve locally — the 2026-08-13 crosswalk audit
    /// found that inverse hand-written downstream.
    #[must_use]
    pub const fn from_concept_id(concept: u16) -> Option<Namespace> {
        Some(match concept {
            // Domain form (the writer's form since S3) and the legacy `0x03`
            // shadow, both readable — "legacy nur noch lesend". Every baked
            // artifact minted before the flip carries the legacy ids.
            0x9101 | 0x0301 => Namespace::Mondo,
            0x9202 | 0x0302 => Namespace::Hpo,
            0x9303 | 0x0303 => Namespace::Uberon,
            0x0304 => Namespace::Pato,
            0x0305 => Namespace::Ro,
            _ => return None,
        })
    }
}

/// The RO-predicate byte palette carried on edges (the `P` of an SPO triple).
/// One byte indexes the relationship type; the small core set the OBO EL
/// profile uses. `0` is reserved (unset / fall-through).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Predicate {
    /// `is_a` / `rdfs:subClassOf` — the subsumption spine (transitive).
    IsA = 1,
    /// `BFO:0000050` part_of — mereology (transitive; the anatomy backbone).
    PartOf = 2,
    /// `RO:0002200` has_phenotype — disease → HPO manifestation.
    HasPhenotype = 3,
    /// `RO:0004026` disease_has_location — disease → Uberon site.
    HasLocation = 4,
    /// existential toward an anatomy genus (`has_part`/`inheres_in` → Uberon)
    /// harvested from an HPO logical definition (`intersection_of`).
    HasAnatomy = 5,
    /// existential toward a PATO quality harvested from a logical definition.
    HasQuality = 6,
    /// any other `relationship:` predicate, preserved generically.
    Other = 7,
}

impl Predicate {
    /// The wire/lane ordinal — the enum discriminant, the byte the edge block,
    /// the edge lanes, and every consumer-side RO lane carry.
    ///
    /// This pair (`ordinal` / [`Predicate::from_ordinal`]) is the **single
    /// home** of the byte↔predicate reading. A consumer that writes its own
    /// `match b { 2 => PartOf, … }` creates a second copy of this table that
    /// drifts silently when a predicate is minted — exactly the
    /// second-projection failure the 2026-08-13 crosswalk audit measured in
    /// two downstream repos.
    #[must_use]
    pub const fn ordinal(self) -> u8 {
        self as u8
    }

    /// The ordinal of a stated relation, by CURIE or by its usual OBO name.
    /// Everything without an ordinal is [`Predicate::Other`].
    ///
    /// The seven ordinals are the byte baked rows already carry; they are kept
    /// to read those rows and get no new members. The full relation vocabulary
    /// is `ogar-ro`'s.
    #[must_use]
    pub fn from_relation(relation: &str) -> Predicate {
        match relation {
            "BFO:0000050" | "part_of" => Predicate::PartOf,
            "RO:0002200" | "has_phenotype" => Predicate::HasPhenotype,
            "RO:0004026" | "disease_has_location" => Predicate::HasLocation,
            "RO:0000086" | "has_quality" => Predicate::HasQuality,
            _ => Predicate::Other,
        }
    }

    /// The inverse of [`Predicate::ordinal`]. `0` (reserved / unset) and
    /// anything past the mint is refused, never guessed.
    #[must_use]
    pub const fn from_ordinal(o: u8) -> Option<Predicate> {
        Some(match o {
            1 => Predicate::IsA,
            2 => Predicate::PartOf,
            3 => Predicate::HasPhenotype,
            4 => Predicate::HasLocation,
            5 => Predicate::HasAnatomy,
            6 => Predicate::HasQuality,
            7 => Predicate::Other,
            _ => return None,
        })
    }
}

/// A parsed OBO term id: `(namespace, 24-bit numeric)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TermId {
    /// Ordinal namespace tag (see [`Namespace`]).
    pub ns: u8,
    /// The CURIE numeric id (fits 24 bits for every OBO id).
    pub num: u32,
}

impl TermId {
    /// Parse a CURIE like `"MONDO:0007739"` into a [`TermId`], or `None` if the
    /// prefix is outside the OBO core or the numeric part is malformed / >24-bit.
    #[must_use]
    pub fn parse(curie: &str) -> Option<TermId> {
        let (p, n) = curie.split_once(':')?;
        let ns = Namespace::from_prefix(p)?;
        let num: u32 = n.parse().ok()?;
        if num > 0x00FF_FFFF {
            return None;
        }
        Some(TermId { ns: ns as u8, num })
    }

    /// This term's namespace.
    #[must_use]
    pub fn namespace(self) -> Namespace {
        // ns is always constructed from a Namespace discriminant.
        [
            Namespace::Mondo,
            Namespace::Hpo,
            Namespace::Uberon,
            Namespace::Pato,
            Namespace::Ro,
        ][self.ns as usize]
    }
}

/// An external cross-reference — the `xref:` lines OBO carries to the
/// clinical/coding world (MeSH, UMLS, OMIM, Orphanet, SNOMED, ICD, …).
///
/// **These are load-bearing, never truncated.** They are (a) the horizontal
/// **projection-join / multilateration bearings** — the "who am I" evidence a
/// broadMatch is triangulated against — and (b) the **guideline-spider path**:
/// a MeSH reference resolves a disease/phenotype to its clinical guideline,
/// pulled online→local by a consumer, even when the end surface is "just" a
/// basic PDF viewer. Dropping xrefs during CURIE parsing would silently kill
/// both downstreams.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Xref {
    /// which external coding system this reference points into
    pub source: XrefSource,
    /// the external id verbatim (e.g. `"D003922"` for `MeSH:D003922`) — kept as
    /// a string because external coding systems are not the OBO 24-bit id scheme
    pub id: String,
}

/// External coding systems OBO xrefs point into — the projection lanes. MeSH is
/// first-class (the guideline-spider source); everything unrecognised is
/// preserved verbatim in [`XrefSource::Other`], never dropped.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum XrefSource {
    /// MeSH (`MeSH` / `MSH` / `MESH`) — the guideline-spider bearing.
    Mesh,
    /// UMLS Metathesaurus CUI.
    Umls,
    /// OMIM (Mendelian).
    Omim,
    /// Orphanet (`Orphanet` / `ORPHA`).
    Orphanet,
    /// SNOMED CT (`SCTID` / `SNOMEDCT`).
    Snomed,
    /// ICD-10 / ICD-10-CM / ICD-9.
    Icd,
    /// any other coding system — the prefix preserved verbatim.
    Other(String),
}

impl XrefSource {
    /// Map an xref CURIE prefix to a source (case-insensitive on the known set).
    #[must_use]
    pub fn from_prefix(p: &str) -> XrefSource {
        match p.to_ascii_uppercase().as_str() {
            "MESH" | "MSH" => XrefSource::Mesh,
            "UMLS" => XrefSource::Umls,
            "OMIM" | "OMIMPS" | "MIM" => XrefSource::Omim,
            "ORPHANET" | "ORPHA" => XrefSource::Orphanet,
            "SCTID" | "SNOMEDCT" | "SNOMEDCT_US" | "SNOMED" => XrefSource::Snomed,
            "ICD10" | "ICD10CM" | "ICD-10" | "ICD9" | "ICD9CM" => XrefSource::Icd,
            _ => XrefSource::Other(p.to_string()),
        }
    }
}

/// One OBO node with its outgoing typed edges + preserved xrefs (the
/// intermediate the bake packs).
#[derive(Debug, Clone, Default)]
pub struct OboNode {
    /// `is_a` parents.
    pub is_a: Vec<TermId>,
    /// typed relationships `(predicate, object)`.
    pub rel: Vec<(Predicate, TermId)>,
    /// external cross-references — the projection-join / guideline-spider
    /// bearings, preserved verbatim (never truncated).
    pub xref: Vec<Xref>,
    /// whether the term is obsolete (kept for the read-only tail; not tiled).
    pub obsolete: bool,
}

/// A 64-byte-aligned 512-byte row cell — the alignment `node_rows_from_le_bytes`
/// requires for a genuine zero-copy `&[NodeRow]` view. Emitting into a
/// `Vec<Row512>` (not a bare `Vec<u8>`) guarantees the buffer pointer is
/// 64-aligned, so lance-graph reads it in place.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Row512(pub [u8; NODE_ROW_STRIDE]);

impl Row512 {
    /// Zero row.
    #[must_use]
    pub const fn zeroed() -> Self {
        Row512([0u8; NODE_ROW_STRIDE])
    }
}

/// Build the 16-byte canon key: `classid(4) | HEEL(2) | HIP(2) | TWIG(2) |
/// family(3) | identity(3)`, all little-endian. HEEL/HIP/TWIG (HHTL cascade)
/// and family stay `0` in this first bake — the zero-fallback ladder means
/// `identity` alone discriminates until an HHTL basin mint wakes routing
/// (RESERVE, DON'T RECLAIM: fixed offsets, zero layout change later).
pub(crate) fn pack_key(classid: u32, identity: u32) -> [u8; 16] {
    let mut k = [0u8; 16];
    k[0..4].copy_from_slice(&classid.to_le_bytes());
    // 4..10 HEEL/HIP/TWIG = 0 (dormant cascade)
    // 10..12 leaf = 0 (dormant 4th HHTL tier — RESERVE, DON'T RECLAIM)
    //
    // V3 tail (`canonical_node::NodeGuid::new_v2`): leaf:u16 @10..12,
    // family:u16 @12..14, identity:u16 @14..16. This was the V1 u24 tail
    // (identity's low 3 bytes at 13..16, family zeroed) until 2026-08-05;
    // migrated because the contract defaults to `guid-v3-tail` and there are
    // no pre-flip rows of this bake to preserve.
    //
    // The CURIE numeric does NOT fit `identity` alone — OBO ids run past
    // 65_535 (MONDO:0700092 = 700_092), and `mint_for`'s V2/V3 arm asserts
    // `identity <= 0xFFFF` rather than truncating. So the 24-bit numeric is
    // carried by the family:identity RAIL, high half in `family`:
    //   family   = num >> 16      (0..=255 for a 24-bit CURIE)
    //   identity = num & 0xFFFF
    // That is the point of V3 over the flat u24 — a u24 has no axis and
    // cannot carry an `X:Y` rail; this pair can, and it is lossless for the
    // full 24 bits with 8 bits of headroom left in `family`.
    //
    // Sort order is UNCHANGED: `family` holds the high bits, so ordering by
    // (classid, family, identity) is ordering by (classid, num) — the
    // binary-search-by-key invariant over the baked artifact survives.
    let f = ((identity >> 16) as u16).to_le_bytes();
    let i = ((identity & 0xFFFF) as u16).to_le_bytes();
    k[12] = f[0];
    k[13] = f[1];
    k[14] = i[0];
    k[15] = i[1];
    k
}

/// Read a row's key back as `(classid, CURIE numeric)` — the inverse of
/// `pack_key`, recombining the `family:identity` rail into the 24-bit numeric.
///
/// This is the *whole* prerender property in one call: a reader learns which
/// class a row is and which instance, with **zero value decode**.
#[must_use]
pub const fn unpack_key(row: &[u8; NODE_ROW_STRIDE]) -> (u32, u32) {
    let classid = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
    let family = u16::from_le_bytes([row[12], row[13]]) as u32;
    let identity = u16::from_le_bytes([row[14], row[15]]) as u32;
    (classid, (family << 16) | identity)
}

/// Pack one node into its 512-byte row.
///
/// The in-row `edges` block records the *degree* per predicate (a one-byte
/// histogram, saturating at 255) — the CSR `row_ptr`. The **targets** (`col_idx`)
/// ride the free value lanes as G2 `4×u24` literal links; see [`edges`] for the
/// lane form and the reader's contract. The `EntityType` value tenant records
/// the namespace. The same edges are also emitted out-of-line as SPO triples by
/// [`bake`] — the in-row copy is what makes a row traversable on its own.
///
/// Returns the row plus the pack stats, so a driver can refuse to ship a
/// truncation rather than lose edges silently.
fn pack_row(
    classid: u32,
    id: &TermId,
    node: &OboNode,
    app_prefix: u16,
    reg: &registry::NsRegistry,
) -> (Row512, edges::PackStats) {
    let mut row = Row512::zeroed();
    row.0[0..16].copy_from_slice(&pack_key(classid, id.num));
    // edges block [16,32): a per-predicate degree histogram (index by Predicate
    // discriminant), saturating. Slot 0 reserved.
    let mut deg = [0u16; 8];
    deg[Predicate::IsA as usize] = node.is_a.len() as u16;
    for (p, _) in &node.rel {
        deg[*p as usize] = deg[*p as usize].saturating_add(1);
    }
    for (i, d) in deg.iter().enumerate() {
        row.0[EDGES_OFFSET + i] = (*d).min(255) as u8;
    }
    // value slab: EntityType tenant (u16 namespace) at its carve offset.
    let et = VALUE_OFFSET + ENTITY_TYPE_SLAB_OFFSET;
    row.0[et..et + 2].copy_from_slice(&(id.ns as u16).to_le_bytes());
    // value slab: the edge targets — the col_idx half of the CSR.
    let mut targets: Vec<(Predicate, TermId)> =
        Vec::with_capacity(node.is_a.len() + node.rel.len());
    targets.extend(node.is_a.iter().map(|t| (Predicate::IsA, *t)));
    targets.extend(node.rel.iter().copied());
    let st = edges::pack_edges(&mut row.0, &mut targets, app_prefix, reg);
    (row, st)
}

// ── OBO `.obo` parser ─────────────────────────────────────────────────────

/// An SPO edge: `subject --predicate--> object`, the out-of-line triple form
/// lance-graph's SPO store consumes natively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Triple {
    /// subject term
    pub s: TermId,
    /// predicate (RO palette)
    pub p: Predicate,
    /// object term
    pub o: TermId,
}

/// One relation as the source states it, before any palette is applied.
///
/// This is an input of the bake, not something a baked row carries: a driver
/// turns [`relation`](Self::relation) into a relation word (`ogar-ro`) once and
/// keeps the word.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StatedRelation {
    /// The term the line stands under.
    pub subject: TermId,
    /// The relation: its CURIE (`BFO:0000050`) where the document declares one
    /// for it, else the name as written (`extends_fibers_into`).
    pub relation: String,
    /// The term it points at.
    pub object: TermId,
}

/// MONDO's "is NOT a subclass of". It denies a relation, so it never becomes an
/// edge of a row; [`stated_relations`] still reports it.
pub const EXCLUDED_SUBCLASS: &str = "excluded_subClassOf";

/// Every `relationship:` of the document's live and obsolete `[Term]`s, and the
/// differentiae of their `intersection_of:` definitions, with the relation as
/// stated. Both ends must be OBO-core terms.
///
/// The genus line of a definition (`intersection_of: <TERM>`, no relation) is
/// not reported. It says `is_a`, and in MONDO and Uberon all 13,528 of them
/// already follow from the stated `is_a` lines (measured 2027-01-01).
#[must_use]
pub fn stated_relations(text: &str) -> Vec<StatedRelation> {
    let ids = relation_ids(text);
    let mut out = Vec::new();
    let mut in_term = false;
    let mut cur: Option<TermId> = None;
    for line in text.lines() {
        if line.starts_with('[') {
            in_term = line == "[Term]";
            cur = None;
        } else if !in_term {
            continue;
        } else if let Some(rest) = line.strip_prefix("id: ") {
            cur = TermId::parse(rest.trim());
        } else if let (Some(subject), Some((relation, object))) = (cur, relation_line(line)) {
            out.push(StatedRelation {
                subject,
                relation: (*ids.get(relation).unwrap_or(&relation)).to_string(),
                object,
            });
        }
    }
    out
}

/// The document's own names for relations: `[Typedef]` id to the RO, BFO or
/// BSPO CURIE it declares as `xref:`. One file writes `part_of`, another
/// `BFO:0000050`; this is what makes them one relation. Used while parsing and
/// dropped with it.
fn relation_ids(text: &str) -> std::collections::HashMap<&str, &str> {
    let mut ids = std::collections::HashMap::new();
    let mut in_typedef = false;
    let mut cur: Option<&str> = None;
    for line in text.lines() {
        if line.starts_with('[') {
            in_typedef = line == "[Typedef]";
            cur = None;
        } else if !in_typedef {
            continue;
        } else if let Some(rest) = line.strip_prefix("id: ") {
            cur = Some(first_curie(rest));
        } else if let (Some(name), Some(rest)) = (cur, line.strip_prefix("xref: ")) {
            let curie = first_curie(rest);
            if ["RO:", "BFO:", "BSPO:"]
                .iter()
                .any(|p| curie.starts_with(p))
            {
                ids.entry(name).or_insert(curie);
            }
        }
    }
    ids
}

/// The relation and the target of a `relationship:` or `intersection_of:`
/// line: its first two tokens. Whatever follows (`{source="..."}`, `! label`)
/// belongs to neither. `None` for any other line, for a definition's genus and
/// for a target outside the OBO core.
fn relation_line(line: &str) -> Option<(&str, TermId)> {
    let rest = line
        .strip_prefix("relationship: ")
        .or_else(|| line.strip_prefix("intersection_of: "))?;
    let mut tokens = rest.split_whitespace();
    let relation = tokens.next()?;
    Some((relation, TermId::parse(tokens.next()?)?))
}

/// Parse one OBO `.obo` document's `[Term]` stanzas into `(id -> node)`.
/// Recognises `id:`, `is_obsolete:`, `is_a:`, `relationship:` and
/// `intersection_of:` (the logical-definition genus/differentia); every
/// CURIE outside the OBO core (imported CL / GO / CHEBI / BFO relations …)
/// is silently skipped — only the five core namespaces are tiled.
///
/// An edge's [`Predicate`] is the relation the line states
/// ([`Predicate::from_relation`]); a relation without an ordinal is
/// [`Predicate::Other`], never a guess from the two ontologies it joins. The
/// relation itself is in [`stated_relations`].
#[must_use]
pub fn parse_obo(text: &str) -> std::collections::HashMap<TermId, OboNode> {
    use std::collections::HashMap;
    let mut nodes: HashMap<TermId, OboNode> = HashMap::new();
    let ids = relation_ids(text);
    let mut cur: Option<TermId> = None;
    let mut in_term = false;
    for line in text.lines() {
        if line == "[Term]" {
            in_term = true;
            cur = None;
            continue;
        }
        if line.starts_with('[') {
            in_term = false;
            cur = None;
            continue;
        }
        if !in_term {
            continue;
        }
        if let Some(rest) = line.strip_prefix("id: ") {
            cur = TermId::parse(rest.trim());
            if let Some(id) = cur {
                nodes.entry(id).or_default();
            }
        } else if line.starts_with("is_obsolete: true") {
            if let Some(id) = cur {
                nodes.entry(id).or_default().obsolete = true;
            }
        } else if let Some(rest) = line.strip_prefix("is_a: ") {
            if let (Some(sid), Some(t)) = (cur, TermId::parse(first_curie(rest))) {
                nodes.entry(sid).or_default().is_a.push(t);
            }
        } else if let Some((relation, t)) = relation_line(line) {
            if let Some(sid) = cur
                && relation != EXCLUDED_SUBCLASS
            {
                let p = Predicate::from_relation(ids.get(relation).unwrap_or(&relation));
                nodes.entry(sid).or_default().rel.push((p, t));
            }
        } else if let Some(rest) = line.strip_prefix("xref: ") {
            // `xref: <SOURCE>:<ID> ! label` — the projection-join / guideline
            // bearing. Kept verbatim; NEVER truncated (MeSH → Leitlinie spider).
            if let Some(sid) = cur {
                let tok = rest.split('!').next().unwrap_or(rest).trim();
                let tok = tok.split_whitespace().next().unwrap_or(tok);
                if let Some((src, id)) = tok.split_once(':')
                    && !src.is_empty()
                    && !id.is_empty()
                {
                    nodes.entry(sid).or_default().xref.push(Xref {
                        source: XrefSource::from_prefix(src),
                        id: id.to_string(),
                    });
                }
            }
        }
    }
    nodes
}

/// First whitespace token of a line (before any `!` comment) — the target of
/// an `is_a:` line.
fn first_curie(s: &str) -> &str {
    s.split('!')
        .next()
        .unwrap_or(s)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
}

// ── bake: nodes+edges → 512-byte rows + SPO triples + stats ────────────────

/// Validation invariants recomputed from the baked graph — the fidelity /
/// structural / convergence numbers the OBO-core validation pass asserts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BakeStats {
    /// live (non-obsolete) core nodes tiled into rows
    pub nodes: usize,
    /// obsolete terms (kept in the map, not tiled)
    pub obsolete: usize,
    /// total SPO edges emitted
    pub triples: usize,
    /// `is_a` cycles found (SCC size > 1) — must be 0 on a clean OBO core
    pub is_a_cycles: usize,
    /// edges dropped because their object gets no ROW — absent from the
    /// sources, or present but obsolete and therefore not tiled. Counting
    /// only the first was the bug: an edge into an obsolete term reported
    /// clean here and dangling to any reader of the artifact.
    pub dangling: usize,
    /// MONDO→HP has_phenotype edges resolving to a loaded HP node
    pub mondo_hp: usize,
    /// HP→Uberon has_anatomy edges resolving (the logical-def grounding)
    pub hp_uberon: usize,
    /// HP→PATO has_quality edges resolving
    pub hp_pato: usize,
    /// total preserved xrefs (projection-join / guideline bearings)
    pub xrefs: usize,
    /// MeSH xrefs specifically — the guideline-spider bearings
    pub mesh_xrefs: usize,
    /// edge targets written into value lanes — the CSR `col_idx`. Equals
    /// [`BakeStats::triples`] on a clean bake (every edge is also in-row).
    pub links_packed: usize,
    /// edge targets that did NOT fit the lane budget. **Must be 0 to ship** —
    /// a non-zero value means the artifact is missing edges.
    pub links_dropped: usize,
    /// rows that overflowed the lane budget (must be 0 to ship)
    pub rows_overflowed: usize,
    /// duplicate edges collapsed at bake time — the same `(predicate, object)`
    /// asserted more than once for one subject, which a multi-source union
    /// produces routinely. Reported rather than silent: it is the difference
    /// between the degree histogram and the distinct edge count.
    pub duplicates: usize,
}

/// The bake result: the 512-byte SoA rows (loader-facing) + the SPO triple
/// table (lance-graph SPO-store-facing) + the validation stats.
pub struct Bake {
    /// One 64-aligned 512-byte row per live core node, sorted by `(ns, num)`
    /// so the buffer is a deterministic, HHTL-ready ordering.
    pub rows: Vec<Row512>,
    /// The node ids in row order (row `i` ↔ `ids[i]`).
    pub ids: Vec<TermId>,
    /// SPO edges (out-of-line; the EdgeBlock byte model is the later HHTL pass).
    pub triples: Vec<Triple>,
    /// preserved external cross-references — the projection-join /
    /// guideline-spider table: `(subject term, xref)`. NEVER truncated; MeSH
    /// entries are what a consumer resolves to a Leitlinie (online→local PDF).
    pub xrefs: Vec<(TermId, Xref)>,
    /// recomputed invariants
    pub stats: BakeStats,
}

/// Bake a merged `(id → node)` map (all five `.obo` unioned, plus any HPO
/// logical-def edges folded into the nodes' `rel`) into [`Bake`]. `app_prefix`
/// is the lo-u16 render skin (`0x0000` = the canonical reference skin).
#[must_use]
pub fn bake(nodes: &std::collections::HashMap<TermId, OboNode>, app_prefix: u16) -> Bake {
    bake_with(nodes, app_prefix, &registry::OBO_CORE)
}

/// [`bake`] against an explicit namespace table.
///
/// This is the general form; `bake` is this against
/// [`registry::OBO_CORE`]. A row's classid and every edge lane's classid come
/// from `reg`, so a bake over a different namespace set needs no code change —
/// only a different table. A target whose namespace is absent from `reg` has
/// no classid to name it, so its link is reported in
/// [`BakeStats::links_dropped`] rather than guessed at.
#[must_use]
pub fn bake_with(
    nodes: &std::collections::HashMap<TermId, OboNode>,
    app_prefix: u16,
    reg: &registry::NsRegistry,
) -> Bake {
    let mut ids: Vec<TermId> = nodes
        .iter()
        .filter(|(_, n)| !n.obsolete)
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();

    let mut rows = Vec::with_capacity(ids.len());
    let mut triples = Vec::new();
    let mut xrefs = Vec::new();
    let mut stats = BakeStats {
        obsolete: nodes.values().filter(|n| n.obsolete).count(),
        ..Default::default()
    };

    // The set of ids that will actually GET a row. `dangling` used to mean
    // "object absent from the node map", but an obsolete term IS in the map
    // and deliberately gets no row — so an edge into one pointed at a row that
    // does not exist, and the stat said 0. Measured on the RDF spine: 55 such
    // edges, reported as dangling by a reader and as clean by the bake.
    //
    // An edge into an obsolete term is itself obsolete, so it is dropped
    // rather than emitted, and counted. Digest-neutral for the `.obo` core
    // (no edge there targets an untiled row); it is the RDF path, where
    // `owl:deprecated` classes are still referenced, that this corrects.
    let tiled: std::collections::HashSet<TermId> = ids.iter().copied().collect();

    for id in &ids {
        let node = &nodes[id];
        let node = {
            let mut n = node.clone();
            let before = n.is_a.len() + n.rel.len();
            n.is_a.retain(|t| tiled.contains(t));
            n.rel.retain(|(_, t)| tiled.contains(t));
            stats.dangling += before - (n.is_a.len() + n.rel.len());
            // Deduplicate. A driver that unions several sources — `bake_obo`
            // merges five `.obo` files with `extend` — concatenates the parent
            // lists of a term that appears in more than one, so the same
            // `is_a` lands twice. Measured on the shipped core: 15,128
            // duplicate slots across 10,589 rows, 14 % of the is_a links
            // written.
            //
            // Idempotent semantically (`A is_a B` twice is `A is_a B`), so it
            // produces no wrong answer — but it spends lane budget and makes
            // the degree histogram over-report a row's out-degree, which is
            // what `resident_out_degree` reads. `rdf::parse_rdf` already
            // dedups its own output; doing it here covers every driver instead
            // of every driver having to remember.
            let pre = n.is_a.len() + n.rel.len();
            n.is_a.sort_unstable();
            n.is_a.dedup();
            n.rel.sort_unstable();
            n.rel.dedup();
            stats.duplicates += pre - (n.is_a.len() + n.rel.len());
            n
        };
        let node = &node;
        let Some(classid) = reg.render_classid(id.ns, app_prefix) else {
            continue;
        };
        let (row, pk) = pack_row(classid, id, node, app_prefix, reg);
        rows.push(row);
        stats.links_packed += pk.written;
        stats.links_dropped += pk.dropped;
        stats.rows_overflowed += pk.rows_overflowed;
        // Preserve every external cross-reference — the projection-join /
        // guideline-spider bearings. NEVER truncated.
        for x in &node.xref {
            if x.source == XrefSource::Mesh {
                stats.mesh_xrefs += 1;
            }
            xrefs.push((*id, x.clone()));
        }
        for parent in &node.is_a {
            triples.push(Triple {
                s: *id,
                p: Predicate::IsA,
                o: *parent,
            });
            debug_assert!(
                nodes.contains_key(parent),
                "untiled targets already filtered"
            );
        }
        for (p, o) in &node.rel {
            triples.push(Triple {
                s: *id,
                p: *p,
                o: *o,
            });
            match p {
                Predicate::HasPhenotype => stats.mondo_hp += 1,
                Predicate::HasAnatomy => stats.hp_uberon += 1,
                Predicate::HasQuality => stats.hp_pato += 1,
                _ => {}
            }
        }
    }
    stats.nodes = ids.len();
    stats.triples = triples.len();
    stats.xrefs = xrefs.len();
    stats.is_a_cycles = reason::count_is_a_cycles(&triples);
    Bake {
        rows,
        ids,
        triples,
        xrefs,
        stats,
    }
}

// ── the loader connection: 64-aligned LE bytes ↔ &[Row512] ─────────────────

/// Zero-copy view of the row buffer as contiguous LE bytes — the packet a
/// Lance `FixedSizeBinary(512)` column stores, and exactly what
/// `lance_graph_contract::canonical_node::node_rows_from_le_bytes` reads back
/// as `&[NodeRow]`. Length is `rows.len() * 512`.
#[must_use]
pub fn as_le_bytes(rows: &[Row512]) -> &[u8] {
    // SAFETY: Row512 is #[repr(C, align(64))] wrapping [u8; 512] — plain bytes,
    // no padding, no niche. Viewing a &[Row512] as &[u8] of len*512 is the same
    // column-store packing lance-graph's own NodeRowPacket::as_le_bytes does;
    // every byte is init and valid for read, align(64) ⊇ align(1).
    unsafe { core::slice::from_raw_parts(rows.as_ptr().cast::<u8>(), rows.len() * NODE_ROW_STRIDE) }
}

/// The inverse — a zero-copy `&[Row512]` over an external LE buffer, mirroring
/// `node_rows_from_le_bytes`: `Some` iff the length is a whole number of
/// 512-byte rows AND the pointer is 64-aligned (so lance-graph's identical
/// check would also accept it — this is the cross-repo compatibility proof).
#[must_use]
pub fn rows_from_le_bytes(bytes: &[u8]) -> Option<&[Row512]> {
    if bytes.is_empty() {
        return Some(&[]);
    }
    if !bytes.len().is_multiple_of(NODE_ROW_STRIDE) {
        return None;
    }
    if !(bytes.as_ptr() as usize).is_multiple_of(core::mem::align_of::<Row512>()) {
        return None;
    }
    let n = bytes.len() / NODE_ROW_STRIDE;
    // SAFETY: length is an exact multiple of the stride and the pointer is
    // align_of::<Row512>()-aligned (both checked above); every 512-byte window
    // is a valid Row512 (all-bytes type, no invalid bit pattern).
    Some(unsafe { core::slice::from_raw_parts(bytes.as_ptr().cast::<Row512>(), n) })
}

/// Decode a row's key back to its `(classid, identity)` — the reader side of
/// [`pack_key`], used by the round-trip proof.
#[must_use]
pub fn decode_key(row: &Row512) -> (u32, u32) {
    let classid = u32::from_le_bytes([row.0[0], row.0[1], row.0[2], row.0[3]]);
    // V3 tail: reassemble the CURIE numeric from the family:identity rail
    // (family @12..14 = high half, identity @14..16 = low half). See
    // `pack_key` for why the numeric spans the pair rather than one field.
    let family = u16::from_le_bytes([row.0[12], row.0[13]]);
    let ident = u16::from_le_bytes([row.0[14], row.0[15]]);
    (classid, (u32::from(family) << 16) | u32::from(ident))
}

const _: () = assert!(core::mem::size_of::<Row512>() == 512);
const _: () = assert!(core::mem::align_of::<Row512>() == 64);

// ── HPO logical definitions (hp-base.owl) — the anatomy:quality grounding ──

/// Parse HPO's OWL logical definitions out of `hp-base.owl` (RDF/XML): the
/// `owl:equivalentClass` blocks that decompose a phenotype as
/// `has_part some (UBERON … and has_quality some PATO …)`. The plain `hp.obo`
/// release strips these, so HP→Uberon/PATO grounding needs this second source.
///
/// Returns `(HP term, predicate, UBERON|PATO term)` edges — `HasAnatomy` for a
/// UBERON filler, `HasQuality` for a PATO filler. Stateful line scan (balanced
/// `equivalentClass` depth); robust to the interleaved anonymous-class nesting.
#[must_use]
pub fn parse_hp_logical_defs(owl: &str) -> Vec<(TermId, Predicate, TermId)> {
    let mut out = Vec::new();
    let mut cur: Option<u32> = None;
    let mut in_eq: i32 = 0;
    for line in owl.lines() {
        // a named HP class opens a new subject
        if let Some(hp) = find_hp_about(line) {
            cur = Some(hp);
        }
        if line.contains("<owl:equivalentClass>") {
            in_eq += 1;
        }
        if in_eq > 0
            && let Some(sid) = cur
        {
            for uid in find_obo_ids(line, "UBERON_") {
                out.push((
                    TermId {
                        ns: Namespace::Hpo as u8,
                        num: sid,
                    },
                    Predicate::HasAnatomy,
                    TermId {
                        ns: Namespace::Uberon as u8,
                        num: uid,
                    },
                ));
            }
            for pid in find_obo_ids(line, "PATO_") {
                out.push((
                    TermId {
                        ns: Namespace::Hpo as u8,
                        num: sid,
                    },
                    Predicate::HasQuality,
                    TermId {
                        ns: Namespace::Pato as u8,
                        num: pid,
                    },
                ));
            }
        }
        if line.contains("</owl:equivalentClass>") {
            in_eq = (in_eq - 1).max(0);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Extract the numeric id from a `owl:Class rdf:about="…/HP_NNNNNNN"` line.
fn find_hp_about(line: &str) -> Option<u32> {
    let i = line.find("owl:Class rdf:about=")?;
    let rest = &line[i..];
    let j = rest.find("HP_")?;
    let digits: String = rest[j + 3..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Find every `PREFIX_NNNNNNN` numeric id on a line (e.g. `UBERON_0000955`).
fn find_obo_ids(line: &str, prefix: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut hay = line;
    while let Some(i) = hay.find(prefix) {
        let after = &hay[i + prefix.len()..];
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse::<u32>()
            && n <= 0x00FF_FFFF
        {
            ids.push(n);
        }
        hay = &after[digits.len()..];
    }
    ids
}

/// Fold logical-definition edges (from [`parse_hp_logical_defs`]) into a parsed
/// node map — the merge that completes the HP→Uberon:PATO half of the backbone.
pub fn merge_logical_defs(
    nodes: &mut std::collections::HashMap<TermId, OboNode>,
    defs: &[(TermId, Predicate, TermId)],
) {
    for (s, p, o) in defs {
        nodes.entry(*s).or_default().rel.push((*p, *o));
    }
}

#[cfg(test)]
mod tests {
    /// **`ALL` must be exactly what `from_concept_id` accepts.**
    ///
    /// The failure this exists for is the classic one: someone adds a sixth
    /// namespace, extends `concept_id` / `from_concept_id` / `prefix` (the
    /// compiler forces all three — they are exhaustive matches) and leaves the
    /// array at five. Nothing in the type system catches that, because an array
    /// literal is not a match.
    ///
    /// So the test does not compare against a second hand-written list. It
    /// sweeps the ENTIRE u16 space, collects every concept `from_concept_id`
    /// resolves, and asserts that set is exactly `ALL`'s — in both directions.
    #[test]
    fn all_is_exactly_the_set_from_concept_id_resolves() {
        let swept: Vec<u16> = (0..=u16::MAX)
            .filter(|c| super::Namespace::from_concept_id(*c).is_some())
            .collect();
        // RE-PINNED for S3 (2026-08-31): the reader accepts BOTH address
        // forms, so the swept set is ALL's ids UNION the legacy shadows of
        // the three migrated namespaces — 8 ids for 5 namespaces, each
        // shadow resolving to the SAME namespace as its domain form.
        let mut expected: Vec<u16> = super::Namespace::ALL
            .iter()
            .map(|n| n.concept_id())
            .chain([0x0301u16, 0x0302, 0x0303])
            .collect();
        expected.sort_unstable();
        assert_eq!(
            swept, expected,
            "from_concept_id must accept exactly ALL's ids plus the three              legacy shadows — a namespace was added to one side and not the other"
        );

        // Anti-vacuity: the sweep really is selective (8 of 65_536), so the
        // equality above is not two empty sets agreeing.
        assert_eq!(swept.len(), super::Namespace::ALL.len() + 3);
        assert!(!swept.is_empty(), "the sweep found nothing at all");
        assert!(
            swept.len() < 16,
            "from_concept_id is accepting far too much: {}",
            swept.len()
        );

        // The legacy shadow resolves to the SAME namespace as the domain form
        // — an alias, never a second meaning.
        for (legacy, ns) in [
            (0x0301u16, super::Namespace::Mondo),
            (0x0302, super::Namespace::Hpo),
            (0x0303, super::Namespace::Uberon),
        ] {
            assert_eq!(super::Namespace::from_concept_id(legacy), Some(ns));
        }

        // Every entry round-trips, carries its expected address, and the
        // enum ORDER stays the wire ordinal (the value[96] category byte) —
        // the old "ascending concept-id order" claim belonged to the retired
        // 0x03 block and is deliberately NOT re-asserted.
        let expected_ids = [
            (super::Namespace::Mondo, 0x9101u16),
            (super::Namespace::Hpo, 0x9202),
            (super::Namespace::Uberon, 0x9303),
            (super::Namespace::Pato, 0x0304),
            (super::Namespace::Ro, 0x0305),
        ];
        for (i, (n, id)) in expected_ids.into_iter().enumerate() {
            assert_eq!(n.concept_id(), id);
            assert_eq!(super::Namespace::from_concept_id(id), Some(n));
            assert_eq!(n as usize, i, "the wire ordinal must never re-sort");
            assert!(!n.prefix().is_empty());
        }
    }

    use super::*;
    use std::collections::HashMap;

    fn n(ns: Namespace, num: u32) -> TermId {
        TermId { ns: ns as u8, num }
    }

    /// The V3 tail carries the CURIE numeric on the `family:identity` RAIL,
    /// and this test is the reason the rail exists rather than a bare
    /// `identity`.
    ///
    /// **What would make it fail:** putting the numeric in `identity` alone.
    /// Real OBO ids run past `u16` (MONDO:0700092 = 700_092), so a single-field
    /// tail either truncates to 41_500 or trips `mint_for`'s
    /// `identity <= 0xFFFF` assert. A small id like the `9` the existing
    /// round-trip test uses cannot distinguish those layouts — it fits either.
    ///
    /// Also pins the byte positions against `NodeGuid::new_v2`
    /// (leaf @10..12, family @12..14, identity @14..16) so a silent
    /// re-carve of the tail is caught here and not at a consumer.
    #[test]
    fn v3_tail_carries_oversize_curie_numerics_on_the_family_identity_rail() {
        // Above u16 — the case a bare `identity` cannot hold.
        let big = 700_092u32;
        assert!(
            big > u32::from(u16::MAX),
            "fixture must exceed the u16 the rail exists for"
        );
        let k = pack_key(Namespace::Mondo.render_classid(0x0000), big);

        // Byte positions, per new_v2.
        assert_eq!(
            &k[10..12],
            &[0, 0],
            "leaf stays dormant (RESERVE, DON'T RECLAIM)"
        );
        let family = u16::from_le_bytes([k[12], k[13]]);
        let identity = u16::from_le_bytes([k[14], k[15]]);
        assert_eq!(u32::from(family), big >> 16, "family holds the high half");
        assert_eq!(
            u32::from(identity),
            big & 0xFFFF,
            "identity holds the low half"
        );

        // Lossless through the public reader.
        let mut row = Row512::zeroed();
        row.0[0..16].copy_from_slice(&k);
        let (cid, num) = decode_key(&row);
        assert_eq!(num, big, "the rail round-trips the full 24-bit numeric");
        assert_eq!(cid, Namespace::Mondo.render_classid(0x0000));

        // The V1 read of the SAME bytes must NOT agree — proof the tail really
        // moved, not that both layouts happen to coincide on this fixture.
        let v1_read = u32::from_le_bytes([row.0[13], row.0[14], row.0[15], 0]);
        assert_ne!(
            v1_read, big,
            "a V1 u24 read of a V3 row must be observably wrong"
        );

        // Ordering is preserved: family is the HIGH half, so (family, identity)
        // sorts as the numeric does. This is what keeps binary-search-by-key
        // valid over the sorted bake.
        let lo = pack_key(Namespace::Mondo.render_classid(0x0000), 5_148);
        assert!(
            lo[12..16] < k[12..16],
            "tail bytes order as the numeric orders"
        );
    }

    #[test]
    fn curie_parse_and_classid_canon() {
        let t = TermId::parse("MONDO:0007739").unwrap();
        assert_eq!(t.namespace(), Namespace::Mondo);
        assert_eq!(t.num, 7739);
        // canon-high: (concept << 16) | app_prefix — since the S3 writer flip
        // the migrated three carry the DOMAIN form (disease::mondo 0x9101,
        // anatomy::uberon 0x9303); the legacy shadows stay readable, which
        // the sweep test above pins.
        assert_eq!(Namespace::Mondo.render_classid(0x0000), 0x9101_0000);
        assert_eq!(Namespace::Uberon.render_classid(0x00AB), 0x9303_00AB);
        // out-of-scope / malformed
        assert!(TermId::parse("CHEBI:12345").is_none());
        assert!(TermId::parse("MONDO:99999999").is_none()); // > 24-bit
    }

    #[test]
    fn xrefs_are_preserved_never_truncated() {
        let obo = "\
[Term]\n\
id: MONDO:0005148\n\
name: type 2 diabetes mellitus\n\
xref: MeSH:D003924\n\
xref: ICD10:E11\n\
xref: SNOMEDCT:44054006\n\
is_a: MONDO:0005015 ! diabetes mellitus\n";
        let nodes = parse_obo(obo);
        let t = n(Namespace::Mondo, 5148);
        let node = &nodes[&t];
        assert_eq!(node.xref.len(), 3, "all three xrefs kept");
        assert!(
            node.xref
                .iter()
                .any(|x| x.source == XrefSource::Mesh && x.id == "D003924")
        );
        let bake = bake(&nodes, 0x0000);
        assert_eq!(bake.stats.mesh_xrefs, 1, "MeSH bearing counted");
        assert_eq!(bake.stats.xrefs, 3);
    }

    #[test]
    fn bake_round_trips_through_the_lance_graph_loader_contract() {
        // Build a tiny 3-node core and bake it.
        let mut nodes: HashMap<TermId, OboNode> = HashMap::new();
        nodes.insert(n(Namespace::Uberon, 300), OboNode::default());
        nodes.insert(
            n(Namespace::Uberon, 100),
            OboNode {
                is_a: vec![n(Namespace::Uberon, 300)],
                ..Default::default()
            },
        );
        nodes.insert(
            n(Namespace::Hpo, 9),
            OboNode {
                rel: vec![(Predicate::HasAnatomy, n(Namespace::Uberon, 100))],
                ..Default::default()
            },
        );
        let baked = bake(&nodes, 0x0000);
        assert_eq!(baked.rows.len(), 3);

        // The loader contract: as_le_bytes is 512×N and 64-aligned, and
        // rows_from_le_bytes (the mirror of node_rows_from_le_bytes) accepts it
        // and returns the SAME rows byte-for-byte — this is the cross-repo
        // zero-copy proof.
        let bytes = as_le_bytes(&baked.rows);
        assert_eq!(bytes.len(), 3 * NODE_ROW_STRIDE);
        assert_eq!(bytes.as_ptr() as usize % 64, 0, "64-aligned for zero-copy");
        let back = rows_from_le_bytes(bytes).expect("loader accepts the packet");
        assert_eq!(back.len(), 3);
        for (a, b) in baked.rows.iter().zip(back) {
            assert_eq!(a.0, b.0, "row bytes identical through the loader");
        }
        // key decode: row 0 is the lowest (ns,num) = HP:9 (Hpo ordinal 1) vs
        // Uberon ordinal 2 — ids sorted by (ns,num), so HP (ns=1) sorts first.
        let (classid0, id0) = decode_key(&back[0]);
        assert_eq!(id0, 9);
        assert_eq!(classid0, Namespace::Hpo.render_classid(0x0000));

        // A non-aligned / non-multiple buffer is rejected (loader would fall
        // back to a copy) — the can-it-refuse half.
        assert!(rows_from_le_bytes(&bytes[1..]).is_none());
    }

    /// Two documents, one relation written two ways, and each shape that used
    /// to be read wrongly.
    const STATED: &str = r#"[Term]
id: UBERON:0000955
is_a: UBERON:0000062
intersection_of: UBERON:0000062 ! organ
intersection_of: part_of UBERON:0001016 ! nervous system
relationship: part_of UBERON:0000033 {source="FMA:50801"} ! head
relationship: develops_from UBERON:0006238 ! future brain
relationship: has_part UBERON:0001869

[Term]
id: MONDO:0005027
relationship: disease_has_location UBERON:0000955
relationship: disease_has_feature HP:0001250
relationship: excluded_subClassOf MONDO:0000001

[Typedef]
id: part_of
xref: BFO:0000050

[Typedef]
id: develops_from
xref: RO:0002202
"#;

    #[test]
    fn an_edge_carries_the_stated_relation_not_a_guess_from_the_two_ontologies() {
        let nodes = parse_obo(STATED);
        let u = |x| n(Namespace::Uberon, x);
        // Uberon to Uberon used to be `part_of` for all four.
        assert_eq!(
            nodes[&u(955)].rel,
            vec![
                (Predicate::PartOf, u(1016)),
                (Predicate::PartOf, u(33)), // the line with a source note
                (Predicate::Other, u(6238)),
                (Predicate::Other, u(1869)),
            ]
        );
        // The genus of the definition is no relation; the `is_a` line says it.
        assert_eq!(nodes[&u(955)].is_a, vec![u(62)]);
        // `disease_has_feature` is not `has_phenotype`, and a denied subclass
        // is no edge at all.
        assert_eq!(
            nodes[&n(Namespace::Mondo, 5027)].rel,
            vec![
                (Predicate::HasLocation, u(955)),
                (Predicate::Other, n(Namespace::Hpo, 1250)),
            ]
        );
    }

    #[test]
    fn stated_relations_name_one_relation_one_way() {
        let got: Vec<(u32, String, u32)> = stated_relations(STATED)
            .into_iter()
            .map(|r| (r.subject.num, r.relation, r.object.num))
            .collect();
        let want = [
            (955, "BFO:0000050", 1016),
            (955, "BFO:0000050", 33),
            (955, "RO:0002202", 6238),
            (955, "has_part", 1869), // no Typedef here declares its CURIE
            (5027, "disease_has_location", 955),
            (5027, "disease_has_feature", 1250),
            (5027, EXCLUDED_SUBCLASS, 1),
        ];
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            assert_eq!((g.0, g.1.as_str(), g.2), w);
        }
    }

    #[test]
    fn hp_base_logical_def_scan_extracts_grounding() {
        // A minimal RDF/XML equivalentClass block in hp-base.owl shape.
        let owl = r#"
<owl:Class rdf:about="http://purl.obolibrary.org/obo/HP_0001250">
  <owl:equivalentClass>
    <owl:Class><owl:intersectionOf rdf:parseType="Collection">
      <owl:Restriction>
        <owl:someValuesFrom rdf:resource="http://purl.obolibrary.org/obo/UBERON_0000955"/>
      </owl:Restriction>
      <owl:Restriction>
        <owl:someValuesFrom rdf:resource="http://purl.obolibrary.org/obo/PATO_0000001"/>
      </owl:Restriction>
    </owl:intersectionOf></owl:Class>
  </owl:equivalentClass>
</owl:Class>
"#;
        let defs = parse_hp_logical_defs(owl);
        assert!(defs.contains(&(
            n(Namespace::Hpo, 1250),
            Predicate::HasAnatomy,
            n(Namespace::Uberon, 955)
        )));
        assert!(defs.contains(&(
            n(Namespace::Hpo, 1250),
            Predicate::HasQuality,
            n(Namespace::Pato, 1)
        )));
    }
}
