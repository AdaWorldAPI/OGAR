//! `ogar-adapter-postgres-ddl` — PostgreSQL DDL adapter for OGAR.
//!
//! Realizes Operator **Ruling (b, refined)**: the persistence role split is
//! **binding** and must not be violated by any future change to this crate.
//!
//! # The binding role split
//!
//! - **PostgreSQL = transactional System-of-Record.** Writes, GoBD/audit,
//!   ACID. The V3 **facet table** ([`emit_facet_table_ddl`]) — `classid` +
//!   the 12 axis-indexable payload columns — lives here; it is the table the
//!   sink-in writes land in.
//! - **lance-graph = read-optimized hot-path** (zero-copy `ClassView ×
//!   FieldMask` projections, Arrow/batch). Lance is **never the sole
//!   booking store** — append+compaction is not OLTP. This crate emits only
//!   the **PG** side (the SoR schema); the lance-graph hot-path read side is
//!   a documented follow-up (bindings probe, not built here).
//! - **Cache placement (BINDING guardrail, not a preference):** the
//!   `moka` (Rust) <-> `moka-py` (Python) cache tier is **PG-side ONLY**.
//!   **Never put a cache in front of lance-graph** — copying Arrow buffers
//!   into owned cache entries breaks zero-copy. The lance hot-path reads
//!   directly off the buffers, uncached.
//!
//! # Position in the data flow
//!
//! ```text
//!   ClassView (schema stratum)  ──▶  this adapter  ──▶  PostgreSQL DDL (SoR)
//!                                                             │
//!   sink-in write (facet bytes) ──▶ facet table (classid + 12 payload cols)
//!                                                             │
//!   [follow-up, NOT built here]  transactional-outbox row ──▶ async worker
//!       ├─▶ projects into lance-graph hot-path (zero-copy read side)
//!       └─▶ runs `parity::check_parity` against the legacy ORM read
//! ```
//!
//! See the [`parity`] module for the legacy-parity drift-fuse skeleton and
//! the full non-built-runtime writeup (transactional outbox, CDC).
//!
//! # Precedent
//!
//! Sibling of [`ogar-adapter-clickhouse-ddl`]; mirrors its shape (emit
//! function, per-attribute column emission, identifier quoting) but targets
//! PostgreSQL and additionally emits the V3 facet table, which has no
//! ClickHouse analog.
//!
//! # Emit-only
//!
//! No parser, no DB driver, no network — this crate renders DDL **text**;
//! tests assert on the text (same discipline as the ClickHouse adapter's
//! emit half).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use ogar_vocab::{Attribute, Class};

pub mod parity;

// ─────────────────────────────────────────────────────────────────────
// Public API
// ─────────────────────────────────────────────────────────────────────

/// Render a slice of OGAR `Class`es as PostgreSQL DDL — one `CREATE TABLE`
/// per class, columns derived from the class's attributes (the
/// ClassView-projected relational view: typed + nullable from the schema
/// stratum). Mirrors `emit_clickhouse_ddl` in the sibling crate
/// `ogar-adapter-clickhouse-ddl`.
///
/// # Determinism
///
/// Emit is deterministic — same input always produces the same DDL string.
#[must_use]
pub fn emit_postgres_ddl(classes: &[Class]) -> String {
    let mut out = String::new();
    for class in classes {
        emit_class(class, &mut out);
        out.push('\n');
    }
    out
}

