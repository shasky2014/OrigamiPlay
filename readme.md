# OrigamiPlay

导入符合约定的 SVG 折痕图，在 3D 舞台里按 `data-steps` 逐步播放折纸过程，支持上一步 / 下一步 / 任意 seek、精确倒放，并把折叠过程导出为 gif 或 mp4。核心折叠与渲染组件以独立 Rust crate 提供，也可编译成 WASM 库供 Web 项目加载。

## 效果演示

黑主题与白主题下的折叠过程：

![黑主题演示](./demo-黑.gif)

![白主题演示](./demo-白.gif)

## 主要特性

- **按 `data-steps` 逐步折叠**：折角来自 SVG 的 `data-steps`，每步只有指定折痕主动折叠，其余折痕按机构关系联动；同一条折痕可跨多步反复折、反向折，已折折痕默认锁定，重折前释放。
- **状态精确可逆**：折叠状态由 `state_at(p)` 纯函数从基准状态和时间 `p ∈ [0, N]` 求出，不逐帧累加，所以上一步、下一步、任意 seek、正放倒放结果完全一致。
- **层叠顺序自动求解**：不要求手写层叠信息，按 FK 遍历定向的全部折痕邻接边（含非树边）与折角符号做分层拓扑排序，推导无约束共面面片共享的层叠序，用于折叠时的遮挡判定（仍在完善中，见「已知限制」）。
- **SVG 文字与位图纹理**：2D 悬浮窗与 3D 纸面均支持 SVG `<text>`（走系统字体）；3D 纸面把整张 SVG 光栅化为纹理，按展开态 UV 贴图，随折叠一起切分显示。
- **折痕图合法性提示**：导入时用 Maekawa / Kawasaki 顶点条件校验，不满足的顶点给出定位，只提示不阻断。
- **双端一致渲染**：桌面端与 WASM 端共用 `origami-render::Stage` 和同一套 WGSL 着色器，3D 效果一致。
- **导出**：逐帧渲染后由纯 Rust 编码为 gif / mp4，不需要系统安装 ffmpeg。

## 已知限制

- **折叠后的层叠 / 遮蔽关系**：分层拓扑排序已纳入所有相邻面片的折痕约束（包括 FK 传播树之外的折痕），并以极小的 NDC 深度偏移打破共面深度平局。遇到互相矛盾的折痕约束环，或几何重叠关系不能由局部折痕约束唯一确定时，层叠顺序仍是近似结果；复杂自穿透与多层交错场景待后续完善。
- **纸厚 / 厚板模式**（参数面板中的"纸厚"，`>0`）目前体验不理想，仍在打磨中；日常使用建议保持默认的 `0`（零厚度）。
- **视觉与几何的一致性**：刚性三角面片渲染的折痕线 `opacity` 与非折痕图形贴图仍有待完善，暂不作为主要卖点。

## 快速开始

需要 Rust 稳定版工具链，以及支持 Vulkan / DX12 的显卡驱动（wgpu 初始化用）。

```powershell
# 编译并运行桌面应用（Debug）
cargo run -p origami-app

# Release 构建，产物在 target\release\origami-app.exe
cargo build -p origami-app --release
```

Release 的 exe 是自包含的：着色器、图标、编码器都编译在二进制里，字体走系统字体，单独拷贝 `origami-app.exe` 即可运行。

## 使用说明

启动后通过 `File → 导入 SVG…` 打开折痕图，也可以直接把 `.svg` 拖到主舞台。示例文件在 `demos/`（`cube_01.svg`、`cube_01_final.svg`）。

### SVG 输入约定

描边颜色借用 OrigamiSimulator 的输入词汇表，但求解模型不同（本项目按 `data-steps` 逐步求解，不是同时折所有折痕）：

