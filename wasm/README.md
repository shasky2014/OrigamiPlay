# @origami/core-wasm（M6）

把 `origami-core` / `origami-svg` / `origami-render` 的折纸求解与 3D 渲染能力打包为 WASM npm 包。
Web 项目只安装这个包即可解析 SVG、求 `FoldState`、并由 Rust 直接完成 3D 渲染（`WebStage` 复用桌面
`origami_render::Stage`，wgpu 走浏览器 WebGPU，surface 取自 DOM `<canvas>`）——**不依赖 `origami-app` 或任何窗口系统（winit / raw-window-handle）**（TC-L-05）；页面侧无需 WebGL 代码。

## 构建 npm 包

前置条件：Rust 工具链 + `wasm-pack` + `wasm32-unknown-unknown` target（当前环境两者均已就绪）。

```powershell
# Windows（PowerShell）
cd wasm
.\build.ps1
```

```bash
# macOS / Linux
cd wasm && ./build.sh
```

产物：

- `wasm/pkg/`：`--target web`，给浏览器 ESM 用（`origami_wasm.js` / `_bg.wasm` / `.d.ts`）；
- `wasm/pkg-node/`：`--target nodejs`，给 Node.js `require` 用（同样三件套）。

两个包的 7 个求解/几何 API 声明一致（web 版额外多 `WebStage` 及 `initSync` / `InitOutput` / `InitInput` 初始化类型，属 target 差异；`WebStage` 仅在浏览器可用）。本地装包：`npm install ./wasm/pkg`（浏览器）或 `npm install ./wasm/pkg-node`（Node）。

### 与桌面 app 一致的 3D 渲染（Rust 直接渲染，无 WebGL）

`origami-render::Stage`（桌面 wgpu 舞台）被直接编进 WASM，通过 `WebStage` 暴露给 JS：
wgpu 在 wasm32 目标走浏览器 **WebGPU** 后端（`navigator.gpu`），用 `SurfaceTarget::Canvas` 从 DOM `<canvas>`
创建 surface，不使用任何窗口系统。桌面与浏览器共用**同一套 Rust 渲染管线与 WGSL 着色器**——网格地面、
正/背面配色 + Lambert 漫反射、山/谷/自由折痕线（带 SVG opacity）、装饰线、纸厚铰链面——因此 3D 效果天然一致，
不存在几何或着色器漂移。`web/player.js` 只做 UI/播放控制与导出编排，不含任何 WebGL 代码。

```js
import init, { WebStage, webgpu_supported } from './pkg/origami_wasm.js';
await init();
if (!webgpu_supported()) { /* 提示浏览器需支持 WebGPU */ }
const stage = await WebStage.new(document.getElementById('stage'));
stage.set_grid_height(-4.0); // 背景参考水平面高度 z（-12..=12，默认 -4.0）
stage.render_frame(handle, 0.5, 0.0, null, '[0.96,0.95,0.93]', '[0.82,0.84,0.88]', '{}');
```

另有 `grid_height()` / `set_grid_height(z)`、`orbit` / `zoom` / `set_zoom_level` / `reset_camera_keep_zoom` / `resize` /
`set_clear_color`、`set_paper_texture`，以及 `stage_info()`（含 `gridHeight` / `gridHeightRange`）。
`build_render_mesh` 仍保留为纯数据 API，供不使用 WebGPU 的第三方自行渲染顶点缓冲。

**3D 纸面纹理（含 `<text>` 等非折痕图形）**：与桌面端由 resvg 光栅化不同，浏览器沙箱无法访问系统字体字节，
故改由 JS 用浏览器渲染 SVG 原图（`<img>` + Canvas，天然使用系统字体）得到非预乘 RGBA，再调用
`stage.set_paper_texture(pixels, width, height, viewbox_w, viewbox_h)` 上传（内部转预乘，并按 `viewBox`
生成 UV 对齐纸面，须在 `render_frame` 之前调用）。`web/player.js` 的 `loadSvg` 已自动完成该流程；
纹理最长边 1024、不加细线加粗，与桌面 `rasterize_svg_texture` 对齐。
WebGPU 要求：Chrome/Edge 113+、Safari 26+、Firefox 141+，且须安全上下文（localhost / HTTPS）。

## API

所有函数返回 **JSON 字符串**（JS 端用 `JSON.parse`），避免额外绑定依赖。
错误以 `Result<String, String>` 的 `Err` 抛出，格式为 `"错误码: 说明"`（契约 03 §1.4）。

### `parse_svg(svg: &str) -> Result<String, String>`

解析 SVG 文本，返回：

