use super::*;

/// A pack folder with a script and a picture, and its manifest.
fn pack() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pack");
    std::fs::create_dir_all(root.join("art")).unwrap();
    std::fs::write(root.join("character.js"), "window.portosCharacter.define({interface: 1, mount() {}});").unwrap();
    std::fs::write(root.join("art").join("face.png"), b"\x89PNG not really").unwrap();
    write(&root, &base(&root));
    (dir, root)
}

fn base(root: &Path) -> Value {
    manifest_for(
        root,
        "Test",
        "character.js",
        &["character.js", "art/face.png"],
        &[("idle", "Idle"), ("asleep", "Doze")],
        &[("wave", "Wave")],
    )
}

fn write(root: &Path, manifest: &Value) {
    std::fs::write(root.join(MANIFEST), serde_json::to_vec_pretty(manifest).unwrap()).unwrap();
}

fn reason(e: &RpcError) -> &str {
    e.data.as_ref().and_then(|d| d["reason"].as_str()).unwrap_or_default()
}

/// A change that breaks a manifest.
type Break<'a> = &'a dyn Fn(&mut Value);
#[test]
fn a_good_pack_checks_from_its_folder_or_its_manifest() {
    let (_dir, root) = pack();
    let p = check(&root).unwrap();
    assert_eq!(p.dir, root);
    assert_eq!(p.manifest.name, "Test");
    assert_eq!(p.files(), ["character.json", "character.js", "art/face.png"]);
    assert!(p.has("art/face.png") && p.has(MANIFEST) && !p.has("other.js"));
    assert_eq!(check(&root.join(MANIFEST)).unwrap(), p);
}

#[test]
fn a_missing_manifest_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let e = check(dir.path()).unwrap_err();
    assert_eq!((e.code, reason(&e)), (error_codes::INVALID_CONFIG, "CHARACTER_NOT_FOUND"));
}

#[test]
fn a_changed_or_missing_asset_is_refused() {
    let (_dir, root) = pack();
    std::fs::write(root.join("art").join("face.png"), b"\x89PNG not really!").unwrap();
    assert_eq!(reason(&check(&root).unwrap_err()), "CHARACTER_INVALID", "another size");
    std::fs::write(root.join("art").join("face.png"), b"\x89PNG not REALLY").unwrap();
    let e = check(&root).unwrap_err();
    assert!(e.message.contains("SHA-256"), "{}", e.message);
    std::fs::remove_file(root.join("art").join("face.png")).unwrap();
    assert_eq!(reason(&check(&root).unwrap_err()), "CHARACTER_INVALID");
}

