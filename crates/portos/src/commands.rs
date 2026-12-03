//! Command dispatch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use portos_config::{Home, load_snapshot, plan, read_plugin};
use serde_json::{Value, json};

use crate::client::{Client, Need};
use crate::exit::{self, Failure};
use crate::output::Out;
use crate::{Cli, CloudCmd, Command, ConfigCmd, DevicesCmd, InstancesCmd, PluginCmd, serve};

pub async fn run(cli: Cli) -> Result<(), Failure> {
    let home = Home::resolve(cli.home.clone());
    let out = Out { json: cli.json };
    let ne = cli.no_ephemeral;
    match cli.command {
        Command::Init => {
            let created = home.init()?;
            out.init(&home, created);
            Ok(())
        }
        Command::Daemon { service } => serve::daemon(home, service).await,
        Command::Stop => {
            let client = Client::connect(&home, true, Need::Nothing).await?;
            let r = client.call("daemon/stop", Value::Null).await;
            client.close().await;
            r?;
            if !out.json {
                println!("Stop requested.");
            }
            Ok(())
        }
        Command::AppServer { listen } => serve::app_server(home, &listen).await,
        Command::Mcp => serve::mcp(home, ne).await,
        Command::Status => one_shot(&home, ne, Need::Nothing, "daemon/status", Value::Null, |v, daemon| out.status(v, daemon)).await,
        Command::Config(ConfigCmd::Validate) => validate(&home, out),
        Command::Config(ConfigCmd::Plan) => config_plan(&home, out).await,
        Command::Config(ConfigCmd::Apply) => {
            let client = Client::connect(&home, true, Need::Nothing).await.map_err(|f| {
                if f.code == exit::NO_DAEMON {
                    Failure::new(exit::NO_DAEMON, "no daemon is running; the configuration applies when `portos daemon` starts (check it with `portos config validate`)")
                } else {
                    f
                }
            })?;
            let r = client.call("config/apply", Value::Null).await;
            client.close().await;
            out.plan_or_report(&r?);
            Ok(())
        }
        Command::Instances(InstancesCmd::List) => {
            one_shot(&home, ne, Need::Nothing, "instances/list", Value::Null, |v, _| out.instances(v)).await
        }
        Command::Devices(DevicesCmd::List { query, interface }) => {
            let params = json!({"query": query, "interface": interface});
            one_shot(&home, ne, Need::All, "endpoints/query", strip_nulls(params), |v, _| out.devices(v)).await
        }
        Command::Devices(DevicesCmd::Show { target }) => {
            let need = need_for(&home, &target);
            one_shot(&home, ne, need, "attributes/query", json!({"target": target}), |v, _| out.attributes(v)).await
        }
        Command::Devices(DevicesCmd::Control { target, capability, message, body, timeout_ms }) => {
            let body: Option<Value> = match body {
                Some(b) => Some(serde_json::from_str(&b).map_err(|e| Failure::new(exit::USAGE, format!("--body is not valid JSON: {e}")))?),
                None => None,
            };
            let need = need_for(&home, &target);
            let params = strip_nulls(json!({
                "target": target,
                "message": format!("{capability}/{message}"),
                "body": body,
                "timeoutMs": timeout_ms,
            }));
            one_shot(&home, ne, need, "message/dispatch", params, |v, _| out.dispatch(v)).await
        }
        Command::Plugin(PluginCmd::List) => {
            out.plugins(&list_plugins(&home));
            Ok(())
        }
        Command::Plugin(PluginCmd::Install { from, force }) => install_plugin(&home, &from, force, out),
        Command::Cloud(CloudCmd::Status) => one_shot(&home, ne, Need::Nothing, "cloud/status", Value::Null, |v, _| out.value(v)).await,
        Command::Cloud(CloudCmd::Link) => one_shot(&home, ne, Need::Nothing, "cloud/link", Value::Null, |v, _| out.value(v)).await,
        Command::Cloud(CloudCmd::Unlink) => one_shot(&home, ne, Need::Nothing, "cloud/unlink", Value::Null, |v, _| out.value(v)).await,
    }
}

async fn one_shot(
    home: &Home,
    no_ephemeral: bool,
    need: Need,
    method: &str,
    params: Value,
    print: impl FnOnce(&Value, bool),
) -> Result<(), Failure> {
    let client = Client::connect(home, no_ephemeral, need).await?;
    let result = client.call(method, params).await;
    let daemon = client.is_daemon();
    client.close().await;
    print(&result?, daemon);
    Ok(())
}

