use super::*;
use crate::mesh3d::Mesh3D;
use crate::scene::Color;
use crate::scene3d::render_scene3d_software;
use base64::Engine as _;
use serde_json::json;
use std::sync::Arc;

const TOLERANCE: f32 = 1e-4;

fn doc(value: serde_json::Value) -> Scene3DDocument {
    Scene3DDocument::from_value(value).expect("valid document")
}

fn resolved(document: &Scene3DDocument) -> ResolvedScene {
    resolve(document, &mut no_assets).expect("document resolves")
}

fn error_of(value: serde_json::Value) -> DocumentError {
    let document = Scene3DDocument::from_value(value).expect("schema-valid document");
    resolve(&document, &mut no_assets).expect_err("document must not resolve")
}

fn close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < TOLERANCE,
        "expected {expected}, got {actual}"
    );
}

/// The scene from the #249 acceptance criteria. The only numbers are sizes, the gap and the margin.
fn cup_table_lamp() -> serde_json::Value {
    json!({
        "viewport": { "width": 640, "height": 360 },
        "background": "#000000",
        "nodes": [
            { "id": "table", "shape": { "type": "box", "size": [1.2, 0.75, 0.8] },
              "material": { "color": "#8b5a2b" } },
            { "id": "cup", "shape": { "type": "cylinder", "radius": 0.08, "height": 0.2 },
              "material": { "color": "#c0392b" }, "place": { "on": "table" } },
            { "id": "lamp", "shape": { "type": "cylinder", "radius": 0.12, "height": 1.4 },
              "material": { "color": "#f1c40f" },
              "place": { "next_to": "table", "side": "left", "gap": 0.1 } }
        ],
        "camera": { "frame": { "margin": 0.1 } }
    })
}

#[test]
fn document_round_trips_through_json() {
    let mut value = cup_table_lamp();
    value["nodes"]
        .as_array_mut()
        .expect("nodes")
        .push(json!({ "id": "duck", "shape": { "type": "gltf", "path": "duck.glb" },
                      "position": [2.0, 0.0, 0.0], "rotation_deg": [0.0, 90.0, 0.0], "scale": 0.5 }));
    value["lights"] = json!([
        { "type": "ambient", "intensity": 0.2 },
        { "type": "directional", "direction": [0.0, -1.0, 0.0] },
        { "type": "point", "position": [0.0, 2.0, 0.0], "range": 5.0 }
    ]);
    let document = doc(value);
    let text = serde_json::to_string(&document).expect("serialize");
    assert_eq!(
        Scene3DDocument::from_json(&text).expect("reparse"),
        document
    );
}

#[test]
fn unknown_fields_are_rejected() {
    let error = Scene3DDocument::from_value(json!({
        "nodes": [{ "id": "a", "shape": { "type": "sphere", "radius": 1.0 }, "positon": [0, 0, 0] }]
    }))
    .expect_err("typo must fail");
    assert_eq!(error.code(), "parse");
    assert!(error.to_string().contains("positon"), "{error}");
}

#[test]
fn relations_resolve_without_coordinates() {
    let scene = resolved(&doc(cup_table_lamp()));
    let table = scene.node("table").expect("table").world_aabb;
    let cup = scene.node("cup").expect("cup").world_aabb;
    let lamp = scene.node("lamp").expect("lamp").world_aabb;

    // The table sits at the origin because it has no position and no relation.
    close(table.min.y, -0.375);
    close(table.max.y, 0.375);

    // The cup rests on the table top, centered.
    close(cup.min.y, table.max.y);
    close(cup.center().x, table.center().x);
    close(cup.center().z, table.center().z);

    // The lamp stands 10 cm left of the table, on the same floor, centered in depth.
    close(lamp.max.x, table.min.x - 0.1);
    close(lamp.min.y, table.min.y);
    close(lamp.center().z, table.center().z);
}