/// Emit the V3 **facet table** DDL — the substrate System-of-Record shape:
/// `classid` + the 12 payload byte-columns (axis-grouped), each column
/// independently B-tree indexable. One flat table is the KV/facet model
/// (OGAR `CLAUDE.md` P0: `classid(4) + 12-byte payload`, `6x(u8:u8)` /
/// `4x(u8:u8:u8)` / `3x(u8:u8:u8:u8)` axis groupings — 12 bytes either way).
/// This is the store the sink-in writes land in.
///
/// The 12 columns are named `p0..p11` — a generic axis-indexed naming
/// scheme independent of which factorization (`6x(8:8)` / `4x(8:8:8)` /
/// `3x(8:8:8:8)`) a given facet uses; all three factorizations pack into
/// the same 12 bytes, so one column layout serves all of them.
///
/// # Determinism
///
/// Emit is deterministic — same `table_name` always produces the same DDL
/// string.
#[must_use]
pub fn emit_facet_table_ddl(table_name: &str) -> String {
    const PAYLOAD_COLUMNS: usize = 12;
    let table = quote_pg_ident(table_name);
    let mut out = String::new();

    out.push_str(&format!("CREATE TABLE {table} (\n"));
    out.push_str("    classid INTEGER NOT NULL,\n");
    let payload_lines: Vec<String> = (0..PAYLOAD_COLUMNS)
        .map(|i| format!("    p{i} SMALLINT"))
        .collect();
    out.push_str(&payload_lines.join(",\n"));
    out.push('\n');
    out.push_str(");\n");

    // Index names must stay bare identifiers even for a dotted/quoted
    // table_name (`sale.order_p0_idx` would be invalid DDL) — derive a
    // sanitized stem instead of interpolating the raw name.
    let stem: String = table_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    out.push_str(&format!(
        "CREATE INDEX {stem}_classid_idx ON {table} (classid);\n"
    ));
    for i in 0..PAYLOAD_COLUMNS {
        out.push_str(&format!(
            "CREATE INDEX {stem}_p{i}_idx ON {table} (p{i});\n"
        ));
    }
    out
}

// ─────────────────────────────────────────────────────────────────────
// Emit — per-class relational DDL
// ─────────────────────────────────────────────────────────────────────

fn emit_class(class: &Class, out: &mut String) {
    let table = quote_pg_ident(&class.name);
    out.push_str(&format!("CREATE TABLE {table} (\n"));

    let mut col_lines = Vec::new();
    for attr in &class.attributes {
        col_lines.push(format!("    {}", emit_column(attr)));
    }
    out.push_str(&col_lines.join(",\n"));
    if !col_lines.is_empty() {
        out.push('\n');
    }
    out.push_str(");\n");
}

fn emit_column(attr: &Attribute) -> String {
    let pg_type = postgres_type(attr.type_name.as_deref());
    // IR-canonical: `options.required == Some(true)` is the NOT NULL
    // marker. `None` ("unset") and `Some(false)` both mean "no NOT NULL
    // constraint emitted" — nullable is the safe default absent an
    // explicit `required=True`.
    if attr.options.required == Some(true) {
        format!("{} {pg_type} NOT NULL", quote_pg_ident(&attr.name))
    } else {
        format!("{} {pg_type}", quote_pg_ident(&attr.name))
    }
}

/// Map an OGAR canonical `type_name` (`"string"`, `"integer"`, …) to the
/// PostgreSQL column type [`emit_postgres_ddl`] writes for it. Lengths /
/// precision-scale are not carried by the IR, so `TEXT` / `NUMERIC` are the
/// safe unparameterized fallbacks (mirrors the ClickHouse adapter's
/// untyped-fallback discipline). Matching is case-insensitive; an unknown or
/// absent type maps to `TEXT`.
///
/// Public so a consumer can compare a lifted [`Class`] against a real
/// database schema in PostgreSQL-type space — the types this adapter would
/// emit — without restating the mapping. It accepts **OGAR** type names
/// only: a PostgreSQL spelling such as `double precision` is not an OGAR
/// name and falls through to `TEXT`. Canonicalize the database side with
/// [`canonical_pg_data_type`] instead, then compare the two results.
///
/// ```
/// use ogar_adapter_postgres_ddl::postgres_type;
/// assert_eq!(postgres_type(Some("monetary")), "NUMERIC");
/// assert_eq!(postgres_type(Some("Char")), "TEXT");
/// assert_eq!(postgres_type(None), "TEXT");
/// ```
#[must_use]
pub fn postgres_type(t: Option<&str>) -> &'static str {
    t.and_then(|name| lookup(Side::Ogar, name))
        .unwrap_or("TEXT")
}

