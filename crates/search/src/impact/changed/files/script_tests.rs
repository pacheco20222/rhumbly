use super::{Comparison, Declarations, Source};
use crate::impact::{Change, Definition, Evidence, SymbolChange};
use rhumbly_core::{ByteRange, SymbolKind, language_for_path};
use std::collections::BTreeMap;

impl Comparison<'_, '_> {
    pub(super) fn script_tests(
        &mut self,
        old: &Declarations,
        new: &Declarations,
        before: Option<&Source<'_>>,
        after: &Source<'_>,
    ) {
        let Some(language) = language_for_path(after.path) else {
            return;
        };
        let old_bytes = before.map_or(&[][..], |source| source.bytes);
        let mut previous = BTreeMap::<&str, BTreeMap<&[u8], usize>>::new();
        for (range, name) in &old.script_cases {
            *previous
                .entry(name)
                .or_default()
                .entry(case_bytes(old_bytes, *range))
                .or_default() += 1;
        }
        for (range, name) in &new.script_cases {
            if self.deadline.expired() {
                self.report.truncate("query_timeout");
                break;
            }
            let bytes = case_bytes(after.bytes, *range);
            let bytes = if after.crlf_checkout {
                rhumbly_workspace::git::lf_line_endings(bytes)
            } else {
                std::borrow::Cow::Borrowed(bytes)
            };
            if let Some(count) = previous
                .get_mut(name.as_str())
                .and_then(|cases| cases.get_mut(bytes.as_ref()))
                .filter(|count| **count > 0)
            {
                *count -= 1;
                continue;
            }
            let definition = Definition {
                path: after.path.clone(),
                name: name.clone(),
                qualified_name: name.clone(),
                symbol_kind: SymbolKind::Function,
                language: language.as_str(),
                provenance: Evidence::new(
                    after.revision,
                    after.hash,
                    *range,
                    "rhumbly.test-markers/1",
                ),
            };
            let kind = if previous.contains_key(name.as_str()) {
                Change::Modified
            } else {
                Change::Added
            };
            self.report.changed_test(&SymbolChange {
                kind,
                contract_change: None,
                definition,
                context: None,
            });
        }
    }
}

fn case_bytes(source: &[u8], range: ByteRange) -> &[u8] {
    source
        .get(range.start() as usize..range.end() as usize)
        .unwrap_or_default()
}
