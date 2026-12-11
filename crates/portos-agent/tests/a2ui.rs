//! The A2UI renderer (`assets/a2ui.js`) unit-tested in headless Chrome or
//! Edge, so CI needs no Node: what each catalog component draws, that text
//! is never markup, that nothing outside the catalog is drawn, and the
//! panel's clicks (`tests/a2ui.test.js`). With no browser, the test fails in
//! CI (`CI` set) and is skipped elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use portos_testkit::browser::{self, Browser};
use serde_json::Value;

const A2UI: &str = include_str!("../assets/a2ui.js");
const TESTS: &str = include_str!("a2ui.test.js");

#[test]
fn a2ui_js() {
    let Some(exe) = browser::find_or_skip("a2ui_js") else { return };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&exe, &dir.path().join("profile"), &dir.path().join("browser.log"), &[]);
    let mut page = browser.page();
    page.eval(A2UI).unwrap();
    let failures = page.eval(TESTS).unwrap();
    let failures: Vec<&str> = failures.as_array().expect("a list of failures").iter().filter_map(Value::as_str).collect();
    assert!(failures.is_empty(), "a2ui.js:\n{}", failures.join("\n"));
}
