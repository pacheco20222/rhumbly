use crate::output::escaped;
use rhumbly_search::calls::{
    CallReport, CallResults, DefinitionCount, UnlinkedCall, UnlinkedCalls,
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct UnlinkedFields<'a> {
    count: usize,
    at_least: bool,
    examples: Vec<Location<'a>>,
}

#[derive(Serialize)]
struct Location<'a> {
    path: &'a str,
    line: u64,
    column: u64,
}

impl<'a> UnlinkedFields<'a> {
    /// None when every call of the name was linked or ruled out.
    pub(super) fn new(calls: &'a UnlinkedCalls) -> Option<Self> {
        (calls.count.count > 0).then(|| Self {
            count: calls.count.count,
            at_least: calls.count.at_least,
            examples: calls
                .examples
                .iter()
                .map(|call| Location {
                    path: call.path.as_str(),
                    line: call.line,
                    column: call.column,
                })
                .collect(),
        })
    }
}

pub(super) fn notice(calls: &UnlinkedCalls) -> Option<String> {
    let count = calls.count.count;
    if count == 0 {
        return None;
    }
    let lower_bound = if calls.count.at_least {
        "at least "
    } else {
        ""
    };
    let (subject, linked, reach) = if count == 1 {
        ("call matches", "is", "it reaches")
    } else {
        ("calls match", "are", "they reach")
    };
    let mut examples: Vec<_> = calls.examples.iter().map(label).collect();
    let remaining = count - examples.len();
    if remaining > 0 && !examples.is_empty() {
        examples.push(format!("and {remaining} more"));
    }
    let examples = if examples.is_empty() {
        String::new()
    } else {
        format!(": {}", examples.join(", "))
    };
    Some(format!(
        "{lower_bound}{count} {subject} by method name only and {linked} not linked, because the class {reach} is unknown{examples}; `rhumbly refs` with the method name lists every call"
    ))
}

/// Calls of the queried name that no link reports. The text names the command that lists them.
pub(super) fn not_linked(report: &CallReport) -> Option<String> {
    let DefinitionCount { count, at_least } = report.calls_not_linked;
    let name = escaped(&report.roots.first()?.name);
    if count == 0 || !matches!(report.results, CallResults::Callers(_)) {
        return None;
    }
    let lower_bound = if at_least { "at least " } else { "" };
    let calls = if count == 1 {
        "call of this name was"
    } else {
        "calls of this name were"
    };
    Some(format!(
        "{lower_bound}{count} {calls} not linked; `rhumbly refs {name}` lists every call"
    ))
}

/// A type has no callers of its own. Say so instead of a bare zero.
pub(super) fn uncalled_type(query: &str, report: &CallReport) -> Option<String> {
    let kind = report.uncalled_type?;
    let query = escaped(query);
    let name = query.rsplit(['.', ':', '\\']).next().unwrap_or(&query);
    Some(format!(
        "`{query}` is a {kind} and no call is linked to it; a type is not called: `rhumbly refs {name}` lists its uses and `rhumbly callers {query}.METHOD` the callers of one of its methods",
        kind = kind.as_str()
    ))
}

fn label(call: &UnlinkedCall) -> String {
    format!("{}:{}", escaped(call.path.as_str()), call.line)
}
