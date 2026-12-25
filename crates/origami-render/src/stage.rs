//! 3D 舞台（M0-T4 + M2-T3）：透视相机 + 网格地面 + 折叠纸面三角面片。
//!
//! 依赖规则（04 §5.2）：只依赖 wgpu，不触碰窗口系统；
//! 纵横比与相机参数由调用方（origami-app）提供。
//! M2-T3：按 `FoldState.faceTransforms` 渲染三角面片（深度测试 + 正/背面配色）。
//!
//! 世界坐标约定（与 2D SVG 原图一致）：
//! - +x 向右，+y 向屏幕内（深度），+z 向上；
//! - 纸面展开态位于 z = 0 地面，2D 逻辑坐标 (x, y) 对应 3D (x, y, 0)，z 为折叠方向。
//! 初始相机位于 -y 一侧朝向 +y，保证屏幕上 +x 向右、+z 向上、+y 向屏幕内。

use std::collections::HashMap;

use origami_core::types::{CreasePattern, FoldState};

use origami_geometry::{build_grid_at_height, DEFAULT_GRID_HEIGHT, INITIAL_EYE, LIGHT_DIR};

use crate::paper::{
    build_crease_lines, build_decoration_lines, build_hinge_faces, build_paper_mesh, build_paper_uv,
    crease_shader, paper_shader, ModelTransform, CREASE_VERTEX_STRIDE, PAPER_UV_STRIDE,
    PAPER_VERTEX_STRIDE,
};
use crate::svg_overlay::SvgTexture;

/// 顶点布局：位置 vec3f @0 + 颜色 / 法向 vec3f @1，步长 24 字节。
const VERTEX_STRIDE: u64 = 24;

/// 舞台 uniform 字节数：view_proj(16) + light(4) + eye(4) + front(4) + back(4) + offset(4) 个 f32。
const STAGE_UNIFORM_BYTES: u64 = 36 * 4;

/// 深度缓冲格式（舞台 pass 与管线共用）。
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// 网格与共面纸面（底面贴着水平面）平局时的深度微偏，仅用于按视向决定谁在前：
/// 相机在水平面下方时网格稍微前移以遮挡纸面，在上方时网格稍微后退让纸面盖住网格。
///
/// 网格为 LineList、纸面为 TriangleList，掠射角下两者深度插值差异以及纸面略微
/// 离开水平面都可能压过过小偏移，导致正面偶尔透过纸张看到网格线。取 2e-5
/// （Depth32Float 在相机距离 ~10 处约 335 ULP ≈ 0.011 世界单位）：足以稳定压过
/// 插值 / 浮点误差，又明显小于真实折叠层间距（≥ 0.1 世界单位 ≈ 1.8e-4 NDC），
/// 不主导真实几何遮挡。
const GRID_DEPTH_EPS: f32 = 0.00002;

/// 网格着色器：接入完整舞台 uniform 以读取相机与水平面高度，输出真实深度并做共面平局偏移。
fn grid_shader() -> String {
    r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light: vec4<f32>,
    eye: vec4<f32>,
    front: vec4<f32>,
    back: vec4<f32>,
    offset: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) color: vec3<f32>,
) -> VsOut {
    var out: VsOut;
    var clip = u.view_proj * vec4<f32>(position, 1.0);
    // 模型底面恒贴合水平面（z = u.offset.x），与网格共面。按相机在水平面哪一侧
    // 决定平局胜负：从下方看（eye.z < 水平面）网格线应遮挡纸面，故使其深度略小；
    // 从上方看则略大，让纸面覆盖网格。真实深度差远大于该微偏，仍由几何决定遮挡。
    let bias = select(-__GRID_EPS__, __GRID_EPS__, u.eye.z >= u.offset.x);
    clip.z += bias * clip.w;
    out.clip = clip;
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#
    .replace("__GRID_EPS__", &GRID_DEPTH_EPS.to_string())
}

/// 列主序 4x4 矩阵，与 WGSL `mat4x4<f32>` 的内存布局一致。
type Mat4 = [[f32; 4]; 4];

