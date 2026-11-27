//! Rust file-length checks for workspace source files.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str;

use crate::command::{self, CommandRunner, OutputMode};
use crate::error::{Error, Result};

const MAX_LINES: usize = 300;
const SOURCE_ROOTS: &[&str] = &["crates", "xtask"];
const GIT_FILE_QUERIES: &[&[&str]] = &[
    &[
        "diff",
        "--name-only",
        "-z",
        "--diff-filter=ACMRT",
        "origin/main",
        "--",
    ],
    &["ls-files", "-z", "--others", "--exclude-standard", "--"],
];

/// Check all source files or only the files changed from `origin/main`.
pub(crate) fn run(root: &Path, all: bool, runner: &dyn CommandRunner) -> Result<()> {
    let files = if all {
        all_rust_files(root)?
    } else {
        changed_rust_files(root, runner)?
    };
    let mut violations = Vec::new();
    for path in &files {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(source) => {
                return Err(Error::ReadPath {
                    path: path.clone(),
                    source,
                });
            }
        };
        let line_count = contents.lines().count();
        if line_count > MAX_LINES {
            let display_path = path.strip_prefix(root).unwrap_or(path).display();
            violations.push(format!(
                "{display_path} has {line_count} lines. The limit is {MAX_LINES}."
            ));
        }
    }
    if !violations.is_empty() {
        return Err(Error::FileLengthViolations {
            count: violations.len(),
            details: violations.join("\n"),
        });
    }
    println!("Rust file-length check passed for {} files", files.len());
    Ok(())
}

fn changed_rust_files(root: &Path, runner: &dyn CommandRunner) -> Result<Vec<PathBuf>> {
    let mut files = BTreeSet::new();
    for query in GIT_FILE_QUERIES {
        let mut args = query.to_vec();
        args.extend_from_slice(SOURCE_ROOTS);
        let stdout = command::run(root, runner, "git", &args, OutputMode::Capture)?;
        let paths = match str::from_utf8(&stdout) {
            Ok(paths) => paths,
            Err(source) => return Err(Error::InvalidGitPath { source }),
        };
        for relative in paths.split_terminator('\0') {
            let path = root.join(relative);
            if is_rust_file(&path) && is_regular_file(&path)? {
                files.insert(path);
            }
        }
    }
    Ok(files.into_iter().collect())
}

fn is_regular_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::ReadPath {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn all_rust_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for source_root in SOURCE_ROOTS {
        collect_rust_files(&root.join(source_root), &mut files)?;
    }
    files.sort_unstable();
    Ok(files)
}

fn collect_rust_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(Error::ReadPath {
                path: directory.to_path_buf(),
                source,
            });
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(source) => {
                return Err(Error::ReadPath {
                    path: directory.to_path_buf(),
                    source,
                });
            }
        };
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(source) => return Err(Error::ReadPath { path, source }),
        };
        if file_type.is_dir() {
            collect_rust_files(&path, files)?;
        } else if file_type.is_file() && is_rust_file(&path) {
            files.push(path);
        }
    }
    Ok(())
}

fn is_rust_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
}
