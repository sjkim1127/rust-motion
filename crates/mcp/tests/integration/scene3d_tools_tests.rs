//! The declarative 3D scene tools (#249): create, apply and inspect over JSON-RPC.

use base64::Engine as _;
use rust_motion_mcp::session::McpSession;
use rust_motion_mcp::McpServer;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn server_in(root: &std::path::Path) -> McpServer {
    McpServer::with_session(Arc::new(Mutex::new(McpSession::with_media_root(root))))
}

/// Call a tool and return `(is_error, text)`.
fn call(server: &mut McpServer, name: &str, arguments: Value) -> (bool, String) {
    let message = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let response = server
        .handle_message(&message.to_string())
        .expect("response");
    let response: Value = serde_json::from_str(&response).expect("json");
    let result = &response["result"];
    (
        result["isError"].as_bool().expect("isError"),
        result["content"][0]["text"]
            .as_str()
            .expect("text")
            .to_string(),
    )
}

fn ok(server: &mut McpServer, name: &str, arguments: Value) -> Value {
    let (is_error, text) = call(server, name, arguments);
    assert!(!is_error, "{name} failed: {text}");
    serde_json::from_str(&text).expect("json payload")
}

fn error(server: &mut McpServer, name: &str, arguments: Value) -> String {
    let (is_error, text) = call(server, name, arguments);
    assert!(is_error, "{name} unexpectedly succeeded: {text}");
    text
}

fn node<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|n| n["id"] == id)
        .unwrap_or_else(|| panic!("no node {id}"))
}

fn table_scene() -> Value {
    json!({
        "nodes": [
            { "id": "table", "shape": { "type": "box", "size": [1.2, 0.75, 0.8] } },
            { "id": "cup", "shape": { "type": "cylinder", "radius": 0.05, "height": 0.1 }, "place": { "on": "table" } },
            { "id": "lamp", "shape": { "type": "cylinder", "radius": 0.1, "height": 1.2 },
              "place": { "next_to": "table", "side": "left", "gap": 0.1 } }
        ],
        "camera": { "frame": { "margin": 0.1 } }
    })
}

