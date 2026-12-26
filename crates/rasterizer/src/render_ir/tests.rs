use super::*;
use crate::backend::{FrameConfig, RasterizerBackend};
use crate::scene::{
    BlendMode, Color, ImageFit, MaskMode, Scene, SceneFilter, SceneNode, Transform2D,
};
use crate::tiny_skia_backend::TinySkiaBackend;

fn color_res(id: u32, label: &str, w: u32, h: u32, lifetime: ResourceLifetime) -> ResourceDesc {
    ResourceDesc {
        id: ResourceId(id),
        label: label.into(),
        width: w,
        height: h,
        format: PixelFormat::Rgba8Unorm,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count: 1,
        usage: TextureUsage::RENDER_TARGET
            .union(TextureUsage::SAMPLED)
            .union(TextureUsage::COPY_SRC)
            .union(TextureUsage::COPY_DST),
        lifetime,
    }
}

fn mask_res(id: u32, label: &str, w: u32, h: u32, lifetime: ResourceLifetime) -> ResourceDesc {
    ResourceDesc {
        id: ResourceId(id),
        label: label.into(),
        width: w,
        height: h,
        format: PixelFormat::R8Unorm,
        color: ColorMetadata::mask_linear(),
        sample_count: 1,
        usage: TextureUsage::RENDER_TARGET.union(TextureUsage::SAMPLED),
        lifetime,
    }
}

fn empty_raster_pass(id: u32, dst: u32, clear: ClearOp) -> PassNode {
    PassNode {
        id: PassId(id),
        label: format!("p{id}"),
        op: PassOp::Raster2D {
            scene: Scene::new(),
            clear,
            path_mask: None,
        },
        reads: Vec::new(),
        writes: vec![ResourceId(dst)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
    }
}

#[test]
fn validation_rejects_invalid_dimensions_and_overflow() {
    let mut zero = RenderGraph::new(0, 64);
    zero.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    zero.set_output(ResourceId(0));
    zero.add_pass(empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(zero),
        Err(GraphValidationError::InvalidDimensions {
            width: 0,
            height: 64
        })
    );

    let mut overflow = RenderGraph::new(64, 64);
    overflow.add_resource(ResourceDesc {
        id: ResourceId(0),
        label: "huge".into(),
        width: u32::MAX,
        height: u32::MAX,
        format: PixelFormat::Rgba16Float,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count: 4,
        usage: TextureUsage::RENDER_TARGET,
        lifetime: ResourceLifetime::Output,
    });
    overflow.set_output(ResourceId(0));
    overflow.add_pass(empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(overflow),
        Err(GraphValidationError::ResourceSizeOverflow { id: ResourceId(0) })
    );

    let mut bad_msaa = RenderGraph::new(64, 64);
    let mut res = color_res(0, "out", 64, 64, ResourceLifetime::Output);
    res.sample_count = 8;
    bad_msaa.add_resource(res);
    bad_msaa.set_output(ResourceId(0));
    bad_msaa.add_pass(empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(bad_msaa),
        Err(GraphValidationError::InvalidSampleCount {
            id: ResourceId(0),
            sample_count: 8
        })
    );
}

#[test]
fn validation_rejects_duplicates_missing_output_and_unknown_refs() {
    let mut dup_res = RenderGraph::new(64, 64);
    dup_res.add_resource(color_res(0, "a", 64, 64, ResourceLifetime::Output));
    dup_res.add_resource(color_res(0, "b", 64, 64, ResourceLifetime::Transient));
    dup_res.set_output(ResourceId(0));
    dup_res.add_pass(empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(dup_res),
        Err(GraphValidationError::DuplicateResourceId(ResourceId(0)))
    );

    let mut dup_pass = RenderGraph::new(64, 64);
    dup_pass.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    dup_pass.set_output(ResourceId(0));
    dup_pass.add_pass(empty_raster_pass(1, 0, ClearOp::Clear(Color::BLACK)));
    dup_pass.add_pass(empty_raster_pass(1, 0, ClearOp::Clear(Color::WHITE)));
    assert_eq!(
        ExecutionPlan::compile(dup_pass),
        Err(GraphValidationError::DuplicatePassId(PassId(1)))
    );

    let mut no_out = RenderGraph::new(64, 64);
    no_out.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    no_out.add_pass(empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(no_out),
        Err(GraphValidationError::MissingOutput)
    );

    let mut unwritten_out = RenderGraph::new(64, 64);
    unwritten_out.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    unwritten_out.add_resource(color_res(1, "tmp", 64, 64, ResourceLifetime::Transient));
    unwritten_out.set_output(ResourceId(0));
    unwritten_out.add_pass(empty_raster_pass(0, 1, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(unwritten_out),
        Err(GraphValidationError::OutputNeverWritten(ResourceId(0)))
    );

    let mut unknown_res = RenderGraph::new(64, 64);
    unknown_res.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    unknown_res.set_output(ResourceId(0));
    unknown_res.add_pass(empty_raster_pass(0, 99, ClearOp::Clear(Color::BLACK)));
    assert_eq!(
        ExecutionPlan::compile(unknown_res),
        Err(GraphValidationError::UnknownResource {
            pass: Some(PassId(0)),
            resource: ResourceId(99)
        })
    );

    let mut unknown_dep = RenderGraph::new(64, 64);
    unknown_dep.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    unknown_dep.set_output(ResourceId(0));
    let mut p = empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK));
    p.order_deps.push(PassId(42));
    unknown_dep.add_pass(p);
    assert_eq!(
        ExecutionPlan::compile(unknown_dep),
        Err(GraphValidationError::UnknownOrderDep {
            pass: PassId(0),
            dep: PassId(42)
        })
    );
}

#[test]
fn validation_rejects_cycles_self_deps_and_read_before_write() {
    let mut self_dep = RenderGraph::new(64, 64);
    self_dep.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    self_dep.set_output(ResourceId(0));
    let mut p = empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK));
    p.order_deps.push(PassId(0));
    self_dep.add_pass(p);
    assert_eq!(
        ExecutionPlan::compile(self_dep),
        Err(GraphValidationError::SelfDependency { pass: PassId(0) })
    );

    let mut cycle = RenderGraph::new(64, 64);
    cycle.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    cycle.add_resource(color_res(1, "tmp", 64, 64, ResourceLifetime::Transient));
    cycle.set_output(ResourceId(0));
    let mut p0 = empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK));
    p0.order_deps.push(PassId(1));
    let mut p1 = empty_raster_pass(1, 1, ClearOp::Clear(Color::BLACK));
    p1.order_deps.push(PassId(0));
    cycle.add_pass(p0);
    cycle.add_pass(p1);
    assert_eq!(
        ExecutionPlan::compile(cycle),
        Err(GraphValidationError::CycleDetected {
            involved: vec![PassId(0), PassId(1)]
        })
    );

    let mut rbw_missing_writer = RenderGraph::new(64, 64);
    rbw_missing_writer.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    rbw_missing_writer.add_resource(color_res(
        1,
        "unwritten",
        64,
        64,
        ResourceLifetime::Transient,
    ));
    rbw_missing_writer.set_output(ResourceId(0));
    rbw_missing_writer.add_pass(empty_raster_pass(0, 0, ClearOp::Clear(Color::BLACK)));
    rbw_missing_writer.add_pass(PassNode {
        id: PassId(1),
        label: "comp".into(),
        op: PassOp::Composite {
            source: ResourceId(1),
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            region: None,
        },
        reads: vec![ResourceId(1), ResourceId(0)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
    });
    assert_eq!(
        ExecutionPlan::compile(rbw_missing_writer),
        Err(GraphValidationError::ReadBeforeWrite {
            pass: PassId(1),
            resource: ResourceId(1)
        })
    );

    let mut rbw_load_on_uninit = RenderGraph::new(64, 64);
    rbw_load_on_uninit.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    rbw_load_on_uninit.set_output(ResourceId(0));
    rbw_load_on_uninit.add_pass(empty_raster_pass(0, 0, ClearOp::Load));
    assert_eq!(
        ExecutionPlan::compile(rbw_load_on_uninit),
        Err(GraphValidationError::ReadBeforeWrite {
            pass: PassId(0),
            resource: ResourceId(0)
        })
    );
}