#[test]
fn next_to_supports_every_side_and_offsets_apply_to_on() {
    let base = |place: serde_json::Value| {
        doc(json!({
            "nodes": [
                { "id": "a", "shape": { "type": "box", "size": [2.0, 1.0, 2.0] }, "position": [1.0, 0.5, -3.0] },
                { "id": "b", "shape": { "type": "box", "size": [0.5, 0.5, 0.5] }, "place": place }
            ]
        }))
    };
    let world = |place| resolved(&base(place)).node("b").expect("b").world_aabb;

    close(
        world(json!({ "next_to": "a", "side": "right", "gap": 0.25 }))
            .min
            .x,
        2.25,
    );
    close(world(json!({ "next_to": "a", "side": "left" })).max.x, 0.0);
    close(
        world(json!({ "next_to": "a", "side": "front", "gap": 0.5 }))
            .min
            .z,
        -1.5,
    );
    close(world(json!({ "next_to": "a", "side": "back" })).max.z, -4.0);

    let on = world(json!({ "on": "a", "offset": [0.5, -0.25] }));
    close(on.min.y, 1.0);
    close(on.center().x, 1.5);
    close(on.center().z, -3.25);
}

#[test]
fn placement_uses_rotated_and_scaled_bounds_and_follows_chains() {
    let scene = resolved(&doc(json!({
        "nodes": [
            { "id": "top", "shape": { "type": "box", "size": [0.2, 0.2, 0.2] }, "place": { "on": "middle" } },
            { "id": "middle", "shape": { "type": "box", "size": [1.0, 0.2, 0.2] },
              "rotation_deg": [0.0, 0.0, 90.0], "scale": 2.0, "place": { "on": "base" } },
            { "id": "base", "shape": { "type": "plane", "width": 4.0, "depth": 4.0 }, "position": [0.0, -1.0, 0.0] }
        ]
    })));
    let middle = scene.node("middle").expect("middle").world_aabb;
    // Rotated 90 degrees about Z and scaled by 2, the 1 m bar stands 2 m tall on the plane.
    close(middle.min.y, -1.0);
    close(middle.size().y, 2.0);
    close(scene.node("top").expect("top").world_aabb.min.y, 1.0);
}

#[test]
fn framed_camera_keeps_every_node_inside_the_margin() {
    let document = doc(cup_table_lamp());
    let report = inspect(&resolved(&document));
    assert!(report.out_of_frame.is_empty(), "{:?}", report.out_of_frame);
    assert!(
        report.interpenetrations.is_empty(),
        "{:?}",
        report.interpenetrations
    );
    let (w, h) = (640.0, 360.0);
    let mut union = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for node in &report.nodes {
        assert_eq!(node.in_frame, InFrame::Full, "{}", node.id);
        let b = node.screen_bbox.expect("projected");
        assert!(
            b.x0 >= 0.1 * w - 0.05 && b.x1 <= 0.9 * w + 0.05,
            "{}: {b:?}",
            node.id
        );
        assert!(
            b.y0 >= 0.1 * h - 0.05 && b.y1 <= 0.9 * h + 0.05,
            "{}: {b:?}",
            node.id
        );
        union = (
            union.0.min(b.x0),
            union.1.min(b.y0),
            union.2.max(b.x1),
            union.3.max(b.y1),
        );
    }
    // The fit is tight: the scene spans most of the allowed width or height.
    let used = ((union.2 - union.0) / (0.8 * w)).max((union.3 - union.1) / (0.8 * h));
    assert!(used > 0.85, "framing leaves too much room: {used}");
}

#[test]
fn every_frame_view_frames_the_scene() {
    for view in ["front", "back", "left", "right", "top", "three_quarter"] {
        let mut value = cup_table_lamp();
        value["camera"] = json!({ "frame": { "view": view, "margin": 0.05 } });
        let report = inspect(&resolved(&doc(value)));
        assert!(
            report.out_of_frame.is_empty(),
            "{view}: {:?}",
            report.out_of_frame
        );
    }
}

