use cel_conformance::runner::{run_corpus, CaseRunStatus, NativeCelExecutor};
use cel_conformance::{load_corpus, load_manifest, workspace_root};

#[test]
fn native_runner_passes_promoted_core_expression_slice() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let manifest = load_manifest(&root).expect("manifest loads");

    let report =
        run_corpus(&corpus, &manifest, &NativeCelExecutor::new()).expect("runner dispatches");

    assert!(
        !report.has_unexpected_results(),
        "unexpected conformance results: {:?}",
        report
            .cases
            .iter()
            .filter(|(_, status)| matches!(
                status,
                CaseRunStatus::UnexpectedPass | CaseRunStatus::UnexpectedFailure(_)
            ))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        report
            .cases
            .values()
            .filter(|status| matches!(status, CaseRunStatus::Passed))
            .count(),
        679
    );

    for case_id in [
        "lists/size/list_empty",
        "lists/size/list",
        "lists/size/map_empty",
        "lists/size/map",
    ] {
        assert_eq!(
            report.cases.get(case_id),
            Some(&CaseRunStatus::Passed),
            "{case_id} should remain promoted and passing"
        );
    }
}
