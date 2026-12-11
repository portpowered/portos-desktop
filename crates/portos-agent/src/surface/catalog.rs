//! The components the droid's page draws, and the check of one component
//! against them.
//!
//! The catalog is the `generative-ui` 1.0 interface's (portos-backend
//! `api/common-schemas/GenerativeUiComponent*.yaml`): Text, Image, Icon, Row,
//! Column, List, Card, Divider and Timer, in A2UI 1.0's flat form. The droid
//! adds A2UI 1.0's basic `Button`, which the interface leaves out because a TV
//! surface has no interactivity: a desktop window has a mouse, and a click
//! goes back to the droid's brain as a turn, as Echo's screen does.
//!
//! One table ([`SPECS`]) is both what `get-components` reports (as JSON
//! Schema) and what [`check`] enforces, so the two cannot drift apart.

use serde_json::{Map, Value, json};

/// The A2UI version the droid renders.
pub const CATALOG_VERSION: &str = "1.0";
/// The A2UI 1.0 basic catalog.
pub const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
/// The Port OS TV catalog: the basic catalog plus `Timer`.
pub const TV_CATALOG: &str = "https://portoperatingsystem.com/a2ui/catalogs/tv/v1/catalog.json";
pub const CATALOG_IDS: [&str; 2] = [BASIC_CATALOG, TV_CATALOG];

/// The icon names the page draws: the interface's list (`GenerativeUiIconName`).
pub const ICONS: [&str; 59] = [
    "accountCircle",
    "add",
    "arrowBack",
    "arrowForward",
    "attachFile",
    "calendarToday",
    "call",
    "camera",
    "check",
    "close",
    "delete",
    "download",
    "edit",
    "event",
    "error",
    "fastForward",
    "favorite",
    "favoriteOff",
    "folder",
    "help",
    "home",
    "info",
    "locationOn",
    "lock",
    "lockOpen",
    "mail",
    "menu",
    "moreVert",
    "moreHoriz",
    "notificationsOff",
    "notifications",
    "pause",
    "payment",
    "person",
    "phone",
    "photo",
    "play",
    "print",
    "refresh",
    "rewind",
    "search",
    "send",
    "settings",
    "share",
    "shoppingCart",
    "skipNext",
    "skipPrevious",
    "star",
    "starHalf",
    "starOff",
    "stop",
    "upload",
    "visibility",
    "visibilityOff",
    "volumeDown",
    "volumeMute",
    "volumeOff",
    "volumeUp",
    "warning",
];

/// The most entries a button's action context may have.
const MAX_CONTEXT: usize = 32;
/// The longest action event name.
const MAX_EVENT_NAME: usize = 64;
/// The longest component id.
pub const MAX_ID: usize = 128;

/// What a property holds.
#[derive(Debug, Clone, Copy)]
enum Kind {
    /// A string, or `{"@path": "/pointer"}` into the data model.
    Text,
    /// A [`Kind::Text`] whose literal must be an `https://` address.
    Url,
    /// One component id.
    Child,
    /// Component ids, in order.
    Children,
    Choice(&'static [&'static str]),
    /// A share of the free space: a number over 0.
    Weight,
    Flag,
    /// An RFC 3339 time.
    Time,
    Icon,
    Accessibility,
    /// A button's `{"event": {"name", "context", "userMessage"}}`.
    Action,
}

#[derive(Debug)]
struct Field {
    name: &'static str,
    kind: Kind,
    required: bool,
    about: &'static str,
}

const fn field(name: &'static str, kind: Kind, about: &'static str) -> Field {
    Field { name, kind, required: false, about }
}

const fn required(name: &'static str, kind: Kind, about: &'static str) -> Field {
    Field { name, kind, required: true, about }
}

/// One component the page draws.
#[derive(Debug)]
pub struct Spec {
    pub name: &'static str,
    fields: &'static [Field],
    rendering: &'static str,
    /// Only in a surface whose catalog is [`TV_CATALOG`].
    tv_only: bool,
}

const ALIGN: &[&str] = &["start", "center", "end", "stretch"];
const JUSTIFY: &[&str] = &["start", "center", "end", "spaceBetween", "spaceAround", "spaceEvenly", "stretch"];

