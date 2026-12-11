//! The browser fixture: a browser that answers without a page is asked to
//! open one, rather than waited on until the test fails. With no browser,
//! the test fails in CI (`CI` set) and is skipped elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use portos_testkit::browser::{self, Browser};
use serde_json::{Value, json};

#[test]
fn a_browser_without_a_page_opens_one() {
    let Some(exe) = browser::find_or_skip("a_browser_without_a_page_opens_one") else { return };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&exe, &dir.path().join("profile"), &dir.path().join("browser.log"), &[]);
    let mut first = browser.page();
    let closed = first.call("Target.getTargetInfo", json!({})).unwrap()["targetInfo"]["targetId"].as_str().unwrap().to_owned();
    // The browser's only page closes: once it is no longer listed, the
    // browser is up with no page.
    let _ = first.call("Page.close", json!({}));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = browser.targets().unwrap_or_default();
        let listed = list.as_array().is_some_and(|targets| targets.iter().any(|t| t["id"] == closed.as_str()));
        if !listed {
            break;
        }
        assert!(Instant::now() < deadline, "the closed page is still listed: {list}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut second = browser.page();
    let opened = second.call("Target.getTargetInfo", json!({})).unwrap()["targetInfo"]["targetId"].clone();
    assert_ne!(opened, Value::from(closed), "a page other than the closed one");
    assert_eq!(second.eval("1 + 1").unwrap(), json!(2));
}
