//! Checks of the sampling functions in `shader.wgsl`, run on the GPU through small probe kernels
//! that are appended to the shader.

use super::Gpu;
use wgpu::util::{BufferInitDescriptor, DeviceExt};

const PI: f64 = std::f64::consts::PI;

const PROBES: &str = r#"
@group(0) @binding(7) var<storage, read_write> probe: array<vec4<u32>>;

// probe[0] holds the parameters, results start at probe[1].
fn param() -> vec4<f32> { return bitcast<vec4<f32>>(probe[0]); }
fn emit(slot: u32, v: vec4<f32>) { probe[slot + 1u] = bitcast<vec4<u32>>(v); }

fn view(theta: f32, phi: f32) -> vec3<f32> {
  return vec3<f32>(sin(theta) * cos(phi), sin(theta) * sin(phi), cos(theta));
}

fn emit_frame(slot: u32, n: vec3<f32>) {
  let m = basis(n);
  emit(slot, vec4<f32>(m[0], 0.0));
  emit(slot + 1u, vec4<f32>(m[1], 0.0));
  emit(slot + 2u, vec4<f32>(m[2], 0.0));
}

@compute @workgroup_size(64)
fn probe_basis(@builtin(global_invocation_id) id: vec3<u32>) {
  let i = id.x;
  if (i >= 9261u) { return; }
  let c = vec3<f32>(f32(i % 21u), f32((i / 21u) % 21u), f32(i / 441u)) - vec3<f32>(10.0);
  if (all(c == vec3<f32>(0.0))) { return; }
  emit_frame(i * 6u, normalize(c));
  // a squashed copy reaches directions close to the axes
  emit_frame(i * 6u + 3u, normalize(c * vec3<f32>(1.0, 0.001, 0.37)));
}

@compute @workgroup_size(64)
fn probe_sobol(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= 32u) { return; }
  probe[id.x + 1u] = vec4<u32>(sobol_second(1u << id.x), 0u, 0u, 0u);
}

@compute @workgroup_size(64)
fn probe_rnd2(@builtin(global_invocation_id) id: vec3<u32>) {
  let i = id.x;
  if (i >= 512u) { return; }
  for (var k = 0u; k < 4u; k++) {
    rng_seed = hash_u32(k * 917u + 1u);
    rng_index = i;
    rng_dim = k * 3u;
    emit(i * 4u + k, vec4<f32>(rnd2(), 0.0, 0.0));
  }
}

@compute @workgroup_size(64)
fn probe_visible_normal(@builtin(global_invocation_id) id: vec3<u32>) {
  let side = 256u;
  if (id.x >= side * side) { return; }
  let p = param();  // width, view theta, view phi
  let u = (vec2<f32>(f32(id.x % side), f32(id.x / side)) + vec2<f32>(0.5)) / f32(side);
  emit(id.x, vec4<f32>(visible_normal(view(p.y, p.z), p.x, u), 0.0));
}

// Directional albedo, from `bsdf_sample` (first 65536 slots) and from a midpoint rule over the
// hemisphere (the next 512 x 512).
@compute @workgroup_size(64)
fn probe_albedo(@builtin(global_invocation_id) id: vec3<u32>) {
  let i = id.x;
  if (i >= 65536u + 262144u) { return; }
  let p = param();  // alpha, specular probability, view theta, f0
  let s = Surf(normalize(vec3<f32>(0.3, 0.5, 0.8)), vec3<f32>(0.8), vec3<f32>(p.w), p.x, 1.0, p.y, 1.0);
  let frame = basis(s.n);
  let wo = frame * view(p.z, 0.7);
  if (i < 65536u) {
    rng_seed = 1u;
    rng_index = i;
    rng_dim = 0u;
    let lobe = rnd2();
    let u = rnd2();
    let e = bsdf_eval(s, wo, bsdf_sample(s, wo, lobe.x, u));
    var weight = 0.0;
    if (e.w > 0.0) { weight = e.x / e.w; }
    emit(i, vec4<f32>(weight, 0.0, 0.0, 0.0));
  } else {
    let j = i - 65536u;
    let cell = vec2<f32>(0.5 * PI, TAU) / 512.0;
    let angle = (vec2<f32>(f32(j % 512u), f32(j / 512u)) + vec2<f32>(0.5)) * cell;
    let e = bsdf_eval(s, wo, frame * view(angle.x, angle.y));
    emit(i, vec4<f32>(e.x * sin(angle.x) * cell.x * cell.y, 0.0, 0.0, 0.0));
  }
}
"#;

/// Runs one probe kernel and returns its `slots` results.
fn run(gpu: &Gpu, kernel: &str, params: [f32; 4], slots: usize, invocations: u32) -> Vec<[u32; 4]> {
    let source = format!("{}{PROBES}", include_str!("../shader.wgsl"));
    let module = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
    let pipeline = gpu
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: kernel,
            compilation_options: Default::default(),
            cache: None,
        });
    let mut data = vec![[0u32; 4]; slots + 1];
    data[0] = params.map(f32::to_bits);
    let buffer = gpu.device.create_buffer_init(&BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&data),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    });
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: buffer.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 7,
            resource: buffer.as_entire_binding(),
        }],
    });
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(invocations.div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&buffer, 0, &staging, 0, buffer.size());
    gpu.queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("readback failed"));
    gpu.device.poll(wgpu::Maintain::Wait);
    let out = bytemuck::cast_slice::<u8, [u32; 4]>(&slice.get_mapped_range())[1..].to_vec();
    out
}

fn floats(v: [u32; 4]) -> [f64; 4] {
    v.map(|x| f64::from(f32::from_bits(x)))
}