/// Canonicalize a PostgreSQL `information_schema.columns.data_type` value into
/// the type space [`postgres_type`] returns, so a column read from a live
/// database compares directly against the type this adapter would emit for
/// an OGAR attribute.
///
/// The character types (`character varying`, `character`, `text`) all map to
/// `TEXT`: the IR carries no length, so this adapter emits `TEXT` for every
/// string type, and a length limit is a separate column
/// (`character_maximum_length`), not a type difference. The timestamp and
/// time-zone spellings map to the adapter's `TIMESTAMP`. Any other type —
/// `jsonb`, `bytea`, `timestamp with time zone`, … — is returned upper-cased
/// as itself, so it never silently equals a type the adapter emits and a
/// comparison reports it.
///
/// ```
/// use ogar_adapter_postgres_ddl::{canonical_pg_data_type, postgres_type};
/// assert_eq!(canonical_pg_data_type("double precision"), postgres_type(Some("float")));
/// assert_eq!(canonical_pg_data_type("character varying"), postgres_type(Some("char")));
/// assert_eq!(
///     canonical_pg_data_type("timestamp without time zone"),
///     postgres_type(Some("datetime"))
/// );
/// assert_eq!(canonical_pg_data_type("jsonb"), "JSONB");
/// ```
#[must_use]
pub fn canonical_pg_data_type(data_type: &str) -> String {
    lookup(Side::Pg, data_type)
        .map_or_else(|| data_type.trim().to_ascii_uppercase(), str::to_string)
}

/// The type conventions table, `data/pg_types.conf`: one `<side> <spelling>
/// <PG type>` row per tab-separated line. Adding a type is a row there, not
/// a code change.
const PG_TYPES_CONF: &str = include_str!("../data/pg_types.conf");

/// Which column of the conventions table a spelling belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// An OGAR attribute `type_name`.
    Ogar,
    /// An `information_schema.columns.data_type` value.
    Pg,
}

/// One parsed conventions row, or the reason a line is not one. Comments and
/// blank lines are `None`.
fn parse_row(line: &str) -> Option<Result<(Side, &str, &str), String>> {
    let line = line.trim_end();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut cols = line.split('\t');
    let row = match (cols.next(), cols.next(), cols.next(), cols.next()) {
        (Some("ogar"), Some(name), Some(pg), None) => Ok((Side::Ogar, name, pg)),
        (Some("pg"), Some(name), Some(pg), None) => Ok((Side::Pg, name, pg)),
        _ => Err(format!("malformed pg_types.conf row: {line:?}")),
    };
    Some(row)
}

/// Every well-formed row of [`PG_TYPES_CONF`], with spellings lower-cased.
/// A malformed row is skipped here and caught by the
/// `pg_types_conf_rows_are_all_well_formed` test.
static PG_TYPES: std::sync::LazyLock<Vec<(Side, String, &'static str)>> =
    std::sync::LazyLock::new(|| {
        PG_TYPES_CONF
            .lines()
            .filter_map(parse_row)
            .filter_map(Result::ok)
            .map(|(side, name, pg)| (side, name.to_ascii_lowercase(), pg))
            .collect()
    });

/// The PG type the conventions table gives `spelling` on `side`, matched
/// case-insensitively and ignoring surrounding whitespace.
fn lookup(side: Side, spelling: &str) -> Option<&'static str> {
    let key = spelling.trim().to_ascii_lowercase();
    PG_TYPES
        .iter()
        .find(|(s, name, _)| *s == side && *name == key)
        .map(|(_, _, pg)| *pg)
}

