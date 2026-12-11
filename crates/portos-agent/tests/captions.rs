//! The subtitle logic (`assets/captions.js`) unit-tested in headless Chrome
//! or Edge, so CI needs no Node: chunking, pacing and the barge-in drop
//! (`tests/captions.test.js`). With no browser, the test fails in CI (`CI`
//! set) and is skipped elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use portos_testkit::browser::{self, Browser};
use serde_json::Value;

const CAPTIONS: &str = include_str!("../assets/captions.js");
const TESTS: &str = include_str!("captions.test.js");

#[test]
fn captions_js() {
    let Some(exe) = browser::find_or_skip("captions_js") else { return };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&exe, &dir.path().join("profile"), &dir.path().join("browser.log"), &[]);
    let mut page = browser.page();
    page.eval(CAPTIONS).unwrap();
    let failures = page.eval(TESTS).unwrap();
    let failures: Vec<&str> = failures.as_array().expect("a list of failures").iter().filter_map(Value::as_str).collect();
    assert!(failures.is_empty(), "captions.js:\n{}", failures.join("\n"));
}
