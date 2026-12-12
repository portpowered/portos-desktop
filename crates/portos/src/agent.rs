//! `portos agent`: set up the droid (the bundled `agent` plugin).

use std::path::{Path, PathBuf};

use portos_agent::doctor::{self, DoctorInput, PluginCheck};
use portos_config::{Home, Trust, TrustState, read_plugin};
use serde_json::{Map, Value, json};

use crate::AgentCmd;
use crate::client::{Client, Need};
use crate::exit::{self, Failure};
use crate::output::Out;

/// The droid's instance ID.
pub const INSTANCE: &str = "agent";
const PLUGIN: &str = "agent";

pub async fn run(home: &Home, ne: bool, cmd: AgentCmd, out: Out) -> Result<(), Failure> {
    match cmd {
        AgentCmd::Doctor => {
            let d = doctor_for(home);
            print_doctor(&d, out);
            if d.ready { Ok(()) } else { Err(Failure::silent(exit::UNAVAILABLE)) }
        }
        AgentCmd::Setup { from, codex, copy_codex_auth, force } => setup(home, ne, from, codex, copy_codex_auth, force, out).await,
        AgentCmd::Avatar { file } => {
            portos_agent::vrm::check(&file)?;
            let dest = data_dir(home)?.join("avatar.vrm");
            std::fs::copy(&file, &dest).map_err(|e| Failure::new(exit::FAILURE, format!("cannot copy {}: {e}", file.display())))?;
            set_config(home, ne, &[("vrm", json!(dest.display().to_string()))], out).await
        }
        AgentCmd::WakeEnroll { wavs } => {
            let model = portos_agent::wake::template::enroll(&wavs)?;
            let dest = data_dir(home)?.join("wake.json");
            model.save(&dest).map_err(|e| Failure::new(exit::FAILURE, format!("cannot write {}: {e}", dest.display())))?;
            set_config(home, ne, &[("wake_engine", json!("template")), ("wake_model", json!(dest.display().to_string()))], out).await
        }
    }
}

fn instance_file(home: &Home) -> PathBuf {
    home.instances_dir().join(format!("{INSTANCE}.toml"))
}

/// The instance's `[config]`, or `None` when there is no instance.
fn current_config(home: &Home) -> Result<Option<Map<String, Value>>, Failure> {
    let file = instance_file(home);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Failure::new(exit::FAILURE, format!("{}: {e}", file.display()))),
    };
    let doc: toml::Value = toml::from_str(&text).map_err(|e| Failure::new(exit::INVALID_CONFIG, format!("{}: {e}", file.display())))?;
    let config = doc.get("config").map(|c| serde_json::to_value(c).unwrap_or(Value::Null));
    Ok(Some(match config {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }))
}