#[test]
fn rendered_pixels_stay_inside_the_framed_area() {
    let mut value = cup_table_lamp();
    value["lights"] = json!([]); // flat base colors, so each node's color can be found exactly
    let scene = resolved(&doc(value));
    let (w, h) = (640u32, 360u32);
    let mut pixmap = tiny_skia::Pixmap::new(w, h).expect("pixmap");
    render_scene3d_software(
        &scene.scene,
        0.0,
        0.0,
        w as f32,
        h as f32,
        1.0,
        &mut pixmap,
        tiny_skia::Transform::identity(),
    );

    let pixel = |x: u32, y: u32| {
        let p = pixmap.pixel(x, y).expect("in bounds");
        (p.red(), p.green(), p.blue())
    };
    // Outside the 10% margin (less one pixel of anti-aliasing) everything is background.
    let (mx, my) = (w / 10 - 1, h / 10 - 1);
    for y in 0..h {
        for x in 0..w {
            let border = x < mx || x >= w - mx || y < my || y >= h - my;
            if border {
                assert_eq!(pixel(x, y), (0, 0, 0), "drawn in the margin at ({x}, {y})");
            }
        }
    }
    for (id, hex) in [
        ("table", "#8b5a2b"),
        ("cup", "#c0392b"),
        ("lamp", "#f1c40f"),
    ] {
        let c = Color::from_hex(hex).expect("color");
        let found = (0..h).any(|y| (0..w).any(|x| pixel(x, y) == (c.r, c.g, c.b)));
        assert!(found, "{id} is not visible");
    }
}

#[test]
fn inspect_reports_interpenetration() {
    let mut value = cup_table_lamp();
    // Push the cup down into the table.
    value["nodes"][1]["place"] = serde_json::Value::Null;
    value["nodes"][1]["position"] = json!([0.0, 0.3, 0.0]);
    let report = inspect(&resolved(&doc(value)));
    assert_eq!(report.interpenetrations.len(), 1);
    let hit = &report.interpenetrations[0];
    assert_eq!((hit.a.as_str(), hit.b.as_str()), ("table", "cup"));
    assert!((hit.overlap[1] - 0.175).abs() < 1e-4, "{:?}", hit.overlap);
}

#[test]
fn touching_bounds_are_not_interpenetration() {
    let report = inspect(&resolved(&doc(cup_table_lamp())));
    assert!(report.interpenetrations.is_empty());
}

#[test]
fn inspect_reports_nodes_outside_the_frame() {
    let mut value = cup_table_lamp();
    value["camera"] = json!({ "position": [0.0, 0.5, 4.0], "target": [0.0, 0.0, 0.0] });
    value["nodes"]
        .as_array_mut()
        .expect("nodes")
        .extend([
            json!({ "id": "edge", "shape": { "type": "sphere", "radius": 0.3 }, "position": [2.9, 0.0, 0.0] }),
            json!({ "id": "gone", "shape": { "type": "sphere", "radius": 0.3 }, "position": [20.0, 0.0, 0.0] }),
            json!({ "id": "behind", "shape": { "type": "sphere", "radius": 0.3 }, "position": [0.0, 0.0, 6.0] }),
        ]);
    let report = inspect(&resolved(&doc(value)));
    let facts = |id: &str| report.nodes.iter().find(|n| n.id == id).expect(id);

    assert_eq!(facts("table").in_frame, InFrame::Full);
    assert_eq!(facts("edge").in_frame, InFrame::Partial);
    assert!(facts("edge").clipped_by_frame_edge);
    assert_eq!(facts("gone").in_frame, InFrame::None);
    assert_eq!(facts("behind").in_frame, InFrame::None);
    assert!(facts("behind").clipped_by_near_plane);
    assert!(facts("behind").screen_bbox.is_none());
    assert_eq!(report.out_of_frame, ["edge", "gone", "behind"]);
}

#[test]
fn typed_errors_are_distinct() {
    let missing = error_of(json!({ "nodes": [
        { "id": "cup", "shape": { "type": "sphere", "radius": 0.1 }, "place": { "on": "ghost" } }
    ]}));
    assert_eq!(
        missing,
        DocumentError::MissingId {
            referrer: "nodes.cup.place.on".to_string(),
            missing: "ghost".to_string()
        }
    );

    let cycle = error_of(json!({ "nodes": [
        { "id": "a", "shape": { "type": "sphere", "radius": 0.1 }, "place": { "on": "b" } },
        { "id": "b", "shape": { "type": "sphere", "radius": 0.1 }, "place": { "next_to": "a", "side": "left" } }
    ]}));
    assert_eq!(
        cycle,
        DocumentError::RelationCycle {
            cycle: vec!["a".into(), "b".into(), "a".into()]
        }
    );

    let selfish = error_of(json!({ "nodes": [
        { "id": "a", "shape": { "type": "sphere", "radius": 0.1 }, "place": { "on": "a" } }
    ]}));
    assert_eq!(selfish.code(), "relation_cycle");

    let document = doc(json!({ "nodes": [
        { "id": "void", "shape": { "type": "gltf", "path": "empty.glb" } },
        { "id": "cup", "shape": { "type": "sphere", "radius": 0.1 }, "place": { "on": "void" } }
    ]}));
    let empty = resolve(&document, &mut |_: &str| Ok(Arc::new(Mesh3D::default())))
        .expect_err("empty target");
    assert_eq!(empty, DocumentError::EmptyBounds { id: "void".into() });

    let codes = [missing.code(), cycle.code(), empty.code()];
    assert_eq!(codes, ["missing_id", "relation_cycle", "empty_bounds"]);
}

