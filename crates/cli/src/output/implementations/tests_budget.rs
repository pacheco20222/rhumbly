use super::compact;
use proptest::prelude::*;
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, Language, RelativePath, SymbolKind,
};
use rhumbly_search::{
    Skipped, Truncation,
    implementations::{
        CompactImplementationsBudget, Implementation, ImplementationReport, Resolution,
    },
    symbols::{SymbolHit, SymbolProvenance},
};
use std::{collections::BTreeMap, path::PathBuf};

const AWKWARD: &str = "\x1b[31m\t\r\n\u{202e}";

const ALL_KINDS: [SymbolKind; 21] = [
    SymbolKind::Module,
    SymbolKind::Namespace,
    SymbolKind::Class,
    SymbolKind::Struct,
    SymbolKind::Record,
    SymbolKind::Interface,
    SymbolKind::Trait,
    SymbolKind::Enum,
    SymbolKind::Union,
    SymbolKind::Impl,
    SymbolKind::Function,
    SymbolKind::Method,
    SymbolKind::Constructor,
    SymbolKind::Property,
    SymbolKind::Field,
    SymbolKind::Constant,
    SymbolKind::Static,
    SymbolKind::TypeAlias,
    SymbolKind::Macro,
    SymbolKind::Delegate,
    SymbolKind::Event,
];

const ALL_CERTAINTIES: [Certainty; 5] = [
    Certainty::VerifiedStatic,
    Certainty::Explicit,
    Certainty::Inferred,
    Certainty::Candidate,
    Certainty::Unresolved,
];

fn make_impl(
    raw_path: &str,
    kind: SymbolKind,
    certainty: Certainty,
    depth: usize,
    name: &str,
    line: u64,
) -> Result<Implementation, TestCaseError> {
    let path = RelativePath::new(raw_path).map_err(|err| TestCaseError::fail(err.to_string()))?;
    let range = ByteRange::new(0, 1).map_err(|err| TestCaseError::fail(err.to_string()))?;
    Ok(Implementation {
        depth,
        definition: SymbolHit {
            path,
            kind,
            name: name.to_owned(),
            qualified_name: name.to_owned(),
            language: Language::CSharp,
            line,
            column: 1,
            byte_range: range,
            name_range: range,
            snippet: None,
            source: None,
            signature: String::new(),
            provenance: SymbolProvenance {
                revision: None,
                file_hash: ContentHash::new([0; 32]),
                extractor: "rhumbly.test/1".to_owned(),
                certainty,
            },
        },
    })
}

fn impl_report(results: Vec<Implementation>) -> ImplementationReport {
    ImplementationReport {
        generation: 1,
        revision: None,
        freshness: Freshness::Fresh,
        worktree_notice: None,
        resolution: Resolution::Resolved,
        targets: Vec::new(),
        results,
        truncation: Truncation {
            reason: None,
            omitted_results: 0,
            omitted_is_lower_bound: false,
        },
        skipped: Skipped::default(),
        coverage: BTreeMap::new(),
        index_dir: PathBuf::new(),
        budget_used: 0,
    }
}

fn body_bytes(text: &str) -> usize {
    text.lines()
        .filter(|line| !line.starts_with("-- ") && !line.starts_with("target "))
        .map(|line| line.len() + 1)
        .sum()
}

#[test]
fn every_symbol_kind_has_singular_and_plural_heading() -> Result<(), Box<dyn std::error::Error>> {
    for kind in ALL_KINDS {
        let one = make_impl("a.cs", kind, Certainty::Candidate, 1, "One", 1)
            .map_err(|err| err.to_string())?;
        let single_out = compact(&impl_report(vec![one]));
        let expected_single = format!("1 {} at depth 1  candidate", kind.as_str());
        assert_eq!(single_out.lines().next(), Some(expected_single.as_str()));

        let first = make_impl("a.cs", kind, Certainty::Candidate, 1, "One", 1)
            .map_err(|err| err.to_string())?;
        let second = make_impl("b.cs", kind, Certainty::Candidate, 1, "Two", 2)
            .map_err(|err| err.to_string())?;
        let plural_out = compact(&impl_report(vec![first, second]));
        let expected_plural = format!("2 {} at depth 1  candidate", kind.plural_str());
        assert_eq!(plural_out.lines().next(), Some(expected_plural.as_str()));
        assert_ne!(kind.as_str(), kind.plural_str());
    }
    Ok(())
}