/// Every component, in the order `get-components` lists them.
pub static SPECS: &[Spec] = &[
    Spec {
        name: "Text",
        fields: &[
            required("text", Kind::Text, "The text. Simple Markdown only: `#` to `#####` headings and *emphasis* or **strong**."),
            field("variant", Kind::Choice(&["body", "caption"]), "Base text style. Default body."),
        ],
        rendering: "Text in Manrope on the droid's dark panel. `#` is the headline size, `##` the page title, `###` a section \
            heading, `####` and `#####` subsection headings; `variant: caption` is the small muted size. Emphasis is italic, \
            strong is bold. Any other Markdown, HTML or link shows as plain text.",
        tv_only: false,
    },
    Spec {
        name: "Image",
        fields: &[
            required("url", Kind::Url, "An https:// address the page fetches. No inline data."),
            field("description", Kind::Text, "What the image shows (its alt text)."),
            field("fit", Kind::Choice(&["contain", "cover", "fill", "none", "scaleDown"]), "How the image fits its box. Default fill."),
            field(
                "variant",
                Kind::Choice(&["icon", "avatar", "smallFeature", "mediumFeature", "largeFeature", "header"]),
                "Size and style. Default mediumFeature.",
            ),
        ],
        rendering: "An image at a fixed size per variant (icon 24 px, avatar a 48 px circle, small 80 px, medium 160 px high, \
            large 240 px high, header the panel's width), with the card radius. A muted box stands in while it loads or if \
            it fails.",
        tv_only: false,
    },
    Spec {
        name: "Icon",
        fields: &[required("name", Kind::Icon, "One of the A2UI basic-catalog icon names.")],
        rendering: "A 24 px Material icon outline in the text color.",
        tv_only: false,
    },
    Spec {
        name: "Row",
        fields: &[
            required("children", Kind::Children, "Ids of the children, left to right."),
            field("justify", Kind::Choice(JUSTIFY), "Arrangement along the row. Default start."),
            field("align", Kind::Choice(ALIGN), "Alignment across the row. Default center."),
        ],
        rendering: "Children left to right with an 8 px gap; a child's `weight` shares the free width.",
        tv_only: false,
    },
    Spec {
        name: "Column",
        fields: &[
            required("children", Kind::Children, "Ids of the children, top to bottom."),
            field("justify", Kind::Choice(JUSTIFY), "Arrangement down the column. Default start."),
            field("align", Kind::Choice(ALIGN), "Alignment across the column. Default stretch."),
        ],
        rendering: "Children top to bottom with an 8 px gap; a child's `weight` shares the free height.",
        tv_only: false,
    },
    Spec {
        name: "List",
        fields: &[
            required("children", Kind::Children, "Ids of the items, in order."),
            field("direction", Kind::Choice(&["vertical", "horizontal"]), "Direction of the items. Default vertical."),
            field("align", Kind::Choice(ALIGN), "Alignment across the list. Default stretch."),
        ],
        rendering: "Items in a column (or a row) with a 4 px gap; the panel scrolls when they do not fit.",
        tv_only: false,
    },
    Spec {
        name: "Card",
        fields: &[required("child", Kind::Child, "Id of the one child; use a Row or Column for several.")],
        rendering: "A raised rounded box (16 px radius, 16 px padding, a hairline border) around its child.",
        tv_only: false,
    },
    Spec {
        name: "Divider",
        fields: &[field("axis", Kind::Choice(&["horizontal", "vertical"]), "Orientation. Default horizontal.")],
        rendering: "A 1 px hairline.",
        tv_only: false,
    },
    Spec {
        name: "Timer",
        fields: &[
            required(
                "mode",
                Kind::Choice(&["COUNTDOWN", "COUNT_UP"]),
                "COUNTDOWN counts down to endsAt; COUNT_UP counts up from startedAt.",
            ),
            field("endsAt", Kind::Time, "When a COUNTDOWN reaches zero, RFC 3339 UTC. Required for COUNTDOWN."),
            field("startedAt", Kind::Time, "When a COUNT_UP started, RFC 3339 UTC. Required for COUNT_UP."),
            field("label", Kind::Text, "A label above the time."),
            field("doneText", Kind::Text, "Shown when a COUNTDOWN has passed."),
            field("showEndTime", Kind::Flag, "Also show the local clock time a COUNTDOWN ends at."),
        ],
        rendering: "Ticking time at the headline size, ticked by the page every second; gold once a countdown is done. \
            Needs the Port OS TV catalog id.",
        tv_only: true,
    },
    Spec {
        name: "Button",
        fields: &[
            required("child", Kind::Child, "Id of the label, usually a Text (or a Row with an Icon and a Text)."),
            required("action", Kind::Action, "What a click sends: {\"event\": {\"name\", \"context\", \"userMessage\"}}."),
            field("variant", Kind::Choice(&["default", "primary", "borderless"]), "Style. primary is the gold button. Default default."),
        ],
        rendering: "A Port OS button: primary is gold on ink, default is outlined, borderless is text only. A click sends the \
            action to the droid's brain as a turn (\"Screen action <name> on surface <id>. Context: ... Screen data: ...\"), \
            with `@path` values in the context read from the data model at the click. A desktop addition: the interface's \
            TV renderer has no Button.",
        tv_only: false,
    },
];