#[test]
fn invalid_documents_are_rejected_not_defaulted() {
    let cases = [
        (json!({ "version": 2 }), "unsupported_version"),
        (
            json!({ "nodes": [{ "id": "", "shape": { "type": "sphere", "radius": 1.0 } }] }),
            "invalid_id",
        ),
        (
            json!({ "nodes": [
                { "id": "a", "shape": { "type": "sphere", "radius": 1.0 } },
                { "id": "a", "shape": { "type": "sphere", "radius": 1.0 } }
            ]}),
            "invalid_id",
        ),
        (
            json!({ "nodes": [{ "id": "a", "shape": { "type": "sphere", "radius": 0.0 } }] }),
            "invalid_value",
        ),
        (
            json!({ "nodes": [{ "id": "a", "shape": { "type": "box", "size": [1, -1, 1] } }] }),
            "invalid_value",
        ),
        (
            json!({ "nodes": [{ "id": "a", "shape": { "type": "sphere", "radius": 1.0 }, "material": { "color": "nope" } }] }),
            "invalid_value",
        ),
        (
            json!({ "nodes": [
                { "id": "a", "shape": { "type": "sphere", "radius": 1.0 } },
                { "id": "b", "shape": { "type": "sphere", "radius": 1.0 }, "position": [0, 0, 0], "place": { "on": "a" } }
            ]}),
            "conflicting_placement",
        ),
        (
            json!({ "nodes": [
                { "id": "a", "shape": { "type": "sphere", "radius": 1.0 } },
                { "id": "b", "shape": { "type": "sphere", "radius": 1.0 }, "place": { "next_to": "a" } }
            ]}),
            "invalid_value",
        ),
        (
            json!({ "nodes": [
                { "id": "a", "shape": { "type": "sphere", "radius": 1.0 } },
                { "id": "b", "shape": { "type": "sphere", "radius": 1.0 }, "place": { "on": "a", "next_to": "a" } }
            ]}),
            "invalid_value",
        ),
        (
            json!({ "camera": { "frame": { "targets": ["ghost"] } },
                    "nodes": [{ "id": "a", "shape": { "type": "sphere", "radius": 1.0 } }] }),
            "missing_id",
        ),
        (
            json!({ "camera": { "frame": { "margin": 0.5 } } }),
            "invalid_value",
        ),
        (
            json!({ "camera": { "position": [0, 0, 1] } }),
            "invalid_value",
        ),
        (json!({ "nodes": [] }), "invalid_value"),
        (
            json!({ "nodes": [{ "id": "a", "shape": { "type": "gltf", "path": "a.glb" } }] }),
            "asset",
        ),
    ];
    for (value, code) in cases {
        let error = error_of(value.clone());
        assert_eq!(error.code(), code, "{value}: {error}");
    }
}

#[test]
fn resolution_and_inspection_are_deterministic() {
    let document = doc(cup_table_lamp());
    let first = serde_json::to_string(&inspect(&resolved(&document))).expect("json");
    for _ in 0..3 {
        let again = serde_json::to_string(&inspect(&resolved(&document))).expect("json");
        assert_eq!(first, again);
    }
}