/// The droid's data directory, which must exist only once there is an instance.
fn data_dir(home: &Home) -> Result<PathBuf, Failure> {
    if current_config(home)?.is_none() {
        return Err(Failure::new(exit::TARGET, "there is no droid yet; run `portos agent setup` first"));
    }
    let dir = home.instance_data_dir(INSTANCE);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn set_config(home: &Home, ne: bool, pairs: &[(&str, Value)], out: Out) -> Result<(), Failure> {
    let mut config =
        current_config(home)?.ok_or_else(|| Failure::new(exit::TARGET, "there is no droid yet; run `portos agent setup` first"))?;
    for (k, v) in pairs {
        config.insert((*k).to_owned(), v.clone());
    }
    call(home, ne, "instances/update", json!({"instance": INSTANCE, "config": config}), out).await
}

async fn call(home: &Home, ne: bool, method: &str, params: Value, out: Out) -> Result<(), Failure> {
    let client = Client::connect(home, ne, Need::Nothing).await?;
    let r = client.call(method, params).await;
    client.close().await;
    let v = r?;
    out.instance_edited(if method == "instances/create" { "Created" } else { "Updated" }, &v);
    Ok(())
}

fn doctor_for(home: &Home) -> doctor::Doctor {
    let config = current_config(home).ok().flatten();
    let codex_path = config.as_ref().and_then(|c| c.get("codex_path")).and_then(Value::as_str).map(PathBuf::from);
    let beside = installed_bin_dir(home);
    let realtime = config.as_ref().and_then(|c| c.get("voice")).and_then(Value::as_str) == Some("realtime");
    let data = Some(home.instance_data_dir(INSTANCE));
    doctor::run(&DoctorInput { codex_path, beside, instance: config.is_some(), plugin: plugin_check(home), realtime, data })
}

/// The release the instance names (the newest installed one before there is
/// an instance), as the trust check sees it.
fn plugin_check(home: &Home) -> Option<PluginCheck> {
    let named = std::fs::read_to_string(instance_file(home))
        .ok()
        .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
        .and_then(|v| v.get("instance")?.get("version")?.as_str().map(str::to_owned));
    let dir = match named {
        Some(version) => home.plugin_dir(PLUGIN, &version),
        None => installed_bin_dir(home)?.parent()?.to_owned(),
    };
    let trust = Trust::of_home(home);
    let version = dir.file_name()?.to_string_lossy().into_owned();
    Some(match read_plugin(&dir, &trust.keys) {
        Ok(plugin) => {
            let state = trust.state(&plugin);
            let refusal = if state == TrustState::Refused { trust.refusal(&plugin) } else { None };
            PluginCheck { version, trust: state.label().to_owned(), refusal }
        }
        Err(e) => PluginCheck { version, trust: TrustState::Refused.label().to_owned(), refusal: Some(format!("plugin {PLUGIN}: {e}")) },
    })
}

/// Whether two plugin release folders hold the same files.
fn same_release(a: &Path, b: &Path) -> bool {
    use portos_config::signing::statement;
    matches!((statement(a), statement(b)), (Ok(x), Ok(y)) if x == y)
}

/// The `bin` folder of the newest installed agent release.
fn installed_bin_dir(home: &Home) -> Option<PathBuf> {
    let versions = home.plugin_dir(PLUGIN, "x").parent()?.to_owned();
    let mut found: Vec<PathBuf> =
        std::fs::read_dir(versions).ok()?.filter_map(Result::ok).map(|e| e.path().join("bin")).filter(|p| p.is_dir()).collect();
    found.sort();
    found.pop()
}

fn print_doctor(d: &doctor::Doctor, out: Out) {
    if out.json {
        out.value(&serde_json::to_value(d).unwrap_or(Value::Null));
        return;
    }
    match &d.codex {
        Some(c) => {
            let version = c.version.as_deref().unwrap_or("does not run");
            println!("Codex:   {} {version}", c.path.display());
        }
        None => println!("Codex:   not found"),
    }
    println!("Claude:  {}", d.claude.as_ref().map_or_else(|| "not found".to_owned(), |p| p.display().to_string()));
    println!("Droid:   {}", if d.instance { "set up" } else { "not set up" });
    if let Some(p) = &d.plugin {
        println!("Plugin:  agent {} ({})", p.version, p.trust);
    }
    if let Some(r) = &d.realtime {
        match (r.state.as_str(), &r.refusal) {
            ("works", _) => println!("Realtime: works (the last call went through with this Codex)"),
            ("refused", Some(why)) => println!("Realtime: refused by this Codex ({why})"),
            ("refused", None) => println!("Realtime: refused by this Codex"),
            _ => println!("Realtime: unknown until a realtime call is tried"),
        }
    }
    if let Some(host) = d.codex.as_ref().and_then(|c| c.code_mode_host) {
        let file = doctor::code_mode_host_file();
        if host {
            println!("Code mode: {file} beside Codex");
        } else {
            println!("Code mode: missing ({file} is not beside Codex; the droid's brain tools fail without it)");
        }
    }
    for a in &d.advice {
        println!("- {a}");
    }
}

async fn setup(
    home: &Home,
    ne: bool,
    from: Option<PathBuf>,
    codex: Option<PathBuf>,
    copy_auth: bool,
    force: bool,
    out: Out,
) -> Result<(), Failure> {
    home.init()?;
    let from = from
        .or_else(|| portos_config::bundled_plugin(PLUGIN))
        .ok_or_else(|| Failure::new(exit::FAILURE, "the agent plugin is not bundled with this portos; pass --from <plugin dir>"))?;
    let plugin = read_plugin(&from, &[]).map_err(|e| Failure::new(exit::FAILURE, format!("{}: {e}", from.display())))?;
    let version = plugin.manifest.plugin.version.clone();
    // A copy of the same version with other files (left by an earlier
    // build, before an upgrade) is replaced: only the bundled files load
    // without `allow_unsigned`.
    let installed = home.plugin_dir(PLUGIN, &version);
    remove_stray_webview_data(&installed);
    if force || !installed.join("plugin.toml").is_file() || !same_release(&from, &installed) {
        portos_config::install_plugin(home, &from, true).map_err(|e| Failure::new(exit::FAILURE, e.to_string()))?;
    }
    let portos = std::env::current_exe()?;
    let mut set = vec![("portos_path", json!(portos.display().to_string()))];
    if let Some(c) = &codex {
        set.push(("codex_path", json!(c.display().to_string())));
    }
    if current_config(home)?.is_some() {
        set_config(home, ne, &set, out).await?;
    } else {
        let mut config: Map<String, Value> = set.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
        // No wake word until `portos agent wake-enroll` makes one, so the
        // droid starts (click the character to talk).
        config.insert("wake_engine".into(), json!("off"));
        let params = json!({"instance": INSTANCE, "plugin": PLUGIN, "version": version, "config": config});
        call(home, ne, "instances/create", params, out).await?;
    }
    if copy_auth {
        copy_codex_auth(home)?;
    }
    let d = doctor_for(home);
    print_doctor(&d, out);
    if d.ready { Ok(()) } else { Err(Failure::silent(exit::UNAVAILABLE)) }
}

/// The avatar window's webview data folder that Port OS 0.5.0 left inside
/// the installed release on Windows (`bin/portos-avatar.exe.WebView2`, the
/// `WebView2` default), which made the release differ from the bundled one.
/// The window now keeps it under the droid's data. Best effort: the folder
/// is moved aside first, which fails, changing nothing, while a 0.5.0 window
/// still has it open.
fn remove_stray_webview_data(installed: &Path) {
    let stray = installed.join("bin").join("portos-avatar.exe.WebView2");
    if !stray.is_dir() {
        return;
    }
    let aside = installed.join("bin").join(".portos-avatar.exe.WebView2.removing");
    let _ = std::fs::remove_dir_all(&aside);
    if std::fs::rename(&stray, &aside).is_ok() {
        let _ = std::fs::remove_dir_all(&aside);
    }
}

/// Copies the user's Codex sign-in (`~/.codex/auth.json`) into the droid's
/// own Codex home, so it needs no sign-in of its own. Opt-in.
fn copy_codex_auth(home: &Home) -> Result<(), Failure> {
    let user_home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| user_home.map(|h| h.join(".codex")));
    let src = codex_home.map(|h| h.join("auth.json")).filter(|p| p.is_file()).ok_or_else(|| {
        Failure::new(
            exit::FAILURE,
            "no Codex sign-in to copy (~/.codex/auth.json); sign in with `codex login`, or let the droid show a code",
        )
    })?;
    let dest_dir = home.instance_data_dir(INSTANCE).join("codex");
    std::fs::create_dir_all(&dest_dir)?;
    copy_private(&src, &dest_dir.join("auth.json"))
}

fn copy_private(src: &Path, dest: &Path) -> Result<(), Failure> {
    let _ = std::fs::remove_file(dest);
    let bytes = std::fs::read(src).map_err(|e| Failure::new(exit::FAILURE, format!("{}: {e}", src.display())))?;
    crate::commands::write_private(dest, &bytes).map_err(|e| Failure::new(exit::FAILURE, format!("{}: {e}", dest.display())))
}
