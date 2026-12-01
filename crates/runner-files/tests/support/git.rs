//! Local Git commands and commits for repository tests.

use std::path::Path;
use std::process::{Command, Output};

pub fn git(root: &Path, args: &[&str]) -> Output {
    let result = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

pub fn commit(root: &Path, subject: &str) {
    git(root, &["add", "--all"]);
    git(root, &["commit", "-m", subject]);
}
