// wasm/web 对外 Web 应用层 API（OrigamiPlayer）。
// 3D 渲染由 Rust/WASM 的 WebStage 完成：直接复用桌面 origami_render::Stage（wgpu WebGPU
// 后端，surface 从 DOM <canvas> 创建，不依赖窗口系统），JS 侧不包含任何 WebGL 代码。
// 浏览器纯前端实现，无需后端 / ffmpeg。
import init, {
  parse_svg,
  parse_steps,
  state_at,
  build_scene,
  build_render_mesh,
  validate,
  default_base_face,
  WebStage,
  webgpu_supported,
  stage_info,
} from './pkg/origami_wasm.js';
import { encodeGif, paletteMapper } from './gif.js';

export const WASM = {
  parse_svg,
  parse_steps,
  state_at,
  build_scene,
  build_render_mesh,
  validate,
  default_base_face,
  WebStage,
  webgpu_supported,
  stage_info,
};

export { webgpu_supported, stage_info, WebStage };

export const DEFAULT_STEP_DURATION = 1.0;
export const MIN_STEP_DURATION = 0.05;

/** 与桌面 rasterize_svg_texture 一致：纹理最长边 1024，按 viewBox 等比铺满。 */
const PAPER_TEXTURE_MAX_EDGE = 1024;

/**
 * 用浏览器把整张 SVG 原图（含 <text> 等非折痕图形）光栅化为非预乘 RGBA。
 * 浏览器渲染 <img>/SVG 时使用系统字体，因此可正确显示文字，无需 wasm 内嵌字体。
 * 返回 { pixels: Uint8Array, width, height }。
 */