```json
{
  "handle": 1,
  "pattern": { "faces": [...], "creases": [...], "cuts": [...], "decorations": [...], "vertexCount": 25, "n": 4 },
  "visual": { "width": 1000, "height": 1000, "opacity": { "3": 0.5 } },
  "warnings": [{ "code": "E_NO_OUTLINE", "message": "..." }]
}
```

- `handle`：解析结果句柄，传给 `state_at` / `build_scene` 复用整图；
- `pattern`：对应契约 03 §2.1 `CreasePattern`，字段为 camelCase；
- `visual`：对应 `SvgVisual`（opacity 的 key 为折痕 id 字符串）；
- `warnings`：clamp / 无轮廓等不阻断问题。

### `parse_steps(text: &str) -> Result<String, String>`

解析单条 `data-steps`（语法 `1:0.5,4:-0.5`），返回 `{ "steps": [...], "warnings": [...] }`。

### `state_at(handle: u32, p: f32, thickness: f32, base_face: Option<i32>) -> Result<String, String>`

求 `p` 时刻的 `FoldState`（契约 03 §2.2）。`thickness` 为展开图纸坐标单位，`base_face = null` 表示自动推断固定底面。
返回字段：`p`、`stepIndex`、`stepProgress`、`creaseAngles`、`faceTransforms`、`faceOrders`、`thickness`、`warnings`；
其中 map 以 `[key, value]` 数组表示（无重复键），便于 JSON 往返。
同一 `p` 两次求值逐字段一致（纯函数，TC-L-03）。

### `build_scene(handle: u32, p: f32, thickness: f32, base_face: Option<i32>) -> Result<String, String>`

求 `p` 时刻的 3D 几何，坐标已按固定底面归一化到跨度 8（与桌面舞台一致）：

```json
{
  "triangles": [{ "faceId": 0, "points": [[x,y,z],[x,y,z],[x,y,z]], "order": 3 }],
  "creases": [{ "id": 3, "a": [x,y,z], "b": [x,y,z] }],
  "span": 8
}
```

`triangles` 直接送 WebGL `gl.TRIANGLES`；`creases` 用 `gl.LINES` 画折痕（已是世界坐标，可微量抬高避免 z-fighting）；`order` 为层叠序，**不是正反面标志**，配色应按 `faceId` 取稳定色相。

### `validate(handle: u32) -> Result<String, String>`

折痕合法性校验（`origami-core::validate_vertex`，契约 §2.7 / §3.2），只提示不阻断。
返回 `{ issues, notes }`；`issues` 为空即通过。每个 issue：
`{ vertex: [x,y], creaseIds: [...], kind: { type: "kawasaki", s1, s2 } | { type: "maekawa", mountain, valley } }`。

### `default_base_face(handle: u32) -> Result<String, String>`

返回自动推断的固定底面面片 id（JSON 数字字符串），无面片时为 `null`；
等价于 `state_at` / `build_scene` 传 `base_face = null` 时内部使用的底面，便于 UI 预先显示或手动覆盖。

### `build_render_mesh(handle, p, thickness, base_face, front_rgb, back_rgb, crease_opacity) -> Result<String, String>`

输出与桌面舞台完全一致的 GPU 顶点缓冲（由 `origami-geometry` 生成）：

```json
{
  "grid": [x,y,z,r,g,b, ...],        // 网格地面，6 floats/顶点（LineList）
  "paper": [x,y,z,nx,ny,nz, ...],    // 纸面 + 铰链面，6 floats/顶点（TriangleList）
  "lines": [x,y,z,r,g,b,a, ...],     // 折痕线 + 装饰线，7 floats/顶点（LineList，RGBA）
  "front": [0.96,0.95,0.93], "back": [0.82,0.84,0.88], "light": [0.35,-0.55,0.76],
  "eye": [0,-9,5], "span": 8
}
```

`front_rgb` / `back_rgb` 为 `[r,g,b]` JSON 字符串，`crease_opacity` 为 `{"id": 0.5, ...}` JSON 字符串
（可直接取 `parse_svg` 返回的 `visual.opacity`）。此 API 是纯数据出口，供不使用 WebGPU 的第三方自行渲染。

## Web 应用层 API（`web/player.js` → `OrigamiPlayer`）

`wasm/pkg` 暴露 7 个纯 Rust 求解 / 几何函数 + `WebStage` 渲染器（不依赖窗口系统，TC-L-05）；桌面端的播放控制、
底面选择、导出等主要应用功能由 `web/player.js` 以纯浏览器 JS 提供，Web 项目可直接引入复用：

```js
import { OrigamiPlayer, triggerDownload } from './player.js';
const player = await OrigamiPlayer.create(canvas);   // 内部加载 WASM
player.onChange((state) => console.log(state));
player.loadSvg(svgText, 'cube_01.svg');
```