#[test]
fn tools_are_listed() {
    let mut server = McpServer::new();
    let response = server
        .handle_message(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .expect("response");
    let response: Value = serde_json::from_str(&response).expect("json");
    let names: Vec<&str> = response["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for name in ["scene3d_create", "scene3d_apply", "scene3d_inspect"] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
}

#[test]
fn create_returns_resolved_facts() {
    let root = tempfile::tempdir().expect("root");
    let mut server = server_in(root.path());
    let result = ok(
        &mut server,
        "scene3d_create",
        json!({ "document": table_scene() }),
    );
    let report = &result["report"];
    assert_eq!(node(report, "cup")["world_aabb"]["min"][1], json!(0.375));
    assert_eq!(node(report, "lamp")["world_aabb"]["max"][0], json!(-0.7));
    assert_eq!(report["out_of_frame"], json!([]));
    assert_eq!(report["interpenetrations"], json!([]));
    assert_eq!(
        report["camera"]["framed"]["targets"],
        json!(["table", "cup", "lamp"])
    );

    let inspected = ok(
        &mut server,
        "scene3d_inspect",
        json!({ "include_document": true }),
    );
    assert_eq!(&inspected["report"], report);
    assert_eq!(
        inspected["document"]["nodes"][1]["place"],
        json!({ "on": "table" })
    );
}

#[test]
fn errors_carry_codes_and_leave_the_scene_unchanged() {
    let root = tempfile::tempdir().expect("root");
    let mut server = server_in(root.path());

    assert!(error(&mut server, "scene3d_inspect", json!({})).contains("scene3d_create first"));
    assert!(
        error(&mut server, "scene3d_apply", json!({ "ops": [] })).contains("scene3d_create first")
    );

    let mut cyclic = table_scene();
    cyclic["nodes"][0]["place"] = json!({ "on": "cup" });
    let text = error(&mut server, "scene3d_create", json!({ "document": cyclic }));
    assert!(text.contains("[relation_cycle]"), "{text}");

    let mut missing = table_scene();
    missing["nodes"][1]["place"] = json!({ "on": "shelf" });
    let text = error(
        &mut server,
        "scene3d_create",
        json!({ "document": missing }),
    );
    assert!(text.contains("[missing_id]"), "{text}");

    ok(
        &mut server,
        "scene3d_create",
        json!({ "document": table_scene() }),
    );
    let before = ok(&mut server, "scene3d_inspect", json!({}));
    let text = error(
        &mut server,
        "scene3d_apply",
        json!({ "ops": [
            { "op": "set", "id": "cup", "path": "shape.radius", "value": 0.2 },
            { "op": "place", "id": "cup", "on": "shelf" }
        ]}),
    );
    assert!(text.contains("[missing_id] operation 1 rejected"), "{text}");
    assert_eq!(ok(&mut server, "scene3d_inspect", json!({})), before);

    let text = error(
        &mut server,
        "scene3d_apply",
        json!({ "ops": [{ "op": "explode" }] }),
    );
    assert!(text.contains("[parse]"), "{text}");
}

#[test]
fn apply_reports_changed_and_removed_nodes() {
    let root = tempfile::tempdir().expect("root");
    let mut server = server_in(root.path());
    ok(
        &mut server,
        "scene3d_create",
        json!({ "document": table_scene() }),
    );

    let result = ok(
        &mut server,
        "scene3d_apply",
        json!({ "ops": [
            { "op": "set", "id": "table", "path": "shape.size", "value": [1.2, 0.9, 0.8] },
            { "op": "remove", "id": "lamp" }
        ]}),
    );
    // Raising the table moves the cup that rests on it; the camera reframes the rest.
    assert_eq!(result["changed"], json!(["table", "cup"]));
    assert_eq!(result["removed"], json!(["lamp"]));
    assert_eq!(
        node(&result["report"], "cup")["world_aabb"]["min"][1],
        json!(0.45)
    );
    assert_eq!(
        result["report"]["camera"]["framed"]["targets"],
        json!(["table", "cup"])
    );

    // Pushing the cup into the table is reported as a fact, not rejected.
    let result = ok(
        &mut server,
        "scene3d_apply",
        json!({ "ops": [
            { "op": "set", "id": "cup", "path": "place", "value": null },
            { "op": "set", "id": "cup", "path": "position", "value": [0.0, 0.4, 0.0] }
        ]}),
    );
    let hits = result["report"]["interpenetrations"]
        .as_array()
        .expect("array");
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (&hits[0]["a"], &hits[0]["b"]),
        (&json!("table"), &json!("cup"))
    );
}

#[test]
fn gltf_assets_load_through_the_media_sandbox() {
    let root = tempfile::tempdir().expect("root");
    // A 2 m wide, 0.5 m tall triangle.
    let mut bin = Vec::new();
    for v in [[-1.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.5, 0.0]] {
        for c in v {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let gltf = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bin)
        )}],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len() }],
        "accessors": [{ "bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
    });
    std::fs::write(root.path().join("sign.gltf"), gltf.to_string()).expect("write");

    let mut server = server_in(root.path());
    let mut document = table_scene();
    document["nodes"].as_array_mut().expect("nodes").push(json!({
        "id": "sign", "shape": { "type": "gltf", "path": "sign.gltf" }, "place": { "on": "table" }
    }));
    let result = ok(
        &mut server,
        "scene3d_create",
        json!({ "document": document }),
    );
    let sign = node(&result["report"], "sign");
    assert_eq!(sign["size"], json!([2.0, 0.5, 0.0]));
    assert_eq!(sign["world_aabb"]["min"][1], json!(0.375));

    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("x.gltf"), gltf.to_string()).expect("write");
    let mut escaping = table_scene();
    escaping["nodes"]
        .as_array_mut()
        .expect("nodes")
        .push(json!({
            "id": "x", "shape": { "type": "gltf", "path": outside.path().join("x.gltf") }
        }));
    let text = error(
        &mut server,
        "scene3d_create",
        json!({ "document": escaping }),
    );
    assert!(text.contains("[asset]"), "{text}");
}

/// Call a tool and return the whole `result`, with every content part.
fn raw(server: &mut McpServer, name: &str, arguments: Value) -> Value {
    let message = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let response = server
        .handle_message(&message.to_string())
        .expect("response");
    let response: Value = serde_json::from_str(&response).expect("json");
    response["result"].clone()
}

fn image_size(part: &Value) -> (u32, u32) {
    assert_eq!(part["type"], "image");
    assert_eq!(part["mimeType"], "image/png");
    let png = base64::engine::general_purpose::STANDARD
        .decode(part["data"].as_str().expect("data"))
        .expect("base64");
    let picture = image::load_from_memory(&png).expect("a PNG");
    (picture.width(), picture.height())
}

#[test]
fn render_before_create_says_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = server_in(dir.path());

    let text = error(&mut server, "scene3d_render", json!({}));

    assert!(text.contains("scene3d_create"), "{text}");
}

#[test]
fn render_returns_an_image_of_the_current_scene() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = server_in(dir.path());
    ok(
        &mut server,
        "scene3d_create",
        json!({ "document": {
            "viewport": { "width": 640, "height": 360 },
            "nodes": [ { "id": "block", "shape": { "type": "box", "size": [1.0, 1.0, 1.0] } } ]
        } }),
    );

    let result = raw(&mut server, "scene3d_render", json!({}));

    assert_eq!(result["isError"], false, "{result}");
    let summary = result["content"][0]["text"].as_str().expect("text");
    assert!(summary.contains("CPU preview"), "{summary}");
    assert_eq!(image_size(&result["content"][1]), (640, 360));

    let small = raw(&mut server, "scene3d_render", json!({ "max_side": 320 }));
    assert_eq!(image_size(&small["content"][1]), (320, 180));

    let text = error(&mut server, "scene3d_render", json!({ "max_side": 10 }));
    assert!(text.contains("max_side"), "{text}");
}