#[test]
fn validation_rejects_format_dimension_and_param_mismatches() {
    let mut bad_mask_fmt = RenderGraph::new(64, 64);
    bad_mask_fmt.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    bad_mask_fmt.set_output(ResourceId(0));
    bad_mask_fmt.add_pass(PassNode {
        id: PassId(0),
        label: "mask".into(),
        op: PassOp::PathMask {
            path_d: "M 0 0 L 10 10 Z".into(),
            transform: Transform2D::identity(),
        },
        reads: Vec::new(),
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::PATH_MASK,
    });
    assert_eq!(
        ExecutionPlan::compile(bad_mask_fmt),
        Err(GraphValidationError::IncompatibleFormat {
            pass: PassId(0),
            resource: ResourceId(0),
            expected: "mask (R8Unorm)",
            actual: PixelFormat::Rgba8Unorm,
        })
    );

    let mut bad_copy_dims = RenderGraph::new(64, 64);
    bad_copy_dims.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    bad_copy_dims.add_resource(color_res(1, "src", 64, 64, ResourceLifetime::Transient));
    bad_copy_dims.set_output(ResourceId(0));
    bad_copy_dims.add_pass(empty_raster_pass(0, 1, ClearOp::Clear(Color::BLACK)));
    bad_copy_dims.add_pass(PassNode {
        id: PassId(1),
        label: "copy".into(),
        op: PassOp::Copy {
            source: ResourceId(1),
            dst_origin: [16, 0],
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COPY_OP,
    });
    assert!(matches!(
        ExecutionPlan::compile(bad_copy_dims),
        Err(GraphValidationError::IncompatibleDimensions {
            pass: PassId(1),
            ..
        })
    ));

    let mut bad_compute = RenderGraph::new(64, 64);
    bad_compute.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    bad_compute.set_output(ResourceId(0));
    bad_compute.add_pass(PassNode {
        id: PassId(0),
        label: "compute".into(),
        op: PassOp::Compute {
            kernel: "   ".into(),
            workgroups: [1, 1, 1],
            params: Vec::new(),
        },
        reads: Vec::new(),
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COMPUTE_PASS,
    });
    assert!(matches!(
        ExecutionPlan::compile(bad_compute),
        Err(GraphValidationError::InvalidPassParams {
            pass: PassId(0),
            ..
        })
    ));
}

#[test]
fn topological_scheduler_is_deterministic_and_reuses_transient_pool_slots() {
    // Build a graph where consumer (PassId 0) is declared BEFORE producer (PassId 1),
    // and two non-overlapping transient buffers share the same pool slot.
    let mut graph = RenderGraph::new(100, 100);
    graph.add_resource(color_res(0, "out", 100, 100, ResourceLifetime::Output));
    graph.add_resource(color_res(1, "t1", 100, 100, ResourceLifetime::Transient));
    graph.add_resource(color_res(2, "t2", 100, 100, ResourceLifetime::Transient));
    graph.set_output(ResourceId(0));

    // Consumer of t1
    graph.add_pass(PassNode {
        id: PassId(0),
        label: "copy_t1_to_t2".into(),
        op: PassOp::Copy {
            source: ResourceId(1),
            dst_origin: [0, 0],
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(2)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COPY_OP,
    });
    // Producer of t1 (declared later, higher PassId!)
    graph.add_pass(empty_raster_pass(1, 1, ClearOp::Clear(Color::WHITE)));
    // Consumer of t2 -> out
    graph.add_pass(PassNode {
        id: PassId(2),
        label: "copy_t2_to_out".into(),
        op: PassOp::Copy {
            source: ResourceId(2),
            dst_origin: [0, 0],
        },
        reads: vec![ResourceId(2)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COPY_OP,
    });

    let plan_a = ExecutionPlan::compile(graph.clone()).expect("valid DAG");
    let plan_b = ExecutionPlan::compile(graph).expect("valid DAG");
    assert_eq!(plan_a.pass_order, vec![PassId(1), PassId(0), PassId(2)]);
    assert_eq!(plan_a.pass_order, plan_b.pass_order);
    assert_eq!(plan_a.dump_text(), plan_b.dump_text());
    assert_eq!(plan_a.dump_json().unwrap(), plan_b.dump_json().unwrap());

    // t1 is live [0..1], t2 is live [1..2] -> they overlap at step 1, so 2 slots!
    assert_eq!(plan_a.transient_pool_slots, 2);
    assert_eq!(plan_a.peak_transient_bytes, 100 * 100 * 4 * 2);

    // Now test disjoint transient lifetimes: t1 live [0..1], pass 2 writes out without t2,
    // pass 3 writes t2, pass 4 copies t2 -> out. t1 and t2 share 1 slot!
    let mut disjoint = RenderGraph::new(100, 100);
    disjoint.add_resource(color_res(0, "out", 100, 100, ResourceLifetime::Output));
    disjoint.add_resource(color_res(1, "t1", 100, 100, ResourceLifetime::Transient));
    disjoint.add_resource(color_res(2, "t2", 100, 100, ResourceLifetime::Transient));
    disjoint.set_output(ResourceId(0));

    disjoint.add_pass(empty_raster_pass(0, 1, ClearOp::Clear(Color::BLACK)));
    disjoint.add_pass(PassNode {
        id: PassId(1),
        label: "copy_t1".into(),
        op: PassOp::Copy {
            source: ResourceId(1),
            dst_origin: [0, 0],
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COPY_OP,
    });
    let mut p2 = empty_raster_pass(2, 2, ClearOp::Clear(Color::WHITE));
    p2.order_deps.push(PassId(1));
    disjoint.add_pass(p2);
    disjoint.add_pass(PassNode {
        id: PassId(3),
        label: "composite_t2".into(),
        op: PassOp::Composite {
            source: ResourceId(2),
            opacity: 0.5,
            blend_mode: BlendMode::Normal,
            region: None,
        },
        reads: vec![ResourceId(2), ResourceId(0)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::OFFSCREEN_COMPOSITE,
    });

    let disjoint_plan = ExecutionPlan::compile(disjoint).expect("disjoint DAG");
    assert_eq!(
        disjoint_plan.pass_order,
        vec![PassId(0), PassId(1), PassId(2), PassId(3)]
    );
    assert_eq!(disjoint_plan.transient_pool_slots, 1);
    assert_eq!(disjoint_plan.peak_transient_bytes, 100 * 100 * 4);

    let json: serde_json::Value =
        serde_json::from_str(&disjoint_plan.dump_json().unwrap()).unwrap();
    assert_eq!(json["transient_pool_slots"], 1);
    assert_eq!(json["passes"].as_array().unwrap().len(), 4);
    assert!(disjoint_plan.dump_text().contains("RenderPlan 100x100"));
}

#[test]
fn cpu_executor_matches_tiny_skia_backend_bit_for_bit() {
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let make_scene = |frame: u32| Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 160.0,
                h: 120.0,
                fill: Color::rgb(18, 26, 44),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Rect {
                x: 12.0 + frame as f32 * 2.0,
                y: 16.0,
                w: 56.0,
                h: 40.0,
                fill: Color::rgba(240, 120, 40, 220),
                stroke: Some(Color::WHITE),
                stroke_width: 2.0,
                corner_radius: 8.0,
            },
            SceneNode::Path {
                d: "M 90 20 L 140 20 L 115 70 Z".into(),
                fill: Some(Color::rgb(64, 210, 180)),
                stroke: None,
                stroke_width: 0.0,
                opacity: 0.9,
            },
            SceneNode::Layer {
                opacity: 0.65,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![
                    SceneNode::Image {
                        src: tiny_png.into(),
                        x: 20.0,
                        y: 60.0,
                        w: 48.0,
                        h: 40.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    },
                    SceneNode::Image {
                        src: tiny_png.into(),
                        x: 40.0,
                        y: 70.0,
                        w: 48.0,
                        h: 40.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    },
                ],
            },
        ],
    };

    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let opts = LowerOptions::default();

    for frame in [0u32, 3, 1, 3, 0] {
        let cfg = FrameConfig::new(160, 120, frame, 30.0);
        let scene = make_scene(frame);
        let plan = lower_scene_to_plan(&scene, &cfg, &opts).expect("lowering should succeed");
        let (exec_img, report) = executor.execute_plan(&plan, &cfg).expect("execute_plan");
        let ref_img = backend.render_frame(&scene, &cfg).expect("render_frame");
        assert_eq!(exec_img.as_raw(), ref_img.as_raw());
        assert_eq!(report.backend_name, "cpu_reference");
        assert_eq!(report.cpu_island_passes, 0);
        assert_eq!(report.passes_executed, 3);
    }
}

#[test]
fn cpu_executor_runs_explicit_path_mask_and_copy_and_rejects_compute() {
    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);

    let mut graph = RenderGraph::new(64, 64);
    graph.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    graph.add_resource(mask_res(1, "mask", 64, 64, ResourceLifetime::Transient));
    graph.add_resource(color_res(2, "half", 32, 32, ResourceLifetime::Transient));
    graph.set_output(ResourceId(0));

    graph.add_pass(PassNode {
        id: PassId(0),
        label: "path_mask".into(),
        op: PassOp::PathMask {
            path_d: "M 0 0 L 32 0 L 32 32 L 0 32 Z".into(),
            transform: Transform2D::identity(),
        },
        reads: Vec::new(),
        writes: vec![ResourceId(1)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::PATH_MASK,
    });
    graph.add_pass(PassNode {
        id: PassId(1),
        label: "masked_fill".into(),
        op: PassOp::Raster2D {
            scene: Scene {
                nodes: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 64.0,
                    h: 64.0,
                    fill: Color::rgb(255, 0, 0),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
            clear: ClearOp::Clear(Color::BLACK),
            path_mask: Some(ResourceId(1)),
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::PATH_MASK),
    });
    graph.add_pass(PassNode {
        id: PassId(2),
        label: "blue_tile".into(),
        op: PassOp::Raster2D {
            scene: Scene {
                nodes: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(0, 0, 255),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
            clear: ClearOp::Clear(Color::TRANSPARENT),
            path_mask: None,
        },
        reads: Vec::new(),
        writes: vec![ResourceId(2)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
    });
    graph.add_pass(PassNode {
        id: PassId(3),
        label: "copy_tile".into(),
        op: PassOp::Copy {
            source: ResourceId(2),
            dst_origin: [32, 32],
        },
        reads: vec![ResourceId(2), ResourceId(0)],
        writes: vec![ResourceId(0)],
        order_deps: vec![PassId(1)],
        required_capabilities: CapabilityFlags::COPY_OP,
    });

    let plan = ExecutionPlan::compile(graph).expect("valid masked + copy plan");
    let (img, report) = executor
        .execute_plan(&plan, &FrameConfig::new(64, 64, 0, 30.0))
        .expect("execute_plan");
    assert_eq!(report.passes_executed, 4);
    assert_eq!(img.get_pixel(16, 16).0, [255, 0, 0, 255]);
    assert_eq!(img.get_pixel(48, 16).0, [0, 0, 0, 255]);
    assert_eq!(img.get_pixel(48, 48).0, [0, 0, 255, 255]);

    // Unsupported compute kernel must return explicit UnsupportedCapability error.
    let mut compute_graph = RenderGraph::new(32, 32);
    compute_graph.add_resource(color_res(0, "out", 32, 32, ResourceLifetime::Output));
    compute_graph.set_output(ResourceId(0));
    compute_graph.add_pass(PassNode {
        id: PassId(0),
        label: "unknown_compute".into(),
        op: PassOp::Compute {
            kernel: "unknown_compute_kernel".into(),
            workgroups: [4, 4, 1],
            params: vec![2.0],
        },
        reads: Vec::new(),
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COMPUTE_PASS,
    });
    let compute_plan = ExecutionPlan::compile(compute_graph).unwrap();
    let err = executor
        .execute_plan(&compute_plan, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap_err();
    assert!(matches!(
        err,
        ExecutionError::UnsupportedCapability {
            backend: "cpu_reference",
            pass: PassId(0),
            ..
        }
    ));
}

#[test]
fn compute_separable_box_blur_matches_tiny_skia_filter_exactly() {
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 96.0,
                h: 96.0,
                fill: Color::rgb(12, 18, 30),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.85,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: vec![SceneFilter::Blur { sigma: 2.0 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 24.0,
                    y: 24.0,
                    w: 48.0,
                    h: 48.0,
                    fill: Color::rgb(240, 90, 50),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    let cfg = FrameConfig::new(96, 96, 0, 30.0);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    assert!(plan
        .pass_order
        .iter()
        .filter_map(|pid| plan.graph.pass(*pid))
        .any(|p| matches!(
            &p.op,
            PassOp::Compute { kernel, .. } if kernel == KERNEL_SEPARABLE_BOX_BLUR_H
        )));

    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let (exec_img, report) = executor.execute_plan(&plan, &cfg).unwrap();
    let ref_img = backend.render_frame(&scene, &cfg).unwrap();
    assert_eq!(report.compute_passes, 2);
    assert_eq!(report.cpu_island_passes, 0);
    assert_eq!(exec_img.as_raw(), ref_img.as_raw());
}

#[test]
fn compute_color_matrix_executes_on_cpu_reference() {
    let mut graph = RenderGraph::new(16, 16);
    graph.add_resource(color_res(0, "out", 16, 16, ResourceLifetime::Output));
    graph.add_resource(color_res(1, "src", 16, 16, ResourceLifetime::Transient));
    graph.set_output(ResourceId(0));

    graph.add_pass(PassNode {
        id: PassId(0),
        label: "fill".into(),
        op: PassOp::Raster2D {
            scene: Scene {
                nodes: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 16.0,
                    h: 16.0,
                    fill: Color::rgb(100, 150, 200),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
            clear: ClearOp::Clear(Color::TRANSPARENT),
            path_mask: None,
        },
        reads: Vec::new(),
        writes: vec![ResourceId(1)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
    });
    // Scale R by 0.5, swap G and B with 0.5 scaling.
    graph.add_pass(PassNode {
        id: PassId(1),
        label: "cm".into(),
        op: PassOp::Compute {
            kernel: KERNEL_COLOR_MATRIX.into(),
            workgroups: [2, 2, 1],
            params: vec![
                0.5, 0.0, 0.0, 0.0, // R
                0.0, 0.0, 0.5, 0.0, // G <- 0.5*B
                0.0, 0.5, 0.0, 0.0, // B <- 0.5*G
            ],
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COMPUTE_PASS,
    });
    let plan = ExecutionPlan::compile(graph).unwrap();
    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let (img, report) = executor
        .execute_plan(&plan, &FrameConfig::new(16, 16, 0, 30.0))
        .unwrap();
    assert_eq!(report.compute_passes, 1);
    assert_eq!(img.get_pixel(8, 8).0, [50, 100, 75, 255]);
}

#[test]
fn lowering_partitions_mixed_scene_into_bounded_cpu_island_and_gpu_passes() {
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
                fill: Color::rgb(10, 16, 28),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::FractalNoise {
                x: 100.0,
                y: 200.0,
                w: 128.0,
                h: 128.0,
                noise_type: Default::default(),
                fractal_type: Default::default(),
                contrast: 1.0,
                brightness: 0.0,
                complexity: 3,
                scale_x: 32.0,
                scale_y: 32.0,
                evolution: 0.0,
                seed: 7,
                opacity: 0.9,
            },
            SceneNode::Rect {
                x: 300.0,
                y: 220.0,
                w: 80.0,
                h: 80.0,
                fill: Color::rgb(220, 140, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
        ],
    };
    let cfg = FrameConfig::new(1920, 1080, 0, 30.0);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    // Expect: base Raster2D -> bounded 128x128 CpuIsland -> Composite -> trailing gpu segment -> Composite
    assert_eq!(plan.pass_order.len(), 5);
    let island_res = plan
        .graph
        .resources
        .iter()
        .find(|r| r.label == "cpu_island_surface")
        .expect("bounded island surface created");
    assert_eq!((island_res.width, island_res.height), (128, 128));

    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let (exec_img, report) = executor.execute_plan(&plan, &cfg).unwrap();
    let ref_img = backend.render_frame(&scene, &cfg).unwrap();
    assert_eq!(report.cpu_island_passes, 1);
    assert_eq!(report.cpu_island_pixels, 128 * 128);
    assert_eq!(exec_img.dimensions(), ref_img.dimensions());
    for y in 0..ref_img.height() {
        for x in 0..ref_img.width() {
            let e = exec_img.get_pixel(x, y).0;
            let r = ref_img.get_pixel(x, y).0;
            let in_island = (100..228).contains(&x) && (200..328).contains(&y);
            if in_island {
                for c in 0..4 {
                    assert!(
                        e[c].abs_diff(r[c]) <= 1,
                        "island pixel mismatch > 1 LSB at ({x}, {y}) channel {c}: exec={e:?} ref={r:?}"
                    );
                }
            } else {
                assert_eq!(e, r, "pixel mismatch outside island at ({x}, {y})");
            }
        }
    }
}

#[test]
fn lowering_retains_full_frame_fallback_for_non_isolatable_blend() {
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(30, 40, 60),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Overlay,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 8.0,
                    y: 8.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(200, 120, 40),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    assert_eq!(plan.pass_order.len(), 1);
    assert!(matches!(
        plan.graph.pass(PassId(0)).unwrap().op,
        PassOp::CpuIsland { bounds: None, .. }
    ));
}

#[test]
fn lowering_routes_unsupported_scene_nodes_to_cpu_island_when_allowed() {
    let scene = Scene {
        nodes: vec![SceneNode::FractalNoise {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 64.0,
            noise_type: Default::default(),
            fractal_type: Default::default(),
            contrast: 1.0,
            brightness: 0.0,
            complexity: 3,
            scale_x: 32.0,
            scale_y: 32.0,
            evolution: 0.0,
            seed: 42,
            opacity: 1.0,
        }],
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    // Simulate a GPU target that supports CPU_ISLAND fallback but not RASTER_EXTENDED.
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC.union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    assert_eq!(plan.pass_order, vec![PassId(0)]);
    assert!(matches!(
        plan.graph.pass(PassId(0)).unwrap().op,
        PassOp::CpuIsland { .. }
    ));

    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let (_img, report) = executor.execute_plan(&plan, &cfg).unwrap();
    assert_eq!(report.cpu_island_passes, 1);

    // Non-empty unsupported filters (e.g. Blur) remain verifiable via Scene lowering
    let _ = SceneFilter::Blur { sigma: 1.0 };
}

fn noise_node(x: f32, y: f32, w: f32, h: f32, opacity: f32) -> SceneNode {
    SceneNode::FractalNoise {
        x,
        y,
        w,
        h,
        noise_type: crate::vfx::FractalNoiseType::Perlin,
        fractal_type: crate::vfx::FractalType::Turbulent,
        contrast: 1.2,
        brightness: -0.05,
        complexity: 4,
        scale_x: 21.0,
        scale_y: 13.0,
        evolution: 1.5,
        seed: 5,
        opacity,
    }
}

#[test]
fn lowering_generates_fractal_noise_when_the_executor_can() {
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 160.0,
                h: 120.0,
                fill: Color::rgb(10, 16, 28),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            // Fractional and partly off-canvas, so the pass needs an origin.
            noise_node(-10.4, 20.6, 90.0, 64.0, 0.8),
            noise_node(100.5, 70.0, 40.5, 30.0, 1.0),
        ],
    };
    let cfg = FrameConfig::new(160, 120, 0, 30.0);
    let base = CapabilityFlags::RASTER_2D_ANALYTIC
        .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
        .union(CapabilityFlags::CPU_ISLAND);
    let lower = |capabilities| {
        let opts = LowerOptions {
            max_texture_dimension_2d: 8192,
            capabilities,
            msaa_samples: 1,
        };
        lower_scene_to_plan(&scene, &cfg, &opts).unwrap()
    };
    let kinds = |plan: &ExecutionPlan| -> Vec<&'static str> {
        plan.pass_order
            .iter()
            .map(|pid| plan.graph.pass(*pid).unwrap().op.kind_name())
            .collect()
    };

    let without = lower(base);
    assert!(
        kinds(&without).contains(&"cpu_island"),
        "{:?}",
        kinds(&without)
    );
    assert!(!kinds(&without).contains(&"fractal_noise"));

    let plan = lower(base.union(CapabilityFlags::PROCEDURAL_NOISE));
    assert_eq!(
        kinds(&plan),
        [
            "raster_2d",
            "fractal_noise",
            "composite",
            "fractal_noise",
            "composite"
        ]
    );
    let origins: Vec<_> = plan
        .pass_order
        .iter()
        .filter_map(|pid| match &plan.graph.pass(*pid).unwrap().op {
            PassOp::FractalNoise { origin, size, .. } => Some((*origin, *size)),
            _ => None,
        })
        .collect();
    // Drawn at the rounded positions (-10, 21) and (101, 70), sized 90x64 and
    // 41x30; the canvas clips 10 columns off the first.
    assert_eq!(origins, [([10, 0], [90, 64]), ([0, 0], [41, 30])]);

    let backend = TinySkiaBackend::headless();
    let (image, report) = CpuReferenceExecutor::new(&backend)
        .execute_plan(&plan, &cfg)
        .unwrap();
    assert_eq!(report.cpu_island_passes, 0);
    let expected = backend.render_frame(&scene, &cfg).unwrap();
    let max_diff = image
        .as_raw()
        .iter()
        .zip(expected.as_raw())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        max_diff <= 1,
        "noise pass differs from the CPU render by {max_diff}"
    );
}

#[test]
fn lowering_drops_noise_that_draws_nothing() {
    let scene = Scene {
        nodes: vec![
            noise_node(500.0, 10.0, 40.0, 40.0, 1.0),
            noise_node(10.0, 10.0, 40.0, 40.0, 0.0),
        ],
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::CPU_ISLAND)
            .union(CapabilityFlags::PROCEDURAL_NOISE),
        msaa_samples: 1,
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    let kinds: Vec<_> = plan
        .pass_order
        .iter()
        .map(|pid| plan.graph.pass(*pid).unwrap().op.kind_name())
        .collect();
    assert_eq!(kinds, ["raster_2d"], "only the clear remains");
    let backend = TinySkiaBackend::headless();
    let (image, _) = CpuReferenceExecutor::new(&backend)
        .execute_plan(&plan, &cfg)
        .unwrap();
    assert!(image.as_raw().iter().all(|b| *b == 0));
}

#[test]
fn compute_lut3d_lowers_and_matches_cpu_reference() {
    for tetrahedral in [false, true] {
        let scene = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 64.0,
                    h: 64.0,
                    fill: Color::rgb(20, 40, 60),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Layer {
                    opacity: 0.9,
                    blend_mode: BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: crate::scene::MaskMode::Alpha,
                    filters: vec![SceneFilter::Lut3D {
                        cube_content: "kodak_portra_400".into(),
                        amount: 0.85,
                        tetrahedral,
                    }],
                    shadow: None,
                    children: vec![SceneNode::Rect {
                        x: 8.0,
                        y: 8.0,
                        w: 48.0,
                        h: 48.0,
                        fill: Color::rgba(200, 120, 70, 220),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    }],
                },
            ],
        };
        let cfg = FrameConfig::new(64, 64, 0, 30.0);
        let opts = LowerOptions {
            max_texture_dimension_2d: 8192,
            capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
                .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
                .union(CapabilityFlags::COMPUTE_PASS)
                .union(CapabilityFlags::CPU_ISLAND),
            msaa_samples: 4,
        };
        let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
        assert!(plan.pass_order.iter().any(|pid| matches!(
            &plan.graph.pass(*pid).unwrap().op,
            PassOp::Compute { kernel, .. } if kernel == KERNEL_LUT_3D
        )));

        let backend = TinySkiaBackend::headless();
        let (exec_img, report) = CpuReferenceExecutor::new(&backend)
            .execute_plan(&plan, &cfg)
            .unwrap();
        let ref_img = backend.render_frame(&scene, &cfg).unwrap();
        assert_eq!(report.compute_passes, 1);
        assert_eq!(report.cpu_island_passes, 0);
        assert_eq!(exec_img.as_raw(), ref_img.as_raw());
    }
}

#[test]
fn compute_resample_bilinear_and_bicubic_on_cpu_reference() {
    for mode in [RESAMPLE_MODE_BILINEAR, RESAMPLE_MODE_BICUBIC] {
        let mut graph = RenderGraph::new(32, 24);
        graph.add_resource(color_res(0, "out", 32, 24, ResourceLifetime::Output));
        graph.add_resource(color_res(1, "src", 16, 12, ResourceLifetime::Transient));
        graph.set_output(ResourceId(0));
        graph.add_pass(PassNode {
            id: PassId(0),
            label: "fill_src".into(),
            op: PassOp::Raster2D {
                scene: Scene {
                    nodes: vec![
                        SceneNode::Rect {
                            x: 0.0,
                            y: 0.0,
                            w: 8.0,
                            h: 12.0,
                            fill: Color::rgb(220, 60, 40),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        },
                        SceneNode::Rect {
                            x: 8.0,
                            y: 0.0,
                            w: 8.0,
                            h: 12.0,
                            fill: Color::rgb(40, 140, 230),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        },
                    ],
                },
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: Vec::new(),
            writes: vec![ResourceId(1)],
            order_deps: Vec::new(),
            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        });
        graph.add_pass(PassNode {
            id: PassId(1),
            label: "resample".into(),
            op: PassOp::Compute {
                kernel: KERNEL_RESAMPLE.into(),
                workgroups: [4, 3, 1],
                params: vec![mode],
            },
            reads: vec![ResourceId(1)],
            writes: vec![ResourceId(0)],
            order_deps: Vec::new(),
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });
        let plan = ExecutionPlan::compile(graph).unwrap();
        let backend = TinySkiaBackend::headless();
        let (img, report) = CpuReferenceExecutor::new(&backend)
            .execute_plan(&plan, &FrameConfig::new(32, 24, 0, 30.0))
            .unwrap();
        assert_eq!(report.compute_passes, 1);
        assert_eq!(img.dimensions(), (32, 24));
        assert_eq!(img.get_pixel(2, 12).0, [220, 60, 40, 255]);
        assert_eq!(img.get_pixel(29, 12).0, [40, 140, 230, 255]);
    }
}

#[test]
fn halo_aware_island_partitions_shadow_and_chromatic_aberration_layers() {
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::EXTENDED_KERNELS)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let cfg = FrameConfig::new(256, 192, 0, 30.0);
    let backend = TinySkiaBackend::headless();

    let shadow_scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 256.0,
                h: 192.0,
                fill: Color::rgb(18, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: Some(crate::scene::SceneShadow {
                    offset_x: 6.0,
                    offset_y: 8.0,
                    blur_sigma: 3.0,
                    color: Color::rgba(0, 0, 0, 180),
                }),
                children: vec![SceneNode::Rect {
                    x: 40.0,
                    y: 40.0,
                    w: 48.0,
                    h: 32.0,
                    fill: Color::rgb(230, 90, 60),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };

    let ca_scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 256.0,
                h: 192.0,
                fill: Color::rgb(18, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![SceneFilter::ChromaticAberration {
                    offset_x: 4.0,
                    offset_y: 2.0,
                    angle_rad: 0.4,
                }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 60.0,
                    y: 50.0,
                    w: 40.0,
                    h: 40.0,
                    fill: Color::rgb(220, 220, 220),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };

    for (name, scene) in [("shadow", &shadow_scene), ("ca", &ca_scene)] {
        // With COMPUTE_PASS enabled, both shadow and chromatic aberration lower
        // directly to native GPU compute passes with zero CPU islands.
        let gpu_plan = lower_scene_to_plan(scene, &cfg, &opts).unwrap();
        assert!(
            !gpu_plan
                .graph
                .passes
                .iter()
                .any(|p| matches!(p.op, PassOp::CpuIsland { .. })),
            "{name}: expected native compute lowering when COMPUTE_PASS is enabled"
        );
        assert!(
            gpu_plan
                .graph
                .passes
                .iter()
                .any(|p| matches!(p.op, PassOp::Compute { .. })),
            "{name}: expected at least one compute pass"
        );

        // Without COMPUTE_PASS, both still isolate into bounded halo-aware CPU islands.
        let island_opts = LowerOptions {
            capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
                .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
                .union(CapabilityFlags::CPU_ISLAND),
            ..opts
        };
        let plan = lower_scene_to_plan(scene, &cfg, &island_opts).unwrap();
        let (exec_img, report) = CpuReferenceExecutor::new(&backend)
            .execute_plan(&plan, &cfg)
            .unwrap();
        let ref_img = backend.render_frame(scene, &cfg).unwrap();
        assert_eq!(report.cpu_island_passes, 1, "{name}: expected 1 island");
        assert!(
            report.cpu_island_pixels < u64::from(cfg.width) * u64::from(cfg.height),
            "{name}: island {} should be smaller than canvas",
            report.cpu_island_pixels
        );
        let diffs: Vec<_> = exec_img
            .enumerate_pixels()
            .zip(ref_img.pixels())
            .filter_map(|((x, y, e), r)| (e != r).then_some((x, y, e.0, r.0)))
            .collect();
        assert!(
            diffs.is_empty(),
            "{name}: {} mismatched pixels, first 10: {:?}",
            diffs.len(),
            &diffs[..diffs.len().min(10)]
        );
    }
}

#[test]
fn canvas_dependent_filter_layer_remains_non_isolatable() {
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::EXTENDED_KERNELS)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let cfg = FrameConfig::new(256, 192, 0, 30.0);
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 256.0,
                h: 192.0,
                fill: Color::rgb(18, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![SceneFilter::Twirl { angle: 45.0 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 40.0,
                    y: 40.0,
                    w: 40.0,
                    h: 40.0,
                    fill: Color::rgb(220, 120, 80),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    // With COMPUTE_PASS enabled, Twirl lowers natively to a GPU compute graph.
    let gpu_plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    assert!(!gpu_plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. })));
    assert!(gpu_plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(&p.op, PassOp::Compute { kernel, .. } if kernel == KERNEL_DISTORT)));

    // Without COMPUTE_PASS, a canvas-dependent filter remains a full-frame CPU fallback.
    let fallback_opts = LowerOptions {
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::CPU_ISLAND),
        ..opts
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &fallback_opts).unwrap();
    assert_eq!(plan.pass_order.len(), 1);
    assert!(matches!(
        &plan.graph.pass(plan.pass_order[0]).unwrap().op,
        PassOp::CpuIsland { bounds: None, .. }
    ));
}

#[test]
fn plan_cache_reuses_identical_key_and_invalidates_on_mutation_or_generation() {
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        msaa_samples: 4,
    };
    let cfg = FrameConfig::new(128, 64, 0, 30.0);
    let scene_a = Scene {
        nodes: vec![SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 32.0,
            fill: Color::rgb(20, 40, 80),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    };
    let scene_b = Scene {
        nodes: vec![SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 32.0,
            fill: Color::rgb(20, 40, 81),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    };

    let mut cache = PlanCache::new(2, 64 * 1024);
    let p1 = cache
        .get_or_lower(&scene_a, &cfg, ColorSpace::Srgb, &opts)
        .unwrap();
    let p2 = cache
        .get_or_lower(
            &scene_a,
            &FrameConfig::new(128, 64, 7, 60.0),
            ColorSpace::Srgb,
            &opts,
        )
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&p1, &p2));
    assert_eq!(cache.stats().hits, 1);
    assert_eq!(cache.stats().misses, 1);

    // Scene mutation must miss.
    let p3 = cache
        .get_or_lower(&scene_b, &cfg, ColorSpace::Srgb, &opts)
        .unwrap();
    assert!(!std::sync::Arc::ptr_eq(&p1, &p3));

    // Different color space or dimensions must miss and evict oldest (max_entries = 2).
    let cfg_small = FrameConfig::new(64, 64, 0, 30.0);
    let _p4 = cache
        .get_or_lower(&scene_a, &cfg_small, ColorSpace::Srgb, &opts)
        .unwrap();
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().evictions, 1);

    let _p5 = cache
        .get_or_lower(&scene_a, &cfg_small, ColorSpace::DisplayP3, &opts)
        .unwrap();
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().evictions, 2);

    // Device generation bump clears all entries cleanly.
    let prev_gen = cache.device_generation();
    cache.invalidate_and_advance_generation();
    assert_eq!(cache.device_generation(), prev_gen + 1);
    assert_eq!(cache.stats().entries, 0);
    assert_eq!(cache.stats().bytes, 0);
}

#[test]
fn adaptive_scheduler_respects_overrides_and_hysteresis() {
    let sig = WorkloadSignature {
        width: 1920,
        height: 1080,
        pass_bucket: 1,
        has_cpu_island: false,
        has_compute: false,
    };
    let mut sched = AdaptiveScheduler::new();
    assert_eq!(sched.recommend(sig), SelectedBackend::Gpu);

    // With adaptive disabled, even much faster CPU keeps GPU default.
    for _ in 0..5 {
        sched.record_sample(sig, SelectedBackend::Gpu, 10_000_000);
        sched.record_sample(sig, SelectedBackend::Cpu, 2_000_000);
    }
    assert_eq!(sched.recommend(sig), SelectedBackend::Gpu);

    // Once enabled, hysteresis switches to CPU when CPU is clearly faster.
    sched.set_adaptive_enabled(true);
    assert_eq!(sched.recommend(sig), SelectedBackend::Cpu);

    // Deterministic overrides always win.
    sched.set_policy(ExecutionPolicy::ForceGpu);
    assert_eq!(sched.recommend(sig), SelectedBackend::Gpu);
    sched.set_policy(ExecutionPolicy::ForceCpu);
    assert_eq!(sched.recommend(sig), SelectedBackend::Cpu);

    // Marginal difference within hysteresis stays on GPU.
    let mut tight = AdaptiveScheduler::new();
    tight.set_adaptive_enabled(true);
    for _ in 0..5 {
        tight.record_sample(sig, SelectedBackend::Gpu, 10_000_000);
        tight.record_sample(sig, SelectedBackend::Cpu, 9_500_000);
    }
    assert_eq!(tight.recommend(sig), SelectedBackend::Gpu);
}

#[test]
fn offscreen_blend_and_opacity_effect_layers_lower_without_cpu_island() {
    use crate::scene::ImageFit;

    let opts = LowerOptions {
        max_texture_dimension_2d: 4096,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::RASTER_2D_MESH)
            .union(CapabilityFlags::RASTER_2D_IMAGE)
            .union(CapabilityFlags::RASTER_2D_TEXT)
            .union(CapabilityFlags::BLEND_BASIC)
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::PATH_MASK)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::COPY_OP)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 1,
    };
    let config = FrameConfig::new(128, 96, 0, 30.0);

    let img_child = SceneNode::Image {
        src: "test.png".into(),
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 64.0,
        opacity: 1.0,
        fit: ImageFit::Fill,
    };
    let rect_child = SceneNode::Rect {
        x: 10.0,
        y: 10.0,
        w: 60.0,
        h: 40.0,
        fill: Color::rgb(220, 120, 40),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };

    // 1. Blended image layer -> Raster2D -> Composite(Screen)
    let blended_img = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.8,
            blend_mode: BlendMode::Screen,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![SceneFilter::Opacity { amount: 0.5 }],
            shadow: None,
            children: vec![img_child.clone()],
        }],
    };
    let plan = lower_scene_to_plan(&blended_img, &config, &opts).unwrap();
    assert!(!plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. })));
    assert!(plan.graph.passes.iter().any(|p| matches!(
        p.op,
        PassOp::Composite {
            blend_mode: BlendMode::Screen,
            opacity,
            ..
        } if (opacity - 0.4).abs() < 1e-5
    )));

    // 2. Blended Blur + Opacity layer -> Raster2D -> BlurH -> BlurV -> Composite(Multiply)
    let blur_blend = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.8,
            blend_mode: BlendMode::Multiply,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![
                SceneFilter::Opacity { amount: 0.5 },
                SceneFilter::Blur { sigma: 2.0 },
            ],
            shadow: None,
            children: vec![rect_child.clone()],
        }],
    };
    let plan = lower_scene_to_plan(&blur_blend, &config, &opts).unwrap();
    assert!(!plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. })));
    assert!(plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::Compute { .. })));
    assert!(plan.graph.passes.iter().any(|p| matches!(
        p.op,
        PassOp::Composite {
            blend_mode: BlendMode::Multiply,
            opacity,
            ..
        } if (opacity - 0.4).abs() < 1e-5
    )));

    // 3. Nested Blur layer inside a Blur layer still falls back safely.
    let nested_blur = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![SceneFilter::Blur { sigma: 2.0 }],
            shadow: None,
            children: vec![SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![SceneFilter::Blur { sigma: 1.0 }],
                shadow: None,
                children: vec![rect_child],
            }],
        }],
    };
    let plan = lower_scene_to_plan(&nested_blur, &config, &opts).unwrap();
    assert!(plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. })));

    // 4. Zero-opacity offscreen blend layer emits no Raster2D for the layer and no CpuIsland.
    let zero_op = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.5,
            blend_mode: BlendMode::Overlay,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![SceneFilter::Opacity { amount: 0.0 }],
            shadow: None,
            children: vec![img_child],
        }],
    };
    let plan = lower_scene_to_plan(&zero_op, &config, &opts).unwrap();
    assert!(!plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. } | PassOp::Composite { .. })));
}