/// The spec of component `name`.
#[must_use]
pub fn spec(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.name == name)
}

/// The component names, for the interface's `supportedComponents`.
#[must_use]
pub fn names() -> Vec<&'static str> {
    SPECS.iter().map(|s| s.name).collect()
}

/// Why a component was refused. Names the component and the property,
/// never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// `UNSUPPORTED_COMPONENT` or `A2UI_INVALID`.
    pub reason: &'static str,
    pub message: String,
    pub component: Option<String>,
    pub property: Option<String>,
}

pub const UNSUPPORTED_COMPONENT: &str = "UNSUPPORTED_COMPONENT";
pub const A2UI_INVALID: &str = "A2UI_INVALID";

impl Refusal {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self { reason: A2UI_INVALID, message: message.into(), component: None, property: None }
    }

    fn at(mut self, component: &str, property: Option<&str>) -> Self {
        self.component = Some(component.to_owned());
        self.property = property.map(str::to_owned);
        self
    }
}

/// Checks one component of a surface whose catalog is `catalog`; returns
/// its id.
///
/// # Errors
/// A [`Refusal`] naming the component and property.
pub fn check(component: &Value, catalog: &str) -> Result<String, Refusal> {
    let Some(object) = component.as_object() else { return Err(Refusal::invalid("a component must be an object")) };
    let id = match object.get("id") {
        Some(Value::String(id)) if !id.is_empty() && id.chars().count() <= MAX_ID => id.clone(),
        _ => return Err(Refusal::invalid(format!("a component needs an id: a string of 1 to {MAX_ID} characters"))),
    };
    let Some(Value::String(name)) = object.get("component") else {
        return Err(Refusal::invalid(format!("component {id} needs a `component` name")).at(&id, Some("component")));
    };
    let Some(spec) = spec(name) else {
        return Err(Refusal {
            reason: UNSUPPORTED_COMPONENT,
            message: format!("component {id}: {name} is not supported (the droid draws {})", names().join(", ")),
            component: Some(id.clone()),
            property: Some("component".into()),
        });
    };
    if spec.tv_only && catalog != TV_CATALOG {
        return Err(Refusal {
            reason: UNSUPPORTED_COMPONENT,
            message: format!("component {id}: {name} needs the catalog {TV_CATALOG}"),
            component: Some(id.clone()),
            property: Some("component".into()),
        });
    }
    for key in object.keys() {
        if !matches!(key.as_str(), "id" | "component" | "weight" | "accessibility") && !spec.fields.iter().any(|f| f.name == key) {
            return Err(Refusal::invalid(format!("component {id}: {name} has no property {key}")).at(&id, Some(key)));
        }
    }
    let common = [field("weight", Kind::Weight, ""), field("accessibility", Kind::Accessibility, "")];
    for f in spec.fields.iter().chain(&common) {
        match object.get(f.name) {
            None if f.required => {
                return Err(Refusal::invalid(format!("component {id}: {name} needs {}", f.name)).at(&id, Some(f.name)));
            }
            None => {}
            Some(value) => {
                check_value(f.kind, value)
                    .map_err(|why| Refusal::invalid(format!("component {id}: {name}.{} {why}", f.name)).at(&id, Some(f.name)))?;
            }
        }
    }
    if name == "Timer" {
        let needs = if object.get("mode").and_then(Value::as_str) == Some("COUNTDOWN") { "endsAt" } else { "startedAt" };
        if !object.contains_key(needs) {
            return Err(Refusal::invalid(format!("component {id}: this Timer needs {needs}")).at(&id, Some(needs)));
        }
    }
    Ok(id)
}

