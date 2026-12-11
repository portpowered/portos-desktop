// Unit tests for a2ui.js, run in headless Chrome by tests/a2ui.rs (no Node
// needed). Evaluated after a2ui.js; the value of the last expression is the
// list of failures, empty when all pass.
(async () => {
  const A = globalThis.DroidA2ui;
  const failures = [];
  const eq = (name, got, want) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  const ok = (name, cond, detail) => {
    if (!cond) failures.push(`${name}${detail === undefined ? "" : `: ${JSON.stringify(detail)}`}`);
  };
  const BASIC = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
  const TV = "https://portoperatingsystem.com/a2ui/catalogs/tv/v1/catalog.json";
  const surface = (components, dataModel, catalogId) => ({
    surfaceId: "s",
    catalogId: catalogId || BASIC,
    sequence: 1,
    visible: true,
    components,
    dataModel: dataModel || {},
  });
  const draw = (components, dataModel, options, catalogId) => A.render(surface(components, dataModel, catalogId), options || {});
  const node = (drawn, id) => drawn.element.querySelector(`[data-a2ui-id="${id}"]`);

  // ---- The kitchen card --------------------------------------------------

  const kitchen = [
    { id: "root", component: "Card", child: "body" },
    { id: "body", component: "Column", children: ["title", "status", "row"] },
    { id: "title", component: "Text", text: "## Kitchen light" },
    { id: "status", component: "Text", text: { "@path": "/light/status" }, variant: "caption" },
    { id: "row", component: "Row", justify: "spaceBetween", children: ["bulb", "off"] },
    { id: "bulb", component: "Icon", name: "lock" },
    { id: "off", component: "Button", variant: "primary", child: "off-label", action: { event: { name: "turn-off" } } },
    { id: "off-label", component: "Text", text: "Turn off" },
  ];
  {
    const clicks = [];
    const drawn = draw(kitchen, { light: { status: "On" } }, { onAction: (id) => clicks.push(id) });
    const root = drawn.element.firstChild;
    eq("card: the root is the card", root.className, "a2ui-card");
    eq("heading: level 2", [node(drawn, "title").getAttribute("role"), node(drawn, "title").getAttribute("aria-level")], ["heading", "2"]);
    eq("heading: without its marks", node(drawn, "title").textContent, "Kitchen light");
    eq("binding: the data model's value", node(drawn, "status").textContent, "On");
    ok("caption: its class", node(drawn, "status").classList.contains("a2ui-caption"));
    ok("row: justify", node(drawn, "row").classList.contains("a2ui-justify-spaceBetween"));
    eq("icon: an svg path", node(drawn, "bulb").querySelectorAll("path").length, 1);
    const button = node(drawn, "off");
    eq("button: a button with its label", [button.tagName, button.type, button.textContent], ["BUTTON", "button", "Turn off"]);
    ok("button: primary", button.classList.contains("a2ui-primary"));
    button.click();
    eq("button: a click names the button", clicks, ["off"]);
    eq("button: listed", drawn.buttons.length, 1);
  }

  // ---- Text is text ------------------------------------------------------

  {
    const evil = '<img src=x onerror="window.__pwned=1"><script>window.__pwned=1</script>';
    const drawn = draw([{ id: "root", component: "Text", text: `**${evil}** and *<b>em</b>*` }]);
    const el = drawn.element.firstChild;
    eq("escape: no elements from the text but emphasis", Array.from(el.querySelectorAll("*")).map((e) => e.tagName), ["STRONG", "EM"]);
    eq("escape: the markup is shown as text", el.querySelector("strong").textContent, evil);
    eq("escape: emphasis holds text", el.querySelector("em").textContent, "<b>em</b>");
    ok("escape: nothing ran", window.__pwned === undefined);
  }
  {
    const drawn = draw([{ id: "root", component: "Text", text: { "@path": "/html" } }], { html: "<i>x</i>" });
    eq("escape: bound values too", [drawn.element.firstChild.textContent, drawn.element.querySelectorAll("i").length], ["<i>x</i>", 0]);
  }
  {
    const drawn = draw([{ id: "root", component: "Text", text: "# Big\nline *two*" }]);
    const el = drawn.element.firstChild;
    eq("markdown: heading then the rest", [el.getAttribute("aria-level"), el.textContent], ["1", "Big\nline two"]);
    eq("markdown: six hashes are not a heading", draw([{ id: "root", component: "Text", text: "###### x" }]).element.firstChild.getAttribute("role"), null);
  }
  eq("binding: a missing value is empty", draw([{ id: "root", component: "Text", text: { "@path": "/nope/x" } }]).element.textContent, "");
  eq("binding: numbers as text", draw([{ id: "root", component: "Text", text: { "@path": "/n" } }], { n: 21 }).element.textContent, "21");
  eq("binding: objects are not text", draw([{ id: "root", component: "Text", text: { "@path": "/o" } }], { o: { a: 1 } }).element.textContent, "");

  // ---- Only the catalog --------------------------------------------------

  {
    const drawn = draw([
      { id: "root", component: "Column", children: ["field", "html", "known"] },
      { id: "field", component: "TextField", label: "x" },
      { id: "html", component: "Html", html: "<b>x</b>" },
      { id: "known", component: "Divider" },
    ]);
    eq("catalog: unknown components draw nothing", Array.from(drawn.element.firstChild.children).map((e) => e.dataset.a2uiId), ["known"]);
  }
  eq("catalog: no root, nothing", draw([{ id: "x", component: "Text", text: "hi" }]).element.childElementCount, 0);
  eq("catalog: an unknown icon draws nothing", draw([{ id: "root", component: "Icon", name: "skull" }]).element.childElementCount, 0);
  eq("catalog: Timer needs the TV catalog", draw([{ id: "root", component: "Timer", mode: "STOPWATCH", startedAt: "2026-01-01T00:00:00Z" }]).element.childElementCount, 0);
  {
    const drawn = draw([
      { id: "root", component: "Column", children: ["a"] },
      { id: "a", component: "Column", children: ["root", "t"] },
      { id: "t", component: "Text", text: "once" },
    ]);
    eq("cycle: drawn once, no loop", drawn.element.textContent, "once");
  }
  {
    const drawn = draw([
      { id: "root", component: "Button", child: "inner", action: { event: { name: "a" } } },
      { id: "inner", component: "Button", child: "t", action: { event: { name: "b" } } },
      { id: "t", component: "Text", text: "x" },
    ]);
    eq("button: none inside a button", drawn.element.querySelectorAll("button").length, 1);
  }

  // ---- Images ------------------------------------------------------------

  {
    const drawn = draw([
      { id: "root", component: "Row", children: ["safe", "plain", "script", "bound"] },
      { id: "safe", component: "Image", url: "https://example.test/a.png", description: "A lamp", variant: "avatar", fit: "cover" },
      { id: "plain", component: "Image", url: "http://example.test/a.png" },
      { id: "script", component: "Image", url: "javascript:alert(1)" },
      { id: "bound", component: "Image", url: { "@path": "/u" } },
    ], { u: "data:image/png;base64,AAAA" });
    const safe = node(drawn, "safe");
    eq("image: https loads", [safe.getAttribute("src"), safe.alt, safe.referrerPolicy], ["https://example.test/a.png", "A lamp", "no-referrer"]);
    ok("image: variant and fit", safe.classList.contains("a2ui-avatar") && safe.classList.contains("a2ui-fit-cover"));
    for (const id of ["plain", "script", "bound"]) {
      eq(`image: ${id} does not load`, node(drawn, id).getAttribute("src"), null);
    }
  }

  // ---- Layout and accessibility -----------------------------------------

  {
    const drawn = draw([
      { id: "root", component: "List", direction: "horizontal", children: ["a", "b"] },
      { id: "a", component: "Text", text: "a", weight: 2, accessibility: { label: "First" } },
      { id: "b", component: "Divider", axis: "vertical" },
    ]);
    const list = drawn.element.firstChild;
    eq("list: role and items", [list.getAttribute("role"), Array.from(list.children).map((c) => c.getAttribute("role"))], ["list", ["listitem", "listitem"]]);
    ok("list: horizontal", list.classList.contains("a2ui-horizontal"));
    eq("weight: flex grow", node(drawn, "a").style.flexGrow, "2");
    eq("accessibility: label", node(drawn, "a").getAttribute("aria-label"), "First");
    ok("divider: vertical", node(drawn, "b").classList.contains("a2ui-vertical"));
  }

  // ---- Timer -------------------------------------------------------------

  {
    let t = Date.parse("2026-01-01T00:00:00Z");
    const drawn = draw(
      [{ id: "root", component: "Timer", mode: "COUNTDOWN", endsAt: "2026-01-01T00:01:05Z", label: "Pasta", doneText: "Ready" }],
      {},
      { now: () => t },
      TV,
    );
    const time = () => drawn.element.querySelector(".a2ui-timer-time").textContent;
    eq("timer: counts down", time(), "1:05");
    t += 6000;
    drawn.timers.forEach((tick) => tick(t));
    eq("timer: ticks", time(), "0:59");
    t += 60000;
    drawn.timers.forEach((tick) => tick(t));
    eq("timer: done text at the end", time(), "Ready");
    eq("timer: label", drawn.element.querySelector(".a2ui-timer-label").textContent, "Pasta");
  }

  // ---- The panel ---------------------------------------------------------

  {
    const posts = [];
    let shows = 0;
    let answer = null;
    const parent = document.createElement("div");
    document.body.appendChild(parent);
    const panel = A.create({
      parent,
      post: (path, body) => {
        posts.push([path, body]);
        return new Promise((resolve) => (answer = resolve));
      },
      show: () => (shows += 1),
    });
    ok("panel: hidden at first", panel.panel.hidden);
    panel.apply({ ...surface(kitchen, { light: { status: "On" } }), surfaceId: "kitchen" });
    ok("panel: shown with a surface", !panel.panel.hidden && document.body.classList.contains("a2ui-open"));
    eq("panel: a new surface brings the window forward", shows, 1);
    const button = () => panel.panel.querySelector('[data-a2ui-id="off"]');
    button().click();
    eq("panel: a click posts the surface and button ids", posts, [["/v1/surface/action", { surfaceId: "kitchen", componentId: "off" }]]);
    ok("panel: the button waits for the answer", button().disabled);
    button().click();
    eq("panel: no second click while waiting", posts.length, 1);
    answer(204);
    // The answer settles on later microtasks: let them run.
    await new Promise((resolve) => setTimeout(resolve, 0));
    ok("panel: the button is back after the answer", !button().disabled);
    eq("panel: the answer is kept", button().dataset.a2uiStatus, "204");
    panel.apply({ ...surface(kitchen, { light: { status: "Off" } }), surfaceId: "kitchen", sequence: 2 });
    eq("panel: an update redraws", panel.panel.querySelector('[data-a2ui-id="status"]').textContent, "Off");
    eq("panel: an update does not bring the window forward", shows, 1);
    panel.panel.querySelector(".a2ui-dismiss").click();
    eq("panel: put away posts hide", posts[1], ["/v1/surface/hide", { surfaceId: "kitchen" }]);
    ok("panel: put away hides", panel.panel.hidden && !document.body.classList.contains("a2ui-open"));
    panel.apply({ ...surface(kitchen), surfaceId: "kitchen", sequence: 3, visible: false });
    ok("panel: an invisible surface stays hidden", panel.panel.hidden);
    panel.apply({ ...surface(kitchen), surfaceId: "other" });
    ok("panel: another surface shows", !panel.panel.hidden);
    eq("panel: another surface brings the window forward", shows, 2);
    panel.apply(null);
    ok("panel: closed", panel.panel.hidden && panel.panel.querySelector(".a2ui-body").childElementCount === 0);
    parent.remove();
  }
  return failures;
})();
