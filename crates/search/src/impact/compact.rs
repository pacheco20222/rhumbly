use super::{
    AffectedContract, AffectedTest, AffectedTests, Dependent, FILES_NOT_COMPARED, FileChange,
    ImpactError, ImpactReport, NO_CHANGES, SymbolChange, TestReason, TypeUsage,
    affected::project_test,
};
use super::{TestRecommendation, Uncertainty};
use rhumbly_core::{Freshness, Revision, language_for_path, needs_terminal_escape};
use std::collections::BTreeSet;
use std::fmt::Write as _;

const MAX_UNTRACKED_NAMES: usize = 3;

impl ImpactReport {
    /// Renders the same compact text used to enforce the output budget.
    pub fn compact(&self) -> Result<String, ImpactError> {
        let mut text = header(
            self.schema,
            &self.base_revision,
            self.freshness,
            &self.notices,
            &self.test_recommendation,
        );
        text.push_str(&files(&self.changed_files));
        for item in &self.changed_symbols {
            text.push_str(&symbol(item));
        }
        for item in &self.affected_contracts {
            text.push_str(&contract(item));
        }
        for item in &self.dependents {
            text.push_str(&dependent(item));
        }
        for item in &self.type_usages {
            text.push_str(&usage(item));
        }
        for item in &self.tests {
            text.push_str(&test(&project_test(self, item)?));
        }
        finish(&mut text, &self.uncertainty, &self.test_recommendation);
        Ok(text)
    }
}

impl AffectedTests {
    /// Renders the same compact text used to enforce the output budget.
    pub fn compact(&self) -> String {
        let mut text = header(
            self.schema,
            &self.base_revision,
            self.freshness,
            &self.notices,
            &self.test_recommendation,
        );
        for item in &self.tests {
            text.push_str(&test(item));
        }
        let _ = write!(text, "\nrecommendation {}", self.recommendation.as_str());
        finish(&mut text, &self.uncertainty, &self.test_recommendation);
        text
    }
}

pub(super) fn file(file: &FileChange) -> String {
    let mut text = String::new();
    let _ = write!(
        text,
        "\nfile {} {}{}",
        file.kind.as_str(),
        escaped(file.path.as_str()),
        if file.binary { " (binary)" } else { "" }
    );
    text
}

/// Tracked changes, then untracked files: every source file, and a few other names.
fn files(changed: &[FileChange]) -> String {
    let mut text: String = changed
        .iter()
        .filter(|item| !item.untracked)
        .map(file)
        .collect();
    let (sources, others): (Vec<_>, Vec<_>) = changed
        .iter()
        .filter(|item| item.untracked)
        .partition(|item| language_for_path(&item.path).is_some());
    let count = sources.len() + others.len();
    if count == 0 {
        return text;
    }
    let _ = write!(text, "\nuntracked files: {count}");
    text.extend(sources.into_iter().map(file));
    if !others.is_empty() {
        let names: Vec<_> = others
            .iter()
            .take(MAX_UNTRACKED_NAMES)
            .map(|item| escaped(item.path.as_str()))
            .collect();
        let _ = write!(text, "\n  {}", names.join(", "));
        if others.len() > names.len() {
            let _ = write!(text, ", +{} more", others.len() - names.len());
        }
    }
    text
}

pub(super) fn symbol(symbol: &SymbolChange) -> String {
    let mut text = String::new();
    let fact = &symbol.definition;
    let _ = write!(
        text,
        "\nsymbol {} {} {}:{}..{}{}",
        symbol.kind.as_str(),
        escaped(&fact.qualified_name),
        escaped(fact.path.as_str()),
        fact.provenance.byte_range.start,
        fact.provenance.byte_range.end,
        symbol
            .contract_change
            .map_or(String::new(), |change| format!(" ({})", change.as_str()))
    );
    text
}

pub(super) fn contract(contract: &AffectedContract) -> String {
    let mut text = String::new();
    let evidence = &contract.evidence;
    let _ = write!(
        text,
        "\ncontract {} {} {} {}:{}..{} {} {} {} {}",
        contract.kind.as_str(),
        contract.change.as_str(),
        escaped(&contract.symbol),
        escaped(contract.path.as_str()),
        evidence.byte_range.start,
        evidence.byte_range.end,
        evidence.file_hash,
        evidence.revision,
        escaped(&evidence.extractor),
        evidence.certainty.as_str()
    );
    text
}

pub(super) fn dependent(dependent: &Dependent) -> String {
    let mut text = String::new();
    let _ = write!(
        text,
        "\ncaller {} {} ({})",
        escaped(&dependent.name),
        escaped(dependent.path.as_str()),
        dependent.certainty.as_str()
    );
    for path in &dependent.impact_paths {
        let _ = write!(
            text,
            "\n  {}",
            escaped(&path.changed_symbol.definition.qualified_name)
        );
        for link in &path.links {
            let name = link
                .caller
                .as_ref()
                .map_or(&link.name, |caller| &caller.qualified_name);
            let _ = write!(
                text,
                " → {} ({}, {})",
                escaped(name),
                link.certainty.as_str(),
                escaped(&link.resolver)
            );
        }
    }
    text
}

pub(super) fn usage(usage: &TypeUsage) -> String {
    let mut text = String::new();
    let _ = write!(
        text,
        "\nusage {} {} {} ({})",
        escaped(&usage.qualified_name),
        escaped(usage.path.as_str()),
        escaped(&usage.value_type),
        usage.certainty.as_str()
    );
    text
}

pub(super) fn test(test: &AffectedTest) -> String {
    let reason = match test.reason {
        TestReason::Marker => "marker",
        TestReason::Path => "path",
    };
    format!(
        "\ntest {} {} ({reason}, {})",
        escaped(&test.name),
        escaped(test.path.as_str()),
        test.certainty.as_str()
    )
}

fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if needs_terminal_escape(character) {
            escaped.extend(character.escape_unicode());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

fn header(
    schema: &str,
    base: &Revision,
    freshness: Freshness,
    notices: &[String],
    recommendation: &TestRecommendation,
) -> String {
    let mut text = String::new();
    for notice in notices {
        let _ = writeln!(text, "{notice}");
    }
    if recommendation.reasons.contains(NO_CHANGES) {
        let _ = writeln!(
            text,
            "no changes to compare: tracked file contents match {base}"
        );
    }
    if recommendation.reasons.contains(FILES_NOT_COMPARED) {
        let _ = writeln!(
            text,
            "no changes in the files Rhumbly compares with {base}; symlinks, submodules, or tracked files that are ignored or secret were not compared"
        );
    }
    let _ = write!(text, "{schema} {base} → worktree ({})", freshness.as_str());
    text
}

fn finish(
    text: &mut String,
    uncertainty: &BTreeSet<Uncertainty>,
    recommendation: &TestRecommendation,
) {
    text.push_str(&recommendation_line(recommendation));
    for item in uncertainty {
        let _ = write!(text, "\nuncertainty {}", item.reason);
        if let Some(detail) = item.detail {
            let _ = write!(text, " ({detail})");
        }
    }
}

fn recommendation_line(recommendation: &TestRecommendation) -> String {
    let mut text = format!("\ntest_recommendation {}", recommendation.scope.as_str());
    for reason in &recommendation.reasons {
        text.push(' ');
        text.push_str(reason);
    }
    text
}
