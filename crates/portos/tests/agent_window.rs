//! The droid's page at any window size, end to end with fakes: a daemon runs
//! the droid (no window) on `portos-fake-codex` with the tests' fake
//! character pack, and its avatar page runs in headless Chrome or Edge with
//! the window's frame and grips (`window.js`, `resize.js`) added as
//! `portos-avatar` adds them, and a `window.ipc` that records what the page
//! asks of the window. The test plays the window: it sets the viewport to
//! the size the page asked for.
//!
//! - The page tells the window the character's shapes (its framing).
//! - Short, default and tall windows at the same width: the character's
//!   scale and top stay, and the window shows more of it as it grows.
//! - A corner drag keeps the window's shape and the character's framing,
//!   scaled; the bottom edge changes only the height and the framing.
//!   Ctrl+= asks for a larger window.
//! - At the smallest, default, widest and tallest sizes nothing overflows
//!   (no scrollbars), the status pill, the window's buttons and grips are
//!   inside the window, a long subtitle refits, and a surface with more
//!   than fits scrolls inside its panel.
//!
//! With no browser, the test fails in CI (`CI` set) and is skipped
//! elsewhere. Needs `cargo build --workspace` first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use portos_testkit::browser::{self, Browser, Cdp};
use portos_testkit::{TestHome, workspace_bin};
use serde_json::{Value, json};

const PORTOS: &str = env!("CARGO_BIN_EXE_portos");
const FRAME: &str = include_str!("../../portos-agent/assets/window.js");
const RESIZE: &str = include_str!("../../portos-agent/assets/resize.js");
const BASIC: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

/// Before the page's own scripts: the window's `ipc`, recording.
const IPC: &str = "window.__sent = []; window.ipc = { postMessage: (m) => window.__sent.push(m) };";

fn portos(home: &Path) -> Command {
    let mut c = Command::new(PORTOS);
    c.arg("--home").arg(home).env("PORTOS_LOG", "warn");
    c
}

fn run(home: &Path, args: &[&str]) -> Output {
    portos(home).args(args).stdin(Stdio::null()).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for<T>(within: Duration, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The tests' fake character pack (`portos-agent/tests/fixtures/character`):
/// a 300 x 400 frame, its crop 200 wide from 20 down, its chin at a
/// quarter of the way down and its figure to the bottom.
fn fixture_pack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/tests/fixtures/character")
}

/// A home with the droid on the fake Codex and the fake character: no
/// window, no voice, no wake word.
fn home_with_droid() -> TestHome {
    let th = TestHome::new();
    let pack = th.home.instance_data_dir("agent").join(portos_agent::character::DATA_DIR);
    std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
    portos_agent::character::install(&portos_agent::character::check(&fixture_pack()).unwrap(), &pack).unwrap();
    let rel = th.path().join("agent-release");
    std::fs::create_dir_all(rel.join("bin")).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/plugin");
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), rel.join(f)).unwrap();
    }
    let exe = format!("portos-agent-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-agent-worker"), rel.join("bin").join(exe)).unwrap();
    let o = run(th.path(), &["plugin", "install", "--from", rel.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let q = |p: &Path| toml::Value::String(p.display().to_string()).to_string();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
         voice = \"off\"\nwake_engine = \"off\"\ncodex_path = {}\nportos_path = {}\ncharacter = {}\n",
        q(&workspace_bin("portos-fake-codex")),
        q(Path::new(PORTOS)),
        q(&pack),
    );
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();
    th
}

fn start_daemon(home: &Path) -> Kill {
    let log = std::fs::File::create(home.join("daemon.log")).unwrap();
    let child =
        portos(home).arg("daemon").env("PORTOS_LOG", "info").stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).spawn().unwrap();
    let d = Kill(child);
    wait_for(Duration::from_secs(60), "the daemon", || {
        let o = run(home, &["--no-ephemeral", "--json", "status"]);
        let v: Value = serde_json::from_slice(&o.stdout).ok()?;
        (v["starting"] == false && v["instances"]["ready"] == v["instances"]["configured"]).then_some(())
    });
    d
}

