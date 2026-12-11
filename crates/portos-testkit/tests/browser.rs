//! The browser fixture: a browser that answers without a page is asked to
//! open one, rather than waited on until the test fails. With no browser,
//! the test fails in CI (`CI` set) and is skipped elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use portos_testkit::browser::{self, Browser};
use serde_json::{Value, json};

#[test]
fn a_browser_without_a_page_opens_one() {
    let Some(exe) = browser::find_or_skip("a_browser_without_a_page_opens_one") else { return };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&exe, &dir.path().join("profile"), &dir.path().join("browser.log"), &[]);
    let mut first = browser.page();
    first.eval("window.first = true").unwrap();
    // The browser's only page closes: the browser stays up with none.
    let _ = first.call("Page.close", json!({}));
    let mut second = browser.page();
    assert_eq!(second.eval("1 + 1").unwrap(), json!(2));
    assert_eq!(second.eval("typeof window.first").unwrap(), Value::from("undefined"), "a page other than the closed one");
}