function rasterizeSvgInBrowser(svg, vbW, vbH) {
  return new Promise((resolve, reject) => {
    const w = Math.max(vbW, 1);
    const h = Math.max(vbH, 1);
    const scale = PAPER_TEXTURE_MAX_EDGE / Math.max(w, h);
    const width = Math.max(1, Math.round(w * scale));
    const height = Math.max(1, Math.round(h * scale));
    const blob = new Blob([svg], { type: 'image/svg+xml;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const img = new Image();
    img.onload = () => {
      try {
        const canvas = document.createElement('canvas');
        canvas.width = width;
        canvas.height = height;
        const ctx = canvas.getContext('2d');
        ctx.drawImage(img, 0, 0, width, height);
        const data = ctx.getImageData(0, 0, width, height).data;
        resolve({ pixels: new Uint8Array(data.buffer), width, height });
      } catch (e) {
        reject(e);
      } finally {
        URL.revokeObjectURL(url);
      }
    };
    img.onerror = () => {
      URL.revokeObjectURL(url);
      reject(new Error('浏览器 SVG 纹理光栅化失败'));
    };
    img.src = url;
  });
}
export const MAX_STEP_DURATION = 10.0;
const STEP_EPS = 1e-4;
const MIN_ZOOM = 0.2;
const MAX_ZOOM = 4.0;

// 与桌面一致的常量（来自 origami-geometry / overlay）。
export const DEFAULT_PAPER_FRONT = [0.96, 0.95, 0.93];
export const DEFAULT_PAPER_BACK = [0.82, 0.84, 0.88];
export const THEME_CLEAR_COLOR = [0.92, 0.93, 0.95];
export const DEFAULT_GRID_HEIGHT = -4.0;
export const MIN_GRID_HEIGHT = -12.0;
export const MAX_GRID_HEIGHT = 12.0;

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

function advanceToward(progress, target, dt, stepDuration) {
  const delta = Math.max(0, dt) / Math.max(stepDuration, MIN_STEP_DURATION);
  if (progress < target) return Math.min(progress + delta, target);
  if (progress > target) return Math.max(progress - delta, target);
  return progress;
}

function prevStep(progress, maxStep) {
  const n = Math.max(0, maxStep);
  const p = clamp(progress, 0, n);
  if (p <= STEP_EPS) return 0;
  const floor = Math.floor(p);
  const target = Math.abs(p - floor) <= STEP_EPS ? floor - 1 : floor;
  return clamp(target, 0, n);
}

function nextStep(progress, maxStep) {
  const n = Math.max(0, maxStep);
  const p = clamp(progress, 0, n);
  const ceil = Math.ceil(p);
  const target = Math.abs(ceil - p) <= STEP_EPS ? ceil + 1 : ceil;
  return clamp(target, 0, n);
}

function pickVideoMime() {
  if (typeof MediaRecorder === 'undefined') return null;
  const candidates = [
    'video/mp4;codecs=avc1.42E01E',
    'video/mp4',
    'video/webm;codecs=vp9',
    'video/webm;codecs=vp8',
    'video/webm',
  ];
  return candidates.find((m) => MediaRecorder.isTypeSupported(m)) || null;
}

export function videoExtension(mime) {
  return (mime && mime.startsWith('video/mp4')) ? 'mp4' : 'webm';
}

export function triggerDownload(blob, filename) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * OrigamiPlayer：wasm/web 对外提供的完整应用 API。
 *
 * 加载：await OrigamiPlayer.create(canvas)  （初始化 WASM + WebGPU WebStage）
 * 数据：loadSvg(svgText, label) / getState() / getRenderMesh(p) / getScene(p) / getFoldState(p)
 * 播放：prevStep() / nextStep() / play() / pause() / togglePlay() / reset() / seek(p)
 * 参数：setStepDuration(sec) / setBaseFace(id|null) / setPaperColors(front,back) / setShowCreases(bool)
 *       / setZoom(level) / resetCamera() / setThickness(v) / setGridHeight(z)
 * 相机：camera（orbit / zoom），内部转发到 Rust Stage
 * 订阅：onChange(listener) → 取消订阅函数
 * 导出：exportGif(opts) / exportVideo(opts) / exportAnimation(format, opts)
 * 底层：WASM（7 个纯函数 + WebStage 渲染器）
 */
export class OrigamiPlayer {
  constructor(canvas, wasm, webStage) {
    this.canvas = canvas;
    this.wasm = wasm;
    this.webStage = webStage;
    this.listeners = new Set();
    this._raf = 0;
    this._lastTs = 0;

    this.handle = null;
    this.label = '';
    this.maxStep = 0;
    this.p = 0;
    this.playing = false;
    this.stepTarget = null;
    this.stepDuration = DEFAULT_STEP_DURATION;
    this.showCreases = true;
    this.thickness = 0.0; // 展开图纸坐标单位，与 state_at / build_render_mesh 一致
    this.front = [...DEFAULT_PAPER_FRONT];
    this.back = [...DEFAULT_PAPER_BACK];
    this.creaseOpacity = '{}';
    this.baseFaceManual = null;
    this.baseFaceAuto = null;
    this.info = null;
    this.status = '等待载入 SVG';
    this._textureSeq = 0; // 防连续 loadSvg 时过期纹理回写

    // 相机代理：转发到 Rust Stage（与桌面同一套 OrbitCamera）。
    // getter/setter 的 this 指向 camera 字面量本身，故捕获 player 实例引用。
    const player = this;
    this.camera = {
      orbit: (dx, dy) => player.webStage.orbit(dx, dy),
      get zoom() { return player.webStage.zoom_level(); },
      set zoom(v) { player.webStage.set_zoom_level(v); },
    };
  }

  static async create(canvas) {
    await init();
    if (!webgpu_supported()) {
      throw new Error('当前浏览器不支持 WebGPU（需 Chrome/Edge 113+、Safari 26+、Firefox 141+，且须 localhost/HTTPS）');
    }
    // 按 devicePixelRatio 设置 canvas 物理尺寸（渲染分辨率），CSS 尺寸由样式控制。
    // 与桌面端 window.inner_size()（物理像素）对齐，避免高 DPI 屏幕锯齿。
    const dpr = window.devicePixelRatio || 1;
    const cssWidth = canvas.clientWidth || canvas.width;
    const cssHeight = canvas.clientHeight || canvas.height;
    if (cssWidth > 0 && cssHeight > 0) {
      canvas.width = Math.round(cssWidth * dpr);
      canvas.height = Math.round(cssHeight * dpr);
    }
    const webStage = await WebStage.new(canvas);
    return new OrigamiPlayer(canvas, WASM, webStage);
  }

  get baseFace() {
    return this.baseFaceManual ?? this.baseFaceAuto ?? null;
  }

  getState() {
    return {
      handle: this.handle,
      label: this.label,
      p: this.p,
      maxStep: this.maxStep,
      playing: this.playing,
      stepTarget: this.stepTarget,
      stepDuration: this.stepDuration,
      showCreases: this.showCreases,
      thickness: this.thickness,
      front: [...this.front],
      back: [...this.back],
      baseFace: this.baseFace,
      baseFaceManual: this.baseFaceManual,
      baseFaceAuto: this.baseFaceAuto,
      zoom: this.webStage.zoom_level(),
      gridHeight: this.webStage.grid_height(),
      status: this.status,
    };
  }

  onChange(listener) {
    this.listeners.add(listener);
    listener(this.getState());
    return () => this.listeners.delete(listener);
  }

  emit() {
    const state = this.getState();
    for (const listener of this.listeners) listener(state);
  }

  start() {
    if (this._raf) return;
    this._lastTs = performance.now();
    const loop = (ts) => {
      const dt = Math.min(0.1, Math.max(0, (ts - this._lastTs) / 1000));
      this._lastTs = ts;
      this.tick(dt);
      this._raf = requestAnimationFrame(loop);
    };
    this._raf = requestAnimationFrame(loop);
  }

  dispose() {
    if (this._raf) cancelAnimationFrame(this._raf);
    this._raf = 0;
    this.listeners.clear();
  }

  tick(dt) {
    if (this.handle === null) return;
    const d = Math.min(0.1, Math.max(0, dt));
    let changed = false;
    if (this.playing) {
      const next = advanceToward(this.p, this.maxStep, d, this.stepDuration);
      changed = Math.abs(next - this.p) > 1e-6;
      this.p = next;
      if (this.p >= this.maxStep) {
        this.playing = false;
        this.status = `播放完成（p = ${this.maxStep}）`;
      }
    } else if (this.stepTarget !== null) {
      const next = advanceToward(this.p, this.stepTarget, d, this.stepDuration);
      changed = true;
      this.p = next;
      if (Math.abs(next - this.stepTarget) <= 1e-5) {
        this.p = this.stepTarget;
        this.stepTarget = null;
      }
    }
    if (changed || this.playing) {
      this.draw();
      this.emit();
    }
  }

  /** 解析并载入 SVG；返回 parse_svg / validate / default_base_face 汇总信息。 */
  loadSvg(svg, label = 'SVG') {
    const parsed = JSON.parse(this.wasm.parse_svg(svg));
    this.handle = parsed.handle;
    this.maxStep = parsed.pattern.n;
    this.baseFaceAuto = JSON.parse(this.wasm.default_base_face(this.handle));
    this.baseFaceManual = null;
    this.creaseOpacity = JSON.stringify(parsed.visual.opacity);
    this.p = 0;
    this.playing = false;
    this.stepTarget = null;
    this.label = label;
    const report = JSON.parse(this.wasm.validate(this.handle));
    this.info = {
      parsed,
      validate: report,
      defaultBaseFace: this.baseFaceAuto,
      parseStepsDemo: JSON.parse(this.wasm.parse_steps('1:0.5,4:-0.5')),
    };
    this.status = `已载入 ${label}`;
    this.draw();
    this.emit();
    this._loadPaperTexture(svg, parsed.visual.width, parsed.visual.height);
    return this.info;
  }

  /** 浏览器光栅化 SVG 原图并上传为 3D 纸面纹理（含文字，走系统字体）。 */
  async _loadPaperTexture(svg, vbW, vbH) {
    const seq = ++this._textureSeq;
    try {
      const { pixels, width, height } = await rasterizeSvgInBrowser(svg, vbW, vbH);
      if (seq !== this._textureSeq) return; // 已有更新的 SVG，丢弃旧纹理
      this.webStage.set_paper_texture(pixels, width, height, vbW, vbH);
      this.draw(); // 纹理就绪后重绘，让纸面立刻显示文字 / 图形
    } catch (error) {
      if (seq === this._textureSeq) {
        this.status = `纸面纹理生成失败：${error}`;
        this.emit();
      }
    }
  }

  /** 取 p 时刻的 3D 几何摘要（build_scene，供 API 核对）。 */
  getScene(p = this.p) {
    if (this.handle === null) return null;
    return JSON.parse(this.wasm.build_scene(this.handle, p, this.thickness, this.baseFace));
  }

  /** 取 p 时刻与桌面舞台一致的 GPU 顶点缓冲（build_render_mesh）。 */
  getRenderMesh(p = this.p) {
    if (this.handle === null) return null;
    return JSON.parse(this.wasm.build_render_mesh(
      this.handle,
      p,
      this.thickness,
      this.baseFace,
      JSON.stringify(this.front),
      JSON.stringify(this.back),
      this.creaseOpacity,
    ));
  }

  /** 取 p 时刻的折叠状态（state_at）。 */
  getFoldState(p = this.p) {
    if (this.handle === null) return null;
    return JSON.parse(this.wasm.state_at(this.handle, p, this.thickness, this.baseFace));
  }

  listFaces() {
    if (this.info === null) return [];
    return this.info.parsed.pattern.faces.map((f) => f.id);
  }

  /** 折痕线开关：用透明/不透明 opacity 传给 Stage（折痕/装饰在 Rust 侧绘制）。 */
  setShowCreases(show) {
    this.showCreases = Boolean(show);
    const base = this.info?.parsed.visual.opacity ?? {};
    this.creaseOpacity = JSON.stringify(
      this.showCreases ? base : Object.fromEntries(Object.keys(base).map((k) => [k, 0])),
    );
    this.draw();
    this.emit();
  }

  seek(p) {
    if (this.handle === null) return;
    this.playing = false;
    this.stepTarget = null;
    this.p = clamp(Number(p) || 0, 0, this.maxStep);
    this.draw();
    this.emit();
  }

  setProgress(p) {
    this.seek(p);
  }

  prevStep() {
    if (this.handle === null) return;
    const base = this.stepTarget ?? this.p;
    const target = prevStep(base, this.maxStep);
    this.playing = false;
    this.stepTarget = Math.abs(target - this.p) > STEP_EPS ? target : null;
    if (this.stepTarget === null) this.p = target;
    this.emit();
  }

  nextStep() {
    if (this.handle === null) return;
    const base = this.stepTarget ?? this.p;
    const target = nextStep(base, this.maxStep);
    this.playing = false;
    this.stepTarget = Math.abs(target - this.p) > STEP_EPS ? target : null;
    if (this.stepTarget === null) this.p = target;
    this.emit();
  }

  play() {
    if (this.handle === null || this.maxStep <= 0) return;
    this.stepTarget = null;
    if (this.p >= this.maxStep) this.p = 0;
    this.playing = true;
    this.status = `播放中（p = ${this.p.toFixed(2)}）`;
    this.emit();
  }

  pause() {
    if (!this.playing) return;
    this.playing = false;
    this.status = `已暂停（p = ${this.p.toFixed(2)}）`;
    this.emit();
  }

  togglePlay() {
    if (this.playing) this.pause();
    else this.play();
  }

  /** 复位播放状态：p=0、停播；相机朝向 / 缩放 / 手动固定底面 / 配色等全部设置不变。 */
  reset() {
    this.playing = false;
    this.stepTarget = null;
    this.p = 0;
    this.status = '已复位（p=0，未播放；相机与各项设置保持不变）';
    this.draw();
    this.emit();
  }

  setStepDuration(seconds) {
    const v = Number(seconds);
    if (!Number.isFinite(v)) return;
    this.stepDuration = clamp(v, MIN_STEP_DURATION, MAX_STEP_DURATION);
    this.emit();
  }

  /** 手动选择底面：传面片 id 覆盖自动推断，传 null 恢复自动。 */
  setBaseFace(id) {
    if (id === null || id === undefined || id === '') {
      this.baseFaceManual = null;
    } else {
      const n = Number(id);
      if (!Number.isFinite(n)) return;
      this.baseFaceManual = n;
    }
    this.draw();
    this.emit();
  }

  /** 纸张正 / 背面配色（RGB 数组 0..1），与桌面参数面板一致。 */
  setPaperColors(front, back) {
    if (Array.isArray(front) && front.length === 3) this.front = front.map((v) => Number(v));
    if (Array.isArray(back) && back.length === 3) this.back = back.map((v) => Number(v));
    this.draw();
    this.emit();
  }

  setZoom(level) {
    const v = Number(level);
    if (!Number.isFinite(v)) return;
    this.webStage.set_zoom_level(v);
    this.draw();
    this.emit();
  }

  resetCamera() {
    this.webStage.reset_camera_keep_zoom();
    this.draw();
    this.emit();
  }

  /** 调整水平面高度（世界单位 z，负值为模型下方；范围 -12..=12）。 */
  setGridHeight(height) {
    const v = Number(height);
    if (!Number.isFinite(v)) return;
    this.webStage.set_grid_height(v);
    this.draw();
    this.emit();
  }

  /** 纸厚（模型跨度百分比 0..=10），按桌面 thickness_paper_units 换算为图纸坐标单位。 */
  setThickness(percent) {
    const v = Number(percent);
    if (!Number.isFinite(v)) return;
    let min = Infinity, max = -Infinity;
    if (this.info) {
      for (const face of this.info.parsed.pattern.faces) {
        for (const p of face.vertices) {
          min = Math.min(min, p[0], p[1]);
          max = Math.max(max, p[0], p[1]);
        }
      }
    }
    const span = Number.isFinite(min) ? Math.max(max - min, 1e-3) : 1000;
    const scale = 8.0 / span;
    this.thickness = Math.max(0, v) * 0.01 * 8.0 / Math.max(scale, 1e-6);
    this.draw();
    this.emit();
  }

  /** 用 Rust Stage（WebGPU）渲染一帧到 canvas。 */
  draw() {
    if (this.handle === null) return;
    this.webStage.render_frame(
      this.handle,
      this.p,
      this.thickness,
      this.baseFace,
      JSON.stringify(this.front),
      JSON.stringify(this.back),
      this.creaseOpacity,
    );
  }

  /** 与桌面端一致的导出帧进度序列：前导静止 → 动画本体 → 尾部静止。 */
  _timeline(fps, holdSeconds, stepDuration) {
    const n = this.maxStep;
    const hold = Math.max(0, Math.round(fps * holdSeconds));
    const body = Math.max(2, Math.round(n * fps * stepDuration) + 1);
    const values = [];
    for (let i = 0; i < hold; i++) values.push(0);
    for (let i = 0; i < body; i++) values.push((i / (body - 1)) * n);
    for (let i = 0; i < hold; i++) values.push(n);
    return { values, durationSec: (hold * 2 + body) / fps };
  }

  /** 离屏渲染一帧的 RGBA（Rust Stage 渲染并异步读回，自上而下）。 */
  _renderRgba(p, width, height) {
    return this.webStage.render_frame_rgba(
      this.handle,
      p,
      this.thickness,
      this.baseFace,
      JSON.stringify(this.front),
      JSON.stringify(this.back),
      this.creaseOpacity,
      width,
      height,
    );
  }

  /** 从采样帧生成 256 色自适应调色板（5-5-5 直方图取高频色）。 */
  async _gifPalette(values, width, height) {
    const histogram = new Map();
    const stride = Math.max(1, Math.floor(values.length / 16));
    for (let i = 0; i < values.length; i += stride) {
      const rgba = await this._renderRgba(values[i], width, height);
      for (let j = 0; j < rgba.length; j += 4) {
        const r = rgba[j], g = rgba[j + 1], b = rgba[j + 2];
        const key = ((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3);
        const bucket = histogram.get(key) || [0, 0, 0, 0];
        bucket[0] += r; bucket[1] += g; bucket[2] += b; bucket[3]++;
        histogram.set(key, bucket);
      }
    }
    const palette = [...histogram.values()]
      .sort((a, b) => b[3] - a[3])
      .slice(0, 256)
      .map(([r, g, b, n]) => [Math.round(r / n), Math.round(g / n), Math.round(b / n)]);
    if (palette.length < 2) palette.push([0, 0, 0]);
    return palette;
  }

  /** 导出 GIF（Rust 渲染 RGBA + 纯 JS GIF89a 编码，返回 Blob）。 */
  async exportGif(options = {}) {
    if (this.handle === null) throw new Error('请先载入 SVG');
    const fps = options.fps ?? 12;
    const holdSeconds = options.holdSeconds ?? 1.0;
    const stepDuration = options.stepDuration ?? this.stepDuration;
    const width = options.width ?? 640;
    const height = options.height ?? 360;
    const { values } = this._timeline(fps, holdSeconds, stepDuration);

    const palette = await this._gifPalette(values, width, height);
    const toIndex = paletteMapper(palette);
    const frames = [];
    for (const p of values) {
      const rgba = await this._renderRgba(p, width, height);
      const indexed = new Uint8Array(width * height);
      for (let i = 0; i < indexed.length; i++) {
        indexed[i] = toIndex(rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]);
      }
      frames.push(indexed);
    }
    const gif = encodeGif(frames, palette, width, height, 100 / fps);
    return new Blob([gif], { type: 'image/gif' });
  }

  /** 导出视频（Rust 渲染 RGBA → 2D canvas → MediaRecorder，返回 { blob, mime, extension }）。 */
  async exportVideo(options = {}) {
    if (this.handle === null) throw new Error('请先载入 SVG');
    const mime = pickVideoMime();
    if (!mime) throw new Error('当前浏览器不支持 MediaRecorder 视频录制');
    const fps = options.fps ?? 12;
    const holdSeconds = options.holdSeconds ?? 1.0;
    const stepDuration = options.stepDuration ?? this.stepDuration;
    const width = options.width ?? 1280;
    const height = options.height ?? 720;
    const { values, durationSec } = this._timeline(fps, holdSeconds, stepDuration);

    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    const initialRgba = await this._renderRgba(values[0], width, height);
    ctx.putImageData(new ImageData(new Uint8ClampedArray(initialRgba), width, height), 0, 0);

    const stream = canvas.captureStream(fps);
    const chunks = [];
    const recorder = new MediaRecorder(stream, { mimeType: mime });
    const done = new Promise((resolve, reject) => {
      recorder.ondataavailable = (e) => { if (e.data.size) chunks.push(e.data); };
      recorder.onerror = (e) => reject(e.error || new Error('录制失败'));
      recorder.onstop = () => resolve(new Blob(chunks, { type: mime }));
    });

    const frameMs = 1000 / fps;
    const start = performance.now();
    recorder.start();
    for (let i = 0; i < values.length; i++) {
      const rgba = await this._renderRgba(values[i], width, height);
      ctx.putImageData(new ImageData(new Uint8ClampedArray(rgba), width, height), 0, 0);
      const wait = start + (i + 1) * frameMs - performance.now();
      if (wait > 0) await new Promise((r) => setTimeout(r, wait));
    }
    recorder.stop();
    const blob = await done;
    stream.getTracks().forEach((t) => t.stop());
    return { blob, mime, extension: videoExtension(mime), durationSec };
  }

  /** 统一导出入口：format = 'gif' | 'mp4' | 'webm'（mp4 若浏览器不支持则回退 webm）。 */
  async exportAnimation(format, options = {}) {
    if (format === 'gif') {
      return { blob: await this.exportGif(options), extension: 'gif', mime: 'image/gif' };
    }
    return this.exportVideo(options);
  }
}