fn sent(page: &mut Cdp) -> Vec<String> {
    let v = page.eval("window.__sent.splice(0)").unwrap();
    v.as_array().unwrap().iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()
}

/// The window resized to `w` x `h`; returns the character's framing once
/// the page has told it the new size: `scale`, `x`, `y` and `shows`.
/// The stage is the window, unless a surface sits beside the character.
fn resize(page: &mut Cdp, w: u32, h: u32) -> Value {
    let before = page.eval("window.fakeCharacter.resized").unwrap();
    page.call("Emulation.setDeviceMetricsOverride", json!({"width": w, "height": h, "deviceScaleFactor": 1, "mobile": false})).unwrap();
    wait_for(Duration::from_secs(10), &format!("the character at {w} x {h}"), || {
        let c = page.eval("({ c: window.fakeCharacter, w: innerWidth, h: innerHeight })").ok()?;
        (c["w"] == w && c["h"] == h && c["c"]["resized"] != before && c["c"]["size"][1] == h).then(|| c["c"]["fit"].clone())
    })
}

/// What must hold at any size: no scrollbars, the pill, the window's
/// buttons and grips inside the window, and a subtitle that fits it.
const LAYOUT: &str = r##"
(() => {
  const problems = [];
  const W = innerWidth, H = innerHeight;
  for (const el of [document.documentElement, document.body]) {
    if (el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight) {
      problems.push(`${el.tagName} overflows: ${el.scrollWidth} x ${el.scrollHeight} in ${el.clientWidth} x ${el.clientHeight}`);
    }
  }
  const inside = (name, el) => {
    if (!el) return problems.push(`${name}: missing`);
    const r = el.getBoundingClientRect();
    if (r.left < 0 || r.top < 0 || r.right > W || r.bottom > H) problems.push(`${name} is outside the window: ${JSON.stringify(r)}`);
  };
  inside("the status pill", document.getElementById("status"));
  inside("the close button", document.querySelector("#droid-frame button.close"));
  inside("the minimize button", document.querySelector("#droid-frame button.minimize"));
  for (const g of document.querySelectorAll(".droid-grip")) inside(`the ${g.dataset.dir} grip`, g);
  const call = document.querySelector("#call, .call-button, [data-call]");
  if (call) inside("the call button", call);
  const sub = document.getElementById("subtitle");
  inside("the subtitle", sub);
  const size = parseFloat(getComputedStyle(sub).fontSize);
  if (!(size >= 20 && size <= 30)) problems.push(`the subtitle's type is ${size}px`);
  const fits = (sub.clientHeight - 16) / (size * 1.3);
  if (size > 20 && fits > 2.3) problems.push(`the subtitle takes ${fits.toFixed(1)} rows at ${size}px`);
  return problems;
})()
"##;

fn check_layout(page: &mut Cdp, w: u32, h: u32) {
    let problems = page.eval(LAYOUT).unwrap();
    let problems: Vec<&str> = problems.as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(problems.is_empty(), "at {w} x {h}:\n{}", problems.join("\n"));
}

/// Fails unless every piece of text the page shows is at a level of the
/// desktop's type scale (`assets/brand/type.css`), 12px or more, in the UI
/// face. The subtitle fits its own size between the title's and 1.5 times
/// it (`LAYOUT` checks it).
fn keeps_to_the_type_scale(page: &mut Cdp, at: &str) {
    let problems = browser::type_scale_problems(page, "#subtitle");
    assert!(problems.is_empty(), "{at}:\n{}", problems.join("\n"));
}

fn num(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or_else(|| panic!("{key} in {v}"))
}

/// The page's size request `size:<dir>:...` as numbers.
fn asked(messages: &[String], dir: &str) -> Vec<f64> {
    let m = messages.iter().find(|m| m.starts_with(&format!("size:{dir}:"))).unwrap_or_else(|| panic!("no size:{dir} in {messages:?}"));
    m.split(':').skip(2).map(|p| p.parse().unwrap()).collect()
}