| 描边颜色 | 含义 |
| --- | --- |
| 红 `#ff0000` | 山折 |
| 蓝 `#0000ff` | 谷折 |
| 黑 `#000000` | 纸张轮廓 / 边界 |
| 黄 `#ffff00` | 面折痕 / 三角化辅助线 |
| 绿 `#00ff00` | 切口 |
| 品红 `#ff00ff` | 自由折痕 |
| 其他颜色 / 图形 | 非折痕图形，贴在纸面上随折叠显示 |

折角唯一真值源是 `data-steps`，语法 `data-steps="1:0.5,4:-0.5"`：步号与角度值用 `:` 分隔，多个 step 用逗号分隔；正值谷折、负值山折，`角度 = |值| × 180°`（`0.5` = 90°，`1` = 180° 完全对折）。线条自身的 `opacity` 只影响 2D 显示和 3D 折痕线透明度，不参与求解。完整约定见 [`doc/01-需求与目标.md`](./doc/01-需求与目标.md)。

**层级约束**：折痕、轮廓与非折痕图形必须直接位于 `<svg>` 根下；`<g>` 等容器内的元素不参与几何解析（不生成折痕 / 装饰线），仅由 3D 纸面按整张 SVG 光栅化为贴图显示。即不支持 `<g>` 分组折痕或 `<g transform>`。

### 操作

| 区域 | 操作 |
| --- | --- |
| 3D 舞台 | 左键拖拽旋转相机，滚轮缩放；右上角球轴显示当前朝向，旁边按钮复位视角 |
| 2D SVG 悬浮窗 | 左上角显示原图，可拖拽、可缩放，棋盘格底区分透明度；hover 折痕显示该折痕的 steps 列表 |
| 播放控制条 | 上一步 / 下一步 / 播放暂停 / 复位，折叠程度滑动条以步号为单位，可拖到任意位置 seek |
| 参数面板 | 纸厚、一步动画时长、舞台缩放、水平面高度、纸张正背面配色、导出分辨率、固定底面 |
| 悬浮日志面板 | 左下角显示解析与运行期消息，按天落盘到应用配置目录 `logs/YYYY-MM-DD.log`（保留 7 天） |

菜单栏：`File`（导入 SVG / 导出 gif / 导出 mp4 / 截图 svg,png / 最近打开 / 清空历史）、`View`（四个悬浮组件显隐、黑/白 UI 主题、save 保存布局）、`Help`（关于）。布局与参数的改动在 `View → save` 后写入应用配置目录的 `layout.json`，重启恢复。

## 项目结构

```text
crates/
  origami-core/      折纸结构 / 折角求解 / state_at(p) / 可逆（纯 CPU，无窗口与 GPU 依赖）
  origami-svg/       SVG 解析 / data-steps / 颜色与 opacity / 图形切分
  origami-geometry/  共享渲染几何：CreasePattern + FoldState → 顶点数组
  origami-render/    wgpu 3D 舞台 / 2D 悬浮窗 / 折痕线 / 导出帧源
  origami-app/       Rust 原生桌面应用：窗口 / 事件 / 菜单 / 布局持久化 / 日志落盘
wasm/                WASM 库（wasm-bindgen + wasm-pack）与 Web 示例
demos/               示例 SVG 折痕图
```

依赖分层：`origami-core` 是纯逻辑，不依赖窗口 / GPU / UI；`origami-svg` 依赖 core 的数据结构；`origami-render` 只消费内核状态与 SVG 解析结果；`origami-app` 只做编排，不承载解算或渲染实现。

## WASM 库

`wasm/` 把核心求解与 3D 渲染打包成 npm 包，Web 项目通过 WebGPU 复用同一套 Rust 渲染管线，无需自己写 WebGL。构建方式与 API 见 [`wasm/README.md`](./wasm/README.md)。

```powershell
cd wasm
.\build.ps1
```

## tools

- vscode
- codebuddy

## 主要使用的模型

- deepseekv4.1flash
- hy4flash
- qwen4-35b-a3b-ud-q4-k-lx

