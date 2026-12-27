# Shared DO design: ON / WHEN / DO on DT64 `MethodBinding`

Status: design plus the first code that carries it
(`ogar_vocab::effect_class`, `ogar_action_handler::dt64::Registered::effect`).
Shared by OGAR, odoo-rs, zammad-rs and HIRO. Nothing here mints a classid, a
polyfill word or a lens.

DT64 (lance-graph `lance-graph-dt64`) binds, per classid, ordered
`MethodBinding`s: identity, WHEN (a `Guard` over the population), reads, and DO
(an ordered list of `Effect`s, each a polyfill word over fields). ON is the
population: the records of the class in the left half of the classid, which can
be narrowed further (HIRO's `ModelFilter`). It is never the trigger. The
trigger is always WHEN (owner, 2026-12-26, EXO-336); "one of these fields
changed" has no word in a `Guard` and is carried on
`ogar_action_handler::dt64::Registered::after`. The Frozen polyfill lens is `0xFFFF::0xF000`
(`POLYFILL_LENS`, 17 words: `IntAdd` ... `KEY_RUNS`, `lance-graph-r2il/src/polyfill.rs`).
Every word is a fold over a selection; none writes a record, orders a lifecycle
step, or commits a transaction. The design below keeps that true.

## 1. The decision

| Behaviour | Form |
|---|---|
| Queries and derived values (Rails scopes, Odoo `_compute_`, HIRO read-only conditions) | DT64 `MethodBinding` with F000 effects (lens `0xFFFF::0xF000`); the result is the target of the last effect |
| Writes, lifecycle steps, transactions, external calls (all 50 registered OGAR capabilities, Odoo button actions, Rails callbacks, HIRO `ActionHandler` calls) | NEVER F000. Classified by one shared `EffectClass` and handed to the gate (`commit_via`) as an `ActionInvocation` |
| Field mapping between apps | lance-graph #2116 VRL recipe aliases, bound through `LaneBinding::borrow_all` (#1988). Read-only; refuses computation |

The rule, from zammad-rs (`crates/rails-f000/src/effects.rs:3-9`):

> An F000 word is a fold over a population. It never authorizes a write, an
> ordered lifecycle step, or a commit-stage effect.

## 2. The zammad-rs precedent

All paths are in zammad-rs, `crates/rails-f000/src/`.

- `effects.rs:16-26`: `EffectClass { FrameworkGenerated, PurePredicateCondition,
  FieldTransform, Validation, LifecycleWrite, TransactionEffect, ExternalHost,
  Unresolved }`. The same eight are in `ogar_vocab::effect_class::EffectClass`.
- `effects.rs:8-9`: "There is deliberately no function here (or anywhere in
  this crate) that turns a callback into a `MethodBinding`." Callbacks produce
  a refusal or a deferral, never an effect.
- `effects.rs:61-88` (`classify_callback`): every class is answered with a
  `Verdict::Refuse(EffectBoundary)` or a `Verdict::Defer`, with these reasons:
  `TransactionEffect` "runs after the transaction, ordered by it";
  `FrameworkGenerated` "ordered by the save pipeline, per record"; `Validation`
  "adds errors to one record in chain order"; `FieldTransform` "writes a field
  of the record being saved; a fold never writes"; `LifecycleWrite` "writes
  during an ordered lifecycle step; a fold never writes"; `ExternalHost` "body
  is host-bound, outside what the lens can address";
  `PurePredicateCondition` deferred as "per-record scalar, not a population
  fold"; `Unresolved` deferred.
- `effects.rs:90-114` (`classify_class`): the phase and the kind of body
  decide the class. `after_commit` / `after_rollback` are `TransactionEffect`
  before anything else; a lowered body that writes is `FieldTransform` in a
  `before_*` / `after_initialize` phase and `LifecycleWrite` otherwise; a lowered
  body that writes nothing is `Validation` in a validate phase and otherwise
  `Unresolved`.
- `effects.rs:116-125` (`classify_condition`): a `builtin:` condition is
  `PurePredicateCondition`; anything else `Unresolved`; both deferred.