#[test]
fn the_rules() {
    let (_dir, root) = pack();
    let good = base(&root);
    let with = |f: &dyn Fn(&mut Value)| {
        let mut m = good.clone();
        f(&mut m);
        parse(&m)
    };
    assert!(with(&|_| {}).is_ok());
    let invalid: &[(&str, Break)] = &[
        ("no format", &|m| drop(m.as_object_mut().unwrap().remove("format"))),
        ("format 0", &|m| m["format"] = json(0)),
        ("unknown key", &|m| m["extra"] = json(1)),
        ("empty name", &|m| m["name"] = json(" ")),
        ("long name", &|m| m["name"] = json("x".repeat(65))),
        ("no entry", &|m| drop(m.as_object_mut().unwrap().remove("entry"))),
        ("entry not listed", &|m| m["entry"] = json("other.js")),
        ("entry not a script", &|m| m["entry"] = json("art/face.png")),
        ("no assets", &|m| m["assets"] = json(Vec::<Value>::new())),
        ("parent path", &|m| m["assets"][1]["path"] = json("../face.png")),
        ("absolute path", &|m| m["assets"][1]["path"] = json("/face.png")),
        ("backslash", &|m| m["assets"][1]["path"] = json("art\\face.png")),
        ("hidden file", &|m| m["assets"][1]["path"] = json("art/.face.png")),
        ("the manifest as an asset", &|m| m["assets"][1]["path"] = json(MANIFEST)),
        ("twice", &|m| m["assets"][1]["path"] = json("Character.js")),
        ("short hash", &|m| m["assets"][1]["sha256"] = json("abc")),
        ("upper-case hash", &|m| m["assets"][1]["sha256"] = json("A".repeat(64))),
        ("no frame size", &|m| m["frame"]["width"] = json(0)),
        ("crop outside", &|m| m["frame"]["crop"] = serde_json::json!({"x": 50, "y": 0, "width": 60, "height": 10})),
        ("empty crop", &|m| m["frame"]["crop"] = serde_json::json!({"x": 0, "y": 0, "width": 0, "height": 10})),
        ("unknown framing key", &|m| m["frame"]["framing"] = serde_json::json!({"knees": 0.8})),
        ("framing in pixels", &|m| m["frame"]["framing"] = serde_json::json!({"chin": 40})),
        ("chin at the top", &|m| m["frame"]["framing"] = serde_json::json!({"chin": 0})),
        ("bottom past the art", &|m| m["frame"]["framing"] = serde_json::json!({"bottom": 1.5})),
        ("chin below the bottom", &|m| m["frame"]["framing"] = serde_json::json!({"chin": 0.6, "bottom": 0.5})),
        ("chin above the crop's top", &|m| {
            m["frame"]["crop"] = serde_json::json!({"x": 0, "y": 30, "width": 100, "height": 70});
            m["frame"]["framing"] = serde_json::json!({"chin": 0.2});
        }),
        ("no idle", &|m| drop(m["states"].as_object_mut().unwrap().remove("idle"))),
        ("unknown state", &|m| m["states"]["dancing"] = json("Dance")),
        ("bad animation", &|m| m["states"]["idle"] = json("<script>")),
        ("bad gesture", &|m| m["gestures"]["Wave"] = json("Wave")),
        ("bad voice", &|m| m["voice"] = json("Ember 2")),
        ("four lines", &|m| m["lines"] = json(vec!["a", "b", "c", "d"])),
        ("empty line", &|m| m["lines"] = json(vec![""])),
    ];
    for (what, f) in invalid {
        let e = with(*f).expect_err(what);
        assert_eq!((e.code, reason(&e)), (error_codes::INVALID_CONFIG, "CHARACTER_INVALID"), "{what}: {}", e.message);
    }
    let e = with(&|m| m["assets"][0]["bytes"] = json(MAX_BYTES + 1)).unwrap_err();
    assert_eq!(reason(&e), "CHARACTER_TOO_LARGE");
}

#[test]
fn framing_is_optional_and_read_as_fractions() {
    let (_dir, root) = pack();
    let mut m = base(&root);
    assert_eq!(parse(&m).unwrap().frame.framing, None, "a pack without framing");
    m["frame"]["crop"] = serde_json::json!({"x": 0, "y": 10, "width": 100, "height": 60});
    m["frame"]["framing"] = serde_json::json!({"chin": 0.45, "bottom": 1.0});
    let f = parse(&m).unwrap().frame;
    assert_eq!(f.framing, Some(Framing { chin: Some(0.45), bottom: Some(1.0) }));
    // Either line alone; the chin may be the bottom (a head-only character).
    for framing in [serde_json::json!({"chin": 0.3}), serde_json::json!({"bottom": 0.9}), serde_json::json!({"chin": 0.8, "bottom": 0.8})] {
        m["frame"]["framing"] = framing.clone();
        assert!(parse(&m).is_ok(), "{framing}");
    }
    // Written back as read, without the lines it does not name.
    m["frame"]["framing"] = serde_json::json!({"chin": 0.3});
    let back = serde_json::to_value(parse(&m).unwrap().frame).unwrap();
    assert_eq!(back["framing"], serde_json::json!({"chin": 0.3}));
}

#[test]
fn the_bundled_packs_frame_the_face() {
    // Claudia and the tests' fake pack name where their chins are. Their
    // manifests only: Claudia's art is in Git LFS, which CI does not fetch.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for dir in [root.join("../../assets/agents/claudia"), root.join("tests/fixtures/character")] {
        let text = std::fs::read_to_string(dir.join("character.json")).unwrap();
        let m = parse(&serde_json::from_str(&text).unwrap()).unwrap();
        let framing = m.frame.framing.unwrap_or_else(|| panic!("{}: no framing", dir.display()));
        assert!(framing.chin.is_some() && framing.bottom.is_some(), "{}", dir.display());
    }
}

fn json<T: Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap()
}

