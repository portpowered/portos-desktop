//! The droid window's grips and size shortcuts (`assets/resize.js`, which
//! `portos-avatar` adds to the avatar page with the frame, `window.js`) in
//! headless Chrome or Edge, so CI needs no Node: the corner grips scale the
//! window keeping its shape, the bottom handle changes only its height, a
//! press on a grip neither drags the window nor wakes the droid, Ctrl+= /
//! Ctrl+- / Ctrl+0 and Ctrl+scroll scale it, and a character's framing
//! becomes the window's shapes (`tests/window_resize.test.js`). Then a real
//! mouse drag of the bottom-right grip past the window's edge. With no
//! browser, the test fails in CI (`CI` set) and is skipped elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use portos_testkit::browser::{self, Browser, Cdp};
use serde_json::{Value, json};

const FRAME: &str = include_str!("../assets/window.js");
const RESIZE: &str = include_str!("../assets/resize.js");
const TESTS: &str = include_str!("window_resize.test.js");

/// The avatar page's stage under the grips, and the window's `ipc`, which
/// records what the page sends.
const PAGE: &str = r#"
(() => {
  const stage = document.createElement("div");
  stage.id = "stage";
  stage.style.cssText = "position:fixed;inset:0";
  document.body.appendChild(stage);
  window.__sent = [];
  window.ipc = { postMessage: (m) => window.__sent.push(m) };
  window.fetch = async () => new Response("{}", { status: 200 });
  return true;
})()
"#;

fn mouse(page: &mut Cdp, kind: &str, x: f64, y: f64, buttons: u32) {
    let button = if kind == "mouseMoved" && buttons == 0 { "none" } else { "left" };
    page.call("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1}))
        .unwrap();
}

fn sent(page: &mut Cdp) -> Vec<String> {
    let v = page.eval("window.__sent.splice(0)").unwrap();
    v.as_array().unwrap().iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()
}

#[test]
fn window_resize_js() {
    let Some(exe) = browser::find_or_skip("window_resize_js") else { return };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&exe, &dir.path().join("profile"), &dir.path().join("browser.log"), &[]);
    let mut page = browser.page();
    page.call("Emulation.setDeviceMetricsOverride", json!({"width": 360, "height": 480, "deviceScaleFactor": 1, "mobile": false})).unwrap();
    page.eval(PAGE).unwrap();
    page.eval(FRAME).unwrap();
    page.eval(RESIZE).unwrap();
    let failures = page.eval(TESTS).unwrap();
    let failures: Vec<&str> = failures.as_array().expect("a list of failures").iter().filter_map(Value::as_str).collect();
    assert!(failures.is_empty(), "resize.js:\n{}", failures.join("\n"));

    // A real mouse: press the bottom-right grip and drag past the window's
    // corner (the grip holds the pointer), then let go.
    sent(&mut page);
    mouse(&mut page, "mouseMoved", 352.0, 472.0, 0);
    mouse(&mut page, "mousePressed", 352.0, 472.0, 1);
    mouse(&mut page, "mouseMoved", 388.0, 520.0, 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    let during = loop {
        let m = sent(&mut page);
        if !m.is_empty() {
            break m;
        }
        assert!(Instant::now() < deadline, "the drag sent nothing");
        std::thread::sleep(Duration::from_millis(10));
    };
    mouse(&mut page, "mouseReleased", 388.0, 520.0, 0);
    let after = sent(&mut page);
    let parts: Vec<&str> = during[0].split(':').collect();
    assert_eq!(parts[..2], ["size", "se"], "{during:?}");
    let (w, h): (f64, f64) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
    assert!((w - 396.0).abs() < 1.0 && (h - 528.0).abs() < 1.0, "36 x 48 px along the diagonal is 10% larger: {w} x {h}");
    assert_eq!(after.last().map(String::as_str), Some("size:end"), "{after:?}");
    assert!(!during.iter().chain(&after).any(|m| m == "drag"), "no window drag: {during:?} {after:?}");
}