/// The report for the acceptance scene is checked in, so CI on every OS compares against the same
/// bytes. Regenerate with `UPDATE_SCENE3D_GOLDEN=1 cargo test -p rust-motion-rasterizer golden`.
#[test]
fn inspect_report_matches_golden_file() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/scene3d/cup_table_lamp.inspect.json"
    );
    let report = inspect(&resolved(&doc(cup_table_lamp())));
    let actual = serde_json::to_string_pretty(&report).expect("json") + "\n";
    if std::env::var_os("UPDATE_SCENE3D_GOLDEN").is_some() {
        std::fs::write(path, &actual).expect("write golden file");
    }
    let expected = std::fs::read_to_string(path).expect("golden file");
    assert_eq!(actual, expected.replace("\r\n", "\n"));
}

#[test]
fn patches_apply_atomically() {
    let document = doc(cup_table_lamp());
    let ops: Vec<PatchOp> = serde_json::from_value(json!([
        { "op": "set", "id": "cup", "path": "material.color", "value": "#2980b9" },
        { "op": "add", "node": { "id": "book", "shape": { "type": "box", "size": [0.2, 0.05, 0.3] } } },
        { "op": "place", "id": "book", "on": "table", "offset": [0.3, 0.0] },
        { "op": "next_to", "id": "lamp", "target": "table", "side": "right", "gap": 0.2 },
        { "op": "frame_camera", "view": "front", "margin": 0.05 }
    ]))
    .expect("ops");
    let (patched, scene) = apply_patch(&document, &ops, &mut no_assets).expect("patch applies");
    assert_eq!(patched.node("cup").expect("cup").material.color, "#2980b9");
    let table = scene.node("table").expect("table").world_aabb;
    let book = scene.node("book").expect("book").world_aabb;
    close(book.min.y, table.max.y);
    close(book.center().x, 0.3);
    close(
        scene.node("lamp").expect("lamp").world_aabb.min.x,
        table.max.x + 0.2,
    );
    assert!(inspect(&scene).out_of_frame.is_empty());

    // A failing operation names its index and leaves the document as it was.
    let ops: Vec<PatchOp> = serde_json::from_value(json!([
        { "op": "set", "id": "cup", "path": "material.color", "value": "#000000" },
        { "op": "set", "id": "ghost", "path": "material.color", "value": "#000000" }
    ]))
    .expect("ops");
    let error = apply_patch(&document, &ops, &mut no_assets).expect_err("must fail");
    assert_eq!(error.op_index, Some(1));
    assert_eq!(error.error.code(), "missing_id");
    assert_eq!(document, doc(cup_table_lamp()));

    // Removing a node that others are placed against fails when the result is resolved.
    let ops: Vec<PatchOp> =
        serde_json::from_value(json!([{ "op": "remove", "id": "table" }])).expect("ops");
    let error = apply_patch(&document, &ops, &mut no_assets).expect_err("dangling relation");
    assert_eq!(error.op_index, None);
    assert_eq!(error.error.code(), "missing_id");
}

#[test]
fn set_rejects_ids_unknown_fields_and_bad_paths() {
    let document = doc(cup_table_lamp());
    for (path, value) in [
        ("id", json!("mug")),
        ("shape.radiuss", json!(1.0)),
        ("material..color", json!("#ffffff")),
        ("shape.radius.inner", json!(1.0)),
    ] {
        let ops = vec![PatchOp::Set {
            id: "cup".into(),
            path: path.into(),
            value,
        }];
        let error = apply_patch(&document, &ops, &mut no_assets).expect_err(path);
        assert_eq!(error.op_index, Some(0), "{path}");
        assert_eq!(
            error.error.code(),
            "invalid_value",
            "{path}: {}",
            error.error
        );
    }

    // Clearing the relation with null and setting a position moves the cup.
    let ops = vec![
        PatchOp::Set {
            id: "cup".into(),
            path: "place".into(),
            value: serde_json::Value::Null,
        },
        PatchOp::Set {
            id: "cup".into(),
            path: "position".into(),
            value: json!([0.0, 2.0, 0.0]),
        },
    ];
    let (_, scene) = apply_patch(&document, &ops, &mut no_assets).expect("applies");
    close(scene.node("cup").expect("cup").world_aabb.center().y, 2.0);
}

