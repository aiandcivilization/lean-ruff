//! End-to-end tests for the `lean-ruff` CLI.
//!
//! Each test builds a throwaway Lake workspace in a `tempfile` directory and
//! runs the binary with that directory as its working directory, so the index
//! root is always the fixture and never the developer's real Mathlib.
//!
//! Nothing here invokes `lean`, `lake` or `elan`: indexing, linting and fixes
//! are pure Rust. `--verify` is the only code path that spawns a verifier, and
//! no test uses it.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn workspace(test_source: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("create temporary workspace");
    let fixtures = [
        (".lake/packages/mathlib/Mathlib/Tactic.lean", ""),
        (".lake/packages/mathlib/Mathlib/Tactic/Linarith.lean", ""),
        (
            ".lake/packages/mathlib/.lake/build/lib/lean/Mathlib/Tactic/Linarith.olean",
            "",
        ),
        (
            ".lake/packages/mathlib/Mathlib/Data/Int/Basic.lean",
            "theorem int_foo : True := trivial\n",
        ),
        (
            ".lake/packages/mathlib/Mathlib/Data/Real/Basic.lean",
            "import Mathlib.Data.Int.Basic\ntheorem real_foo : True := trivial\n",
        ),
        (
            ".lake/packages/mathlib/Mathlib/Data/Nat/Choose/Basic.lean",
            "theorem Nat.choose_two : True := trivial\n",
        ),
        (
            ".lake/packages/mathlib/.lake/build/lib/lean/Mathlib/Data/Nat/Choose/Basic.olean",
            "",
        ),
        (
            ".lake/packages/mathlib/Mathlib/Algebra/Order/Ring/Abs.lean",
            "lemma abs_mul_foo : True := trivial\n",
        ),
        (
            ".lake/packages/mathlib/.lake/build/lib/lean/Mathlib/Algebra/Order/Ring/Abs.olean",
            "",
        ),
        ("lean/A.lean", "import B\ntheorem a : True := trivial\n"),
        ("lean/B.lean", "import C\ntheorem b : True := trivial\n"),
        ("lean/C.lean", "theorem c : True := trivial\n"),
        ("lean/Test.lean", test_source),
    ];
    for (relative, content) in fixtures {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("fixture path has a parent"))
            .expect("create fixture directory");
        fs::write(path, content).expect("write fixture file");
    }
    dir
}

fn lean_ruff(root: &Path) -> Command {
    let mut command = Command::cargo_bin("lean-ruff").expect("lean-ruff binary must be built");
    command.current_dir(root);
    command
}

#[test]
fn json_report_has_stable_shape() {
    let dir = workspace("theorem t : True := trivial\n");

    let assert = lean_ruff(dir.path())
        .args(["lean/Test.lean", "--format", "json", "--quiet"])
        .assert()
        .success();
    let report: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).expect("stdout must be JSON");

    assert_eq!(report["version"], 1);
    assert_eq!(report["files"], 1);
    assert_eq!(report["errors"], 0);
    assert!(
        report["diagnostics"].is_array(),
        "diagnostics must be an array"
    );
}

#[test]
fn fix_applies_safe_duplicate_by() {
    let dir = workspace("theorem t : True := by := by trivial\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--quiet"])
        .assert()
        .success();

    let content = fs::read_to_string(&test_file).expect("read Test.lean after --fix");
    assert_eq!(content, "theorem t : True := by trivial\n");
}

#[test]
fn structural_error_blocks_with_exit_one() {
    let dir = workspace("def x := (1]\n");

    let assert = lean_ruff(dir.path())
        .args(["--format", "json", "--quiet"])
        .assert()
        .code(1);
    let report: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).expect("stdout must be JSON");

    assert!(
        report["errors"].as_u64().is_some_and(|count| count >= 1),
        "expected at least one error, got: {report}"
    );
    let diagnostics = report["diagnostics"]
        .as_array()
        .expect("diagnostics must be an array");
    assert!(
        diagnostics
            .iter()
            .any(|row| row["code"] == "SYN006" && row["severity"] == "error"),
        "expected a SYN006 error, got: {diagnostics:?}"
    );
}

#[test]
fn diff_does_not_write() {
    let dir = workspace("theorem t : True := by := by trivial\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--diff"])
        .assert()
        .success()
        .stdout(predicate::str::contains("---"))
        .stdout(predicate::str::contains("+++"))
        .stdout(predicate::str::contains(":= by"));

    let content = fs::read_to_string(&test_file).expect("read Test.lean after --diff");
    assert!(
        content.contains(":= by := by"),
        "--diff must not write the file, got: {content}"
    );
}

#[test]
fn transitive_import_is_removed() {
    let dir = workspace("import A\nimport C\ntheorem t : True := a\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--quiet"])
        .assert()
        .success();

    let content = fs::read_to_string(&test_file).expect("read Test.lean after --fix");
    let header: Vec<&str> = content
        .lines()
        .take_while(|line| line.starts_with("import "))
        .collect();
    assert_eq!(
        header,
        ["import A"],
        "the transitive import C must be removed, got: {content}"
    );
}