/// 拖拽旋转灵敏度：每逻辑像素旋转的弧度。
const ORBIT_SENSITIVITY: f32 = 0.008;
/// 滚轮缩放灵敏度：每逻辑像素滚动带来的距离变化率。
const ZOOM_SENSITIVITY: f32 = 0.002;
/// 俯仰角限制（弧度）：避免相机与 +z 轴共线导致 `look_at` 退化（约 ±83°）。
const PITCH_LIMIT: f32 = 1.45;
/// 缩放距离范围（世界单位）。
const MIN_DISTANCE: f32 = 2.0;
const MAX_DISTANCE: f32 = 80.0;
/// 舞台缩放倍数范围（参数面板可调；1.0 = 初始距离，越大越近）。
pub const MIN_ZOOM: f32 = 0.2;
pub const MAX_ZOOM: f32 = 4.0;
/// 缩放倍数下限（避免除零）。
const ZOOM_EPS: f32 = 1e-3;

/// 初始相机距离（缩放倍数换算基准）。
fn initial_distance() -> f32 {
    let [ex, ey, ez] = INITIAL_EYE;
    (ex * ex + ey * ey + ez * ez).sqrt()
}

/// 轨道相机：围绕 `target` 旋转 / 缩放（02 §2）。
///
/// 世界坐标 +x 向右、+y 向屏幕内、+z 向上；相机位置由球坐标给出：
/// `eye = target + distance * (cos(pitch)cos(yaw), cos(pitch)sin(yaw), sin(pitch))`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCamera {
    /// 注视目标点（旋转中心）。
    pub target: [f32; 3],
    /// 方位角（绕 +z 轴，弧度）：初始 -π/2 位于 -y 一侧。
    pub yaw: f32,
    /// 俯仰角（相对 x-y 平面，弧度；正值相机在目标上方）。
    pub pitch: f32,
    /// 相机到目标点的距离（滚轮缩放改变它）。
    pub distance: f32,
    /// 垂直视场角（弧度）。
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        let [ex, ey, ez] = INITIAL_EYE;
        let horizontal = (ex * ex + ey * ey).sqrt();
        Self {
            target: [0.0, 0.0, 0.0],
            yaw: ey.atan2(ex),
            pitch: ez.atan2(horizontal),
            distance: (ex * ex + ey * ey + ez * ez).sqrt(),
            fov_y: 45.0_f32.to_radians(),
            near: 0.1,
            far: 200.0,
        }
    }
}

/// 相机正交基：把世界方向投影到屏幕 / 视图空间（视图矩阵与球轴共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraBasis {
    /// 屏幕 +x 方向（世界空间）。
    pub right: [f32; 3],
    /// 屏幕上方向（世界空间，屏幕坐标 y 向下故取负）。
    pub up: [f32; 3],
    /// 从目标指向相机（视图深度正方向，越大越靠近相机）。
    pub back: [f32; 3],
}

impl CameraBasis {
    /// 世界方向 → 屏幕方向（逻辑坐标：+x 向右、+y 向下）。
    pub fn project_dir(&self, dir: [f32; 3]) -> [f32; 2] {
        [dot(dir, self.right), -dot(dir, self.up)]
    }

    /// 世界方向在视图深度上的分量：正值朝向相机（用于球轴按远近排序）。
    pub fn depth(&self, dir: [f32; 3]) -> f32 {
        dot(dir, self.back)
    }
}

impl OrbitCamera {
    /// 相机世界位置。
    pub fn eye(&self) -> [f32; 3] {
        let horizontal = self.distance * self.pitch.cos();
        [
            self.target[0] + horizontal * self.yaw.cos(),
            self.target[1] + horizontal * self.yaw.sin(),
            self.target[2] + self.distance * self.pitch.sin(),
        ]
    }

    /// 相机正交基（视图矩阵与球轴共用同一套 right / up / back）。
    pub fn basis(&self) -> CameraBasis {
        let back = normalize(sub(self.eye(), self.target));
        let right = normalize(cross([0.0, 0.0, 1.0], back));
        let up = cross(back, right);
        CameraBasis { right, up, back }
    }