#[test]
fn chained_filters_box_blur_clip_mask_and_vector_shapes_lower() {
    use crate::scene::{ClipRegion, MaskMode};
    use rust_motion_doc::{FillRule, Knot, Path, PathOp, Subpath};

    let opts = LowerOptions {
        max_texture_dimension_2d: 4096,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::RASTER_2D_MESH)
            .union(CapabilityFlags::RASTER_2D_IMAGE)
            .union(CapabilityFlags::RASTER_2D_TEXT)
            .union(CapabilityFlags::BLEND_BASIC)
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::PATH_MASK)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::EXTENDED_KERNELS)
            .union(CapabilityFlags::COPY_OP)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 1,
    };
    let config = FrameConfig::new(128, 96, 0, 30.0);

    let rect_child = SceneNode::Rect {
        x: 10.0,
        y: 10.0,
        w: 60.0,
        h: 40.0,
        fill: Color::rgb(220, 120, 40),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };

    // 1. BoxBlur r <= 4 uses zero-pad; r > 4 sets edge_repeat = 1.0.
    let small_box = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters: vec![SceneFilter::BoxBlur { radius: 2.0 }],
            shadow: None,
            children: vec![rect_child.clone()],
        }],
    };
    let plan = lower_scene_to_plan(&small_box, &config, &opts).unwrap();
    assert!(plan.graph.passes.iter().any(|p| matches!(
        &p.op,
        PassOp::Compute { kernel, params, .. }
            if kernel == KERNEL_SEPARABLE_BOX_BLUR_H && params == &[2.0]
    )));

    let large_box = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters: vec![SceneFilter::BoxBlur { radius: 8.0 }],
            shadow: None,
            children: vec![rect_child.clone()],
        }],
    };
    let plan = lower_scene_to_plan(&large_box, &config, &opts).unwrap();
    assert!(plan.graph.passes.iter().any(|p| matches!(
        &p.op,
        PassOp::Compute { kernel, params, .. }
            if kernel == KERNEL_SEPARABLE_BOX_BLUR_H && params == &[8.0, 1.0]
    )));

    // 2. Chained filters + clip + mask + blend mode run in authored order without CpuIsland.
    let chained = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.8,
            blend_mode: BlendMode::Screen,
            clip: Some(ClipRegion::Rect {
                x: 4.0,
                y: 4.0,
                w: 80.0,
                h: 60.0,
                corner_radius: 6.0,
            }),
            mask: Some(vec![SceneNode::Circle {
                cx: 48.0,
                cy: 40.0,
                r: 24.0,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
            }]),
            mask_mode: MaskMode::AlphaInverted,
            filters: vec![
                SceneFilter::Opacity { amount: 0.5 },
                SceneFilter::Blur { sigma: 2.0 },
                SceneFilter::Lut3D {
                    cube_content: "kodak_portra_400".into(),
                    amount: 1.0,
                    tetrahedral: true,
                },
            ],
            shadow: None,
            children: vec![rect_child],
        }],
    };
    let plan = lower_scene_to_plan(&chained, &config, &opts).unwrap();
    assert!(!plan
        .graph
        .passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. })));
    let labels: Vec<&str> = plan.graph.passes.iter().map(|p| p.label.as_str()).collect();
    let idx = |name: &str| labels.iter().position(|l| *l == name).unwrap();
    assert!(idx("offscreen_layer_raster") < idx("compute_blur_h"));
    assert!(idx("compute_blur_h") < idx("compute_blur_v"));
    assert!(idx("compute_blur_v") < idx("compute_lut_3d"));
    assert!(idx("compute_lut_3d") < idx("compute_apply_clip"));
    assert!(idx("compute_apply_clip") < idx("compute_apply_mask"));
    assert!(idx("compute_apply_mask") < idx("composite_offscreen_layer"));

    // 3. VectorShape capability classification: EvenOdd -> mesh, boolean -> image patch, inverted -> extended.
    let rect_sp = |x0: f64, y0: f64, x1: f64, y1: f64, op: PathOp| Subpath {
        closed: true,
        op,
        knots: vec![
            Knot::corner(x0, y0),
            Knot::corner(x1, y0),
            Knot::corner(x1, y1),
            Knot::corner(x0, y1),
        ],
    };
    let eo_shape = SceneNode::VectorShape {
        path: Path {
            subpaths: vec![
                rect_sp(0.0, 0.0, 40.0, 40.0, PathOp::Combine),
                rect_sp(10.0, 10.0, 30.0, 30.0, PathOp::Join),
            ],
            fill_rule: FillRule::EvenOdd,
            inverted: false,
        },
        fill: Some(Color::rgb(255, 0, 0)),
        stroke_color: None,
        stroke_width: 0.0,
        opacity: 1.0,
    };
    assert_eq!(
        required_capabilities_for_nodes(&[eo_shape]),
        CapabilityFlags::RASTER_2D_MESH
    );

    let eo_multi_comp = SceneNode::VectorShape {
        path: Path {
            subpaths: vec![
                rect_sp(0.0, 0.0, 40.0, 40.0, PathOp::Combine),
                rect_sp(10.0, 10.0, 30.0, 30.0, PathOp::Combine),
            ],
            fill_rule: FillRule::EvenOdd,
            inverted: false,
        },
        fill: Some(Color::rgb(255, 128, 0)),
        stroke_color: None,
        stroke_width: 0.0,
        opacity: 1.0,
    };
    assert_eq!(
        required_capabilities_for_nodes(&[eo_multi_comp]),
        CapabilityFlags::RASTER_2D_IMAGE
    );

    let bool_shape = SceneNode::VectorShape {
        path: Path {
            subpaths: vec![
                rect_sp(0.0, 0.0, 40.0, 40.0, PathOp::Combine),
                rect_sp(10.0, 10.0, 30.0, 30.0, PathOp::Subtract),
            ],
            fill_rule: FillRule::NonZero,
            inverted: false,
        },
        fill: Some(Color::rgb(0, 255, 0)),
        stroke_color: None,
        stroke_width: 0.0,
        opacity: 1.0,
    };
    assert_eq!(
        required_capabilities_for_nodes(&[bool_shape]),
        CapabilityFlags::RASTER_2D_IMAGE
    );

    let inv_shape = SceneNode::VectorShape {
        path: Path {
            subpaths: vec![rect_sp(0.0, 0.0, 40.0, 40.0, PathOp::Combine)],
            fill_rule: FillRule::NonZero,
            inverted: true,
        },
        fill: Some(Color::rgb(0, 0, 255)),
        stroke_color: None,
        stroke_width: 0.0,
        opacity: 1.0,
    };
    assert_eq!(
        required_capabilities_for_nodes(&[inv_shape]),
        CapabilityFlags::RASTER_2D_IMAGE
    );
}

