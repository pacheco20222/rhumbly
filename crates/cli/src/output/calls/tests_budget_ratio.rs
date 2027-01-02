use super::{
    budget::{make_caller_def, make_def, make_site, make_target, printed_body_bytes},
    render_candidates, report, request,
};
use crate::output::OutputFormat;
use rhumbly_core::Certainty;
use rhumbly_search::{
    BudgetFormat,
    calls::{
        CallQuery, CallResults, CallerGroup, CallerLink, CompactCallersBudget, DefinitionCount,
        definition_cost,
    },
};

#[test]
fn fifty_call_report_charge_is_at_most_twice_printed_bytes() {
    let root = make_def(0, false);
    for snippet in [false, true] {
        let mut groups = Vec::new();
        let mut budget = CompactCallersBudget::new(std::slice::from_ref(&root), 1, false, snippet);
        let mut charged = definition_cost(BudgetFormat::Compact, &root);
        for call_idx in 0..50usize {
            let file_idx = call_idx % 24;
            let path =
                format!("src/domain/inventory/handlers/warehouse_stock_handler_{file_idx:02}.rs");
            let caller = make_caller_def(&path, "Handler.handle", file_idx as u64);
            let s = make_site(
                &path,
                "post",
                (10 + call_idx as u64, 9, call_idx as u64 * 20),
                Some("Handler.handle"),
                Certainty::Explicit,
                "        stock.post();",
            );
            let evidence_kind = if call_idx == 49 { 1 } else { 0 };
            let link = CallerLink {
                site: s,
                target: make_target(root.clone(), evidence_kind),
                ambiguity: DefinitionCount {
                    count: 1,
                    at_least: false,
                },
                other_targets: Vec::new(),
                depth: 1,
            };
            charged += budget.cost(&link, Some(&caller));
            budget.record(&link, Some(&caller));
            groups.push(CallerGroup {
                caller: Some(caller),
                links: vec![link],
            });
        }
        let mut req = request(CallQuery::Callers { depth: 1 });
        req.snippet = snippet;
        let rep = report(vec![root.clone()], CallResults::Callers(groups));
        let compact = render_candidates(OutputFormat::Compact, &req, &rep, false);
        let printed = printed_body_bytes(&compact);
        assert!(
            printed <= charged,
            "snippet={snippet}: printed {printed} > charged {charged}"
        );
        assert!(
            charged <= 2 * printed,
            "snippet={snippet}: charged {charged} > 2 * printed ({printed})"
        );
    }
}

#[test]
fn sixty_name_only_calls_across_four_definitions_charge_at_most_twice_printed() {
    let roots: Vec<_> = (0..4).map(|i| make_def(i, false)).collect();
    let mut budget = CompactCallersBudget::new(&roots, 1, false, false);
    let mut charged: usize = roots
        .iter()
        .map(|r| definition_cost(BudgetFormat::Compact, r))
        .sum();
    let caller = make_caller_def("src/run.php", "run", 1);
    let mut links = Vec::new();
    for call_idx in 0..60usize {
        for root in &roots {
            let link = CallerLink {
                site: make_site(
                    "src/run.php",
                    "post",
                    (3 + call_idx as u64, 9, call_idx as u64 * 20),
                    Some("run"),
                    Certainty::Explicit,
                    "    $q->post(1);",
                ),
                target: make_target(root.clone(), 4),
                ambiguity: DefinitionCount {
                    count: 4,
                    at_least: false,
                },
                other_targets: Vec::new(),
                depth: 1,
            };
            charged += budget.cost(&link, Some(&caller));
            budget.record(&link, Some(&caller));
            links.push(link);
        }
    }
    let req = request(CallQuery::Callers { depth: 1 });
    let rep = report(
        roots,
        CallResults::Callers(vec![CallerGroup {
            caller: Some(caller),
            links,
        }]),
    );
    let compact = render_candidates(OutputFormat::Compact, &req, &rep, false);
    let printed = printed_body_bytes(&compact);
    assert!(printed <= charged, "printed {printed} > charged {charged}");
    assert!(
        charged <= 2 * printed,
        "charged {charged} > 2 * printed ({printed})\n{compact}"
    );
}