/// A temporary runtime starts only the instance a target names, when it
/// names one (`instance/native-id` or a local route ID); otherwise all.
fn need_for(home: &Home, target: &str) -> Need {
    let named = if let Some(rest) = target.strip_prefix("local:") {
        rest.split(':').nth(1)
    } else {
        target.split_once('/').map(|(i, _)| i)
    };
    match (named, load_snapshot(home)) {
        (Some(i), Ok(d)) if d.instances.contains_key(i) => Need::Instances(BTreeSet::from([i.to_owned()])),
        _ => Need::All,
    }
}

fn strip_nulls(mut v: Value) -> Value {
    if let Value::Object(m) = &mut v {
        m.retain(|_, x| !x.is_null());
    }
    v
}

fn validate(home: &Home, out: Out) -> Result<(), Failure> {
    match load_snapshot(home) {
        Ok(d) => {
            out.valid(&d.instances.keys().cloned().collect::<Vec<_>>());
            Ok(())
        }
        Err(issues) => {
            out.invalid(&issues);
            Err(Failure::silent(exit::INVALID_CONFIG))
        }
    }
}

async fn config_plan(home: &Home, out: Out) -> Result<(), Failure> {
    // Against the daemon's running state when there is one; otherwise
    // against nothing running (what `portos daemon` would do at start).
    let client = Client::connect(home, true, Need::Nothing).await;
    if let Ok(client) = client {
        let r = client.call("config/plan", Value::Null).await;
        client.close().await;
        out.plan_or_report(&r?);
        return Ok(());
    }
    match load_snapshot(home) {
        Ok(d) => {
            out.plan_or_report(&json!(plan(&d, &BTreeMap::new(), None)));
            Ok(())
        }
        Err(issues) => {
            out.invalid(&issues);
            Err(Failure::silent(exit::INVALID_CONFIG))
        }
    }
}

fn list_plugins(home: &Home) -> Vec<Value> {
    let mut found = Vec::new();
    let Ok(ids) = std::fs::read_dir(home.plugins_dir()) else { return found };
    for id in ids.filter_map(Result::ok) {
        let Ok(versions) = std::fs::read_dir(id.path()) else { continue };
        for v in versions.filter_map(Result::ok) {
            found.push(match read_plugin(&v.path()) {
                Ok(p) => json!({
                    "id": p.manifest.plugin.id,
                    "version": p.manifest.plugin.version,
                    "name": p.manifest.plugin.name,
                    "signed": p.signed,
                    "path": p.dir.display().to_string(),
                }),
                Err(e) => json!({
                    "id": id.file_name().to_string_lossy(),
                    "version": v.file_name().to_string_lossy(),
                    "error": e,
                    "path": v.path().display().to_string(),
                }),
            });
        }
    }
    found
}

fn install_plugin(home: &Home, from: &Path, force: bool, out: Out) -> Result<(), Failure> {
    let plugin = read_plugin(from).map_err(|e| Failure::new(exit::FAILURE, format!("{}: {e}", from.display())))?;
    let (id, version) = (&plugin.manifest.plugin.id, &plugin.manifest.plugin.version);
    portos_domain::validate_name("plugin id", id).map_err(|e| Failure::new(exit::FAILURE, e.to_string()))?;
    let dest = home.plugin_dir(id, version);
    if dest.exists() && !force {
        return Err(Failure::new(exit::FAILURE, format!("{id} {version} is already installed; pass --force to replace it")));
    }
    home.init()?;
    let parent = dest.parent().ok_or_else(|| Failure::new(exit::FAILURE, "invalid plugin directory"))?;
    std::fs::create_dir_all(parent)?;
    // Copy beside the destination, then swap it in.
    let staging = parent.join(format!(".{version}.installing"));
    let _ = std::fs::remove_dir_all(&staging);
    copy_dir(from, &staging)?;
    read_plugin(&staging).map_err(|e| Failure::new(exit::FAILURE, format!("copied plugin does not verify: {e}")))?;
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(&staging, &dest)?;
    out.installed(id, version, &dest);
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let ty = e.file_type()?;
        let target = to.join(e.file_name());
        if ty.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(e.path(), &target)?;
        }
        // Symlinks are skipped: a plugin release is a plain tree.
    }
    Ok(())
}