| 分类 | API | 说明 |
| --- | --- | --- |
| 载入 / 查询 | `loadSvg(text, label)` / `getState()` / `getRenderMesh(p)` / `getScene(p)` / `getFoldState(p)` / `listFaces()` | 渲染由 `webStage.render_frame` 完成（Rust Stage）；`getRenderMesh` 调 `build_render_mesh`（备用顶点数据），`getScene` 调 `build_scene`，`getFoldState` 调 `state_at`，`listFaces` 给出可选固定底面 id |
| 播放控制 | `prevStep()` / `nextStep()` / `play()` / `pause()` / `togglePlay()` / `reset()` / `seek(p)` | 与桌面端一致：上一步/下一步按一步动画时长平滑过渡；播放到 N 自动停；复位 `p=0`、停播（相机朝向 / 缩放 / 手动底面 / 配色等全部设置不变） |
| 参数 | `setStepDuration(sec)` / `setBaseFace(id\|null)` / `setPaperColors(front,back)` / `setShowCreases(bool)` / `setZoom(level)` / `resetCamera()` / `setThickness(percent)` / `setGridHeight(z)` | 动画时长 0.05~10 秒/步（默认 1.0）；`setBaseFace(null)` 恢复自动推断；纸张正/背面配色、纸厚百分比与桌面参数面板一致；水平面高度 z 范围 `-12~12`（默认 `-4.0`），同步平移背景参考网格与折叠模型；轨道相机支持 `camera.orbit(dx,dy)` |
| 订阅 | `onChange(fn)` → 取消订阅函数 / `start()` / `dispose()` | 状态变化回调；`start()` 启动 rAF 驱动过渡与播放 |
| 导出 | `exportGif(opts)` / `exportVideo(opts)` / `exportAnimation(format, opts)` → `Blob` | 帧像素由 `WebStage.render_frame_rgba` 离屏渲染并异步读回；GIF 用内置 `gif.js`（GIF89a + LZW，无外部依赖）；视频用 2D canvas + `MediaRecorder` + `captureStream`（优先 MP4，不支持则回退 WebM，见 `videoExtension`）；与桌面端一致首尾各 1s 静止帧 |

`opts` 可含 `fps`（默认 12）、`holdSeconds`（默认 1.0）、`stepDuration`（默认取当前动画时长）、
`width`/`height`（GIF 默认 640×360，视频默认 1280×720）。`exportGif` / `exportVideo` 均为异步（返回 Promise）。
`exportVideo` 返回 `{ blob, mime, extension, durationSec }`。
`player.wasm` 原样暴露 7 个底层求解函数 + `WebStage`；`triggerDownload(blob, filename)` 触发浏览器下载。

## Web 最小示例

`web/index.html` + `web/main.js`：构建脚本会把 `pkg` 同步到 `web/pkg`，示例页自包含（`./pkg/origami_wasm.js` + `./cube_01.svg` + `player.js` + `gif.js`）。用任意静态服务器打开 `web/` 目录（ES module 需 HTTP 协议，不能用 `file://`）：

```powershell
cd wasm/web
npx --yes http-server . -p 8080
# 浏览器打开 http://localhost:8080
```

页面默认载入 `web/cube_01.svg`（自包含副本），也可导入自己的 SVG。它是**完整示例 + 对外 API 核对页**：
上方提供上一步 / 下一步 / 播放暂停 / 复位、进度 seek、动画时长、手动选择底面、折痕线开关、拖拽旋转 / 滚轮缩放、
纸张正背面配色 / 纸厚 / 水平面高度调节、导出 GIF / 视频；右侧分区展示 `parse_svg` / `validate` / `state_at` / `default_base_face` / `parse_steps` 的实际返回，
3D 渲染由 Rust `WebStage` 直接完成（WebGPU，无 WebGL）。浏览器控制台可直接访问 `window.origamiPlayer` 调用全部 API。
对应验收 TC-L-01 ~ TC-L-04 / TC-L-07：全程不依赖桌面应用或后端。

## 依赖与体积

`origami-wasm` 依赖 `origami-core` + `origami-svg` + `origami-geometry` + `origami-render` + `wgpu` +
`wasm-bindgen`(+ futures) + `serde_json`，**不引入 `winit` / `egui` / 任何窗口系统**。
`wgpu` 在 wasm32 只编 WebGPU bridge（不含 Vulkan/DX12/Metal 原生后端），`origami_wasm_bg.wasm` 约 584 KB。
3D 渲染完全在 Rust 侧完成，JS 侧只做 UI/播放/导出编排，
便于 tree-shaking 与跨平台加载。
