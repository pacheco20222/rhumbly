use super::compact_outline;
use proptest::prelude::*;
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, Language, RelativePath, SymbolKind,
};
use rhumbly_search::{
    Truncation,
    symbols::{CompactOutlineBudget, OutlineReport, SymbolHit, SymbolProvenance},
};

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

fn make_hit(
    path: &RelativePath,
    kind: SymbolKind,
    container: Option<&str>,
    name: &str,
    line: u64,
    signature: &str,
) -> Result<SymbolHit, TestCaseError> {
    let range = ByteRange::new(0, 1).map_err(|err| TestCaseError::fail(err.to_string()))?;
    let qualified_name = match container {
        Some(prefix) => format!("{prefix}.{name}"),
        None => name.to_owned(),
    };
    Ok(SymbolHit {
        path: path.clone(),
        kind,
        name: name.to_owned(),
        qualified_name,
        language: Language::Rust,
        line,
        column: 1,
        byte_range: range,
        name_range: range,
        snippet: None,
        source: None,
        signature: signature.to_owned(),
        provenance: SymbolProvenance {
            revision: None,
            file_hash: ContentHash::new([0; 32]),
            extractor: "rhumbly.test/1".to_owned(),
            certainty: Certainty::Explicit,
        },
    })
}

fn outline_report(results: Vec<SymbolHit>) -> OutlineReport {
    OutlineReport {
        generation: 1,
        revision: None,
        freshness: Freshness::Fresh,
        worktree_notice: None,
        results,
        truncation: Truncation {
            reason: None,
            omitted_results: 0,
            omitted_is_lower_bound: false,
        },
        budget_used: 0,
    }
}

fn body_bytes(compact: &str) -> usize {
    compact
        .lines()
        .filter(|line| !line.starts_with("-- "))
        .map(|line| line.len() + 1)
        .sum()
}

#[test]
fn control_characters_in_path_name_container_and_signature_stay_on_one_line()
-> Result<(), Box<dyn std::error::Error>> {
    let path = RelativePath::new(format!("src/dir{AWKWARD}/file{AWKWARD}.rs"))?;
    let range = ByteRange::new(0, 1)?;
    let hit = SymbolHit {
        path: path.clone(),
        kind: SymbolKind::Method,
        name: format!("fn{AWKWARD}"),
        qualified_name: format!("Outer{AWKWARD}.fn{AWKWARD}"),
        language: Language::Rust,
        line: 7,
        column: 1,
        byte_range: range,
        name_range: range,
        snippet: None,
        source: None,
        signature: format!("fn sig({AWKWARD})"),
        provenance: SymbolProvenance {
            revision: None,
            file_hash: ContentHash::new([0; 32]),
            extractor: "rhumbly.test/1".to_owned(),
            certainty: Certainty::Explicit,
        },
    };
    let empty_sig = SymbolHit {
        signature: String::new(),
        line: 9,
        ..hit.clone()
    };
    let compact = compact_outline(&path, &outline_report(vec![hit, empty_sig]));
    let lines: Vec<_> = compact.lines().collect();
    assert_eq!(lines.len(), 5, "{compact}");
    assert!(lines[0].contains("\\u{1b}") && lines[0].contains("\\u{a}"));
    assert!(lines[1].starts_with("in Outer\\u{1b}"));
    assert!(lines[2].contains("\\u{202e}"));
    assert!(
        lines[3].ends_with("\\u{202e}"),
        "no trailing spaces: {:?}",
        lines[3]
    );
    assert_eq!(lines[4], "-- 2 definitions, generation 1");
    Ok(())
}

#[test]
fn fifty_normal_outline_rows_charge_at_most_twice_printed_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let path = RelativePath::new("src/stock/service.php")?;
    let mut budget = CompactOutlineBudget::new();
    let mut charged = 0;
    let mut hits = Vec::with_capacity(50);
    for i in 0..50 {
        let container = match i {
            0 => None,
            1..=10 => Some("App.Stock"),
            11..=45 => Some("App.Stock.Service"),
            _ => None,
        };
        let kind = if i == 0 {
            SymbolKind::Namespace
        } else if i == 1 {
            SymbolKind::Class
        } else if i <= 45 {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let name = format!("item_{i:02}");
        let sig = format!("public function {name}(int $value): int");
        let hit = make_hit(&path, kind, container, &name, 10 + i as u64, &sig)
            .map_err(|err| err.to_string())?;
        charged += budget.cost(&hit);
        budget.record(&hit);
        hits.push(hit);
    }
    let compact = compact_outline(&path, &outline_report(hits));
    let printed = body_bytes(&compact);
    assert!(
        printed <= charged && charged <= 2 * printed,
        "printed={printed} charged={charged}"
    );
    Ok(())
}

#[derive(Clone, Debug)]
struct HitSpec {
    kind_idx: usize,
    container_idx: usize,
    name_idx: usize,
    awk_name: bool,
    awk_sig: bool,
    empty_sig: bool,
    line: u64,
}

fn hit_spec_strategy() -> impl Strategy<Value = HitSpec> {
    (
        0usize..ALL_KINDS.len(),
        0usize..5,
        0usize..8,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop_oneof![1u64..500, Just(u64::MAX)],
    )
        .prop_map(|(k, c, n, an, asig, es, line)| HitSpec {
            kind_idx: k,
            container_idx: c,
            name_idx: n,
            awk_name: an,
            awk_sig: asig,
            empty_sig: es,
            line,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn compact_outline_budget_covers_printed_bytes_for_random_hits(
        awk_path in any::<bool>(),
        specs in prop::collection::vec(hit_spec_strategy(), 0..=32),
    ) {
        let raw_path = if awk_path {
            format!("src/a{AWKWARD}/file{AWKWARD}.rs")
        } else {
            "src/service.rs".to_owned()
        };
        let path = RelativePath::new(raw_path)
            .map_err(|err| TestCaseError::fail(err.to_string()))?;
        let awk_container = format!("App{AWKWARD}.Sub");
        let containers = [
            None,
            Some("App"),
            Some("App.Stock"),
            Some("App.Stock.Service"),
            Some(awk_container.as_str()),
        ];

        let mut budget = CompactOutlineBudget::new();
        let mut charged = 0;
        let mut hits = Vec::with_capacity(specs.len());
        for spec in &specs {
            let name = format!(
                "sym_{}{}",
                spec.name_idx,
                if spec.awk_name { AWKWARD } else { "" }
            );
            let sig = if spec.empty_sig {
                String::new()
            } else if spec.awk_sig {
                format!("fn {name}({AWKWARD})")
            } else {
                format!("fn {name}()")
            };
            let hit = make_hit(
                &path,
                ALL_KINDS[spec.kind_idx],
                containers[spec.container_idx],
                &name,
                spec.line,
                &sig,
            )?;
            charged += budget.cost(&hit);
            budget.record(&hit);
            hits.push(hit);
        }

        let compact = compact_outline(&path, &outline_report(hits));
        let printed = body_bytes(&compact);
        prop_assert!(
            printed <= charged,
            "printed={printed} > charged={charged}\n{compact}"
        );
    }
}