fn dot(a: [f64; 4], b: [f64; 4]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[test]
fn basis_is_a_right_handed_orthonormal_frame() {
    let gpu = Gpu::new();
    let out = run(&gpu, "probe_basis", [0.0; 4], 9261 * 6, 9261);
    let mut frames = 0;
    for m in out.chunks(3) {
        let [t, b, n] = [floats(m[0]), floats(m[1]), floats(m[2])];
        if n == [0.0; 4] {
            continue;
        }
        frames += 1;
        for (a, c, expected) in [
            (t, t, 1.0),
            (b, b, 1.0),
            (t, b, 0.0),
            (t, n, 0.0),
            (b, n, 0.0),
        ] {
            assert!((dot(a, c) - expected).abs() < 1e-5, "{t:?} {b:?} {n:?}");
        }
        let handed = [
            t[1] * b[2] - t[2] * b[1],
            t[2] * b[0] - t[0] * b[2],
            t[0] * b[1] - t[1] * b[0],
            0.0,
        ];
        assert!((dot(handed, n) - 1.0).abs() < 1e-5, "{t:?} {b:?} {n:?}");
    }
    assert_eq!(frames, 2 * 9260);
}

#[test]
fn second_dimension_has_pascal_generator_matrix() {
    let gpu = Gpu::new();
    let out = run(&gpu, "probe_sobol", [0.0; 4], 32, 32);
    for (k, v) in (0..32u32).zip(out) {
        // By Lucas' theorem C(k, j) is odd when the bits of j are among those of k.
        let column = (0..32)
            .filter(|j| j & k == *j)
            .fold(0u32, |c, j| c | (1 << (31 - j)));
        assert_eq!(v[0], column, "column {k}");
    }
}

#[test]
fn power_of_two_prefixes_are_nets() {
    let gpu = Gpu::new();
    let out = run(&gpu, "probe_rnd2", [0.0; 4], 512 * 4, 512);
    for k in 0..4 {
        for m in 0..=9u32 {
            for p in 0..=m {
                let mut seen = vec![false; 1 << m];
                for i in 0..1usize << m {
                    let [x, y, ..] = floats(out[i * 4 + k]);
                    let col = (x * f64::from(1u32 << p)) as usize;
                    let row = (y * f64::from(1u32 << (m - p))) as usize;
                    let cell = (row << p) | col;
                    assert!(!seen[cell], "stream {k} m {m} p {p}");
                    seen[cell] = true;
                }
            }
        }
    }
}

#[test]
fn visible_normals_follow_their_density() {
    let gpu = Gpu::new();
    let moments = |h: [f64; 4]| [1.0, h[0], h[1], h[2], h[0] * h[0], h[1] * h[1], h[0] * h[2]];
    for (a, theta) in [
        (0.09, 0.3),
        (0.25, 1.2),
        (0.64, 0.0),
        (0.64, 1.5),
        (1.0, 0.8),
    ] {
        let phi = 0.7f64;
        let v = [
            f64::sin(theta) * phi.cos(),
            f64::sin(theta) * phi.sin(),
            f64::cos(theta),
            0.0,
        ];
        let a2 = a * a;
        let g1 = 2.0 * v[2] / (v[2] + (a2 + (1.0 - a2) * v[2] * v[2]).sqrt());
        // Midpoint rule for D_v(h) = G1(v) (v.h) D(h) / v.z over the hemisphere.
        let (nt, np) = (1000, 1000);
        let mut expected = [0.0; 7];
        for i in 0..nt {
            let t = (i as f64 + 0.5) * 0.5 * PI / nt as f64;
            for j in 0..np {
                let p = (j as f64 + 0.5) * 2.0 * PI / np as f64;
                let h = [t.sin() * p.cos(), t.sin() * p.sin(), t.cos(), 0.0];
                let d = a2 / (PI * (h[2] * h[2] * (a2 - 1.0) + 1.0).powi(2));
                let weight = g1 * dot(v, h).max(0.0) * d / v[2] * t.sin();
                for (e, m) in expected.iter_mut().zip(moments(h)) {
                    *e += m * weight * (0.5 * PI / nt as f64) * (2.0 * PI / np as f64);
                }
            }
        }
        assert!((expected[0] - 1.0).abs() < 2e-3, "{expected:?}");
        let params = [a as f32, theta as f32, phi as f32, 0.0];
        let out = run(&gpu, "probe_visible_normal", params, 65536, 65536);
        let mut sampled = [0.0; 7];
        for h in &out {
            for (s, m) in sampled.iter_mut().zip(moments(floats(*h))) {
                *s += m / out.len() as f64;
            }
        }
        for (s, e) in sampled.iter().zip(expected) {
            assert!(
                (s - e).abs() < 4e-3,
                "a {a} theta {theta}: {sampled:?} {expected:?}"
            );
        }
    }
}

#[test]
fn sampled_albedo_matches_quadrature() {
    let gpu = Gpu::new();
    for params in [
        [0.09f32, 0.4, 0.2, 0.04],
        [0.2, 0.6, 1.0, 0.5],
        [0.5, 0.25, 1.4, 0.04],
        [1.0, 1.0, 0.7, 0.9],
    ] {
        let out = run(&gpu, "probe_albedo", params, 65536 + 262144, 65536 + 262144);
        let sum = |s: &[[u32; 4]]| s.iter().map(|v| floats(*v)[0]).sum::<f64>();
        let sampled = sum(&out[..65536]) / 65536.0;
        let expected = sum(&out[65536..]);
        assert!(
            (sampled - expected).abs() < 5e-3 * expected,
            "{params:?}: {sampled} against {expected}"
        );
    }
}