fn drag(page: &mut Cdp, dir: &str, dx: f64, dy: f64) -> Vec<String> {
    sent(page);
    let js = format!(
        r#"(async () => {{
          const g = document.querySelector('.droid-grip.{dir}');
          const at = (type, x, y) => g.dispatchEvent(new PointerEvent(type, {{ bubbles: true, cancelable: true, pointerId: 3, button: 0, buttons: 1, screenX: x, screenY: y }}));
          at("pointerdown", 500, 500);
          at("pointermove", 500 + {dx}, 500 + {dy});
          await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
          at("pointerup", 500 + {dx}, 500 + {dy});
          return true;
        }})()"#
    );
    page.eval(&js).unwrap();
    sent(page)
}

#[test]
#[allow(clippy::too_many_lines)] // one story, read top to bottom
fn the_page_frames_the_character_at_any_size() {
    let Some(exe) = browser::find_or_skip("the_page_frames_the_character_at_any_size") else { return };
    let th = home_with_droid();
    let h = th.path();
    let _daemon = start_daemon(h);
    let url = std::fs::read_to_string(th.home.instance_data_dir("agent").join("avatar-url")).unwrap();
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.call("Emulation.setDeviceMetricsOverride", json!({"width": 360, "height": 480, "deviceScaleFactor": 1, "mobile": false})).unwrap();
    page.open_with(&[IPC, FRAME, RESIZE].join("\n"), url.trim()).unwrap();
    wait_for(Duration::from_secs(30), "the character", || {
        page.eval("document.body && document.body.dataset.character === 'ready'").ok()?.as_bool()?.then_some(())
    });

    // The window learns the character's shapes: from its chin (100 px of
    // art down, less the crop's 20, over the crop's 200 wide) to its end.
    let messages = wait_for(Duration::from_secs(10), "the character's shapes", || {
        let m = page.eval("window.__sent.slice()").ok()?;
        m.as_array()?.iter().any(|m| m.as_str().is_some_and(|m| m.starts_with("aspect:"))).then_some(m)
    });
    assert!(messages.as_array().unwrap().iter().any(|m| m == "aspect:0.4000:1.9000"), "{messages}");
    sent(&mut page);

    // Short, default and tall at the same width: the same scale and top,
    // and more of the character as the window grows.
    let short = resize(&mut page, 360, 300);
    let default = resize(&mut page, 360, 480);
    let tall = resize(&mut page, 360, 684);
    let resized = page.eval("window.fakeCharacter.resized").unwrap().as_u64().unwrap();
    assert!(resized >= 3, "the character's resize() ran: {resized}");
    for f in [&short, &default, &tall] {
        assert!((num(f, "scale") - 1.8).abs() < 1e-9, "the width sets the scale: {f}");
        assert!((num(f, "y") + 36.0).abs() < 1e-9, "the crop's top stays at the window's top: {f}");
        assert!((num(f, "x") + 90.0).abs() < 1e-9, "the crop centred across: {f}");
    }
    let shows: Vec<f64> = [&short, &default, &tall].iter().map(|f| num(f, "shows")).collect();
    assert!(shows[0] < shows[1] && shows[1] < shows[2], "taller shows more: {shows:?}");
    assert!((shows[2] - 1.0).abs() < 1e-9, "the tallest shows down to the figure's end: {shows:?}");
    // Shorter than the face: the character scales down to keep it.
    let squat = resize(&mut page, 360, 100);
    assert!((num(&squat, "scale") - 100.0 / 80.0).abs() < 1e-9, "the face stays in view: {squat}");

    // A corner drag keeps the shape, so the framing; the bottom edge keeps
    // the width (the scale) and changes the framing.
    resize(&mut page, 360, 480);
    let m = drag(&mut page, "se", 36.0, 48.0);
    let want = asked(&m, "se");
    assert!((want[1] / want[0] - 480.0 / 360.0).abs() < 0.01, "the same shape: {m:?}");
    assert_eq!(m.last().map(String::as_str), Some("size:end"), "{m:?}");
    assert!((want[0] - 396.0).abs() < 0.5 && (want[1] - 528.0).abs() < 0.5, "36 x 48 px along the diagonal is 10% larger: {m:?}");
    let scaled = resize(&mut page, 396, 528);
    assert!((num(&scaled, "shows") - num(&default, "shows")).abs() < 0.01, "the same framing: {scaled} {default}");
    assert!(num(&scaled, "scale") > num(&default, "scale"), "larger: {scaled}");
    let m = drag(&mut page, "sw", 36.0, -48.0);
    let want = asked(&m, "sw");
    assert!(want[0] < 396.0 && (want[1] / want[0] - 480.0 / 360.0).abs() < 0.01, "the bottom-left grip dragged right shrinks it: {m:?}");
    resize(&mut page, 360, 480);
    let m = drag(&mut page, "s", 0.0, 120.0);
    let want = asked(&m, "s");
    assert_eq!(want, [600.0], "{m:?}");
    let framed = resize(&mut page, 360, 600);
    assert!((num(&framed, "scale") - num(&default, "scale")).abs() < 1e-9, "the same scale: {framed}");
    assert!(num(&framed, "shows") > num(&default, "shows"), "more of the body: {framed}");
    assert!(!m.iter().any(|m| m == "drag"), "no window drag: {m:?}");
    page.eval("document.body.dispatchEvent(new KeyboardEvent('keydown', { key: '=', ctrlKey: true, bubbles: true, cancelable: true }))")
        .unwrap();
    assert_eq!(sent(&mut page), ["zoom:in"]);

    // The longest subtitle captions.js shows (84 characters: two rows of
    // 42), and a surface with more than fits.
    let line = "The kitchen light is off, the hall light is at forty percent; the porch is on later.";
    assert_eq!(line.chars().count(), 84);
    page.eval(&format!("const s = document.getElementById('subtitle'); s.textContent = {}; s.classList.add('shown'); true", json!(line)))
        .unwrap();
    let rows: Vec<Value> = (0..14).map(|i| json!({"id": format!("t{i}"), "component": "Text", "text": format!("Line {i}")})).collect();
    let mut components =
        vec![json!({"id": "root", "component": "Column", "children": (0..14).map(|i| format!("t{i}")).collect::<Vec<_>>()})];
    components.extend(rows);
    let card = json!({"surfaceId": "long", "a2ui": [
        {"version": "1.0", "createSurface": {"surfaceId": "long", "catalogId": BASIC}},
        {"version": "1.0", "updateComponents": {"surfaceId": "long", "components": components}},
    ]});
    let o = run(
        h,
        &[
            "--no-ephemeral",
            "--json",
            "devices",
            "control",
            "agent/assistant",
            "generative-ui",
            "show-surface",
            "--body",
            &card.to_string(),
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    wait_for(Duration::from_secs(20), "the surface", || {
        page.eval("!!document.querySelector('#a2ui:not([hidden]) [data-a2ui-id=\"t13\"]')").ok()?.as_bool()?.then_some(())
    });

    // The smallest, the default, the widest (short and tall) and the tallest.
    for (w, h) in [(240, 240), (360, 480), (900, 450), (900, 1600), (240, 600)] {
        resize(&mut page, w, h);
        check_layout(&mut page, w, h);
        keeps_to_the_type_scale(&mut page, &format!("at {w} x {h}"));
        let panel = page
            .eval(
                "(() => { const p = document.getElementById('a2ui').getBoundingClientRect(); const b = document.querySelector('.a2ui-body'); \
                 return { bottom: p.bottom, right: p.right, scrolls: b.scrollHeight > b.clientHeight, overflow: getComputedStyle(b).overflowY }; })()",
            )
            .unwrap();
        assert!(num(&panel, "bottom") <= f64::from(h) && num(&panel, "right") <= f64::from(w), "the surface fits at {w} x {h}: {panel}");
        if h <= 480 {
            assert_eq!(
                (&panel["scrolls"], &panel["overflow"]),
                (&json!(true), &json!("auto")),
                "the surface scrolls at {w} x {h}: {panel}"
            );
        }
    }
    // The window's ⋯ menu, open, keeps to it too.
    page.eval("document.querySelector('#droid-frame button.menu').click()").unwrap();
    wait_for(Duration::from_secs(5), "the menu", || {
        page.eval("!document.getElementById('droid-menu').hidden").ok()?.as_bool()?.then_some(())
    });
    keeps_to_the_type_scale(&mut page, "with the menu open");
}