#[test]
fn gltf_assets_keep_their_authored_size() {
    // A triangle from (1, 0, 0) to (3, 0.5, 0): 2 m wide, offset from the origin.
    let mut bin = Vec::new();
    for v in [[1.0f32, 0.0, 0.0], [3.0, 0.0, 0.0], [2.0, 0.5, 0.0]] {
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
    let mesh = gltf_mesh_from_bytes(gltf.to_string().as_bytes()).expect("gltf");
    let bounds = crate::scene3d::Aabb3D::from_points(&mesh.vertices);
    close(bounds.min.x, 1.0);
    close(bounds.max.x, 3.0);
    close(bounds.max.y, 0.5);

    let mesh = Arc::new(mesh);
    let mut requests = 0;
    let document = doc(json!({ "nodes": [
        { "id": "a", "shape": { "type": "gltf", "path": "tri.gltf" } },
        { "id": "b", "shape": { "type": "gltf", "path": "tri.gltf" }, "place": { "on": "a" } }
    ]}));
    let scene = resolve(&document, &mut |path: &str| {
        requests += 1;
        assert_eq!(path, "tri.gltf");
        Ok(Arc::clone(&mesh))
    })
    .expect("resolves");
    assert_eq!(requests, 1, "each path is loaded once per resolution");
    close(scene.node("b").expect("b").world_aabb.min.y, 0.5);
    assert!(matches!(
        scene.scene.nodes[0].geometry,
        crate::scene3d::Geometry3D::Mesh(_)
    ));
}

#[test]
fn a_model_cache_decodes_a_file_once_under_any_name() {
    let folder = tempfile::tempdir().expect("folder");
    let at = |name: &str| folder.path().join(name);
    // A glTF of one triangle.
    let bin: Vec<u8> = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let gltf = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bin)
        )}],
        "bufferViews": [{ "buffer": 0, "byteLength": bin.len() }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
    })
    .to_string();
    for name in ["m.gltf", "other.gltf"] {
        std::fs::write(at(name), &gltf).expect("write");
    }
    let mut models = ModelCache::default();
    let first = models.read(&at("m.gltf")).expect("reads");

    let mut names = vec!["m.gltf", "./m.gltf"];
    #[cfg(unix)]
    {
        std::fs::hard_link(at("m.gltf"), at("linked.gltf")).expect("link");
        names.push("linked.gltf");
    }
    // Another case of the letters, where the file system takes it.
    if at("M.GLTF").exists() {
        names.push("M.GLTF");
    }
    for name in names {
        let again = models.read(&at(name)).expect("reads");
        assert!(Arc::ptr_eq(&first, &again), "{name}");
    }
    let other = models.read(&at("other.gltf")).expect("reads");
    assert!(!Arc::ptr_eq(&first, &other), "each file is its own model");
}

fn picture_of(value: serde_json::Value, max_side: Option<u32>) -> (Picture, image::RgbaImage) {
    let picture = render_png(&resolved(&doc(value)), max_side).expect("renders");
    let decoded = image::load_from_memory(&picture.png)
        .expect("a PNG")
        .to_rgba8();
    assert_eq!(decoded.dimensions(), (picture.width, picture.height));
    (picture, decoded)
}

#[test]
fn render_png_uses_the_viewport_and_draws_the_nodes() {
    let (picture, image) = picture_of(
        json!({
            "viewport": { "width": 320, "height": 180 },
            "background": "#102030",
            "nodes": [ { "id": "block", "shape": { "type": "box", "size": [1.0, 1.0, 1.0] },
                         "material": { "color": "#ff0000" } } ]
        }),
        None,
    );
    assert_eq!((picture.width, picture.height), (320, 180));
    assert_eq!(image.get_pixel(0, 0).0, [16, 32, 48, 255]);
    let [r, g, b, _] = image.get_pixel(160, 90).0;
    assert!(
        u32::from(r) > 2 * u32::from(g) && u32::from(r) > 2 * u32::from(b),
        "centre pixel is not the red box: {r},{g},{b}"
    );
}

#[test]
fn render_png_shrinks_the_longer_side_to_max_side() {
    let scene = |width: u32, height: u32| {
        json!({
            "viewport": { "width": width, "height": height },
            "nodes": [ { "id": "block", "shape": { "type": "box", "size": [1.0, 1.0, 1.0] } } ]
        })
    };
    let size = |value, max_side| {
        let (picture, _) = picture_of(value, max_side);
        (picture.width, picture.height)
    };
    assert_eq!(size(scene(1600, 900), Some(320)), (320, 180));
    assert_eq!(size(scene(900, 1600), Some(320)), (180, 320));
    assert_eq!(size(scene(1600, 900), Some(4000)), (1600, 900));
}