    /// 左键拖拽旋转（参数为屏幕位移逻辑像素）：
    /// 以屏幕下半部分（相机与注视目标之间的近侧）为准，跟随鼠标拖拽方向——
    /// 向右拖近侧向右转（方位角减小）；向下拖近侧向下、相机升高俯视。
    /// 俯仰角限制在 `±PITCH_LIMIT`。
    pub fn orbit(&mut self, delta: [f32; 2]) {
        self.yaw -= delta[0] * ORBIT_SENSITIVITY;
        self.pitch =
            (self.pitch + delta[1] * ORBIT_SENSITIVITY).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    /// 滚轮缩放：`scroll` 为正（滚轮向上）拉近，为负拉远；距离限制在范围内。
    pub fn zoom(&mut self, scroll: f32) {
        let factor = (-scroll * ZOOM_SENSITIVITY).exp();
        self.distance = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// 当前缩放倍数（初始距离 / 当前距离；1.0 = 初始距离，越大越近）。
    pub fn zoom_level(&self) -> f32 {
        initial_distance() / self.distance
    }

    /// 按缩放倍数设置距离（越大越近），保留朝向与目标点。
    pub fn set_zoom_level(&mut self, level: f32) {
        let level = level.max(ZOOM_EPS);
        self.distance = (initial_distance() / level).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// 复位到初始视角（含缩放距离）。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 仅复位朝向与目标点，保留当前缩放距离（球轴复位图标保留用户缩放）。
    pub fn reset_orientation_keep_zoom(&mut self) {
        let distance = self.distance;
        *self = Self::default();
        self.distance = distance;
    }
}

/// 3D 舞台：渲染网格地面 + 折叠纸面三角面片。
pub struct Stage {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    camera: OrbitCamera,
    aspect: f32,
    /// 纸面三角面片管线（深度测试 + 正 / 背面配色 + 位图纹理）。
    paper_pipeline: wgpu::RenderPipeline,
    paper_texture_bind_group_layout: wgpu::BindGroupLayout,
    paper_texture_bind_group: wgpu::BindGroup,
    paper_texture: wgpu::Texture,
    paper_sampler: wgpu::Sampler,
    paper_buffer: wgpu::Buffer,
    paper_uv_buffer: wgpu::Buffer,
    paper_vertex_count: u32,
    /// 当前纹理对应的 SVG viewBox 宽高；用于按面片展开态顶点算 UV。
    paper_viewbox: Option<(f32, f32)>,
    /// 纸张正面 / 背面配色（RGB，0..1）。
    paper_front: [f32; 3],
    paper_back: [f32; 3],
    /// 3D 折痕线管线（顶点色 + alpha 混合，深度只读；随纸面折叠变换）。
    crease_pipeline: wgpu::RenderPipeline,
    crease_buffer: wgpu::Buffer,
    crease_vertex_count: u32,
    /// 深度缓冲（持有纹理本体，视图供应用侧 pass 使用）。
    _depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    depth_size: [u32; 2],
    /// 渲染管线颜色目标格式（离屏导出须用同一格式创建纹理，否则 validation error）。
    color_format: wgpu::TextureFormat,
    /// 水平面高度（世界单位 z，负值为模型下方），可运行时调整。
    grid_height: f32,
}

impl Stage {
    /// 创建舞台。`surface_format` 必须与应用侧 surface 配置一致。
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("origami-stage-shader"),
            source: wgpu::ShaderSource::Wgsl(grid_shader().into()),
        });
        let paper_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("origami-paper-shader"),
            source: wgpu::ShaderSource::Wgsl(paper_shader().into()),
        });
        let crease_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("origami-crease-shader"),
            source: wgpu::ShaderSource::Wgsl(crease_shader().into()),
        });

        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("origami-stage-bind-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("origami-stage-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("origami-stage-uniforms"),
            size: STAGE_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("origami-stage-bind-group"),
            layout: &bind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: None,
                }),
            }],
        });

        // 纸面纹理 bind group（group 1）：1×1 透明占位纹理让无贴图时退化为纯纸色。
        let paper_texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("origami-paper-texture-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let paper_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("origami-paper-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_layout), Some(&paper_texture_bind_group_layout)],
            immediate_size: 0,
        });
        let paper_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("origami-paper-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let (paper_texture, paper_texture_bind_group) = create_paper_texture(
            device,
            queue,
            &paper_texture_bind_group_layout,
            &paper_sampler,
            &[0, 0, 0, 0],
            1,
            1,
        );

        let grid = build_grid_at_height(DEFAULT_GRID_HEIGHT);
        let vertex_count = (grid.len() / 6) as u32;
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("origami-stage-grid"),
            size: (grid.len() * std::mem::size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bytes: Vec<u8> = grid.iter().flat_map(|f| f.to_le_bytes()).collect();
        queue.write_buffer(&vertex_buffer, 0, &bytes);

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("origami-stage-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 12,
                            shader_location: 1,
                        },
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            // 网格参与真实深度测试（最先绘制、写入深度）：
            // 从上方看时网格在模型下方（更远）→ 被后画的纸面覆盖；从 z=-6 等下方
            // 视角看时网格位于相机与模型之间（更近）→ 网格线正确遮挡纸面。
            // 纸面与网格共面时用 LessEqual 让贴面的纸面胜出（见 paper_pipeline）。
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let paper_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("origami-paper-pipeline"),
            layout: Some(&paper_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &paper_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: PAPER_VERTEX_STRIDE,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[
                            wgpu::VertexAttribute {
                                format: wgpu::VertexFormat::Float32x3,
                                offset: 0,
                                shader_location: 0,
                            },
                            wgpu::VertexAttribute {
                                format: wgpu::VertexFormat::Float32x3,
                                offset: 12,
                                shader_location: 1,
                            },
                            wgpu::VertexAttribute {
                                format: wgpu::VertexFormat::Float32,
                                offset: 24,
                                shader_location: 2,
                            },
                        ],
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: PAPER_UV_STRIDE,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 3,
                        }],
                    }),
                ],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            // LessEqual：与网格共面（底面贴在水平面上）时后画的纸面仍能覆盖网格线，
            // 避免从上方观察时底面透出网格；其余按真实深度遮挡。
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &paper_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let paper_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("origami-paper-vertices"),
            size: 64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let paper_uv_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("origami-paper-uvs"),
            size: 64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let crease_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("origami-crease-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &crease_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: CREASE_VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 12,
                            shader_location: 1,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 28,
                            shader_location: 2,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32,
                            offset: 40,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &crease_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let crease_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("origami-crease-vertices"),
            size: 64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (depth_texture, depth_view) = create_depth(device, 1, 1);

        Self {
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            vertex_buffer,
            vertex_count,
            uniform_buffer,
            bind_group,
            camera: OrbitCamera::default(),
            aspect: 16.0 / 9.0,
            paper_pipeline,
            paper_texture_bind_group_layout,
            paper_texture_bind_group,
            paper_texture,
            paper_sampler,
            paper_buffer,
            paper_uv_buffer,
            paper_vertex_count: 0,
            paper_viewbox: None,
            paper_front: [0.96, 0.95, 0.93],
            paper_back: [0.82, 0.84, 0.88],
            crease_pipeline,
            crease_buffer,
            crease_vertex_count: 0,
            _depth_texture: depth_texture,
            depth_view,
            depth_size: [1, 1],
            color_format: surface_format,
            grid_height: DEFAULT_GRID_HEIGHT,
        }
    }

    /// 窗口尺寸变化时更新纵横比，避免透视变形。
    pub fn set_aspect(&mut self, aspect: f32) {
        self.aspect = aspect.max(1e-6);
    }

    /// 当前水平面高度（世界单位 z）。
    pub fn grid_height(&self) -> f32 {
        self.grid_height
    }

    /// 调整水平面高度（重建网格顶点缓冲，并把折叠模型同步平移相同 z 增量；
    /// 范围 -12..=12，负值为模型下方）。
    pub fn set_grid_height(&mut self, height: f32) {
        let clamped = height.clamp(
            origami_geometry::MIN_GRID_HEIGHT,
            origami_geometry::MAX_GRID_HEIGHT,
        );
        if (clamped - self.grid_height).abs() <= 1e-6 {
            return;
        }
        self.grid_height = clamped;
        let grid = build_grid_at_height(clamped);
        let bytes: Vec<u8> = grid.iter().flat_map(|f| f.to_le_bytes()).collect();
        self.queue.write_buffer(&self.vertex_buffer, 0, &bytes);
    }

    /// 当前相机状态（只读；球轴悬浮窗按此绘制当前朝向）。
    pub fn camera(&self) -> &OrbitCamera {
        &self.camera
    }

    /// 左键拖拽旋转相机（屏幕位移逻辑像素，见 [`OrbitCamera::orbit`]）。
    pub fn orbit(&mut self, delta: [f32; 2]) {
        self.camera.orbit(delta);
    }

    /// 滚轮缩放相机（正值拉近，见 [`OrbitCamera::zoom`]）。
    pub fn zoom(&mut self, scroll: f32) {
        self.camera.zoom(scroll);
    }

    /// 当前舞台缩放倍数（1.0 = 初始距离，越大越近）。
    pub fn zoom_level(&self) -> f32 {
        self.camera.zoom_level()
    }

    /// 按缩放倍数设置舞台距离（越大越近），保留朝向与目标点。
    pub fn set_zoom_level(&mut self, level: f32) {
        self.camera.set_zoom_level(level);
    }

    /// 相机复位到初始视角（含缩放）。
    pub fn reset_camera(&mut self) {
        self.camera.reset();
    }

    /// 相机复位朝向与目标点，但保留当前缩放（球轴复位图标保留用户缩放设置）。
    pub fn reset_camera_keep_zoom(&mut self) {
        self.camera.reset_orientation_keep_zoom();
    }

    /// 渲染管线使用的颜色目标格式：离屏导出必须用同一格式创建纹理，否则 wgpu 校验失败。
    pub fn color_format(&self) -> wgpu::TextureFormat {
        self.color_format
    }

    /// 窗口尺寸变化 / 初始化时重建深度缓冲。
    pub fn resize(&mut self, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if self.depth_size == [w, h] {
            return;
        }
        let (texture, view) = create_depth(&self.device, w, h);
        self._depth_texture = texture;
        self.depth_view = view;
        self.depth_size = [w, h];
    }

    /// 深度缓冲视图：应用侧渲染 pass 的 `depth_stencil_attachment` 使用。
    pub fn depth_view(&self) -> &wgpu::TextureView {
        &self.depth_view
    }

    /// 导入 SVG 后上传纸面位图纹理（含 `<text>` 等非折痕图形），并记录 viewBox 宽高供 UV 计算。
    /// 需在 [`Stage::update_paper`] 之前调用，纹理会在下一次纸面网格更新时生效。
    pub fn set_paper_texture(&mut self, tex: &SvgTexture) {
        let (texture, bind_group) = create_paper_texture(
            &self.device,
            &self.queue,
            &self.paper_texture_bind_group_layout,
            &self.paper_sampler,
            &tex.pixels,
            tex.width,
            tex.height,
        );
        self.paper_texture = texture;
        self.paper_texture_bind_group = bind_group;
        self.paper_viewbox = Some(tex.viewbox);
    }

    /// 更新 3D 纸面网格、折痕线与配色（导入 SVG 后，或折叠进度 / 纸厚 / 配色变化时调用）。
    ///
    /// `cp` 与 `state` 来自 `origami-core`：顶点位置 = 面片展开态顶点经
    /// `FoldState.faceTransforms` 变换后按模型包围盒归一化（SVG 0..1000 映射到
    /// 场景跨度 8）；`base_face` 为固定底面面片 id，归一化时以它的展开态质心为
    /// 原点（与相机注视点一致），使折叠过程中底面始终静止在画面中心；正 / 背面
    /// 配色由着色器按视线方向自动选择；折痕线按原 opacity。
    pub fn update_paper(
        &mut self,
        cp: &CreasePattern,
        state: &FoldState,
        base_face: Option<i32>,
        thickness: f32,
        front: [f32; 3],
        back: [f32; 3],
        crease_opacity: &HashMap<i32, f32>,
    ) {
        self.paper_front = front;
        self.paper_back = back;
        let norm = ModelTransform::from_pattern_with_base(cp, base_face);

        let mut mesh = build_paper_mesh(cp, state, &norm);
        // 厚度 > 0 时把折痕两侧中面之间的区域补成铰链体积面，避免看到悬空缝隙。
        mesh.extend(build_hinge_faces(cp, state, &norm, thickness));
        self.paper_vertex_count = (mesh.len() / 7) as u32;
        if !mesh.is_empty() {
            let bytes: Vec<u8> = mesh.iter().flat_map(|f| f.to_le_bytes()).collect();
            if bytes.len() as u64 > self.paper_buffer.size() {
                self.paper_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("origami-paper-vertices"),
                    size: bytes.len() as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue.write_buffer(&self.paper_buffer, 0, &bytes);
        }

        // UV 与纸面顶点一一对应；铰链面顶点（无对应 SVG 区域）用 (0,0) 补齐，
        // 该处采样占位纹理的透明像素，铰链面退化为纯纸色。
        let mut uvs = match self.paper_viewbox {
            Some(vb) => build_paper_uv(cp, vb),
            None => Vec::new(),
        };
        uvs.resize(self.paper_vertex_count as usize * 2, 0.0);
        if !uvs.is_empty() {
            let bytes: Vec<u8> = uvs.iter().flat_map(|f| f.to_le_bytes()).collect();
            if bytes.len() as u64 > self.paper_uv_buffer.size() {
                self.paper_uv_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("origami-paper-uvs"),
                    size: bytes.len() as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue.write_buffer(&self.paper_uv_buffer, 0, &bytes);
        }

        let mut lines = build_crease_lines(cp, state, crease_opacity, &norm);
        // 非折痕图形与折痕线共用同一条 ALPHA_BLENDING 线段管线。
        lines.extend(build_decoration_lines(cp, state, crease_opacity, &norm));
        self.crease_vertex_count = (lines.len() / 11) as u32;
        if !lines.is_empty() {
            let bytes: Vec<u8> = lines.iter().flat_map(|f| f.to_le_bytes()).collect();
            if bytes.len() as u64 > self.crease_buffer.size() {
                self.crease_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("origami-crease-vertices"),
                    size: bytes.len() as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue.write_buffer(&self.crease_buffer, 0, &bytes);
        }
    }

    /// 渲染一帧：网格地面 + 折叠纸面。清屏由调用方负责（清屏色由应用主题决定）。
    pub fn render(&self, pass: &mut wgpu::RenderPass) {
        self.render_with_aspect(pass, self.aspect);
    }

    /// 用指定纵横比渲染一帧：离屏导出用固定画幅，不改舞台自身 aspect（M5-T1）。
    pub fn render_with_aspect(&self, pass: &mut wgpu::RenderPass, aspect: f32) {
        let view_proj = mat4_mul(
            mat4_perspective(self.camera.fov_y, aspect, self.camera.near, self.camera.far),
            mat4_look_at(&self.camera),
        );
        let eye = self.camera.eye();
        // 模型贴合水平面：固定底面展开态 z≈0，平移 grid_height 后底面正好落在
        // z = grid_height 水平面上；网格已按该高度构建，纸面 / 折痕 / 装饰 / 铰链
        // 在着色器里加同一偏移，调水平面时模型与网格一起上下移动且始终贴合。
        let model_z_offset = self.grid_height;
        let mut uniform: Vec<f32> = Vec::with_capacity(36);
        uniform.extend(view_proj.iter().flatten().copied());
        uniform.extend_from_slice(&[LIGHT_DIR[0], LIGHT_DIR[1], LIGHT_DIR[2], 0.0]);
        uniform.extend_from_slice(&[eye[0], eye[1], eye[2], 1.0]);
        uniform.extend_from_slice(&[
            self.paper_front[0],
            self.paper_front[1],
            self.paper_front[2],
            1.0,
        ]);
        uniform.extend_from_slice(&[
            self.paper_back[0],
            self.paper_back[1],
            self.paper_back[2],
            1.0,
        ]);
        uniform.extend_from_slice(&[model_z_offset, 0.0, 0.0, 0.0]);
        let bytes: Vec<u8> = uniform.iter().flat_map(|f| f.to_le_bytes()).collect();
        self.queue.write_buffer(&self.uniform_buffer, 0, &bytes);

        pass.set_bind_group(0, &self.bind_group, &[]);
        // 网格地面（写入深度，参与与纸面的前后遮挡）。
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.draw(0..self.vertex_count, 0..1);
        // 折叠纸面（深度测试，后绘制仍按深度遮挡；group 1 提供 SVG 位图纹理）。
        if self.paper_vertex_count > 0 {
            pass.set_pipeline(&self.paper_pipeline);
            pass.set_bind_group(1, &self.paper_texture_bind_group, &[]);
            pass.set_vertex_buffer(0, self.paper_buffer.slice(..));
            pass.set_vertex_buffer(1, self.paper_uv_buffer.slice(..));
            pass.draw(0..self.paper_vertex_count, 0..1);
        }
        // 3D 折痕线：顶点色 + alpha，深度只读（被纸面遮挡的折痕不显示）。
        if self.crease_vertex_count > 0 {
            pass.set_pipeline(&self.crease_pipeline);
            pass.set_vertex_buffer(0, self.crease_buffer.slice(..));
            pass.draw(0..self.crease_vertex_count, 0..1);
        }
    }
}

/// 上传 premultiplied RGBA 像素为纸面纹理，返回纹理与绑定了它的 bind group。
fn create_paper_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bind_layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let width = width.max(1);
    let height = height.max(1);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("origami-paper-texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let bytes_per_row = width * 4;
    let padded = pixels.len() >= (bytes_per_row * height) as usize;
    if padded {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels[..(bytes_per_row * height) as usize],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("origami-paper-texture-bind-group"),
        layout: bind_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (texture, bind_group)
}

/// 创建深度纹理与视图（`DEPTH_FORMAT`）。
fn create_depth(device: &wgpu::Device, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("origami-stage-depth"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn mat4_perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    let mut m = [[0.0_f32; 4]; 4];
    m[0][0] = f / aspect;
    m[1][1] = f;
    m[2][2] = (far + near) / (near - far);
    m[3][2] = (2.0 * far * near) / (near - far);
    m[2][3] = -1.0;
    m
}

fn mat4_look_at(camera: &OrbitCamera) -> Mat4 {
    let eye = camera.eye();
    let CameraBasis { right: x, up: y, back: z } = camera.basis();
    let mut m = [[0.0_f32; 4]; 4];
    m[0][0] = x[0];
    m[0][1] = y[0];
    m[0][2] = z[0];
    m[1][0] = x[1];
    m[1][1] = y[1];
    m[1][2] = z[1];
    m[2][0] = x[2];
    m[2][1] = y[2];
    m[2][2] = z[2];
    m[3][0] = -dot(x, eye);
    m[3][1] = -dot(y, eye);
    m[3][2] = -dot(z, eye);
    m[3][3] = 1.0;
    m
}

/// 列主序矩阵乘法：out = a * b。
fn mat4_mul(a: Mat4, b: Mat4) -> Mat4 {
    let mut out = [[0.0_f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn approx3(a: [f32; 3], b: [f32; 3]) -> bool {
        (a[0] - b[0]).abs() < 1e-4
            && (a[1] - b[1]).abs() < 1e-4
            && (a[2] - b[2]).abs() < 1e-4
    }

    #[test]
    fn default_camera_matches_initial_eye_and_basis() {
        let cam = OrbitCamera::default();
        assert!(approx3(cam.eye(), INITIAL_EYE));
        assert!(approx(cam.yaw, -std::f32::consts::FRAC_PI_2));

        // 初始视角：屏幕右 = 世界 +x，屏幕上 ≈ +z，相机位于 -y 一侧。
        let basis = cam.basis();
        assert!(approx3(basis.right, [1.0, 0.0, 0.0]));
        assert!(basis.up[2] > 0.8);
        assert!(basis.back[1] < 0.0);
        // 正交基单位长度、两两垂直。
        assert!(approx(dot(basis.right, basis.up), 0.0));
        assert!(approx(dot(basis.right, basis.back), 0.0));
        assert!(approx(dot(basis.up, basis.back), 0.0));
    }

    #[test]
    fn orbit_rotates_and_clamps_pitch() {
        let mut cam = OrbitCamera::default();
        let start_yaw = cam.yaw;
        // 向右拖：近侧（屏幕下半部分）跟随向右转 → 方位角减小。
        cam.orbit([10.0, 0.0]);
        assert!(cam.yaw < start_yaw);

        // 俯仰角限制：上下猛拖不会到 ±90°（避免 look_at 退化）。
        cam.orbit([0.0, 100_000.0]);
        assert!(approx(cam.pitch, PITCH_LIMIT));
        cam.orbit([0.0, -200_000.0]);
        assert!(approx(cam.pitch, -PITCH_LIMIT));

        // 旋转只改变角度，相机到目标距离不变。
        let len = dot(cam.eye(), cam.eye()).sqrt();
        assert!(approx(len, cam.distance));
    }

    #[test]
    fn orbit_horizontal_drag_moves_near_side_in_drag_direction() {
        // 初始相机与注视目标之间、投影在屏幕下半部分的近侧点。
        let near = [0.0, -3.0, 0.0];
        let screen_x = |cam: &OrbitCamera, p: [f32; 3]| {
            dot(sub(p, cam.eye()), cam.basis().right)
        };

        let mut right_drag = OrbitCamera::default();
        let before = screen_x(&right_drag, near);
        right_drag.orbit([20.0, 0.0]);
        assert!(
            screen_x(&right_drag, near) > before,
            "向右拖，近侧应向右移动"
        );

        let mut left_drag = OrbitCamera::default();
        let before = screen_x(&left_drag, near);
        left_drag.orbit([-20.0, 0.0]);
        assert!(
            screen_x(&left_drag, near) < before,
            "向左拖，近侧应向左移动"
        );

        // 向下拖：近侧跟随向下（屏幕 y 向下为正）。
        let mut down_drag = OrbitCamera::default();
        let before = -dot(sub(near, down_drag.eye()), down_drag.basis().up);
        down_drag.orbit([0.0, 20.0]);
        let after = -dot(sub(near, down_drag.eye()), down_drag.basis().up);
        assert!(after > before, "向下拖，近侧应向下移动");
    }

    #[test]
    fn zoom_clamps_distance_and_reset_restores_default() {
        let mut cam = OrbitCamera::default();
        let start = cam.distance;
        // 滚轮向上（正值）拉近，向下拉远；等量反向滚动可还原。
        cam.zoom(50.0);
        assert!(cam.distance < start);
        cam.zoom(-50.0);
        assert!(approx(cam.distance, start));

        cam.zoom(1_000_000.0);
        assert!(approx(cam.distance, MIN_DISTANCE));
        cam.zoom(-1_000_000.0);
        assert!(approx(cam.distance, MAX_DISTANCE));

        cam.orbit([30.0, 20.0]);
        cam.reset();
        assert_eq!(cam, OrbitCamera::default());
    }

    #[test]
    fn zoom_level_roundtrip() {
        let mut cam = OrbitCamera::default();
        assert!(approx(cam.zoom_level(), 1.0), "初始缩放倍数为 1.0");

        cam.set_zoom_level(2.0);
        assert!(approx(cam.zoom_level(), 2.0), "放大 2 倍应往返一致");
        cam.set_zoom_level(0.5);
        assert!(approx(cam.zoom_level(), 0.5), "缩小到 0.5 倍应往返一致");

        // 越界倍数被距离范围钳制。
        cam.set_zoom_level(10_000.0);
        assert!(approx(cam.distance, MIN_DISTANCE));
        cam.set_zoom_level(0.00001);
        assert!(approx(cam.distance, MAX_DISTANCE));
    }

    #[test]
    fn reset_orientation_keep_zoom() {
        // 球轴复位图标：恢复默认朝向 / 目标点，但保留用户缩放距离。
        let mut cam = OrbitCamera::default();
        cam.set_zoom_level(1.8);
        let zoomed_distance = cam.distance;
        cam.orbit([40.0, 30.0]);
        cam.reset_orientation_keep_zoom();
        assert!(approx(cam.distance, zoomed_distance), "复位应保留缩放距离");
        assert_eq!(cam.yaw, OrbitCamera::default().yaw, "朝向应复位");
        assert_eq!(cam.pitch, OrbitCamera::default().pitch, "俯仰应复位");
        assert_eq!(cam.target, OrbitCamera::default().target, "目标点应复位");
    }

    #[test]
    fn basis_projects_world_axes_to_gizmo_screen_directions() {
        let cam = OrbitCamera::default();
        let basis = cam.basis();

        // +x → 屏幕右；+z → 屏幕上（屏幕坐标 y 向下，所以为负）。
        let px = basis.project_dir([1.0, 0.0, 0.0]);
        assert!(px[0] > 0.9 && px[1].abs() < 0.1);
        let pz = basis.project_dir([0.0, 0.0, 1.0]);
        assert!(pz[0].abs() < 0.1 && pz[1] < -0.5);

        // 初始相机在 -y 一侧：+y 远离相机（深度为负），-y 朝向相机。
        assert!(basis.depth([0.0, 1.0, 0.0]) < 0.0);
        assert!(basis.depth([0.0, -1.0, 0.0]) > 0.0);

        // 旋转相机后投影方向随之变化（球轴随相机更新）。
        let mut rotated = cam;
        rotated.orbit([60.0, 0.0]);
        let rotated_px = rotated.basis().project_dir([1.0, 0.0, 0.0]);
        assert!((rotated_px[0] - px[0]).abs() > 0.05 || (rotated_px[1] - px[1]).abs() > 0.05);
    }

    #[test]
    fn grid_shader_biases_depth_by_view_side() {
        // 网格需按相机在水平面哪一侧决定共面平局胜负：从下方看时网格线遮挡纸面。
        let src = grid_shader();
        assert!(!src.contains("__GRID_EPS__"), "常量占位符应已替换");
        assert!(src.contains("u.eye.z >= u.offset.x"), "须按相机相对水平面高度判定");
        assert!(src.contains("select(-"), "下方视角网格深度应前移（更近）");
        assert!(GRID_DEPTH_EPS > 0.0 && GRID_DEPTH_EPS < 1e-4, "微偏须远小于真实几何深度差");
    }
}