#[test]
fn large_displacement_map_executes_on_cpu_reference() {
    let (width, height) = (1280u32, 960u32);
    // Two bytes past the last whole pixel, which neither side reads.
    let map: Vec<u8> = (0..width * height * 4 + 2)
        .map(|i| (i / 977 % 251) as u8)
        .collect();
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![SceneFilter::DisplacementMap {
                channel_x: crate::vfx::DisplacementChannel::Red,
                channel_y: crate::vfx::DisplacementChannel::Blue,
                max_horizontal: 9.0,
                max_vertical: 7.0,
                wrap_mode: crate::vfx::DisplacementWrap::Clamp,
                map_source: Some(map),
                map_width: width,
                map_height: height,
            }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 16.0,
                y: 16.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(100, 150, 200),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::EXTENDED_KERNELS)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 4,
    };
    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let (exec_img, report) = executor.execute_plan(&plan, &cfg).unwrap();
    let ref_img = backend.render_frame(&scene, &cfg).unwrap();
    assert_eq!(report.cpu_island_passes, 0);
    assert_eq!(exec_img.as_raw(), ref_img.as_raw());
}

/// A lit cube in front of the default camera.
fn lit_cube() -> Box<crate::scene3d::Scene3D> {
    use crate::mesh3d::{Quat, Vec3};
    use crate::scene3d::{Geometry3D, Material3D, Node3D, Scene3D, Scene3DLight, Transform3D};

    let mut scene = Scene3D::new();
    let cube = Node3D::new(
        Geometry3D::Cube { size: 150.0 },
        Material3D::pbr(Color::rgb(220, 90, 40), 0.2, 0.4),
    )
    .with_transform(Transform3D {
        rotation: Quat::from_euler(0.5, 0.6, 0.0),
        ..Transform3D::default()
    });
    scene.add_node(cube);
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.3));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(-0.4, -1.0, -0.6),
        Color::WHITE,
        0.9,
    ));
    Box::new(scene)
}