#[test]
fn the_instructions_say_that_scenes_can_be_drawn() {
    let mut server = McpServer::new();
    let response = server
        .handle_message(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
        .expect("response");
    let response: Value = serde_json::from_str(&response).expect("json");
    let instructions = response["result"]["instructions"]
        .as_str()
        .expect("instructions");

    assert!(instructions.contains("scene3d_render"), "{instructions}");
    assert!(
        !instructions.contains("not rendered to images"),
        "{instructions}"
    );
}

#[test]
fn a_session_poisoned_by_a_panic_still_answers() {
    let root = tempfile::tempdir().expect("root");
    let session = Arc::new(Mutex::new(McpSession::with_media_root(root.path())));
    let held = Arc::clone(&session);
    std::thread::spawn(move || {
        let _session = held.lock().expect("lock");
        panic!("a tool panics while it holds the session");
    })
    .join()
    .expect_err("the thread panics");
    let mut server = McpServer::with_session(session);

    ok(
        &mut server,
        "scene3d_create",
        json!({ "document": table_scene() }),
    );

    let response = server
        .handle_message(
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"motion://project"}}"#,
        )
        .expect("response");
    let response: Value = serde_json::from_str(&response).expect("json");
    assert!(response.get("result").is_some(), "{response}");
}

/// A self-contained glTF of one triangle.
fn triangle_gltf() -> String {
    let bin: Vec<u8> = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bin)
        )}],
        "bufferViews": [{ "buffer": 0, "byteLength": bin.len() }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
    })
    .to_string()
}

fn model_scene(path: &str) -> Value {
    json!({ "document": { "nodes": [ { "id": "m", "shape": { "type": "gltf", "path": path } } ] } })
}

#[test]
fn a_refused_path_says_nothing_about_what_is_outside_the_media_root() {
    let base = tempfile::tempdir().expect("base");
    let root = base.path().join("root");
    let outside = base.path().join("outside");
    std::fs::create_dir(&root).expect("root");
    std::fs::create_dir(&outside).expect("outside");
    std::fs::write(outside.join("there.gltf"), triangle_gltf()).expect("write");
    let absolute = format!("{}/", outside.display());
    // Each pair names a file that exists and one that does not.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut pairs = vec![
        (
            "../outside/there.gltf".to_string(),
            "../outside/absent.gltf".to_string(),
        ),
        (
            format!("{absolute}there.gltf"),
            format!("{absolute}absent.gltf"),
        ),
        (
            format!("file://{absolute}there.gltf"),
            format!("file://{absolute}absent.gltf"),
        ),
    ];
    // Links that the user keeps in the root and that lead out of it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside, root.join("folder")).expect("link");
        symlink(outside.join("there.gltf"), root.join("there.gltf")).expect("link");
        symlink("../outside/absent.gltf", root.join("absent.gltf")).expect("link");
        pairs.push((
            "folder/there.gltf".to_string(),
            "folder/absent.gltf".to_string(),
        ));
        pairs.push(("there.gltf".to_string(), "absent.gltf".to_string()));
    }
    let mut server = server_in(&root);
    ok(&mut server, "project_create", json!({ "name": "p" }));
    let target = outside.canonicalize().expect("canonical");

    for (there, absent) in pairs {
        let refusals = |server: &mut McpServer, path: &str| {
            [
                error(server, "scene3d_create", model_scene(path)),
                error(
                    server,
                    "asset_import",
                    json!({ "path": path, "kind": "audio" }),
                ),
            ]
        };
        let found = refusals(&mut server, &there);
        let missing = refusals(&mut server, &absent);

        for (found, missing) in found.iter().zip(&missing) {
            assert!(found.contains("outside the media root"), "{there}: {found}");
            assert_eq!(
                found.replace(&there, "X"),
                missing.replace(&absent, "X"),
                "{there}"
            );
            // Only what the caller wrote is said back, not where it leads.
            if !there.contains(&absolute) {
                assert!(!found.contains(&target.display().to_string()), "{found}");
            }
        }
    }
}

#[test]
fn an_absolute_path_inside_the_media_root_is_read() {
    let base = tempfile::tempdir().expect("base");
    let root = base.path().join("root");
    std::fs::create_dir(&root).expect("root");
    std::fs::write(root.join("tri.gltf"), triangle_gltf()).expect("write");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut spellings = vec![root.clone(), root.canonicalize().expect("canonical")];
    // A root that is reached through a link, as `/tmp` is on macOS.
    #[cfg(unix)]
    {
        let alias = base.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).expect("link");
        spellings.push(alias);
    }

    for given in &spellings {
        let mut server = server_in(given);
        ok(&mut server, "project_create", json!({ "name": "p" }));
        // Every spelling of the folder, whichever one the server was given.
        for (i, folder) in spellings.iter().enumerate() {
            let path = folder.join("tri.gltf");
            let path = path.to_str().expect("utf-8");
            ok(&mut server, "scene3d_create", model_scene(path));
            ok(
                &mut server,
                "asset_import",
                json!({ "path": path, "kind": "audio", "asset_id": format!("a{i}") }),
            );
        }
    }
}
