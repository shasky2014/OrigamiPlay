// wasm/web 示例页：用 OrigamiPlayer 对外 API 驱动全部控件与 3D 渲染。
// 浏览器控制台可直接访问 window.origamiPlayer 调用全部 API。
import { OrigamiPlayer, triggerDownload } from './player.js';

const el = (id) => document.getElementById(id);
const canvas = el('stage');
const fileInput = el('file');
const progress = el('progress');
const progressLabel = el('progress-label');
const playBtn = el('play');
const resetBtn = el('reset');
const prevBtn = el('prev');
const nextBtn = el('next');
const showCreases = el('show-creases');
const stepDuration = el('step-duration');
const baseFaceSelect = el('base-face');
const paperFront = el('paper-front');
const paperBack = el('paper-back');
const paperThickness = el('paper-thickness');
const gridHeight = el('grid-height');
const zoomLabel = el('zoom-label');
const resetCameraBtn = el('reset-camera');
const exportGifBtn = el('export-gif');
const exportVideoBtn = el('export-video');
const exportStatus = el('export-status');
const status = el('status');

let player = null;
let exporting = false;

function updateInfoCards(info) {
  const { parsed, validate: report, defaultBaseFace, parseStepsDemo } = info;
  el('parse-info').textContent =
    `handle=${parsed.handle}  画布=${parsed.visual.width}×${parsed.visual.height}\n` +
    `面片=${parsed.pattern.faces.length}  折痕=${parsed.pattern.creases.length}\n` +
    `裁切=${parsed.pattern.cuts.length}  装饰=${parsed.pattern.decorations.length}\n` +
    `步数 n=${parsed.pattern.n}  解析告警=${parsed.warnings.length}` +
    (parsed.warnings.length ? `\n${parsed.warnings.map((w) => w.code).join(', ')}` : '');

  el('validate-info').textContent =
    `问题数=${report.issues.length}  提示数=${report.notes.length} ` +
    (report.issues.length === 0 ? '✅ 通过' : '⚠️ 有问题');
  el('misc-info').textContent =
    `固定底面=${defaultBaseFace}\n` +
    `parse_steps("1:0.5,4:-0.5")=\n${JSON.stringify(parseStepsDemo)}`;

  // 手动选择底面：列出所有面片 id
  baseFaceSelect.innerHTML = '<option value="">自动</option>';
  for (const id of player.listFaces()) {
    const opt = document.createElement('option');
    opt.value = String(id);
    opt.textContent = `面片 #${id}`;
    baseFaceSelect.appendChild(opt);
  }
  baseFaceSelect.value = '';
}

function updateStateCards(state) {
  const fold = player.getFoldState(state.p);
  if (fold) {
    el('state-info').textContent =
      `p=${fold.p.toFixed(2)}  步=${fold.stepIndex}  步内=${fold.stepProgress.toFixed(2)}\n` +
      `折角数=${fold.creaseAngles.length}  面片变换=${fold.faceTransforms.length}\n` +
      `层叠序=${fold.faceOrders.length}  告警=${fold.warnings.length}`;
  }
}

function onPlayerChange(state) {
  if (state.handle === null) return;
  const max = Math.max(state.maxStep, 1);
  progress.max = String(max);
  if (document.activeElement !== progress) progress.value = String(state.p);
  progressLabel.textContent = `${state.p.toFixed(2)} / ${state.maxStep}`;
  playBtn.textContent = state.playing ? '⏸ 暂停' : '▶ 播放';
  zoomLabel.textContent = `${state.zoom.toFixed(2)}×`;
  status.textContent = state.status;
  updateStateCards(state);
}

function loadSvg(svg, label) {
  try {
    const info = player.loadSvg(svg, label);
    updateInfoCards(info);
    onPlayerChange(player.getState());
  } catch (error) {
    status.textContent = `解析失败：${error}`;
  }
}