- `transpose.rs:70-98`: `Verdict` is `Alias | Compose | Learned | Residual |
  Refuse | Defer`; only `Alias` and `Compose` admit (`admits()`, 84-86), and
  `Transposed::binding` returns `None` for any other (126-143). Scopes are the
  F000 path: `where` / `where.not` over required boolean or integer columns of
  one class, ended by `count` or `exists?`, become `IntEqual` / `IntNot` /
  `IntAnd` words ending in `PopCount` / `ANY` (`transpose.rs:779-797`), with
  the result field the target of the last effect.
- `exec.rs:90-109` (`Engine::register`): registers methods through the DT64
  `BindStore`; the result field of a method is the target of its last effect
  (`exec.rs:97-100`).

OGAR's `EffectClass` therefore adds nothing to the semantics. It states them in
the vocabulary crate (no lance dependency) so that an `ActionDef` can be
classified without zammad-rs, and so that odoo-rs and HIRO use the same answer.

## 3. How each project maps onto the design

### OGAR

- All 50 capabilities register (ocr 14, geo 6, healthcare 20, document 3, erp 7;
  #385 `register_domain_table`). Each is a `kausal: External` def with no
  `writes`, `calls`, `raises` or `on_enter`, and no `reads` of a stored field.
  Each registers with empty `effects` and a `Registered { id, class, on, arm,
  behaviour, capability, identity, params, results, effect }` row. `capability`
  is the name a `commit_via` bridge dispatches on to a `CapabilityExecutor`.
  `params` and `results` are the def's call signature (section 9, item 3).
- `effect` is `ogar_vocab::effect_class::classify(def)`. Distribution over
  OGAR's 50 `ActionDef`s: all 50 are `ExternalHost`. The 17 ocr and document
  defs were `LifecycleWrite` while their output names sat in `writes`; those
  names are call results, now `ActionDef::results`, so they classify with the
  name-only tables. Nothing is F000-admissible and nothing is `Unresolved`.
- Several of the 50 are reads in fact (`get_*`, `list_*`, `locate_*`,
  `polyline_length`). The def does not say so, so none is admitted as an F000
  query: classifying from evidence means a read is not promoted on its name.
- Invariant (checked in `tests/dt64_methods.rs`): a method whose class is not
  F000-admissible has empty `effects`.

### zammad-rs

The reference implementation. Scopes become F000 `MethodBinding`s
(`Transposed::binding`); callbacks are classified (`classify_callback`) and
refused or deferred; the generated Zammad slice runs callbacks on
`rails-polyfill`, not DT64 (`zammad_map`: no DT64 type in `zammad-generated`).
The migration is to import the shared `EffectClass` instead of the local enum
and keep `Verdict` where it is.

### odoo-rs

- Derived values: `_compute_*` methods (`KausalSpec::Depends`) are the F000
  candidates (WHEN = a change of the `depends` paths; the fold, if it is one, is the
  derived value). Whether a given `_compute_` is a population fold needs its
  lowered body, which odoo-rs does not have (see blockers). Until then a
  `Depends` def with no `writes` is `Unresolved`, and one with `writes` is
  `FieldTransform`: both require the gate.
- Constraints: `@api.constrains` (`KausalSpec::Constrains`) is `Validation`.
- Button actions (`action_*`, `button_*`) and server actions are
  `LifecycleWrite` / `TransactionEffect`, through the gate.
- Field mapping to other apps (Odoo field to the canonical field) is the VRL
  recipe path, not DO.

### HIRO

- `ActionHandler` calls (HIRO capabilities executed through
  `CapabilityExecutor`, the OGAR-native runtime in `ogar-action-handler`) are
  external calls: gate, never F000. The `ActionDef` lift is documented in
  `docs/HIRO-DO-ARM-LIFT.md`.
- A HIRO `ModelFilter` is ON: it narrows the population a capability applies
  on. arago's own handler configurations say so
  ([arago/ActionHandlers](https://github.com/arago/ActionHandlers), read
  2026-12-26): it stands under `Applicability`, never under `Capability`, and
  selects nodes (`NodeType` = `Machine`, for the WMI handler also
  `MachineClass` = `Windows`). Neither configuration names a trigger. What
  calls a capability is a KnowledgeItem's `<Action>`, and what starts the
  KnowledgeItem is its issue condition (OGIT `AutomationIssue`): that is WHEN.
- DT64 has one place for a condition over values, `MethodBinding::when`, so a
  filter lifted as a `StateGuard` is stored there although it says ON. A place
  of its own for the narrowing is lance-graph's to add (EXO-336).
  `dt64::when_of` ports a
  `StateGuard` over decimal-literal values as a Kleene `SetExpr`; see the
  validity-plane blocker for what that does and does not give.

## 4. Boundaries

- Field mapping (lance-graph #2116, VRL recipe aliases through
  `LaneBinding::borrow_all`, #1988) is ON + WHEN: it names which field of one
  app is which field of another, reads lanes, and refuses computation.
  Read-only.
- DO adds exactly two things beyond a mapping: computed assignments (an
  ordered list of F000 `Effect`s, each a fold word writing a result lane of the
  method, validated by DT64's dataflow check: a step reads only what the method
  declares or an earlier step wrote, `Refusal::UndeclaredRead`) and calls. Calls
  are never in the binding; they leave only through the gate as an
  `ActionInvocation` (`ActionDef` -> `ActionInvocation`, `ActionState` Pending
  -> Committed / Failed).
- "Computed assignment" means a derived value in a lane of the method's own
  result. It is not a write to the record: persisting the value is a
  `commit_via` step.
- `requires_gate` fails closed: `Unresolved` requires the gate, exactly as a
  write does. Only `PurePredicateCondition` may carry F000, and even it is only
  a necessary condition (zammad-rs defers it as a per-record scalar; admission
  needs a `Verdict::Alias` / `Compose` of the lowered body).
- `FieldTransform` is not admissible. In zammad-rs it is a refusal
  (`effects.rs:78`). A pure `_compute_` fold is a derived value on its own
  lowering path; it is not admitted by classifying its assigning method as a
  field transform. This is a conscious reading of zammad-rs; it is the open
  point to confirm for odoo-rs (section 5).

### The classification rule (`ogar_vocab::effect_class::classify`)

Only what an `ActionDef` carries is read. First match wins:

1. `on_enter` set, or a `LifecycleTrigger` of `after_commit` /
   `after_rollback`: `TransactionEffect`. `default_temporal == OnCommit` is
   not evidence: `ogar-vocab` defines it as covering Odoo `@api.depends` too,
   and odoo-rs sets it on every `_compute_` (`ogar_actions.rs:101`), so it
   would class every derived value as commit-stage (zammad-rs session,
   EXO-293). An Odoo compute with no declared writes is `Unresolved`.
2. `kausal` is `Constrains`: `Validation`.
3. `writes` or `calls` non-empty (`calls` is, by its doc, "lifecycle-mutator
   dispatch"): `FieldTransform` when the trigger is record-local (`Depends`,
   `Onchange`, `before_*`, `after_initialize`), else `LifecycleWrite`.
   Reading a non-empty `calls` as a write fails closed but overstates the
   evidence (zammad-rs session, EXO-293): zammad-rs has no `calls` analogue and
   checks for `.set(` in the lowered body instead.
4. A `LifecycleTrigger` of `validate` / `*validation`: `Validation`.
5. `kausal` is `External` with nothing else: `ExternalHost`.
6. Otherwise `Unresolved`.

Never returned: `PurePredicateCondition` (it classifies an `if:` / `unless:`
condition; no `ActionDef` field carries one) and `FrameworkGenerated` (no
marker that the framework generated the callback). `raises` alone and
`ModalSpec::Atomic` are not evidence of a class.

## 5. Blockers

1. Three-valued WHEN: blocked on lance-graph's validity-plane decision
   (P-EXO-10, "decision B"). Lanes are dense `i32` with no validity bits, so
   SQL `=` / `!=` on a NULL-able column cannot be stated (zammad-rs refuses it
   as `NullableComparison`, `transpose.rs:624-626`; `prepare` refuses a
   three-valued binding, `polyfill.rs` module doc). OGAR's `method_of` sets
   `truth: ThreeValued` exactly when a guard is Kleene; no Kleene guard can
   execute until that decision lands.
2. Call-parameter channel (resolved for registration, open for invocation):
   the 17 ocr and document `ActionDef`s were refused as `UnknownField(Reads,
   ...)` because a call parameter such as `grey_line` is not a field of the
   class. Call parameters are now declared on the `ActionDef`
   (`ActionDef::params`, typed with a mandatory flag, and `ActionDef::results`),
   `reads` / `writes` keep stored fields only, and all 17 register; the list is
   exposed on `Registered`. DT64 still has no channel to carry a parameter in an
   invocation; the invocation contract on the lance-graph side is where that
   would land. `ogar_from_schema::do_arm::ActionParam` (schema-lifted
   capabilities) stays a separate type from `ogar_vocab::CallParam` (the crates
   depend one way).
3. odoo-rs findings (read-only census of odoo-rs at its HEAD `0e4456c`):
   - No `writes` anywhere: no production code assigns `reads`, `writes`,
     `calls`, `body_source` or `on_enter` on an `ActionDef`
     (`ogar_actions.rs:77-80` is the only construction); the measured
     body-level writes are none, so every Odoo def classifies as
     `Unresolved` or by trigger alone.
   - No production DT64 registration: `BindStore`, `MethodBinding`,
     `AlgebraRef`, `declare_algebra` do not occur; the ON x WHEN x DO cube in
     `tests/common/cube.rs` is a lab-local `Vec<Row>` log.
   - `base.automation` is not harvested: no `base.automation` record, no
     `ir.cron`, and the one `ir.actions.server` record
     (`data/nav/account_account_views.xml:193-204`) is read by no code.
     Form-view button names (`button_draft`, `button_cancel`, ...) occur in
     the view XML and in neither corpus, and no code links a button to a
     method.
4. The registered capabilities declare outputs only in the ocr and document tables (`results`), and their executors
   (`osm-soa-bake`, `medcare-rs`, `erp-ledger`) are not in OGAR or
   rs-graph-llm: the hand-off row is a dispatch key, not a tested path.

## 6. Allocation rule

No allocation on the accepting path. Where a hot path must hold a bounded
number of items it holds them in a fixed array, as
`quack-boundary-lab::admitted` does (#2045). This crate's part is already
that: `classify` is a pure function of `&ActionDef` returning a `Copy` enum,
and `EffectClass::ALL` is a fixed `[EffectClass; 8]`. Registration
(`register_domain_table`) allocates, and is cold by design; the DT64 hot
paths (`prepare_native` / `run_native`) allocate nothing after `prepare`
(zammad-rs `exec.rs:187`, "Allocates nothing; reads only the lanes").

## 7. Execution shape for VRL and DO folds (polyfill only)

Every WHEN recipe and every F000 DO fold runs in one shape, through one path.
What #2116's probe already does is checked against `crates/vrl-recipe-probe/src/lib.rs`
on the lance-graph branch `vrl-recipe`.

| Property | Rule | Status in #2116 |
|---|---|---|
| Zero copy | Lanes are borrowed through one `LaneBinding::borrow_all` check, never copied; a row value is read in place | Done (`lib.rs:294-325`, `Rows::get` `:505`) |
| SIMD stride | All computation is mask-risc on `ndarray::simd`, tile by tile (`TILE_WORDS = 256`, measured; strided kernels exist) | Done, inherited from mask-risc (`exec.rs:101-116`, `:524-543`) |
| Late materialisation | Folds (`Count`, `Sum`) build no row; rows are a positional sink (kept mask, then a `u32` position table) built only on demand | Done (`lib.rs:404-432`) |
| No allocation on the accepting path | Section 6 | Done at #2116 head `16091fbe9`: a fixed `[LaneRef; 16]` (`MAX_READS`), a program prepared once per row count, `run_into` over caller-owned scratch and output; measured 0 bytes and 0 calls at 64 to 65,536 rows |
| Polyfill only | Computation never leaves the SIMD polyfill (`ndarray::simd`, through mask-risc); no intrinsics, kernel or `dt64::vrl` module of its own. The execution path is the consumer's own prepared mask-risc program. The `F000` words are the inspectable vocabulary of the same recipe, checked by a parity test through `lance-graph-r2il` `run`, not the hot path: r2il's own doc says so (`binding.rs:6-10`, D-DYNBAG §20), and `FoldDialect` builds its `Vec<MaskOp>` while running, which would break the allocation rule | SIMD: done. r2il parity test: proposed by the #2116 session (EXO-290). Making r2il the execution path would reverse §20 and is not proposed |
| Work stealing | If added, it belongs to the one shared path at the tile level (tiles are independent: `Count` / `Sum` add up, `Keep` writes separate mask words), never to VRL. Threshold measured first; bit-for-bit parity with the serial run; a fixed scratch per worker | Open: `execute_into` is serial. Asked on EXO-290 |

Strided records: mask-risc reaches records in place through `LaneRef::Strided`
with `u32` predicates only (`EqU32Strided`, `NeU32Strided`); there is no
strided `i32` compare. A WHEN over 512-byte records read in place would need
one, in mask-risc and `ndarray` first. With dense lanes, as today, there is no
gap.

VRL stays read-only for good. DO adds computed values only as F000 folds and
calls only through the gate; no DO effect type is added to VRL.

## 8. Board

- OGAR design issue: EXO-289 (P-EXO-13), related to EXO-245.
- lance-graph asks (P-EXO-10): EXO-290 (r2il parity test for the VRL recipe,
  parallel tiles in mask-risc), EXO-291 (is `commit_via` + `ActionInvocation` the only carrier for
  calls; call parameters; effect class on the binding), EXO-292 (R7: Quack
  `Draft` ranges and grouped folds).
- Decision B (validity plane) is posted by the #2116 session.

## 9. `ActionDef` stays (ruling, 2026-11-19)

**Ruling.** `ActionDef` is kept in OGAR as a layer of its own. Registering every
behaviour as a method at `class :: F###` (section 1, OGAR #394) does not replace
it. The method is what an `ActionDef` registers as; the `ActionDef` is the
declaration it was registered from.

**Why.** Two layers, both polyfill:

| layer | what it is | where it lives |
|---|---|---|
| lower: the HIRO polyfill | what HIRO's handler does for one request: claim the id, ack, bind, run, resend the result, deadline | `ogar-action-handler`: `wire`, `submit_state`, `session`; the method at `class :: F###` |
| upper: `ActionDef` | the declaration of the behaviour as an actor or agent would hold it: identity, subject, temporal and modal defaults, causal precondition, effect facts | `ogar-vocab` |

Keeping the upper layer lets HIRO's behaviour itself be modelled later as
polyfill, on top of the lower one, instead of being fixed in handler code: an
actor or agent that decides, retries or recalls (see section 10 and
`ARAGO-ACTIONHANDLER-PARITY.md` section 9) needs a declaration to reason over,
and a registered method is too small for that. A method carries a guard, an
effect and a field basis; it does not carry who acts by default, when, in what
mode, or why.

**What follows.**

1. Do not delete or hollow out `ActionDef` fields because DT64 does not consume
   them. A field with no reader in the converter is not dead; it belongs to the
   upper layer.
2. The converter stays one-way and lossy on purpose: `ActionDef` -> method.
   Nothing reads a method back into an `ActionDef`.
3. Blocker 2 in section 5 (the 17 defs refused for call parameters) is resolved
   in this direction: call parameters are declared on the `ActionDef`
   (`params`, `results`), not added to the class as fields. The method registers
   with class fields only; the parameter list stays with the declaration and is
   exposed on `Registered` until the invocation contract on the lance-graph side
   can carry it. A guard over a call parameter is refused by name
   (`ConvertRefusal::CallParameterInGuard`): a guard is over stored fields only.
4. Consumers register through the `ActionDef` tables (`register_domain_table`,
   `register_domain_table_for`), not by writing `MethodBinding`s directly, so
   the upper layer stays complete.

**Not decided.** What the actor or agent layer looks like, and which of
`ActionDef`'s fields it reads first. This section only keeps the door open.

### 9a. HIRO's ActionHandler is this layer (owner, 2026-11-19)

**Ruling.** HIRO's ActionHandler is the `ActionDef` layer in OGAR: a polyfill
over the class methods, on Bardioc's HIRO class view. It is not the route.

| HIRO | Here |
|---|---|
| ActionHandler (what provides applicability and capability) | the class `action_handler` (`0x0C07`, HIRO domain `0x0C`) in Bardioc's class view, with its `ActionDef`s |
| ActionCapability | one `ActionDef` on that class, registering as a method `0x0C07 :: F###` |
| ActionApplicability | the ON: the population a capability applies on, a class and what its filter leaves of it |
| a running handler instance | the Actor: the route |

This corrects an earlier reading in the proposal and in the listings, which
mapped the ActionHandler as a whole to the Actor. Only the instance is routing.

**What exists.** `action_handler` is minted in `ogar-vocab` (`0x0C07`).
Bardioc-rs `bardioc-do-arm` builds the `ActionDef` set from OGIT's Automation
schema plus a handler's `GET /capabilities` and resolves each class through the
ontology cache.

**What does not, and needs a decision.** In `bardioc-do-arm` a capability is
still addressed by `(class, ordinal)`, its position within the class, which
shifts when a capability is added. It is not yet registered as a method with a
ledger arm. A handler's capabilities arrive at run time, so the arm ledger
needs a rule for them: who assigns a number in the consumer range
(`0xF800..=0xFFFF`) to a capability name that first appears in a registration,
and where that assignment is kept so that it never changes. Not built.

## 10. The actor layer has no mailboxes; time is versioning (ruling, 2026-11-19)

**Rulings (owner).**

1. No actual mailboxes. The actor or agent layer above `ActionDef` does not
   hold a queue per target.
2. Time is modelled by versioning, through thought git (lance-graph).
3. lance-context is the intended place for receipts and for ablation and
   intervention, as polyfill.
4. A use this is wanted for: learning from interference between ticket actions.

Where this document or `ARAGO-ACTIONHANDLER-PARITY.md` section 9 says "queue",
read it through the table below.

**The mapping (author's proposal from those rulings, not built).** An
invocation is a thought: it reads a sealed base version and either lands as the
next version or does not land.

| need | with thought git |
|---|---|
| order of actions on one ticket | the version each lands in |
| two actions on one ticket at once | both are open thoughts; several land together as one version per cycle. Different values for one cell in one version store nothing and are recorded as a divergence |
| the same request delivered twice | landing the same thought twice leaves the version unchanged |
| recall (EXO-349) | the thought does not land: only `Commit` lands; `Plan`, `Prune` or a veto leave the version count unchanged |
| undo after it ran | a new thought, a new version (a compensating action) |
| retry | replay from the receipt; replay refuses if the base, the seed or the sources changed |
| episode record | the receipt, plus the commit witness of the version it landed in |
| feedback | `log`, `diff`, `blame` over versions |

**Ticket interference learning.** Interference between two actions on one
ticket is what a divergence records.

- Detect: the divergence record itself. A queue would hide it by picking an order.
- Learn: a divergence with the receipts of both actions is a labelled example
  of two behaviours colliding on a class under given conditions.
- Attribute: ablation, i.e. replay from the receipt with one action removed,
  and compare.
- Act: a guard on the method, a re-ordering, or a recall of an open thought now
  known to collide.

**Caveats.**

1. Thought git is lab only (`lance-graph/crates/thought-git-probe`). The slot
   pool (D-TGB-1) and the receipt (D-TGB-4) are built. Landing (D-TGB-3), the
   `checkout` / `log` / `diff` / `blame` folds (D-TGB-5) and the driver API
   (D-TGB-7) are specified and not built; nothing is wired to Lance storage.
2. An external effect cannot be un-landed. A command on a host is not a cell
   write. The rule would have to be: an `ExternalHost` or `LifecycleWrite`
   effect fires only after its thought commits, and its result lands as a later
   thought.
3. Interference is visible only on cells both actions write. Two actions that
   collide through an outside system leave no divergence unless their effects
   are landed as cells.
4. The slot pool holds 64 open thoughts and squashes or evicts under pressure.
   A long-open invocation needs a rule that it is not dropped silently.
5. Receipts must be immutable. In lance-context this depends on the store:
   `GenericStore::add` checks no uniqueness and reads newest-wins per id, so a
   repeated id replaces the earlier record (EXO-300); `ContextStore` rejects a
   duplicate id on `add`, and its upsert appends and marks the old row
   superseded. Neither has a seal or a witness. Not admitted for persisting
   episodes yet.
6. The HIRO wire still needs `session`: ack and result resend are transport
   behaviour towards the engine and stay at the edge.
7. A deadline is wall-clock, not a version. The caller still supplies the clock.

**What the existing plans say (read 2026-11-19; lance-graph `053fab405`,
lance-context `c9a638b`).** No plan exists, in either repository, to refactor
lance-context for receipts, ablation or intervention, and nothing is wired:
no lance-graph crate depends on lance-context. The nearest lance-context
refactor is `docs/src/design/auto-dream.md`, a draft for memory consolidation.

| topic | finding | source |
|---|---|---|
| what a receipt is | a replay recipe: base (dataset, branch, version), program and version, inputs, seed, config, slot, a fold over the values read, a fold over the writes, outcome. It stores witnesses, not values; replay recomputes and compares | `thought-git-probe/src/receipt.rs` |
| where receipts go | a separate table keyed by (dataset, data version, thought id), so the data table does not depend on the metadata schema | `thought-git-api-v1.md`, `thought-git-basics-v1.md` |
| lance-context today | none of the receipt fields exist. Its own "receipt" is an ingest acknowledgement, stated as not proof of commit. `GenericStore` with a caller schema is the right shape for a receipt table but lacks write-once and a witness check | `lance-context-core`, `lance-context-wal/README.md` |
| who owns intervention | lance-graph: `lance-graph-planner/src/pearl.rs` (association, intervention, counterfactual, confounder check) and `chain_counterfactual.rs` (single-cut replay) | source |
| ablation | a research RFC, explicitly not shipped: worlds W0 against a detached world, a structural `do` needs a causal model before any causal claim | `inverted-temporal-ablation-reasoner-oracles-v1.md` |
| lance-context compare | `AbReport` compares two dataset versions on retrieval metrics only; it is not a harness for reasoning or actions | `lance-context` `eval.rs` |
| interference between actions | no plan defines an oracle for it | (none found) |

**Conflicts between those plans and rulings 2 and 3 above.** Each needs a
decision before anything is built.

1. *Polyfill rule.* Thought git runs only on the polyfill stack and excludes
   DataFusion and MemWAL's DataFusion scanner ("Polyfill, niemals legacy",
   2026-10-20). `GenericStore` imports DataFusion and uses MemWAL. So
   lance-context can sit beside the execution path as a store, not inside it.
2. *Two write-ahead logs.* The plans warn against two logs under one commit.
   lance-context runs its own.
3. *No new store.* The interventional-faithfulness plan and the lifecycle
   contract both put "a new store" out of scope. A receipt store in
   lance-context lifts that and should be decided as such.
4. *Identity.* Thought ids must never be reused (blocked on EXO-148);
   `GenericStore` allows overwrite.
5. *Branches.* Thought-git branches are resident and cost no Lance call; a
   Lance branch per thought is called too heavy. The earlier proposal of a
   Lance branch per intervention (bardioc listing r12, item 94) conflicts.
6. *Receipts of what did not land.* Receipts are kept at `Commit`. A recalled
   or pruned invocation is exactly what interference learning wants to see, and
   where its receipt lives is undecided in the plans.
7. *Retention.* Replay needs the base version still present; Lance cleanup
   removes untagged old versions.
8. *The word.* "Receipt" means an ingest acknowledgement in lance-context and
   a replay recipe in thought git.

Consistent with ruling 1: the same thought-git plan retires the mailbox readers
(`MailboxSoA::apply_edges`) and the kanban actor.

**Not read.** About 100 further lance-graph plans matched by keyword
(including `wal-shootout-v1.md`, `counterfactual-rung3-closure-v1.md`,
`d-rft-relalg-thought-git-frontier-v1.md`) and most of lance-context's
annotation and WAL design notes; lance-context's tag, branch and retention
behaviour was not checked.
