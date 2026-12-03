//! Documentation drift checks (docs plan: docs are tested in CI).
//!
//! - Every `portos` subcommand and exit code is documented in the CLI guide.
//! - Relative links in the repository's Markdown files resolve.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn cli_guide() -> String {
    std::fs::read_to_string(repo().join("docs/guides/cli.md")).unwrap()
}

/// Subcommand names from a clap help screen's `Commands:` section.
fn subcommands(args: &[&str]) -> Vec<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_portos")).args(args).arg("--help").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|c| *c != "help")
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_subcommand_is_in_the_cli_guide() {
    let guide = cli_guide();
    let mut missing = vec![];
    let top = subcommands(&[]);
    assert!(top.len() >= 10, "could not parse `portos --help`: {top:?}");
    for cmd in &top {
        let nested = subcommands(&[cmd]);
        if nested.is_empty() {
            if !guide.contains(&format!("portos {cmd}")) {
                missing.push(cmd.clone());
            }
        } else {
            for sub in nested {
                // `portos cloud status | link | unlink` documents several at once.
                let documented = guide.contains(&format!("portos {cmd} {sub}"))
                    || guide.lines().any(|l| l.contains(&format!("portos {cmd} ")) && l.contains(&sub));
                if !documented {
                    missing.push(format!("{cmd} {sub}"));
                }
            }
        }
    }
    assert!(missing.is_empty(), "docs/guides/cli.md does not document: {missing:?}");
}

#[test]
fn every_exit_code_is_in_the_cli_guide() {
    let guide = cli_guide();
    let src = std::fs::read_to_string(repo().join("crates/portos/src/exit.rs")).unwrap();
    let codes: Vec<&str> = src
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pub const "))
        .filter_map(|l| l.split("u8 = ").nth(1))
        .map(|v| v.trim_end_matches(';'))
        .collect();
    assert!(codes.len() >= 8, "could not parse exit.rs: {codes:?}");
    for code in codes {
        assert!(guide.contains(&format!("\n| {code} |")), "exit code {code} is missing from the guide's exit-code table");
    }
}

#[test]
fn every_local_api_method_is_in_the_cli_guide() {
    let guide = cli_guide();
    let src = std::fs::read_to_string(repo().join("crates/portos-runtime/src/api.rs")).unwrap();
    let mut methods = vec![];
    // Match arms of `LocalApi::call`: `"a/b" | "c" => ...`.
    for line in src.lines().map(str::trim_start).filter(|l| l.starts_with('"') && l.contains("=>")) {
        let arms = line.split("=>").next().unwrap();
        methods.extend(arms.split('|').map(|m| m.trim().trim_matches('"').to_owned()));
    }
    assert!(methods.len() >= 15, "could not parse api.rs: {methods:?}");
    let missing: Vec<_> = methods.iter().filter(|m| !guide.contains(&format!("`{m}`"))).collect();
    assert!(missing.is_empty(), "docs/guides/cli.md does not document local API methods: {missing:?}");
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if path.is_dir() {
            if !name.starts_with('.') && name != "target" {
                markdown_files(&path, out);
            }
        } else if name.ends_with(".md") {
            out.push(path);
        }
    }
}

/// Link targets of inline Markdown links `[text](target)` outside code.
fn links(text: &str) -> Vec<String> {
    let mut found = vec![];
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut rest = line;
        while let Some(i) = rest.find("](") {
            rest = &rest[i + 2..];
            if let Some(end) = rest.find(')') {
                found.push(rest[..end].to_owned());
                rest = &rest[end..];
            }
        }
    }
    found
}

#[test]
fn relative_markdown_links_resolve() {
    let root = repo();
    let mut files = vec![];
    for top in ["README.md", "CONTRIBUTING.md", "AGENTS.md"] {
        files.push(root.join(top));
    }
    markdown_files(&root.join("docs"), &mut files);
    let mut broken = vec![];
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        for link in links(&text) {
            let target = link.split('#').next().unwrap_or("").split_whitespace().next().unwrap_or("");
            if target.is_empty() || target.contains("://") || target.starts_with("mailto:") {
                continue;
            }
            if !file.parent().unwrap().join(target).exists() {
                broken.push(format!("{}: {link}", file.strip_prefix(&root).unwrap().display()));
            }
        }
    }
    assert!(broken.is_empty(), "broken relative links:\n{}", broken.join("\n"));
}

fn help(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_portos")).args(args).arg("--help").output().unwrap();
    assert!(out.status.success());
    // Same text on every OS: no `.exe`, no trailing spaces.
    let text = String::from_utf8(out.stdout).unwrap().replace("portos.exe", "portos");
    text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim_end().to_owned()
}

fn render_cli_reference() -> String {
    fn section(path: &[&str], out: &mut String) {
        let title = if path.is_empty() { "portos".to_owned() } else { format!("portos {}", path.join(" ")) };
        let _ = write!(out, "\n## `{title}`\n\n```text\n{}\n```\n", help(path));
        for sub in subcommands(path) {
            let mut next = path.to_vec();
            next.push(&sub);
            section(&next, out);
        }
    }
    let mut out = String::from(
        "# CLI reference\n\n<!-- Generated from `portos --help` by crates/portos/tests/docs.rs. Do not edit.\n     Regenerate: PORTOS_UPDATE_DOCS=1 cargo test -p portos --test docs -->\n\nTask-oriented help is in [the CLI guide](../guides/cli.md).\n",
    );
    section(&[], &mut out);
    out
}

#[test]
fn cli_reference_matches_the_binary() {
    let path = repo().join("docs/reference/cli.md");
    let expected = render_cli_reference();
    if std::env::var_os("PORTOS_UPDATE_DOCS").is_some() {
        std::fs::write(&path, &expected).unwrap();
        return;
    }
    let actual = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert!(
        actual == expected,
        "docs/reference/cli.md is out of date; run `PORTOS_UPDATE_DOCS=1 cargo test -p portos --test docs` and commit the result"
    );
}