#[test]
fn a_set_path_deeper_than_any_field_is_refused() {
    let document = doc(cup_table_lamp());
    // Nesting a value this deep overflows the stack, which no handler can catch.
    let op = PatchOp::Set {
        id: "cup".into(),
        path: "a.".repeat(100_000) + "x",
        value: json!(1),
    };

    let error = apply_patch(&document, &[op], &mut no_assets).expect_err("too deep");

    assert_eq!(error.error.code(), "invalid_value");
    assert!(error.to_string().len() < 200, "the path is not echoed");
}

/// `count` boxes of one metre, all in the same place.
fn pile(count: usize) -> InspectReport {
    let nodes: Vec<_> = (0..count)
        .map(|i| json!({ "id": format!("n{i}"), "shape": { "type": "box", "size": [1.0, 1.0, 1.0] } }))
        .collect();
    inspect(&resolved(&doc(json!({ "nodes": nodes }))))
}

#[test]
fn a_long_list_of_interpenetrations_is_cut_and_counted() {
    // 45 boxes make 990 pairs, which are all listed.
    let whole = pile(45);
    assert_eq!(whole.interpenetrations.len(), 990);
    assert!(!whole.notes.iter().any(|note| note.contains("990")));

    // 60 boxes make 1,770.
    let cut = pile(60);
    assert_eq!(cut.interpenetrations.len(), 1000);
    let first = &cut.interpenetrations[0];
    assert_eq!((first.a.as_str(), first.b.as_str()), ("n0", "n1"));
    assert!(
        cut.notes.iter().any(|note| note.contains("1770")),
        "{:?}",
        cut.notes
    );
}

#[test]
fn a_long_node_id_is_refused_without_being_repeated() {
    let scene = |id: &str| json!({ "nodes": [{ "id": id, "shape": { "type": "box", "size": [1.0, 1.0, 1.0] } }] });
    // The limit counts bytes.
    for id in ["x".repeat(256), "\u{e9}".repeat(128)] {
        resolved(&doc(scene(&id)));
    }

    for id in ["x".repeat(257), "\u{e9}".repeat(129), " ".repeat(100_000)] {
        let error = error_of(scene(&id));

        assert_eq!(error.code(), "invalid_id");
        let message = error.to_string();
        assert!(message.contains("256"), "{message}");
        assert!(message.len() < 200, "the id is repeated whole");
    }
}

/// A renderer that draws whole faces from back to front paints the floor over the cup: the
/// floor's triangles are nearer on average than a cup by its far edge.
#[test]
fn a_cup_at_the_far_side_of_a_floor_is_drawn() {
    let scene = resolved(&doc(json!({
        "viewport": { "width": 320, "height": 180 },
        "background": "#000000",
        "nodes": [
            { "id": "floor", "shape": { "type": "plane", "width": 4.0, "depth": 4.0 },
              "material": { "color": "#8b8b8b" } },
            { "id": "cup", "shape": { "type": "cylinder", "radius": 0.15, "height": 0.15 },
              "material": { "color": "#c0392b" },
              "place": { "on": "floor", "offset": [0.0, -1.4] } }
        ],
        // Flat base colors, so the cup's color can be found exactly.
        "lights": [],
        "camera": { "position": [0.0, 2.0, 4.0], "target": [0.0, 0.0, 0.0] }
    })));
    let mut pixmap = tiny_skia::Pixmap::new(320, 180).expect("pixmap");
    render_scene3d_software(
        &scene.scene,
        0.0,
        0.0,
        320.0,
        180.0,
        1.0,
        &mut pixmap,
        tiny_skia::Transform::identity(),
    );
    let cup = Color::from_hex("#c0392b").expect("color");
    let cup_pixels = pixmap
        .pixels()
        .iter()
        .filter(|p| (p.red(), p.green(), p.blue()) == (cup.r, cup.g, cup.b))
        .count();
    assert!(cup_pixels > 20, "{cup_pixels} pixels of the cup's color");
}