/// The ids a component names as children, in order.
#[must_use]
pub fn children(component: &Value) -> Vec<&str> {
    let Some(spec) = component.get("component").and_then(Value::as_str).and_then(spec) else { return Vec::new() };
    let mut out = Vec::new();
    for f in spec.fields {
        match (f.kind, component.get(f.name)) {
            (Kind::Child, Some(Value::String(id))) => out.push(id.as_str()),
            (Kind::Children, Some(Value::Array(ids))) => out.extend(ids.iter().filter_map(Value::as_str)),
            _ => {}
        }
    }
    out
}

/// Why a value is not of its kind, as the end of a sentence.
fn check_value(kind: Kind, value: &Value) -> Result<(), String> {
    match kind {
        Kind::Text => dynamic_string(value),
        Kind::Url => {
            dynamic_string(value)?;
            match value.as_str() {
                Some(url) if !https(url) => Err("must be an https:// address".into()),
                _ => Ok(()),
            }
        }
        Kind::Child => match value.as_str() {
            Some(id) if !id.is_empty() => Ok(()),
            _ => Err("must be a component id".into()),
        },
        Kind::Children => match value.as_array() {
            Some(ids) if ids.iter().all(|v| v.as_str().is_some_and(|id| !id.is_empty())) => Ok(()),
            Some(_) => Err("must list component ids (a template child list is not supported)".into()),
            None => Err("must be a list of component ids (a template child list is not supported)".into()),
        },
        Kind::Choice(values) => match value.as_str() {
            Some(v) if values.contains(&v) => Ok(()),
            _ => Err(format!("must be one of {}", values.join(", "))),
        },
        Kind::Weight => match value.as_f64() {
            Some(w) if w > 0.0 && w.is_finite() => Ok(()),
            _ => Err("must be a number over 0".into()),
        },
        Kind::Flag => value.is_boolean().then_some(()).ok_or_else(|| "must be true or false".into()),
        Kind::Time => value.as_str().is_some_and(rfc3339).then_some(()).ok_or_else(|| "must be an RFC 3339 time".into()),
        Kind::Icon => match value.as_str() {
            Some(name) if ICONS.contains(&name) => Ok(()),
            _ => Err("must be one of the basic catalog's icon names (a custom svgPath is not supported)".into()),
        },
        Kind::Accessibility => {
            let Some(object) = value.as_object() else { return Err("must be an object".into()) };
            for (key, v) in object {
                match key.as_str() {
                    "label" | "description" => dynamic_string(v).map_err(|why| format!("{key} {why}"))?,
                    "live" if v.is_string() => {}
                    _ => return Err(format!("has no property {key}")),
                }
            }
            Ok(())
        }
        Kind::Action => action(value),
    }
}

