//! The droid window's frame (`assets/window.js`, which `portos-avatar` adds
//! to the avatar page) in headless Chrome or Edge, so CI needs no Node: the
//! strip drags, its labelled, keyboard-reachable buttons minimize and close
//! the window, and the click-to-talk area stays clear
//! (`tests/window_frame.test.js`). With no browser, the test fails in CI
//! (`CI` set) and is skipped elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use portos_testkit::browser::{self, Browser};
use serde_json::{Value, json};

const FRAME: &str = include_str!("../assets/window.js");
const TESTS: &str = include_str!("window_frame.test.js");

/// The avatar page's stage under the frame, and the window's `ipc`, which
/// records what the frame sends.
const PAGE: &str = r#"
(() => {
  const stage = document.createElement("div");
  stage.id = "stage";
  stage.style.cssText = "position:fixed;inset:0";
  document.body.appendChild(stage);
  window.__sent = [];
  window.ipc = { postMessage: (m) => window.__sent.push(m) };
  return true;
})()
"#;

#[test]
fn window_frame_js() {
    let Some(exe) = browser::find_or_skip("window_frame_js") else { return };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&exe, &dir.path().join("profile"), &dir.path().join("browser.log"), &[]);
    let mut page = browser.page();
    // A headless page has no focus of its own: let `:focus-within` match.
    page.call("Emulation.setFocusEmulationEnabled", json!({"enabled": true})).unwrap();
    page.eval(PAGE).unwrap();
    page.eval(FRAME).unwrap();
    let failures = page.eval(TESTS).unwrap();
    let failures: Vec<&str> = failures.as_array().expect("a list of failures").iter().filter_map(Value::as_str).collect();
    assert!(failures.is_empty(), "window.js:\n{}", failures.join("\n"));
}
