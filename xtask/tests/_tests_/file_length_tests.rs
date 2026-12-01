//! File-length command coverage with real source trees and local Git.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::tempdir;

#[test]
fn all_mode_accepts_300_lines_and_rejects_301_without_git() {
    let workspace = tempdir().unwrap();
    let root = workspace.path();
    write_lines(root, "crates/example/src/lib.rs", 300);

    let accepted = run_lint(root, &["--all"]);
    assert!(accepted.status.success(), "{accepted:?}");

    write_lines(root, "xtask/src/main.rs", 301);
    let rejected = run_lint(root, &["--all"]);

    assert_eq!(rejected.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(rejected.stderr).unwrap(),
        "[xtask/file_length] found 1 violations\nxtask/src/main.rs has 301 lines. The limit is 300.\n"
    );
}

#[test]
fn changed_mode_checks_committed_staged_unstaged_and_untracked_rust_files() {
    let workspace = tempdir().unwrap();
    let root = workspace.path();
    git(root, &["init", "--quiet"]);
    write_lines(root, "crates/example/src/staged.rs", 1);
    write_lines(root, "crates/example/src/unstaged.rs", 1);
    write_lines(root, "crates/example/src/unchanged.rs", 310);
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "--no-gpg-sign", "-m", "base"]);
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);

    write_lines(root, "crates/example/src/committed.rs", 301);
    git(root, &["add", "crates/example/src/committed.rs"]);
    git(
        root,
        &["commit", "--quiet", "--no-gpg-sign", "-m", "branch"],
    );
    write_lines(root, "crates/example/src/staged.rs", 302);
    git(root, &["add", "crates/example/src/staged.rs"]);
    write_lines(root, "crates/example/src/unstaged.rs", 303);
    write_lines(root, "xtask/src/untracked file.rs", 304);
    write_lines(root, "xtask/src/notes.txt", 310);
    write_lines(root, "outside.rs", 310);

    let rejected = run_lint(root, &[]);

    assert_eq!(rejected.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(rejected.stderr).unwrap(),
        concat!(
            "[xtask/file_length] found 4 violations\n",
            "crates/example/src/committed.rs has 301 lines. The limit is 300.\n",
            "crates/example/src/staged.rs has 302 lines. The limit is 300.\n",
            "crates/example/src/unstaged.rs has 303 lines. The limit is 300.\n",
            "xtask/src/untracked file.rs has 304 lines. The limit is 300.\n",
        )
    );
}

fn run_lint(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(root)
        .env("CARGO_MANIFEST_DIR", root.join("xtask"))
        .arg("rust-file-length-lint")
        .args(args)
        .output()
        .unwrap()
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=xtask",
            "-c",
            "user.email=xtask@example.test",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed: {output:?}");
}

fn write_lines(root: &Path, file: &str, count: usize) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "// line\n".repeat(count)).unwrap();
}
