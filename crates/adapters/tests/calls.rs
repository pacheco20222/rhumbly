#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use rhumbly_adapters::{ExtractLimits, extractor_for};
use rhumbly_core::{Extraction, ExtractionStatus, Language, ReceiverKind, ReferenceKind};

type Call<'a> = (&'a str, ReceiverKind, Option<&'a str>, Option<&'a str>);

fn calls<'a>(extraction: &'a Extraction, source: &str) -> Vec<Call<'a>> {
    extraction
        .references
        .iter()
        .map(|reference| {
            let start = usize::try_from(reference.name_range.start()).expect("name start");
            let end = usize::try_from(reference.name_range.end()).expect("name end");
            assert_eq!(&source[start..end], reference.name);
            assert!(
                matches!(
                    reference.kind,
                    ReferenceKind::Call | ReferenceKind::MacroCall
                ),
                "{:?}",
                reference.kind
            );
            let enclosing = reference.enclosing.map(|ordinal| {
                let symbol = &extraction.symbols[usize::try_from(ordinal).expect("ordinal")];
                assert!(symbol.range.start() <= reference.range.start());
                assert!(reference.range.end() <= symbol.range.end());
                symbol.name.as_str()
            });
            (
                reference.name.as_str(),
                reference.receiver,
                reference.qualifier.as_deref(),
                enclosing,
            )
        })
        .collect()
}

#[test]
fn rust_tracks_named_calls_and_nearest_definitions() {
    use ReceiverKind::{Expression, None as Bare, Path, SelfLike};
    let source = r"
impl Owner {
    fn run(&self) {
        fn inner() { api::Svc::new::<u8>(); }
        let go = || self.act::<u8>();
        task();
        self.x.y();
        other.x.y();
        make().last();
        println!();
    }
}";
    let extraction = extractor_for(Language::Rust)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract Rust calls");
    assert_eq!(extraction.status, ExtractionStatus::Ok, "{extraction:#?}");
    assert_eq!(
        calls(&extraction, source),
        [
            ("new", Path, Some("api.Svc"), Some("inner")),
            ("act", SelfLike, None, Some("run")),
            ("task", Bare, None, Some("run")),
            ("y", Expression, None, Some("run")),
            ("y", Expression, None, Some("run")),
            ("last", Expression, None, Some("run")),
            ("make", Bare, None, Some("run")),
            ("println", Bare, None, Some("run")),
        ]
    );
}

#[test]
fn csharp_tracks_generic_invocations_and_explicit_constructors() {
    use ReceiverKind::{Expression, None as Bare, Path, SelfLike, SuperLike};
    let source = r"
namespace Example;
class Task {
    void Run() {
        Direct<int>();
        System.Factory.Create();
        var item = new Lib.Box<int>();
        var anonymous = () => this.Act();
        base.Call();
        this.Field.Final();
        Factory().Send<string>();
    }
}";
    let extraction = extractor_for(Language::CSharp)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract C# calls");
    assert_eq!(extraction.status, ExtractionStatus::Ok, "{extraction:#?}");
    assert_eq!(
        calls(&extraction, source),
        [
            ("Direct", Bare, None, Some("Run")),
            ("Create", Expression, None, Some("Run")),
            ("Box", Path, Some("Lib"), Some("Run")),
            ("Act", SelfLike, None, Some("Run")),
            ("Call", SuperLike, None, Some("Run")),
            ("Final", Expression, None, Some("Run")),
            ("Send", Expression, None, Some("Run")),
            ("Factory", Bare, None, Some("Run")),
        ]
    );
}

#[test]
fn php_tracks_namespaced_calls_and_counts_dynamic_syntax() {
    use ReceiverKind::{Expression, None as Bare, Path, SelfLike, SuperLike};
    let source = r"<?php
namespace Top;
atTop();
class Child extends Base {
    function run($obj, $fn, $m) {
        \App\Svc\pay();
        namespace\Sub\collect();
        namespace\local();
        \App\Svc::save();
        $this->method();
        $obj?->safe();
        parent::baseMethod();
        static::hidden();
        new Foo;
        new \App\Foo();
        $callback = fn() => task();
        $fn();
        $obj->$m();
        $obj->{/* a constant */ METHOD}();
        call_user_func($fn);
        \CALL_USER_FUNC_ARRAY($fn, []);
        firstClass(...);
    }
}";
    let extraction = extractor_for(Language::Php)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract PHP calls");
    assert_eq!(extraction.status, ExtractionStatus::Ok, "{extraction:#?}");
    assert_eq!(extraction.dynamic_calls, 5);
    assert_eq!(
        calls(&extraction, source),
        [
            ("atTop", Bare, None, None),
            ("pay", Path, Some("App.Svc"), Some("run")),
            ("collect", Path, Some("namespace.Sub"), Some("run")),
            ("local", SelfLike, None, Some("run")),
            ("save", Path, Some("App.Svc"), Some("run")),
            ("method", SelfLike, None, Some("run")),
            ("safe", Expression, None, Some("run")),
            ("baseMethod", SuperLike, None, Some("run")),
            ("hidden", SelfLike, None, Some("run")),
            ("Foo", Bare, None, Some("run")),
            ("Foo", Path, Some("App"), Some("run")),
            ("task", Bare, None, Some("run")),
        ]
    );
}