#[test]
fn a_3d_viewport_lowers_to_its_own_pass_and_matches_the_cpu_render() {
    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: executor.capabilities().flags,
        msaa_samples: 1,
    };
    let cfg = FrameConfig::new(128, 96, 0, 30.0);
    let solid = |x: f32, y: f32, w: f32, h: f32, fill: Color| SceneNode::Rect {
        x,
        y,
        w,
        h,
        fill,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let scene = Scene {
        nodes: vec![
            solid(0.0, 0.0, 128.0, 96.0, Color::rgb(20, 30, 60)),
            SceneNode::Group {
                transform: Transform2D::translate(-12.0, 8.0),
                opacity: 0.8,
                children: vec![
                    solid(40.0, 0.0, 30.0, 30.0, Color::rgb(0, 200, 0)),
                    SceneNode::Scene3D {
                        x: 2.0,
                        y: 4.0,
                        w: 120.0,
                        h: 80.0,
                        scene: lit_cube(),
                        opacity: 0.75,
                    },
                    solid(60.0, 30.0, 20.0, 20.0, Color::rgba(255, 255, 0, 128)),
                ],
            },
        ],
    };

    let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
    let passes = &plan.graph.passes;
    assert!(passes
        .iter()
        .any(|p| matches!(p.op, PassOp::Scene3D { .. })));
    assert!(!passes
        .iter()
        .any(|p| matches!(p.op, PassOp::CpuIsland { .. })));

    let (planned, _) = executor.execute_plan(&plan, &cfg).unwrap();
    let direct = backend.render_frame(&scene, &cfg).unwrap();
    for (x, y, pixel) in direct.enumerate_pixels() {
        let other = planned.get_pixel(x, y);
        for i in 0..4 {
            assert!(
                pixel.0[i].abs_diff(other.0[i]) <= 1,
                "{x},{y}: {pixel:?} != {other:?}"
            );
        }
    }
    // The cube is on screen, so the comparison covers it.
    assert!(direct.get_pixel(50, 52).0[0] > 100);
}

