use super::support::{indexed, json, link, links, notices};
use std::collections::BTreeSet;

const UI: &str = "ui.tsx";

#[test]
fn jsx_elements_are_uses_of_their_component() {
    let repo = indexed(&[
        (
            UI,
            "export function Card({ children }: any) { return <div>{children}</div>; }\nexport function div() {}\n",
        ),
        (
            "page.tsx",
            "import { Card } from './ui';\nexport function Closed() { return <Card />; }\nexport function Open() { return <Card>x</Card>; }\nexport function Plain() { return <div></div>; }\n",
        ),
        (
            "member.tsx",
            "import * as ui from './ui';\nimport { Card as Panel } from './ui';\nexport function Member() { return <ui.Card />; }\nexport function Renamed() { return <Panel />; }\n",
        ),
    ]);
    let report = json(repo.path(), &["callers", "Card"]);
    let expected = BTreeSet::from([
        link("Closed", UI, "inferred"),
        link("Open", UI, "inferred"),
        link("Member", UI, "inferred"),
        link("Renamed", UI, "inferred"),
    ]);
    assert_eq!(links(&report), expected);
    assert_eq!(report["truncation"]["omitted_results"], 0);
    // One site for each element: the closing tag is not a second use.
    let sites = json(repo.path(), &["refs", "Card"]);
    assert_eq!(
        sites["results"].as_array().expect("sites").len(),
        4,
        "{sites}"
    );
    let intrinsic = json(repo.path(), &["callers", "div"]);
    assert_eq!(links(&intrinsic), BTreeSet::new(), "{intrinsic}");
}

#[test]
fn jsx_in_a_javascript_file_links_within_the_file() {
    let repo = indexed(&[(
        "app.jsx",
        "const Badge = () => <b />;\nexport function App() { return <Badge />; }\n",
    )]);
    let found = links(&json(repo.path(), &["callers", "Badge"]));
    assert_eq!(found, BTreeSet::from([link("App", "app.jsx", "inferred")]));
}

#[test]
fn a_component_used_from_the_other_script_language_is_counted_not_zero() {
    let repo = indexed(&[
        ("badge.jsx", "export function Badge() { return <b />; }\n"),
        (
            "page.tsx",
            "import { Badge } from './badge';\nexport function Page() { return <Badge />; }\n",
        ),
    ]);
    let report = json(repo.path(), &["callers", "Badge"]);
    assert!(
        notices(&report).contains("1 call of this name was not linked"),
        "{report}"
    );
}