#[test]
fn invalid_and_capped_references_leave_later_definitions_visible() {
    let source = format!(
        "fn first() {{ {}(); valid(); capped(); }} fn later() {{}}",
        "x".repeat(1025)
    );
    let limits = ExtractLimits {
        max_references: 1,
        ..ExtractLimits::default()
    };
    let extraction = extractor_for(Language::Rust)
        .extract(source.as_bytes(), &limits)
        .expect("extract capped Rust calls");
    assert_eq!(extraction.status, ExtractionStatus::Partial);
    assert_eq!(extraction.skipped_references, 2);
    assert_eq!(extraction.references[0].name, "valid");
    assert_eq!(extraction.symbols[1].name, "later");
}

#[test]
fn oversized_qualifier_skips_only_its_call_site() {
    let source = format!("fn first() {{ {}::pay(); valid(); }}", "x".repeat(4097));
    let extraction = extractor_for(Language::Rust)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract Rust calls with oversized qualifier");
    assert_eq!(extraction.status, ExtractionStatus::Partial);
    assert_eq!(extraction.skipped_references, 1);
    assert_eq!(extraction.references[0].name, "valid");
}

#[test]
fn rust_module_keywords_are_paths_and_self_type_is_self_like() {
    use ReceiverKind::{Path, SelfLike};
    let source = r"
impl Owner {
    fn run() {
        Self::a();
        super::b();
        crate::c();
        self::d();
        crate::e::f();
        Other::g();
    }
}";
    let extraction = extractor_for(Language::Rust)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract Rust keyword paths");
    assert_eq!(
        calls(&extraction, source),
        [
            ("a", SelfLike, None, Some("run")),
            ("b", Path, Some("super"), Some("run")),
            ("c", Path, Some("crate"), Some("run")),
            ("d", Path, Some("self"), Some("run")),
            ("f", Path, Some("crate.e"), Some("run")),
            ("g", Path, Some("Other"), Some("run")),
        ]
    );
}

#[test]
fn calls_without_a_spelled_name_are_counted_as_unsupported() {
    for (language, source, unsupported, named) in [
        (
            Language::Rust,
            "struct S { f: fn(u8) } fn run(s: S, arr: [fn(); 1]) { (s.f)(1); (s.f)(1)(2); arr[0](); named(); }",
            4,
            1,
        ),
        (
            Language::CSharp,
            "class C { void Run() { (f)(1); Make()(); Foo x = new(); named(); } }",
            3,
            1,
        ),
        (
            Language::Php,
            "<?php function run() { foo(...); $x = new class {}; named(); }",
            2,
            1,
        ),
    ] {
        let extraction = extractor_for(language)
            .extract(source.as_bytes(), &ExtractLimits::default())
            .expect("extract unsupported calls");
        assert_eq!(extraction.unsupported_calls, unsupported, "{language:?}");
        assert_eq!(
            extraction
                .references
                .iter()
                .filter(|reference| reference.name == "named")
                .count(),
            named,
            "{language:?}"
        );
        assert_eq!(extraction.status, ExtractionStatus::Ok, "{extraction:#?}");
    }
}

#[test]
fn rust_macro_expression_lists_preserve_source_byte_ranges() {
    let source = r#"
fn run() {
    assert_eq!(actual(), expected());
    format!("é {}", display());
    vec![first(), second()];
    vec![element(); count()];
    outer!(inner!(nested()));
}
"#;
    let extraction = extractor_for(Language::Rust)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract Rust macro expressions");
    assert_eq!(extraction.status, ExtractionStatus::Ok, "{extraction:#?}");
    let mut actual: Vec<_> = extraction
        .references
        .iter()
        .filter_map(|reference| {
            if reference.kind != ReferenceKind::Call {
                return None;
            }
            let start = usize::try_from(reference.range.start()).expect("start");
            let end = usize::try_from(reference.range.end()).expect("end");
            let name_start = usize::try_from(reference.name_range.start()).expect("name start");
            let name_end = usize::try_from(reference.name_range.end()).expect("name end");
            assert_eq!(
                source.get(name_start..name_end),
                Some(reference.name.as_str())
            );
            Some((start, &source[start..end]))
        })
        .collect();
    actual.sort_unstable();
    assert_eq!(
        actual.into_iter().map(|(_, span)| span).collect::<Vec<_>>(),
        [
            "actual()",
            "expected()",
            "display()",
            "first()",
            "second()",
            "element()",
            "count()",
            "nested()"
        ],
    );
    assert!(
        calls(&extraction, source)
            .iter()
            .all(|call| call.3 == Some("run"))
    );
}

#[test]
fn rust_macro_patterns_and_unparseable_bodies_do_not_emit_calls() {
    let deeply_nested = format!("{}buried(){}", "nest!(".repeat(128), ")".repeat(128));
    let oversized = "x".repeat(17 * 1024);
    let source = format!(
        r#"
        macro_rules! definition {{ (matcher()) => {{ expansion() }}; }}
        #[metadata(attribute_argument())]
        fn run() {{
            dsl!(tag => hidden());
            stringify!(text_only());
            quote::quote!(quoted());
            malformed!(discarded(), +);
            outer!({deeply_nested});
            bytes!("{oversized}", over_byte_cap());
            visible();
        }}
    "#
    );
    let extraction = extractor_for(Language::Rust)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract Rust calls outside ignored tokens");
    assert_eq!(
        extraction
            .references
            .iter()
            .filter(|reference| reference.kind == ReferenceKind::Call)
            .map(|reference| reference.name.as_str())
            .collect::<Vec<_>>(),
        ["visible"]
    );
}