fn action(value: &Value) -> Result<(), String> {
    let Some(object) = value.as_object() else { return Err("must be an object".into()) };
    if object.contains_key("functionCall") {
        return Err("is a function call, which is not supported: send an event".into());
    }
    if object.len() != 1 {
        return Err("must hold just an event".into());
    }
    let Some(event) = object.get("event").and_then(Value::as_object) else { return Err("must hold an event object".into()) };
    for (key, v) in event {
        match key.as_str() {
            "name" => match v.as_str() {
                Some(name) if !name.is_empty() && name.chars().count() <= MAX_EVENT_NAME => {}
                _ => return Err(format!("event name must be a string of 1 to {MAX_EVENT_NAME} characters")),
            },
            "userMessage" => dynamic_string(v).map_err(|why| format!("userMessage {why}"))?,
            "context" => {
                let Some(context) = v.as_object() else { return Err("context must be an object".into()) };
                if context.len() > MAX_CONTEXT {
                    return Err(format!("context may have at most {MAX_CONTEXT} entries"));
                }
                for v in context.values() {
                    if let Some(binding) = v.as_object().filter(|o| o.contains_key("@path")) {
                        binding_path(binding).map_err(|why| format!("context {why}"))?;
                    }
                }
            }
            _ => return Err(format!("event has no property {key}")),
        }
    }
    if !event.contains_key("name") {
        return Err("event needs a name".into());
    }
    Ok(())
}

/// A string, or a data-model binding.
fn dynamic_string(value: &Value) -> Result<(), String> {
    match value {
        Value::String(_) => Ok(()),
        Value::Object(o) => binding_path(o),
        _ => Err("must be a string or {\"@path\": \"/pointer\"} (function calls are not supported)".into()),
    }
}

fn binding_path(o: &Map<String, Value>) -> Result<(), String> {
    match (o.len(), o.get("@path").and_then(Value::as_str)) {
        (1, Some(path)) if super::pointer::valid(path) => Ok(()),
        (1, Some(_)) => Err("binds a path that is not a JSON Pointer".into()),
        _ => Err("must be a string or {\"@path\": \"/pointer\"} (function calls are not supported)".into()),
    }
}

/// An `https://` address with a host and no whitespace.
fn https(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        !host.is_empty() && !url.chars().any(|c| c.is_whitespace() || c.is_control())
    })
}

/// `YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`.
fn rfc3339(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    let num = |r: std::ops::Range<usize>| s.get(r).and_then(|t| t.parse::<u32>().ok()).unwrap_or(99);
    let date = digits(0..4)
        && b.get(4) == Some(&b'-')
        && digits(5..7)
        && b.get(7) == Some(&b'-')
        && digits(8..10)
        && matches!(b.get(10), Some(b'T' | b't'))
        && digits(11..13)
        && b.get(13) == Some(&b':')
        && digits(14..16)
        && b.get(16) == Some(&b':')
        && digits(17..19);
    if !date
        || !(1..=12).contains(&num(5..7))
        || !(1..=31).contains(&num(8..10))
        || num(11..13) > 23
        || num(14..16) > 59
        || num(17..19) > 60
    {
        return false;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    match b.get(i) {
        Some(b'Z' | b'z') => i + 1 == b.len(),
        Some(b'+' | b'-') => {
            i + 6 == b.len()
                && digits(i + 1..i + 3)
                && b[i + 3] == b':'
                && digits(i + 4..i + 6)
                && num(i + 1..i + 3) <= 23
                && num(i + 4..i + 6) <= 59
        }
        _ => false,
    }
}

/// A property's JSON Schema (draft 2020-12).
fn schema(kind: Kind, about: &str) -> Value {
    let binding =
        json!({"type": "object", "required": ["@path"], "properties": {"@path": {"type": "string"}}, "additionalProperties": false});
    let dynamic = json!({"oneOf": [{"type": "string"}, binding]});
    let mut s = match kind {
        Kind::Text => dynamic,
        Kind::Url => json!({"oneOf": [{"type": "string", "pattern": "^https://"}, binding]}),
        Kind::Child => json!({"type": "string", "minLength": 1}),
        Kind::Children => json!({"type": "array", "items": {"type": "string", "minLength": 1}}),
        Kind::Choice(values) => json!({"type": "string", "enum": values}),
        Kind::Weight => json!({"type": "number", "exclusiveMinimum": 0}),
        Kind::Flag => json!({"type": "boolean"}),
        Kind::Time => json!({"type": "string", "format": "date-time"}),
        Kind::Icon => json!({"type": "string", "enum": ICONS.as_slice()}),
        Kind::Accessibility => {
            json!({"type": "object", "properties": {"label": dynamic, "description": dynamic, "live": {"type": "string"}},
            "additionalProperties": false})
        }
        Kind::Action => json!({"type": "object", "required": ["event"], "additionalProperties": false, "properties": {"event": {
            "type": "object", "required": ["name"], "additionalProperties": false, "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": MAX_EVENT_NAME},
                "context": {"type": "object", "maxProperties": MAX_CONTEXT,
                    "description": "Sent with the click. A {\"@path\": \"/pointer\"} value is read from the data model at the click."},
                "userMessage": dynamic}}}}),
    };
    if !about.is_empty() {
        s["description"] = json!(about);
    }
    s
}