#[test]
fn a_3d_pass_needs_a_target_of_its_crop_size() {
    let mut graph = RenderGraph::new(64, 64);
    graph.add_resource(color_res(0, "out", 64, 64, ResourceLifetime::Output));
    graph.set_output(ResourceId(0));
    graph.add_pass(PassNode {
        id: PassId(0),
        label: "scene3d".into(),
        op: PassOp::Scene3D {
            scene: lit_cube(),
            viewport: crate::scene3d::frame::Viewport3D::full(32, 32),
        },
        reads: Vec::new(),
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::SCENE_3D,
    });
    assert!(matches!(
        ExecutionPlan::compile(graph),
        Err(GraphValidationError::InvalidPassParams { .. })
    ));
}

/// The frame a plan with a CPU island gives must be the frame the CPU renderer draws.
fn assert_island_matches_the_cpu_render(label: &str, scene: &Scene, cfg: &FrameConfig) {
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::CPU_ISLAND),
        msaa_samples: 1,
    };
    let plan = lower_scene_to_plan(scene, cfg, &opts).unwrap();
    let backend = TinySkiaBackend::headless();
    let (planned, report) = CpuReferenceExecutor::new(&backend)
        .execute_plan(&plan, cfg)
        .unwrap();
    assert_eq!(report.cpu_island_passes, 1, "{label}");
    assert!(
        report.cpu_island_pixels < u64::from(cfg.width) * u64::from(cfg.height),
        "{label}: the island covers the canvas"
    );
    let direct = backend.render_frame(scene, cfg).unwrap();
    // Rounding of the island's composite is one level at most.
    let apart = direct
        .pixels()
        .zip(planned.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0).any(|(a, b)| a.abs_diff(b) > 1))
        .count();
    assert_eq!(apart, 0, "{label}: pixels that differ");
}

