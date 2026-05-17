use cel_conformance::{audit_workspace, load_corpus, load_manifest, workspace_root};

#[test]
fn manifest_loads_all_upstream_cases() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let manifest = load_manifest(&root).expect("manifest loads");

    assert!(
        corpus.test_files.len() >= 30,
        "expected the complete cel-spec simple corpus"
    );
    assert!(
        corpus.case_ids().count() > 700,
        "expected hundreds of upstream conformance cases"
    );

    let audit = audit_workspace(&root).expect("audit runs");
    assert!(
        audit.missing_manifest_entries.is_empty(),
        "manifest is missing entries: {:?}",
        audit.missing_manifest_entries
    );
    assert!(
        audit.stale_manifest_entries.is_empty(),
        "manifest contains stale entries: {:?}",
        audit.stale_manifest_entries
    );
    assert_eq!(corpus.case_ids().count(), manifest.entries.len());
}

#[test]
fn manifest_entries_are_reasoned_and_sourced() {
    let root = workspace_root();
    let manifest = load_manifest(&root).expect("manifest loads");

    for entry in &manifest.entries {
        assert!(!entry.id.trim().is_empty(), "entry id is required");
        assert!(
            !entry.source.trim().is_empty(),
            "{} must point at its upstream source file",
            entry.id
        );
        assert!(
            !entry.reason.trim().is_empty(),
            "{} must explain its current status",
            entry.id
        );
        assert!(
            !entry.features.is_empty(),
            "{} must declare at least one feature gate",
            entry.id
        );
    }
}