/// The `get-components` descriptor of one component: its name, the JSON
/// Schema of the component object, and how the page draws it.
fn descriptor(spec: &Spec) -> Value {
    let mut properties = Map::new();
    properties
        .insert("id".into(), json!({"type": "string", "minLength": 1, "maxLength": MAX_ID, "description": "Unique id in the surface."}));
    properties.insert("component".into(), json!({"const": spec.name}));
    let mut required = vec![json!("id"), json!("component")];
    for f in spec.fields {
        properties.insert(f.name.into(), schema(f.kind, f.about));
        if f.required {
            required.push(json!(f.name));
        }
    }
    properties.insert("weight".into(), schema(Kind::Weight, "Share of the free space in the parent Row or Column."));
    properties.insert(
        "accessibility".into(),
        schema(Kind::Accessibility, "A2UI accessibility attributes; the label is the element's accessible name."),
    );
    json!({
        "name": spec.name,
        "properties": {"type": "object", "required": required, "properties": properties, "additionalProperties": false},
        "rendering": spec.rendering,
    })
}

/// Every component's descriptor, for `get-components`.
#[must_use]
pub fn descriptors() -> Vec<Value> {
    SPECS.iter().map(descriptor).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn refused(c: &Value) -> Refusal {
        check(c, BASIC_CATALOG).unwrap_err()
    }

    #[test]
    fn checks_times() {
        for ok in ["2026-12-11T19:00:00Z", "2026-12-11T19:00:00.123Z", "2026-12-11t19:00:00+01:00", "2026-02-28T23:59:60-08:30"] {
            assert!(rfc3339(ok), "{ok}");
        }
        for bad in ["2026-12-11", "2026-13-11T19:00:00Z", "2026-12-11T19:00:00", "2026-12-11T19:00:00.Z", "2026-12-11T25:00:00Z", "x"] {
            assert!(!rfc3339(bad), "{bad}");
        }
    }

    #[test]
    fn checks_addresses() {
        assert!(https("https://example.com/a.png"));
        assert!(!https("http://example.com/a.png"));
        assert!(!https("https:///a.png"));
        assert!(!https("https://a b"));
        assert!(!https("data:image/png;base64,AAAA"));
        assert!(!https("javascript:alert(1)"));
    }

    #[test]
    fn accepts_every_component() {
        let all = [
            json!({"id": "t", "component": "Text", "text": "# Hi", "variant": "caption", "weight": 1, "accessibility": {"label": "Hi"}}),
            json!({"id": "i", "component": "Image", "url": "https://example.com/a.png", "fit": "cover", "variant": "avatar"}),
            json!({"id": "c", "component": "Icon", "name": "settings"}),
            json!({"id": "r", "component": "Row", "children": ["t"], "justify": "spaceBetween", "align": "center"}),
            json!({"id": "col", "component": "Column", "children": [], "align": "stretch"}),
            json!({"id": "l", "component": "List", "children": ["t"], "direction": "horizontal"}),
            json!({"id": "card", "component": "Card", "child": "t"}),
            json!({"id": "d", "component": "Divider", "axis": "vertical"}),
            json!({"id": "b", "component": "Button", "child": "t", "variant": "primary",
                "action": {"event": {"name": "go", "context": {"n": 1, "who": {"@path": "/who"}}, "userMessage": "Go"}}}),
            json!({"id": "u", "component": "Text", "text": {"@path": "/a/b"}}),
        ];
        for c in &all {
            assert_eq!(check(c, BASIC_CATALOG).unwrap(), c["id"].as_str().unwrap(), "{c}");
        }
        let timer = json!({"id": "tm", "component": "Timer", "mode": "COUNTDOWN", "endsAt": "2026-12-11T19:00:00Z", "showEndTime": true});
        assert_eq!(check(&timer, TV_CATALOG).unwrap(), "tm");
    }

    #[test]
    fn refuses_what_the_catalog_lacks() {
        let r = refused(&json!({"id": "f", "component": "TextField", "label": "secret value"}));
        assert_eq!(r.reason, UNSUPPORTED_COMPONENT);
        assert_eq!(r.component.as_deref(), Some("f"));
        let r = refused(&json!({"id": "tm", "component": "Timer", "mode": "COUNT_UP", "startedAt": "2026-12-11T19:00:00Z"}));
        assert_eq!(r.reason, UNSUPPORTED_COMPONENT, "Timer needs the TV catalog");
        let r = refused(&json!({"id": "t", "component": "Text", "text": "x", "html": "<b>secret value</b>"}));
        assert_eq!((r.reason, r.property.as_deref()), (A2UI_INVALID, Some("html")));
        assert!(!r.message.contains("secret value"), "{}", r.message);
    }

    #[test]
    fn refuses_bad_values_without_naming_them() {
        for (c, property) in [
            (json!({"id": "t", "component": "Text"}), "text"),
            (json!({"id": "t", "component": "Text", "text": {"call": "formatString"}}), "text"),
            (json!({"id": "t", "component": "Text", "text": {"@path": "no-slash"}}), "text"),
            (json!({"id": "t", "component": "Text", "text": "x", "variant": "h1"}), "variant"),
            (json!({"id": "i", "component": "Image", "url": "http://secret.example/x.png"}), "url"),
            (json!({"id": "c", "component": "Icon", "name": "secretIcon"}), "name"),
            (json!({"id": "c", "component": "Icon", "name": {"svgPath": "M0 0"}}), "name"),
            (json!({"id": "r", "component": "Row", "children": {"path": "/items", "componentId": "x"}}), "children"),
            (json!({"id": "r", "component": "Row", "children": ["a"], "weight": 0}), "weight"),
            (json!({"id": "b", "component": "Button", "child": "t"}), "action"),
            (json!({"id": "b", "component": "Button", "child": "t", "action": {"functionCall": {"call": "openUrl"}}}), "action"),
            (json!({"id": "b", "component": "Button", "child": "t", "action": {"event": {}}}), "action"),
            (json!({"id": "tm", "component": "Timer", "mode": "COUNTDOWN"}), "endsAt"),
        ] {
            let r = check(&c, TV_CATALOG).unwrap_err();
            assert_eq!(r.reason, A2UI_INVALID, "{c}");
            assert_eq!(r.property.as_deref(), Some(property), "{c}: {}", r.message);
            assert!(!r.message.contains("secret"), "{}", r.message);
        }
        assert!(refused(&json!({"component": "Text", "text": "x"})).component.is_none());
        assert!(refused(&json!("Text")).message.contains("object"));
    }

    #[test]
    fn lists_children() {
        assert_eq!(children(&json!({"id": "r", "component": "Row", "children": ["a", "b"]})), ["a", "b"]);
        assert_eq!(children(&json!({"id": "c", "component": "Card", "child": "a"})), ["a"]);
        assert_eq!(children(&json!({"id": "b", "component": "Button", "child": "l", "action": {"event": {"name": "x"}}})), ["l"]);
        assert_eq!(children(&json!({"id": "t", "component": "Text", "text": "x"})), Vec::<&str>::new());
    }

    #[test]
    fn descriptors_match_the_checks() {
        let d = descriptors();
        assert_eq!(d.len(), SPECS.len());
        for (descriptor, spec) in d.iter().zip(SPECS) {
            assert_eq!(descriptor["name"], spec.name);
            let props = descriptor["properties"]["properties"].as_object().unwrap();
            for f in spec.fields {
                assert!(props.contains_key(f.name), "{} {}", spec.name, f.name);
            }
            assert_eq!(props.len(), spec.fields.len() + 4, "{}", spec.name);
            assert_ne!(descriptor["rendering"].as_str().unwrap(), "");
        }
        assert_eq!(ICONS.len(), 59);
    }
}
