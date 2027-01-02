use super::{CallQuery, Link, callees, callers, indexed};
use rhumbly_search::{
    BudgetFormat, DEFAULT_TIMEOUT,
    calls::{CallLimits, CallRequest, CallResults, Callee, find_calls},
};
use std::path::Path;

const POLICY_TYPES: &[u8] = br"
using System;

abstract partial class PolicyBase {}
abstract class PolicyBase<TResult> : PolicyBase {}
abstract partial class Policy : PolicyBase {}
abstract partial class Policy<TResult> : PolicyBase<TResult> {}

abstract partial class Policy {
    public static PolicyBuilder Handle<TException>() where TException : Exception => new();
    public static PolicyBuilder<TResult> HandleResult<TResult>(TResult result) => new();
}
abstract partial class Policy<TResult> {
    public static PolicyBuilder<TResult> Handle<TException>() where TException : Exception => new();
    public static PolicyBuilder<TResult> HandleResult(TResult result) => new();
}

class PolicyBuilder {}
class PolicyBuilder<TResult> {}

static class AsyncAdvancedCircuitBreakerSyntax {
    public static void AdvancedCircuitBreakerAsync(this PolicyBuilder builder, int a, int b, int c, int d, Action onBreak, Action onReset, Action onHalfOpen) {}
    public static void AdvancedCircuitBreakerAsync(this PolicyBuilder builder, int a, int b, int c, int d) {}
}
static class AsyncAdvancedCircuitBreakerTResultSyntax {
    public static void AdvancedCircuitBreakerAsync<TResult>(this PolicyBuilder<TResult> builder, int a, int b, int c, int d) {}
    public static void AdvancedCircuitBreakerAsync<TResult>(this PolicyBuilder<TResult> builder, int a, int b, int c, int d, Action onBreak, Action onReset, Action onHalfOpen) {}
}
";

const POLICY_SPECS: &[u8] = br"
using System;

class AdvancedCircuitBreakerAsyncSpecs : IDisposable {
    public void Dispose() {}
    void ShouldNotThrowIfArgumentsAreValid() {
        var builder = Policy.Handle<DivideByZeroException>();
        var builderOfT = Policy.HandleResult(42);

        Action action = () => builderOfT.AdvancedCircuitBreakerAsync(1, 2, 3, 4);
        action = () => builderOfT.AdvancedCircuitBreakerAsync(1, 2, 3, 4, () => {}, () => {}, () => {});
        action = () => builder.AdvancedCircuitBreakerAsync(1, 2, 3, 4, () => {}, () => {}, () => {});
    }
}
";

const DISPOSABLE: &[u8] = b"namespace System { interface IDisposable { void Dispose(); } }";
const PLAIN_EXTENSION: &str = "AsyncAdvancedCircuitBreakerSyntax.AdvancedCircuitBreakerAsync";
const GENERIC_EXTENSION: &str =
    "AsyncAdvancedCircuitBreakerTResultSyntax.AdvancedCircuitBreakerAsync";
const CALLER: &str = "AdvancedCircuitBreakerAsyncSpecs.ShouldNotThrowIfArgumentsAreValid";
const CALLEE: &str = "AdvancedCircuitBreakerAsync";

#[test]
fn csharp_scoped_policy_locals_select_builder_extensions_only_with_a_verified_scope() {
    for scope_is_complete in [true, false] {
        let mut sources = vec![("policy.cs", POLICY_TYPES), ("specs.cs", POLICY_SPECS)];
        if scope_is_complete {
            sources.push(("system.cs", DISPOSABLE));
        }
        let workspace = indexed(&sources);
        let outgoing = query(workspace.path(), CALLER, CallQuery::Callees);
        let incoming = query(workspace.path(), CALLEE, CallQuery::Callers { depth: 1 });
        let mut sites: Vec<_> = callees(&outgoing)
            .iter()
            .filter(|call| call.site.name == CALLEE)
            .collect();
        sites.sort_unstable_by_key(|call| call.site.line);
        assert_eq!(sites.len(), 3);

        for (index, (call, (plain_line, generic_line))) in sites
            .into_iter()
            .zip([(23, 26), (22, 27), (22, 27)])
            .enumerate()
        {
            let expected = if !scope_is_complete {
                vec![
                    (Link::candidate(PLAIN_EXTENSION), plain_line),
                    (Link::candidate(GENERIC_EXTENSION), generic_line),
                ]
            } else if index == 2 {
                vec![(Link::receiver_chain(PLAIN_EXTENSION), plain_line)]
            } else {
                vec![(Link::receiver_chain(GENERIC_EXTENSION), generic_line)]
            };
            assert_site_targets(call, &incoming, &expected, scope_is_complete);
        }
    }
}

fn assert_site_targets(
    call: &Callee,
    incoming: &CallResults,
    expected: &[(Link<'_>, u64)],
    scope_is_complete: bool,
) {
    let incoming_targets = callers(incoming)
        .iter()
        .flat_map(|group| &group.links)
        .filter(|link| {
            link.site.path == call.site.path && link.site.name_range == call.site.name_range
        })
        .flat_map(|link| std::iter::once(&link.target).chain(&link.other_targets));
    for (direction, targets) in [
        ("callees", call.targets.iter().collect::<Vec<_>>()),
        ("callers", incoming_targets.collect()),
    ] {
        let mut actual: Vec<_> = targets
            .into_iter()
            .map(|target| (Link::from_target(target), target.definition.line))
            .collect();
        actual.sort_unstable_by_key(|(_, line)| *line);
        assert_eq!(
            actual, expected,
            "{direction} with complete scope = {scope_is_complete} at {}",
            call.site.snippet
        );
    }
}

fn query(root: &Path, name: &str, operation: CallQuery) -> CallResults {
    find_calls(
        root,
        &CallRequest {
            query: name.to_owned(),
            operation,
            language: None,
            ignore_case: false,
            limit: 50,
            budget_bytes: 65_536,
            format: BudgetFormat::Json,
            all_candidates: true,
            snippet: false,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
            limits: CallLimits::default(),
        },
    )
    .expect("query indexed calls")
    .results
}