fileInput.onchange = async (event) => {
  const file = event.target.files[0];
  if (!file) return;
  loadSvg(await file.text(), file.name);
};

prevBtn.onclick = () => player.prevStep();
nextBtn.onclick = () => player.nextStep();
playBtn.onclick = () => player.togglePlay();
resetBtn.onclick = () => player.reset();
resetCameraBtn.onclick = () => player.resetCamera();

progress.oninput = (event) => player.seek(parseFloat(event.target.value));
showCreases.onchange = (event) => player.setShowCreases(event.target.checked);
stepDuration.onchange = (event) => player.setStepDuration(parseFloat(event.target.value));
baseFaceSelect.onchange = (event) => player.setBaseFace(event.target.value === '' ? null : Number(event.target.value));

const hexToRgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
paperFront.oninput = (event) => player.setPaperColors(hexToRgb(event.target.value), null);
paperBack.oninput = (event) => player.setPaperColors(null, hexToRgb(event.target.value));
paperThickness.onchange = (event) => player.setThickness(parseFloat(event.target.value));
gridHeight.onchange = (event) => player.setGridHeight(parseFloat(event.target.value));

// 鼠标拖拽旋转 + 滚轮缩放
let dragging = false;
let lastX = 0;
let lastY = 0;
canvas.addEventListener('pointerdown', (e) => {
  dragging = true;
  lastX = e.clientX;
  lastY = e.clientY;
  canvas.setPointerCapture(e.pointerId);
});
canvas.addEventListener('pointermove', (e) => {
  if (!dragging) return;
  player.camera.orbit(e.clientX - lastX, e.clientY - lastY);
  lastX = e.clientX;
  lastY = e.clientY;
  player.draw();
  zoomLabel.textContent = `${player.camera.zoom.toFixed(2)}×`;
});
canvas.addEventListener('pointerup', () => { dragging = false; });
canvas.addEventListener('pointercancel', () => { dragging = false; });
canvas.addEventListener('wheel', (e) => {
  e.preventDefault();
  player.setZoom(player.camera.zoom * (e.deltaY > 0 ? 0.9 : 1.1));
}, { passive: false });

async function runExport(kind, fn) {
  if (exporting) return;
  if (player.handle === null) {
    exportStatus.textContent = '请先载入 SVG';
    return;
  }
  exporting = true;
  exportGifBtn.disabled = true;
  exportVideoBtn.disabled = true;
  exportStatus.textContent = `正在导出 ${kind}…`;
  try {
    const result = await fn();
    const blob = result.blob || result;
    const ext = result.extension || 'gif';
    const name = (player.label || 'origami').replace(/\.svg$/i, '');
    triggerDownload(blob, `${name}.${ext}`);
    exportStatus.textContent = `已导出 ${kind}（${(blob.size / 1024).toFixed(0)} KB）`;
  } catch (error) {
    exportStatus.textContent = `${kind} 导出失败：${error}`;
  } finally {
    exporting = false;
    exportGifBtn.disabled = false;
    exportVideoBtn.disabled = false;
  }
}

exportGifBtn.onclick = () => runExport('GIF', () => player.exportGif());
exportVideoBtn.onclick = () => runExport('视频', () => player.exportVideo());

try {
  player = await OrigamiPlayer.create(canvas);
} catch (error) {
  status.textContent = `初始化失败：${error}`;
  exportGifBtn.disabled = true;
  exportVideoBtn.disabled = true;
  throw error;
}
window.origamiPlayer = player;
player.onChange(onPlayerChange);
player.start();
status.textContent = 'WASM 已加载，正在载入默认示例…';
try {
  const res = await fetch('./cube_01.svg');
  if (res.ok) {
    loadSvg(await res.text(), 'cube_01.svg（默认示例）');
  } else {
    status.textContent = 'WASM 已加载，请导入 SVG（默认示例加载失败）';
  }
} catch (error) {
  status.textContent = 'WASM 已加载，请导入 SVG（默认示例加载失败：' + error + '）';
}