fn translucent_layer(children: Vec<SceneNode>) -> SceneNode {
    SceneNode::Layer {
        opacity: 0.6,
        blend_mode: BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters: Vec::new(),
        shadow: None,
        children,
    }
}

fn filled_rect(x: f32, y: f32, w: f32, h: f32, fill: Color) -> SceneNode {
    SceneNode::Rect {
        x,
        y,
        w,
        h,
        fill,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    }
}

fn viewport_of(w: f32, h: f32, scene: Box<crate::scene3d::Scene3D>, opacity: f32) -> SceneNode {
    SceneNode::Scene3D {
        x: 0.0,
        y: 0.0,
        w,
        h,
        scene,
        opacity,
    }
}

#[test]
fn an_island_under_a_null_object_is_placed_as_the_cpu_draws_it() {
    let cfg = FrameConfig::new(160, 96, 0, 30.0);
    for (label, content) in [
        ("viewport", viewport_of(70.0, 50.0, lit_cube(), 1.0)),
        (
            "rectangle",
            filled_rect(0.0, 0.0, 70.0, 50.0, Color::rgb(220, 40, 40)),
        ),
    ] {
        let scene = Scene {
            nodes: vec![
                filled_rect(0.0, 0.0, 160.0, 96.0, Color::rgb(20, 30, 60)),
                translucent_layer(vec![SceneNode::NullObject {
                    id: Some("rig".into()),
                    transform: Transform2D::translate(80.0, 40.0),
                    opacity: 1.0,
                    children: vec![content, filled_rect(0.0, 0.0, 10.0, 10.0, Color::WHITE)],
                }]),
            ],
        };
        assert_island_matches_the_cpu_render(label, &scene, &cfg);
    }
}

