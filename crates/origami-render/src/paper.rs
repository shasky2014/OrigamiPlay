//! 纸面 / 折痕 / 装饰 / 铰链 / 网格的 GPU 顶点布局与 WGSL 着色器。
//!
//! 纯几何生成逻辑已下沉到共享 crate `origami-geometry`（无 GPU 依赖），
//! `origami-render`（桌面 wgpu）与 `origami-wasm`（浏览器 WebGL）共用同一套几何，
//! 保证两端 3D 渲染效果一致。本文件只保留 wgpu 专用的顶点步长与 WGSL 着色器。

pub(crate) use origami_geometry::{
    build_crease_lines, build_decoration_lines, build_hinge_faces, build_paper_mesh,
    build_paper_uv, ModelTransform,
};
pub use origami_geometry::{model_scale, thickness_paper_units, MODEL_SPAN};

/// 纸面网格顶点步长（字节）：位置 12 + 法向 12 + 层叠序 4。
pub(crate) const PAPER_VERTEX_STRIDE: u64 = 28;

/// 纸面 UV 顶点步长（字节）：uv 8。
pub(crate) const PAPER_UV_STRIDE: u64 = 8;

/// 折痕线顶点步长（字节）：位置 12 + RGBA 16 + 法向 12 + 层叠序 4。
pub(crate) const CREASE_VERTEX_STRIDE: u64 = 44;

/// 每层叠序在 NDC 深度上的偏移；按观察侧翻转，使纸张正反面显示各自外层。
///
/// 仅用于打破零厚度共面重叠层的深度平局（tie-breaker），**绝不能主导真实几何深度**：
/// 一旦步长过大，物理上在后面的纸层只要层叠序高就会被拉到前面，把本应完整显示的
/// 前层平面挖出奇怪轮廓（镂空 / 穿透）。Depth32Float 在相机距离 ~10 处 ULP ≈ 6e-8，
/// 取 2e-6 ≈ 33 ULP/层，31 层累计 6.2e-5 NDC ≈ 0.034 世界单位，既能稳定区分共面层，
/// 又远小于真实折叠层间距（通常 ≥ 0.1 世界单位），真实几何深度照常决定遮挡。
const LAYER_DEPTH_STEP: f32 = 0.000002;
/// 折痕 / 装饰线相对本层面片的固定微偏，须远小于 [`LAYER_DEPTH_STEP`]。
const CREASE_DEPTH_NUDGE: f32 = 0.0000002;

/// 折痕线着色器：按面片法向和视向翻转层叠偏移，让纸张正反面分别显示各自外层。
pub(crate) fn crease_shader() -> String {
    r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light: vec4<f32>,
    eye: vec4<f32>,
    front: vec4<f32>,
    back: vec4<f32>,
    offset: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

fn canonical_plane_normal(normal: vec3<f32>) -> vec3<f32> {
    var n = normalize(normal);
    var dominant = n.x;
    if abs(n.y) > abs(dominant) {
        dominant = n.y;
    }
    if abs(n.z) > abs(dominant) {
        dominant = n.z;
    }
    if dominant < 0.0 {
        n = -n;
    }
    return n;
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) normal: vec3<f32>,
    @location(3) layer: f32,
) -> VsOut {
    var out: VsOut;
    var pos = position;
    pos.z += u.offset.x;
    var clip = u.view_proj * vec4<f32>(pos, 1.0);
    let stack_normal = canonical_plane_normal(normal);
    let view_side = select(-1.0, 1.0, dot(stack_normal, u.eye.xyz - pos) >= 0.0);
    // 仅向观察者一侧微偏；背面观察时同时反转层叠顺序和共边微偏。
    clip.z -= (layer * __LAYER_STEP__ + __CREASE_NUDGE__) * view_side * clip.w;
    out.clip = clip;
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#
    .replace("__LAYER_STEP__", &LAYER_DEPTH_STEP.to_string())
    .replace("__CREASE_NUDGE__", &CREASE_DEPTH_NUDGE.to_string())
}

/// 纸面着色器：按面片法向与视线点积区分正 / 背面配色，加简单漫反射明暗，
/// 并按展开态 UV 采样 SVG 位图纹理（premultiplied alpha 合成到纸色上）；
/// 按观察纸张的正 / 背面翻转层叠 NDC 深度偏移，使两侧分别显示各自的外层面片。
/// 无贴图时绑定 1×1 透明占位纹理，`t.rgb + base*(1-t.a)` 自然退化为纯纸色。
pub(crate) fn paper_shader() -> String {
    r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light: vec4<f32>,
    eye: vec4<f32>,
    front: vec4<f32>,
    back: vec4<f32>,
    offset: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

@group(1) @binding(0)
var paper_tex: texture_2d<f32>;
@group(1) @binding(1)
var paper_sampler: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

fn canonical_plane_normal(normal: vec3<f32>) -> vec3<f32> {
    var n = normalize(normal);
    var dominant = n.x;
    if abs(n.y) > abs(dominant) {
        dominant = n.y;
    }
    if abs(n.z) > abs(dominant) {
        dominant = n.z;
    }
    if dominant < 0.0 {
        n = -n;
    }
    return n;
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) layer: f32,
    @location(3) uv: vec2<f32>,
) -> VsOut {
    var out: VsOut;
    var pos = position;
    pos.z += u.offset.x;
    var clip = u.view_proj * vec4<f32>(pos, 1.0);
    // 统一平面法向方向后，根据相机所在侧翻转层序偏移；背面观察时应看到反向层叠。
    let stack_normal = canonical_plane_normal(normal);
    let view_side = select(-1.0, 1.0, dot(stack_normal, u.eye.xyz - pos) >= 0.0);
    clip.z -= layer * __LAYER_STEP__ * view_side * clip.w;
    out.clip = clip;
    out.world_pos = pos;
    out.normal = normal;
    out.uv = uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let to_eye = u.eye.xyz - in.world_pos;
    let seeing_front = dot(n, to_eye) >= 0.0;
    let base = select(u.back.rgb, u.front.rgb, seeing_front);
    let light = normalize(u.light.xyz);
    let lambert = abs(dot(n, light));
    let shade = 0.45 + 0.55 * lambert;
    // 纹理由 resvg 输出为 premultiplied RGBA：t.rgb 已乘过 t.a。
    let t = textureSample(paper_tex, paper_sampler, in.uv);
    let painted = t.rgb + base * (1.0 - t.a);
    return vec4<f32>(painted * shade, 1.0);
}
"#
    .replace("__LAYER_STEP__", &LAYER_DEPTH_STEP.to_string())
}