/// Quote a PostgreSQL identifier with double-quotes when it isn't a safe
/// bare identifier. PostgreSQL bare identifiers match
/// `[a-zA-Z_][a-zA-Z0-9_]*` (case-folded); everything else — notably
/// Odoo's dotted names like `sale.order` — needs `"..."` quoting. Same
/// discipline as `ogar-adapter-clickhouse-ddl`'s `quote_ch_ident`, adapted
/// to PostgreSQL's double-quote identifier syntax.
fn quote_pg_ident(name: &str) -> String {
    let bare = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if bare {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

// ─────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use ogar_vocab::{Attribute, Class};

    #[test]
    fn emit_minimal_class_produces_create_table() {
        let c = Class::new("users");
        let ddl = emit_postgres_ddl(&[c]);
        assert!(ddl.contains("CREATE TABLE users (\n"), "got: {ddl}");
    }

    #[test]
    fn emit_class_typed_and_nullable_columns() {
        let mut c = Class::new("notes");
        let mut subject = Attribute::new("subject");
        subject.type_name = Some("string".into());
        subject.options.required = Some(true);
        c.attributes.push(subject);
        let mut note = Attribute::new("note");
        note.type_name = Some("text".into());
        c.attributes.push(note);

        let ddl = emit_postgres_ddl(&[c]);
        assert!(ddl.contains("subject TEXT NOT NULL"), "got: {ddl}");
        // Nullable: no explicit `required=true` -> no NOT NULL suffix, and
        // no incidental match against the NOT NULL variant of the same
        // column name.
        assert!(
            ddl.contains("note TEXT") && !ddl.contains("note TEXT NOT NULL"),
            "got: {ddl}"
        );
    }

    #[test]
    fn emit_quotes_dotted_table_name() {
        let c = Class::new("sale.order");
        let ddl = emit_postgres_ddl(&[c]);
        assert!(ddl.contains("CREATE TABLE \"sale.order\" ("), "got: {ddl}");
    }

    #[test]
    fn postgres_type_is_the_type_the_ddl_writes() {
        // Every mapped name, plus the two fallbacks, must yield exactly the
        // column type emit_postgres_ddl puts on the line.
        for t in [
            Some("string"),
            Some("CHAR"),
            Some("html"),
            Some("binary"),
            Some("text"),
            Some("integer"),
            Some("int"),
            Some("bigint"),
            Some("boolean"),
            Some("bool"),
            Some("datetime"),
            Some("timestamp"),
            Some("date"),
            Some("decimal"),
            Some("monetary"),
            Some("numeric"),
            Some("float"),
            Some("double"),
            Some("real"),
            Some("json"),
            Some("many2one"),
            None,
        ] {
            let mut c = Class::new("t");
            let mut a = Attribute::new("x");
            a.type_name = t.map(Into::into);
            c.attributes.push(a);
            let ddl = emit_postgres_ddl(&[c]);
            assert!(
                ddl.contains(&format!("    x {}\n", postgres_type(t))),
                "{t:?} -> {} not in: {ddl}",
                postgres_type(t)
            );
        }
        assert_eq!(postgres_type(Some("float")), "DOUBLE PRECISION");
        assert_eq!(postgres_type(Some("many2one")), "TEXT");
    }

    #[test]
    fn pg_types_conf_rows_are_all_well_formed() {
        let bad: Vec<String> = PG_TYPES_CONF
            .lines()
            .filter_map(parse_row)
            .filter_map(Result::err)
            .collect();
        assert!(bad.is_empty(), "{bad:?}");
        // Each spelling appears once per side, so a lookup is unambiguous.
        let mut seen = std::collections::BTreeSet::new();
        for (side, name, _) in PG_TYPES.iter() {
            assert!(
                seen.insert((*side == Side::Ogar, name.clone())),
                "duplicate row: {name}"
            );
        }
        assert_eq!(PG_TYPES.len(), 41, "rows in data/pg_types.conf");
    }

    #[test]
    fn canonical_pg_data_type_meets_postgres_type_and_keeps_the_rest_distinct() {
        // Each information_schema spelling lands on the type the adapter
        // emits for the matching OGAR name.
        for (pg, ogar) in [
            ("character varying", "char"),
            ("text", "text"),
            ("integer", "integer"),
            ("bigint", "bigint"),
            ("boolean", "boolean"),
            ("timestamp without time zone", "datetime"),
            ("date", "date"),
            ("numeric", "monetary"),
            ("double precision", "float"),
            ("jsonb", "json"),
        ] {
            assert_eq!(
                canonical_pg_data_type(pg),
                postgres_type(Some(ogar)),
                "{pg}"
            );
        }
        // Types the adapter never emits stay distinct from every emitted type,
        // including the TEXT fallback — otherwise a jsonb column would compare
        // equal to a lifted string and hide the drift.
        for pg in ["bytea", "timestamp with time zone", "smallint"] {
            let c = canonical_pg_data_type(pg);
            assert_eq!(c, pg.to_ascii_uppercase());
            assert_ne!(c, "TEXT", "{pg}");
        }
    }

    #[test]
    fn emit_facet_table_has_classid_and_twelve_payload_columns() {
        let ddl = emit_facet_table_ddl("facet");
        assert!(ddl.contains("classid INTEGER NOT NULL"), "got: {ddl}");
        for i in 0..12 {
            assert!(
                ddl.contains(&format!("p{i} SMALLINT")),
                "missing p{i}: {ddl}"
            );
            assert!(
                ddl.contains(&format!("CREATE INDEX facet_p{i}_idx ON facet (p{i});")),
                "missing index for p{i}: {ddl}"
            );
        }
        assert!(
            ddl.contains("CREATE INDEX facet_classid_idx ON facet (classid);"),
            "got: {ddl}"
        );
    }

    /// Ties SPEC-7 to the SPEC-5 parity fixture: `TimesheetActivity`
    /// (`WoA/models.py:1746`, read-only source, transcribed faithfully).
    ///
    /// NOTE (Sonnet grind, SPEC-7): SPEC-5's synthetic `ModelGraph` ->
    /// `CompiledClass` lift for `TimesheetActivity` lives on a sibling
    /// worktree/branch (`claude/v3c-woa-parity`) that had not merged into
    /// this branch (`claude/v3c-postgres-ddl`, forked from `origin/main`
    /// at the PR #156 merge commit) at the time this crate was built. Per
    /// mission rule ("never invent"), this fixture is hand-transcribed
    /// directly from `WoA/models.py:1746` (read in full) rather than
    /// invented or borrowed from an unmerged branch, and is a local
    /// stand-in for SPEC-5's real lift output. It exercises the same
    /// column set: `id` (PK, omitted here — the lift's ID handling is
    /// SPEC-5's concern), `timesheet_id` deduped as an FK upstream
    /// (omitted, matching the lift's FK-dedup contract), `beschreibung`
    /// (`String(500)`, `nullable=False`), `created_at` (`DateTime`, no
    /// explicit `nullable=False` -> nullable).
    #[test]
    fn woa_timesheet_activity_ddl_roundtrips_field_set() {
        let mut c = Class::new("TimesheetActivity");
        let mut beschreibung = Attribute::new("beschreibung");
        beschreibung.type_name = Some("string".into());
        beschreibung.options.required = Some(true);
        c.attributes.push(beschreibung);
        let mut created_at = Attribute::new("created_at");
        created_at.type_name = Some("datetime".into());
        c.attributes.push(created_at);

        let ddl = emit_postgres_ddl(&[c]);
        assert!(ddl.contains("beschreibung TEXT NOT NULL"), "got: {ddl}");
        assert!(ddl.contains("created_at TIMESTAMP"), "got: {ddl}");
        assert!(!ddl.contains("created_at TIMESTAMP NOT NULL"), "got: {ddl}");
        assert!(
            !ddl.contains("timesheet_id"),
            "FK must be deduped upstream: {ddl}"
        );
    }
}