/// A turned viewport is drawn off screen at a size limited by the canvas, not by the
/// island around it.
#[test]
fn a_turned_viewport_keeps_the_canvas_resolution_in_an_island() {
    let cfg = FrameConfig::new(160, 96, 0, 30.0);
    // A fine grid facing the camera, which blurs visibly when drawn at a lower resolution.
    let camera = crate::scene3d::Scene3DCamera::perspective(
        crate::mesh3d::Vec3::new(0.0, 0.0, 400.0),
        crate::mesh3d::Vec3::new(0.0, 0.0, 0.0),
        45.0,
    );
    let mut content = crate::scene3d::Scene3D::new().with_camera(camera);
    content.background = crate::scene3d::Scene3DBackground::Solid {
        color: Color::WHITE,
    };
    content.add_node(
        crate::scene3d::Node3D::new(
            crate::scene3d::Geometry3D::Plane {
                width: 600.0,
                height: 450.0,
                subdivisions: 40,
            },
            crate::scene3d::Material3D::wireframe(Color::BLACK, 1.0),
        )
        .with_transform(crate::scene3d::Transform3D {
            rotation: crate::mesh3d::Quat::from_euler(std::f32::consts::FRAC_PI_2, 0.0, 0.0),
            ..Default::default()
        }),
    );
    // The background is drawn by the GPU, which leaves the layer to a bounded island.
    let scene = Scene {
        nodes: vec![
            filled_rect(0.0, 0.0, 160.0, 96.0, Color::rgb(20, 30, 60)),
            translucent_layer(vec![
                SceneNode::Group {
                    transform: Transform2D::translate(-185.0, -165.0).with_rotate(10.0),
                    opacity: 1.0,
                    children: vec![viewport_of(240.0, 180.0, Box::new(content), 1.0)],
                },
                filled_rect(2.0, 2.0, 4.0, 4.0, Color::WHITE),
            ]),
        ],
    };
    assert_island_matches_the_cpu_render("turned viewport", &scene, &cfg);
}

/// The CPU renderer draws a viewport of NaN opacity as an opaque one, and every plan must.
#[test]
fn a_viewport_of_non_finite_opacity_is_drawn_like_the_cpu_render() {
    let backend = TinySkiaBackend::headless();
    let executor = CpuReferenceExecutor::new(&backend);
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: executor.capabilities().flags,
        msaa_samples: 1,
    };
    let cfg = FrameConfig::new(96, 64, 0, 30.0);
    for (label, group_opacity, node_opacity) in [
        ("node NaN", 1.0, f32::NAN),
        ("group NaN", f32::NAN, 1.0),
        ("infinity times nothing", f32::INFINITY, 0.0),
    ] {
        let scene = Scene {
            nodes: vec![SceneNode::Group {
                transform: Transform2D::default(),
                opacity: group_opacity,
                children: vec![viewport_of(96.0, 64.0, lit_cube(), node_opacity)],
            }],
        };
        let direct = backend.render_frame(&scene, &cfg).unwrap();
        assert!(
            direct.pixels().any(|p| p.0[3] > 0),
            "{label}: CPU frame is empty"
        );
        let plan = lower_scene_to_plan(&scene, &cfg, &opts).unwrap();
        let (planned, _) = executor.execute_plan(&plan, &cfg).unwrap();
        assert_eq!(planned.as_raw(), direct.as_raw(), "{label}");
    }
}

/// JSON writes NaN and both infinities as `null`, so these scenes have equal cache keys.
#[test]
fn plan_cache_tells_non_finite_floats_apart() {
    let opts = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        msaa_samples: 4,
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let scene = |far_clip: f32| {
        let mut content = lit_cube();
        content.camera.far_clip = far_clip;
        Scene {
            nodes: vec![viewport_of(64.0, 64.0, content, 1.0)],
        }
    };
    let mut cache = PlanCache::new(8, 1024 * 1024);
    let mut lower = |far_clip| {
        cache
            .get_or_lower(&scene(far_clip), &cfg, ColorSpace::Srgb, &opts)
            .unwrap()
    };
    let not_a_number = lower(f32::NAN);
    let infinite = lower(f32::INFINITY);
    assert!(!std::sync::Arc::ptr_eq(&not_a_number, &infinite));
    // An infinity equals itself, so its plan is reused.
    assert!(std::sync::Arc::ptr_eq(&infinite, &lower(f32::INFINITY)));
    let negative = lower(f32::NEG_INFINITY);
    assert!(!std::sync::Arc::ptr_eq(&infinite, &negative));
}