#[test]
fn umbrella_split_requires_unsafe() {
    let dir = workspace("import Mathlib.Tactic\ntheorem t (a b : ℤ) : a = b := by\n  linarith\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--quiet"])
        .assert()
        .success();
    let safe = fs::read_to_string(&test_file).expect("read Test.lean after the safe fix");
    assert!(
        safe.contains("import Mathlib.Tactic"),
        "safe mode must not split the umbrella, got: {safe}"
    );

    lean_ruff(dir.path())
        .args(["--fix", "--unsafe-fixes", "--quiet"])
        .assert()
        .success();
    let unsafe_fixed = fs::read_to_string(&test_file).expect("read Test.lean after --unsafe-fixes");
    assert!(
        unsafe_fixed.contains("import Mathlib.Tactic.Linarith"),
        "expected the split Linarith import, got: {unsafe_fixed}"
    );
    assert!(
        !unsafe_fixed
            .lines()
            .any(|line| line.trim() == "import Mathlib.Tactic"),
        "the bare umbrella import must be gone, got: {unsafe_fixed}"
    );
}

#[test]
fn umbrella_without_tactic_splits_to_symbol_provider() {
    let dir = workspace("import Mathlib\ntheorem t : True := Nat.choose_two\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--quiet"])
        .assert()
        .success();
    let safe = fs::read_to_string(&test_file).expect("read Test.lean after the safe fix");
    assert!(
        safe.lines().any(|line| line.trim() == "import Mathlib"),
        "safe mode must not split the umbrella, got: {safe}"
    );

    lean_ruff(dir.path())
        .args(["--fix", "--unsafe-fixes", "--quiet"])
        .assert()
        .success();
    let unsafe_fixed = fs::read_to_string(&test_file).expect("read Test.lean after --unsafe-fixes");
    assert!(
        unsafe_fixed.contains("import Mathlib.Data.Nat.Choose.Basic"),
        "expected the Nat.choose provider import, got: {unsafe_fixed}"
    );
    assert!(
        !unsafe_fixed
            .lines()
            .any(|line| line.trim() == "import Mathlib"),
        "the bare umbrella import must be gone, got: {unsafe_fixed}"
    );
}

#[test]
fn umbrella_without_tactic_or_provider_drops_for_core_file() {
    let dir = workspace("import Mathlib.Tactic\ntheorem t : True := trivial\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--quiet"])
        .assert()
        .success();
    let safe = fs::read_to_string(&test_file).expect("read Test.lean after the safe fix");
    assert!(
        safe.contains("import Mathlib.Tactic"),
        "safe mode must not drop the umbrella, got: {safe}"
    );

    lean_ruff(dir.path())
        .args(["--fix", "--unsafe-fixes", "--quiet"])
        .assert()
        .success();
    let unsafe_fixed = fs::read_to_string(&test_file).expect("read Test.lean after --unsafe-fixes");
    assert!(
        !unsafe_fixed
            .lines()
            .any(|line| line.trim().starts_with("import ")),
        "a pure-core file must end with zero imports, got: {unsafe_fixed}"
    );
    assert!(
        unsafe_fixed.contains("theorem t : True := trivial"),
        "the declaration must survive the fix, got: {unsafe_fixed}"
    );
}

#[test]
fn umbrella_kept_when_mathlib_symbol_has_no_provider_cover() {
    let dir = workspace("import Mathlib.Tactic\ntheorem t : True := real_foo\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--unsafe-fixes", "--quiet"])
        .assert()
        .success();
    let content = fs::read_to_string(&test_file).expect("read Test.lean after --unsafe-fixes");
    assert!(
        content.contains("import Mathlib.Tactic"),
        "an unresolved Mathlib symbol must keep the umbrella, got: {content}"
    );
}

#[test]
fn umbrella_split_resolves_dotless_root_symbol_provider() {
    // Regression: root-level lemmas such as abs_mul have no dot in their
    // name; the umbrella expansion skipped them and dropped their
    // provider module, leaving `Unknown identifier abs_mul`.
    let dir = workspace("import Mathlib\ntheorem t : True := abs_mul_foo\n");
    let test_file = dir.path().join("lean/Test.lean");

    lean_ruff(dir.path())
        .args(["--fix", "--unsafe-fixes", "--quiet"])
        .assert()
        .success();
    let fixed = fs::read_to_string(&test_file).expect("read Test.lean after --unsafe-fixes");
    assert!(
        fixed.contains("import Mathlib.Algebra.Order.Ring.Abs"),
        "expected the abs_mul_foo provider import, got: {fixed}"
    );
    assert!(
        !fixed.lines().any(|line| line.trim() == "import Mathlib"),
        "the bare umbrella import must be gone, got: {fixed}"
    );
}
#[test]
fn no_lean_toolchain_is_required() {
    let dir = workspace("theorem t : True := trivial\n");

    lean_ruff(dir.path())
        .args(["--format", "json", "--quiet"])
        .env("PATH", "")
        .assert()
        .success();
}