#[test]
fn control_characters_in_directory_file_and_name_stay_on_one_line()
-> Result<(), Box<dyn std::error::Error>> {
    let raw_path = format!("app/dir{AWKWARD}/file{AWKWARD}.cs");
    let item = make_impl(
        &raw_path,
        SymbolKind::Class,
        Certainty::Candidate,
        1,
        &format!("Sub{AWKWARD}"),
        12,
    )
    .map_err(|err| err.to_string())?;
    let out = compact(&impl_report(vec![item]));
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    assert_eq!(lines[0], "1 class at depth 1  candidate");
    assert!(lines[1].ends_with('/') && lines[1].contains("\\u{1b}") && lines[1].contains("\\u{a}"));
    assert!(lines[2].starts_with("  file\\u{1b}") && lines[2].contains("Sub\\u{1b}"));
    assert_eq!(lines[3], "-- 1 results  resolved  generation 1  fresh");
    Ok(())
}

#[test]
fn fifty_normal_implementation_rows_charge_at_most_twice_printed_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let dirs = ["", "app/admin/", "app/shop/", "app/api/", "app/jobs/"];
    let mut budget = CompactImplementationsBudget::new();
    let mut charged = 0;
    let mut items = Vec::with_capacity(50);
    for i in 0..50 {
        let dir = dirs[i % dirs.len()];
        let depth = if i < 35 { 1 } else { 2 };
        let kind = if i % 7 == 0 {
            SymbolKind::Interface
        } else {
            SymbolKind::Class
        };
        let path = format!("{dir}Controller{i:02}.cs");
        let name = format!("App.Controller{i:02}");
        let item = make_impl(
            &path,
            kind,
            Certainty::Candidate,
            depth,
            &name,
            10 + i as u64,
        )
        .map_err(|err| err.to_string())?;
        charged += budget.cost(&item);
        budget.record(&item);
        items.push(item);
    }
    let out = compact(&impl_report(items));
    let printed = body_bytes(&out);
    assert!(
        printed <= charged && charged <= 2 * printed,
        "printed={printed} charged={charged}"
    );
    Ok(())
}

#[derive(Clone, Debug)]
struct ImplSpec {
    kind_idx: usize,
    certainty_idx: usize,
    depth: usize,
    dir_idx: usize,
    file_idx: usize,
    awk_file: bool,
    awk_name: bool,
    line: u64,
}

fn impl_spec_strategy() -> impl Strategy<Value = ImplSpec> {
    (
        0usize..ALL_KINDS.len(),
        0usize..ALL_CERTAINTIES.len(),
        1usize..=8,
        0usize..5,
        0usize..6,
        any::<bool>(),
        any::<bool>(),
        prop_oneof![1u64..500, Just(u64::MAX)],
    )
        .prop_map(|(k, c, d, dir, f, af, an, line)| ImplSpec {
            kind_idx: k,
            certainty_idx: c,
            depth: d,
            dir_idx: dir,
            file_idx: f,
            awk_file: af,
            awk_name: an,
            line,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn compact_implementations_budget_covers_printed_bytes_for_random_hits(
        specs in prop::collection::vec(impl_spec_strategy(), 0..=32),
    ) {
        let awk_dir = format!("dir{AWKWARD}/sub/");
        let dirs = ["", "app/admin/", "app/shop/", "a/b/c/", awk_dir.as_str()];
        let mut budget = CompactImplementationsBudget::new();
        let mut charged = 0;
        let mut items = Vec::with_capacity(specs.len());
        for spec in &specs {
            let file = format!(
                "File{}{}.cs",
                spec.file_idx,
                if spec.awk_file { AWKWARD } else { "" }
            );
            let path = format!("{}{file}", dirs[spec.dir_idx]);
            let name = format!(
                "Ns.Type{}{}",
                spec.file_idx,
                if spec.awk_name { AWKWARD } else { "" }
            );
            let item = make_impl(
                &path,
                ALL_KINDS[spec.kind_idx],
                ALL_CERTAINTIES[spec.certainty_idx],
                spec.depth,
                &name,
                spec.line,
            )?;
            charged += budget.cost(&item);
            budget.record(&item);
            items.push(item);
        }
        let out = compact(&impl_report(items));
        let printed = body_bytes(&out);
        prop_assert!(
            printed <= charged,
            "printed={printed} > charged={charged}\n{out}"
        );
    }
}
