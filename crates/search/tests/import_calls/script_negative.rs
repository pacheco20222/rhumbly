use crate::support::{Case, Expected, run_cases};

const OTHER_TS: (&str, &str) = ("other.ts", "export function f(): number { return 0; }\n");

#[test]
fn script_non_linking_cases_keep_name_matches() {
    run_cases(&[
        Case {
            label: "default export with different name does not link",
            files: &[
                (
                    "x.ts",
                    "export default function implFn(): number { return 1; }\n",
                ),
                OTHER_TS,
                (
                    "a.ts",
                    "import f from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "re-export alias export { impl as f } does not link",
            files: &[
                (
                    "x.ts",
                    "function impl(): number { return 1; }\nexport { impl as f };\n",
                ),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "two star exports with different f do not link",
            files: &[
                ("y.ts", "export function f(): number { return 1; }\n"),
                ("z.ts", "export function f(): number { return 2; }\n"),
                ("x.ts", "export * from './y';\nexport * from './z';\n"),
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("y.ts", "f"), ("z.ts", "f")]),
        },
        Case {
            label: "cycle of star exports does not link",
            files: &[
                ("x.ts", "export * from './y';\n"),
                ("y.ts", "export * from './x';\n"),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "missing module keeps name matches",
            files: &[
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './missing';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "package name keeps name matches",
            files: &[
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from 'pkg-lib';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "tsconfig alias keeps name matches",
            files: &[
                ("x.ts", "export function f(): number { return 1; }\n"),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from '@/x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("x.ts", "f"), ("other.ts", "f")]),
        },
        Case {
            label: "path leaving repository keeps name matches",
            files: &[
                OTHER_TS,
                (
                    "sub/a.ts",
                    "import { f } from '../../../outside';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "sub/a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "only x.d.ts does not link",
            files: &[
                ("x.d.ts", "export declare function f(): number;\n"),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "exported class of that name does not link",
            files: &[
                ("x.ts", "export class f {}\n"),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("x.ts", "f"), ("other.ts", "f")]),
        },
        Case {
            label: "exported variable of that name does not link",
            files: &[
                ("x.ts", "export const f = 1;\n"),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("other.ts", "f")]),
        },
        Case {
            label: "two functions of that name in target file do not link",
            files: &[
                (
                    "x.ts",
                    "export function f(): number { return 1; }\nexport function f(): number { return 2; }\n",
                ),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run() { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("x.ts", "f"), ("x.ts", "f"), ("other.ts", "f")]),
        },
        Case {
            label: "local shadowing keeps name matches",
            files: &[
                ("x.ts", "export function f(): number { return 1; }\n"),
                OTHER_TS,
                (
                    "a.ts",
                    "import { f } from './x';\nexport function run(f: () => number) { return f(); }\n",
                ),
            ],
            call_file: "a.ts",
            caller: Some("run"),
            callee: "f",
            expected: Expected::Candidates(&[("x.ts", "f"), ("other.ts", "f")]),
        },
    ]);
}
