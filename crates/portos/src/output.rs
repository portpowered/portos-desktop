//! Human and JSON output. JSON output is the local API result as is.

use std::fmt::Write as _;
use std::path::Path;

use portos_config::{ConfigIssues, Home};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub struct Out {
    pub json: bool,
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn table(rows: &[Vec<String>]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> =
        (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|x| x.chars().count()).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for r in rows {
        let mut line = String::new();
        for (i, cell) in r.iter().enumerate() {
            if i + 1 == r.len() {
                line.push_str(cell);
            } else {
                let _ = write!(line, "{cell:<w$}  ", w = widths[i]);
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

impl Out {
    #[allow(clippy::unused_self)]
    fn print_json(self, v: &Value) {
        println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
    }

    pub fn value(self, v: &Value) {
        self.print_json(v);
    }

    pub fn init(self, home: &Home, created: bool) {
        if self.json {
            self.print_json(&json!({
                "home": home.root().display().to_string(),
                "config": home.config_file().display().to_string(),
                "created": created,
            }));
        } else if created {
            println!("Created {}", home.config_file().display());
            println!("Add instances in {}", home.instances_dir().display());
        } else {
            println!("{} is already initialized", home.root().display());
        }
    }

    pub fn status(self, v: &Value, daemon: bool) {
        if self.json {
            let mut v = v.clone();
            v["daemon"] = json!(daemon);
            return self.print_json(&v);
        }
        println!("Port OS {}", s(&v["version"]));
        println!("home:          {}", s(&v["home"]));
        println!("installation:  {}", s(&v["installationId"]));
        if daemon && v["starting"] == true {
            println!("daemon:        starting instances (up {}s)", v["uptimeSeconds"]);
        } else if daemon {
            println!("daemon:        running (up {}s)", v["uptimeSeconds"]);
        } else {
            println!("daemon:        not running");
        }
        println!("instances:     {} configured, {} ready", v["instances"]["configured"], v["instances"]["ready"]);
        if v["lastKnownGood"] == true {
            println!("configuration: invalid; running the last known good one, nothing shared (see `portos config validate`)");
        }
        for f in v["lastApply"]["failed"].as_array().into_iter().flatten() {
            println!("last apply:    {} did not {}: {}", s(&f["instance"]), s(&f["action"]), s(&f["error"]));
        }
        if daemon {
            println!("devices:       {}", v["routes"]);
        }
        let cloud = if v["cloud"]["linked"] == true { "linked" } else { "not linked" };
        println!("cloud:         {cloud}");
    }

    pub fn enabled(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        let (id, state) = (s(&v["instance"]), if v["enabled"] == true { "enabled" } else { "disabled" });
        if v["changed"] != true {
            println!("{id} is already {state}.");
        } else if v["applied"] == true {
            println!("{id} is now {state}.");
        } else {
            println!("{id} is now {state} in its file; it takes effect when a daemon or app-server starts.");
        }
    }

    /// One local event: a JSON line with `--json`, else a short line.
    pub fn event(self, e: &Value) {
        if self.json {
            return println!("{e}");
        }
        let line = match e["type"].as_str().unwrap_or_default() {
            "instance" => {
                let error = e["lastError"].as_str().map_or_else(String::new, |m| format!(" ({m})"));
                format!("instance {} {}{error}", s(&e["instance"]), s(&e["status"]))
            }
            "apply" => format!("apply: {} change(s), {} failed", e["changes"], e["failed"]),
            "attributes" => format!("attributes {} {}", s(&e["route"]), e["attributes"]),
            "routes" => format!("routes of {} changed", s(&e["instance"])),
            "progress" => {
                let done = e["fraction"].as_f64().map_or_else(String::new, |f| format!(" {:.0}%", f * 100.0));
                let message = e["message"].as_str().map_or_else(String::new, |m| format!(" {m}"));
                format!("progress {} {}{done}{message}", s(&e["instance"]), e["dispatchId"].as_str().unwrap_or_else(|| s(&e["request"])))
            }
            "gap" => format!("gap: {} event(s) missed", e["missed"]),
            other => format!("{other} {e}"),
        };
        match e["seq"].as_u64() {
            Some(seq) => println!("{seq:>6} {line}"),
            None => println!("{:>6} {line}", "-"),
        }
    }

    /// One daemon log line: `{seq, text}` as a JSON line with `--json`,
    /// else the text.
    pub fn log_line(self, l: &Value) {
        if self.json {
            return println!("{l}");
        }
        match l["text"].as_str() {
            Some(text) => println!("{text}"),
            None => println!("-- {} line(s) missed --", l["missed"]),
        }
    }

    /// `instances create|update|delete`.
    pub fn instance_edited(self, verb: &str, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        let id = s(&v["instance"]);
        if v["changed"] != true {
            println!("{id} already has that configuration.");
        } else if v["applied"] == true {
            println!("{verb} {id} ({}); applied.", s(&v["file"]));
        } else {
            println!("{verb} {id} ({}); it takes effect when a daemon or app-server starts.", s(&v["file"]));
        }
    }

    pub fn restarted(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        println!("Restarted {}.", s(&v["instance"]));
    }

    pub fn instances(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        let list = v["instances"].as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            println!("No instances configured.");
            return;
        }
        let mut rows = vec![vec!["INSTANCE".into(), "PLUGIN".into(), "STATUS".into(), "DEVICES".into(), "ERROR".into()]];
        for i in &list {
            rows.push(vec![
                s(&i["id"]).into(),
                format!("{} {}", s(&i["plugin"]), s(&i["version"])),
                s(&i["status"]).into(),
                i["routes"].to_string(),
                s(&i["lastError"]).into(),
            ]);
        }
        print!("{}", table(&rows));
    }

    pub fn devices(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        let list = v["routes"].as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            println!("No devices found.");
            return;
        }
        let mut rows = vec![vec!["NAME".into(), "ID".into(), "INTERFACES".into(), "AVAILABILITY".into()]];
        for r in &list {
            let ifaces: Vec<String> = r["interfaces"]
                .as_array()
                .map_or_default(|a| a.iter().map(|i| s(&i["name"]).rsplit('/').next().unwrap_or("").to_owned()).collect());
            rows.push(vec![
                s(&r["displayName"]).into(),
                format!("{}/{}", s(&r["instanceId"]), s(&r["nativeId"])),
                ifaces.join(","),
                s(&r["availability"]).into(),
            ]);
        }
        print!("{}", table(&rows));
    }

    pub fn attributes(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        if let Some(m) = v["attributes"].as_object() {
            for (k, val) in m {
                // Canonical attributes wrap a scalar as `{"value": ...}`.
                let val = match val.as_object() {
                    Some(o) if o.len() == 1 => o.get("value").unwrap_or(val),
                    _ => val,
                };
                println!("{k} = {}", val.as_str().map_or_else(|| val.to_string(), str::to_owned));
            }
        }
    }

    pub fn dispatch(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        println!("{}: {}", s(&v["route"]["displayName"]), s(&v["outcome"]));
        if let Some(body) = v["response"].get("body").filter(|b| b.as_object().is_some_and(|m| !m.is_empty())) {
            println!("{}", serde_json::to_string_pretty(body).unwrap_or_default());
        }
    }

    /// `messages/status`: the recent commands, or one.
    pub fn commands(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        let one = [v.clone()];
        let list = v["messages"].as_array().map_or(&one[..], Vec::as_slice);
        if list.is_empty() {
            return println!("No commands since the daemon started.");
        }
        for c in list {
            let interface = s(&c["message"]["namespace"]).rsplit('/').next().unwrap_or_default();
            let detail = if let Some(error) = c["error"]["message"].as_str() {
                format!(" ({error})")
            } else {
                let done = c["progress"]["fraction"].as_f64().map_or_else(String::new, |f| format!(" {:.0}%", f * 100.0));
                let message = c["progress"]["message"].as_str().map_or_else(String::new, |m| format!(" {m}"));
                format!("{done}{message}")
            };
            println!(
                "{}  {}  {}/{} {}{detail}  {}",
                s(&c["dispatchId"]),
                s(&c["routeName"]),
                interface,
                s(&c["message"]["name"]),
                s(&c["state"]),
                s(&c["startedAt"])
            );
        }
    }

    pub fn valid(self, instances: &[String]) {
        if self.json {
            self.print_json(&json!({"valid": true, "instances": instances}));
        } else {
            println!("Configuration is valid ({} instance{}).", instances.len(), if instances.len() == 1 { "" } else { "s" });
        }
    }

    pub fn invalid(self, issues: &ConfigIssues) {
        if self.json {
            let list: Vec<Value> = issues.0.iter().map(|i| json!({"file": i.file.display().to_string(), "message": i.message})).collect();
            self.print_json(&json!({"valid": false, "issues": list}));
        } else {
            eprintln!("Configuration is invalid:");
            for i in &issues.0 {
                eprintln!("  {}: {}", i.file.display(), i.message);
            }
        }
    }

    /// A plan (`actions`) or an apply report (`results`).
    pub fn plan_or_report(self, v: &Value) {
        if self.json {
            return self.print_json(v);
        }
        let items = v["actions"].as_array().or_else(|| v["results"].as_array()).cloned().unwrap_or_default();
        if items.is_empty() {
            println!("No instances configured.");
        }
        for a in &items {
            let mut line = format!("{:<8} {}", s(&a["action"]), s(&a["instance"]));
            if let Some(r) = a["reason"].as_str() {
                let _ = write!(line, " ({r})");
            }
            if a["ok"] == false {
                let _ = write!(line, "  FAILED: {}", s(&a["error"]));
            }
            println!("{line}");
        }
    }

    pub fn plugins(self, list: &[Value]) {
        if self.json {
            return self.print_json(&json!({"plugins": list}));
        }
        if list.is_empty() {
            println!("No plugins installed.");
            return;
        }
        let mut rows = vec![vec!["PLUGIN".into(), "VERSION".into(), "NAME".into(), "SIGNATURE".into(), "TRUST".into()]];
        for p in list {
            let name = p["error"].as_str().map_or_else(|| s(&p["name"]).to_owned(), |e| format!("INVALID: {e}"));
            rows.push(vec![s(&p["id"]).into(), s(&p["version"]).into(), name, s(&p["signature"]).into(), s(&p["trust"]).into()]);
        }
        print!("{}", table(&rows));
    }

    pub fn removed(self, id: &str, version: &str, dir: &Path) {
        if self.json {
            self.print_json(&json!({"id": id, "version": version, "path": dir.display().to_string(), "removed": true}));
        } else {
            println!("Removed {id} {version} from {}", dir.display());
        }
    }

    /// `trust` is a `TrustState` label: a release signed by a trusted key,
    /// or the copy bundled with this `portos`, loads as it is; any other
    /// loads only with `allow_unsigned`.
    pub fn installed(self, id: &str, version: &str, dir: &Path, (signature, key): (&str, Option<&str>), trust: &str) {
        if self.json {
            self.print_json(&json!({
                "id": id, "version": version, "path": dir.display().to_string(), "signature": signature, "key": key, "trust": trust,
            }));
        } else {
            println!("Installed {id} {version} in {}", dir.display());
            match (trust, signature) {
                ("trusted-key" | "bundled", _) => {}
                (_, "untrusted") => eprintln!(
                    "note: signed by {}, which is not in [plugins] trusted_keys; it loads only with allow_unsigned = true",
                    key.unwrap_or("?")
                ),
                _ => eprintln!(
                    "note: the plugin is unsigned and not the copy bundled with this portos; it loads only with [plugins] allow_unsigned = true"
                ),
            }
        }
    }

    pub fn keygen(self, file: &Path, public: &str) {
        if self.json {
            self.print_json(&json!({"privateKeyFile": file.display().to_string(), "publicKey": public}));
        } else {
            println!("Wrote the private key to {}. Keep it secret.", file.display());
            println!("Public key (add to [plugins] trusted_keys):\n{public}");
        }
    }

    pub fn doctor(self, checks: &[Value], ok: bool) {
        if self.json {
            return self.print_json(&json!({"ok": ok, "checks": checks}));
        }
        for c in checks {
            println!("{:<5} {}: {}", s(&c["status"]), s(&c["check"]), s(&c["message"]));
        }
        println!("{}", if ok { "No problems found." } else { "Problems found; see the lines marked fail." });
    }

    pub fn secret_set(self, instance: &str, name: &str) {
        if self.json {
            self.print_json(&json!({"instance": instance, "name": name, "stored": true}));
        } else {
            println!("Stored secret {name} for instance {instance}.");
        }
    }

    pub fn signed(self, id: &str, version: &str, key: &str) {
        if self.json {
            self.print_json(&json!({"id": id, "version": version, "key": key}));
        } else {
            println!("Signed {id} {version} with {key}");
        }
    }
}
