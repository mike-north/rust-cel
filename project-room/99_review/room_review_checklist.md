# Room Review Checklist

Use this checklist to decide whether the project room is clean enough to draft
the implementation roadmap, conformance gap analysis, testing plan, and
architecture plan.

## Required Review Decisions

| Decision | Current room recommendation | Accept? | Notes |
|---|---|---|---|
| Source hierarchy | Treat `/Users/mnorth/Development/cel-spec` as authoritative over all implementations. |  | User said `cel-spec` matters most; vendored rust-cel pin matches commit `40e3bde`. |
| Reference implementation priority | Use `cel-go` as primary API/lifecycle reference, `cel-cpp` as primary performance architecture reference, and `cel-java` as a capability cross-check. |  | This keeps semantics spec-first while borrowing implementation lessons carefully. |
| Project-room source policy | Keep room pointer-only; do not copy source trees into `00_originals`. |  | `00_originals/README.md` documents this intentional deviation from the generic prompt. |
| Current status baseline | Use `2802 pass / 0 unsupported / 0 xfail`, plus one zero-case upstream file and zero duplicate canonical mined cases, from the current audit as the roadmap baseline. |  | `cargo run -p xtask -- conformance-audit` is clean. |
| Stale README handling | Treat current source and conformance audit as current; treat README wording about parser/evaluator not existing as stale. |  | This can become a later docs cleanup, not a blocker for the roadmap. |
| Performance plan priority | Keep the archived Rust benchmark baseline current, use the local threshold checker for benchmark review, and wire threshold enforcement into CI before major evaluator rewrites. |  | Current tree now has an initial Criterion harness, an accepted local baseline, `xtask performance-threshold-check`, and broader reference benchmark surfaces to mine. |
| Slice policy | Continue small conformance-promoting slices with spec-derived tests first and per-case runner assertions. |  | Matches current repo workflow and avoids broad unverifiable changes. |

## Artifact Presence

| Artifact | Path | Status |
|---|---|---|
| Pointer policy note | `project-room/00_originals/README.md` | Present |
| Complete source path index | `project-room/02_inventory/full_file_index.tsv` | Present, 3216 indexed source paths plus header |
| Curated source inventory | `project-room/02_inventory/source_inventory.md` | Present |
| Source summaries | `project-room/03_source_summaries/*.md` | Present, 6 summaries |
| Working brief | `project-room/04_working_brief/working_brief.md` | Present |
| Duplicate/version log | `project-room/99_review/duplicate_log.md` | Present |
| Conflict log | `project-room/99_review/conflict_log.md` | Present |
| Missing-context log | `project-room/99_review/missing_context.md` | Present |
| Manifest gap inputs | `project-room/02_inventory/conformance_gap_inputs.md` and adjacent TSV files | Present |
| Unsupported-case probe | `project-room/02_inventory/unsupported_probe_summary.md` and adjacent TSV files | Present |
| Promotion candidate grouping | `project-room/02_inventory/promotion_candidate_slices.md` and `promotion_candidate_section_counts.tsv` | Present |
| Capability envelope matrix | `project-room/02_inventory/capability_envelope_inputs.md` | Present |
| First promotion candidate case pack | `project-room/02_inventory/first_candidate_comparisons_bound_case_pack.md` | Present |
| Room consistency audit | `project-room/99_review/room_consistency_audit.md` | Present |
| Ready-for-review marker | `project-room/99_review/room_ready_for_review.md` | Present |

## Drafting Gate

The room is clean when the decisions above are accepted or corrected. After
that, the next output should be the final planning package:

1. Conformance gap analysis.
2. Implementation roadmap.
3. Testing plan including performance testing.
4. Rust-idiomatic architecture plan.

Until then, drafting remains intentionally paused.