#[test]
fn a_newer_format_or_another_renderer_is_unsupported() {
    let (_dir, root) = pack();
    for (key, value) in [("format", json(2)), ("kind", json("layered")), ("kind", json("live2d")), ("kind", json("spine"))] {
        let mut m = base(&root);
        m[key] = value.clone();
        // A newer format, or another renderer, may have keys this droid does not know.
        m["parts"] = json(1);
        let e = parse(&m).unwrap_err();
        assert_eq!((e.code, reason(&e)), (error_codes::UNSUPPORTED, "CHARACTER_UNSUPPORTED"), "{key} {value}");
    }
}

#[test]
fn installing_copies_the_listed_files_only_and_replaces_the_old_pack() {
    let (dir, root) = pack();
    std::fs::write(root.join("notes.txt"), "not listed").unwrap();
    let dest = dir.path().join("data").join(DATA_DIR);
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("old.js"), "the old pack").unwrap();
    install(&check(&root).unwrap(), &dest).unwrap();
    assert!(dest.join("art").join("face.png").is_file());
    assert!(!dest.join("notes.txt").exists() && !dest.join("old.js").exists());
    assert_eq!(check(&dest).unwrap().manifest.name, "Test");
    let leftovers: Vec<_> = std::fs::read_dir(dest.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers, [DATA_DIR], "no staging folders left");
}

#[test]
fn a_pack_loads_only_from_port_os_or_the_droid_s_data() {
    let (dir, root) = pack();
    let bundled = dir.path().join("agents");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let e = resolve(Some(&root), Some(&bundled), &data).unwrap_err();
    assert!(e.contains("--trust"), "{e}");
    assert_eq!(resolve(None, Some(&bundled), &data), Ok(None));

    let installed = data.join(DATA_DIR);
    install(&check(&root).unwrap(), &installed).unwrap();
    assert_eq!(resolve(Some(&installed), None, &data).unwrap().unwrap().manifest.name, "Test");
    let shipped = bundled.join("test");
    install(&check(&root).unwrap(), &shipped).unwrap();
    assert!(resolve(Some(&shipped.join(MANIFEST)), Some(&bundled), &data).unwrap().is_some());
    assert!(resolve(Some(&shipped), None, &data).is_err(), "not without the agents folder");

    // A pack that no longer checks out is not loaded either.
    std::fs::write(installed.join("character.js"), "changed").unwrap();
    assert!(resolve(Some(&installed), None, &data).unwrap_err().contains("not loaded"));
}

#[test]
fn untrusted_is_denied() {
    let (_dir, root) = pack();
    let e = untrusted(&check(&root).unwrap());
    assert_eq!((e.code, reason(&e), e.kind()), (error_codes::DENIED, "CHARACTER_UNTRUSTED", Some("DENIED")));
}

/// Claudia's manifest and script are in Git (her portrait is in LFS, which
/// CI does not fetch): the manifest checks out, names the script's hash,
/// and the script defines character interface 1.
#[test]
fn claudia_s_manifest_and_script() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/agents/claudia");
    let manifest: Value = serde_json::from_slice(&std::fs::read(root.join(MANIFEST)).unwrap()).unwrap();
    let m = parse(&manifest).unwrap();
    let script = m.assets.iter().find(|a| Some(&a.path) == m.entry.as_ref()).unwrap();
    assert_eq!(sha256_file(&root.join(&script.path)).unwrap(), script.sha256);
    let text = std::fs::read_to_string(root.join(&script.path)).unwrap();
    assert!(text.contains("window.portosCharacter.define({interface:1,mount})"));
    for state in ["idle", "asleep", "waking", "listening", "thinking", "speaking"] {
        assert!(m.states.contains_key(state), "{state}");
    }
    for gesture in crate::gestures::builtins() {
        assert!(m.gestures.contains_key(&gesture.name), "{}", gesture.name);
    }
    assert_eq!((m.frame.width, m.frame.height), (1122, 1402));
    // Her poster (the tray's still of her) is a listed file, after her art:
    // a Port OS that does not know posters shows a pack's first image.
    let images: Vec<&str> =
        m.assets.iter().map(|a| a.path.as_str()).filter(|p| Path::new(p).extension().is_some_and(|e| e == "png")).collect();
    assert_eq!(images, ["portrait.png", "poster.png"]);
}

/// The tests' fake pack (`tests/fixtures/character`) checks out, so the
/// page tests that load it test the page, not a stale fixture.
#[test]
fn the_fixture_pack_checks_out() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/character");
    let pack = check(&root).unwrap();
    assert_eq!(pack.manifest.name, "Fake");
}
