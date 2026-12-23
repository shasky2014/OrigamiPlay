// 纯 JS GIF89a 编码器（无外部依赖，供 wasm/web 导出 GIF 使用）。
// 使用固定调色板 + 标准 LZW 压缩，索引帧由调用方从 Rust Stage 渲染的 RGBA 映射得到。

function lzwEncode(indices, minCodeSize) {
  const clear = 1 << minCodeSize;
  const eoi = clear + 1;
  let codeSize = minCodeSize + 1;
  let nextCode = eoi + 1;
  let dict = new Map();

  const bytes = [];
  let bitBuf = 0;
  let bitCount = 0;
  const emit = (code) => {
    bitBuf |= code << bitCount;
    bitCount += codeSize;
    while (bitCount >= 8) {
      bytes.push(bitBuf & 0xff);
      bitBuf >>>= 8;
      bitCount -= 8;
    }
  };
  const reset = () => {
    dict = new Map();
    nextCode = eoi + 1;
    codeSize = minCodeSize + 1;
  };

  emit(clear);
  let prefix = indices[0];
  for (let i = 1; i < indices.length; i++) {
    const k = indices[i];
    const key = (prefix << 8) | k;
    const found = dict.get(key);
    if (found !== undefined) {
      prefix = found;
    } else {
      emit(prefix);
      if (nextCode < 4096) {
        dict.set(key, nextCode++);
        if (nextCode > (1 << codeSize) && codeSize < 12) codeSize++;
      } else {
        emit(clear);
        reset();
      }
      prefix = k;
    }
  }
  emit(prefix);
  emit(eoi);
  if (bitCount > 0) bytes.push(bitBuf & 0xff);
  return new Uint8Array(bytes);
}

/**
 * 编码 GIF89a 动画。
 * @param {Uint8Array[]} frames 每帧为调色板索引数组，长度 width*height
 * @param {number[][]} palette RGB 三元组数组，长度 2..256
 * @param {number} width 输出宽度
 * @param {number} height 输出高度
 * @param {number} delayCs 每帧延迟（1/100 秒）
 * @returns {Uint8Array} 完整 GIF 字节流
 */
export function encodeGif(frames, palette, width, height, delayCs) {
  if (!frames.length) throw new Error('没有可编码的 GIF 帧');
  const nColors = Math.min(256, Math.max(2, palette.length));
  let colorBits = 1;
  while ((1 << colorBits) < nColors) colorBits++;
  const tableSize = 1 << colorBits;

  const out = [];
  const pushStr = (s) => {
    for (let i = 0; i < s.length; i++) out.push(s.charCodeAt(i));
  };
  const pushU16 = (v) => out.push(v & 0xff, (v >> 8) & 0xff);

  pushStr('GIF89a');
  pushU16(width);
  pushU16(height);
  // GCT 标志 + 颜色分辨率 7 + size = colorBits-1
  out.push(0x80 | ((colorBits - 1) << 4) | (colorBits - 1), 0, 0);
  for (let i = 0; i < tableSize; i++) {
    const c = palette[i] || [0, 0, 0];
    out.push(c[0] & 0xff, c[1] & 0xff, c[2] & 0xff);
  }
  // Netscape 2.0：无限循环
  out.push(0x21, 0xff, 0x0b);
  pushStr('NETSCAPE2.0');
  out.push(0x03, 0x01, 0x00, 0x00, 0x00);

  const minCodeSize = Math.max(2, colorBits);
  const delay = Math.max(2, Math.round(delayCs));
  for (const frame of frames) {
    // Graphic Control Extension：不处理处置方式，固定延迟
    out.push(0x21, 0xf9, 0x04, 0x04, delay & 0xff, (delay >> 8) & 0xff, 0, 0);
    // Image Descriptor：全画幅，无局部色表
    out.push(0x2c, 0, 0, 0, 0);
    pushU16(width);
    pushU16(height);
    out.push(0);
    out.push(minCodeSize);
    const data = lzwEncode(frame, minCodeSize);
    for (let i = 0; i < data.length; i += 255) {
      const chunk = data.subarray(i, Math.min(i + 255, data.length));
      out.push(chunk.length);
      for (let j = 0; j < chunk.length; j++) out.push(chunk[j]);
    }
    out.push(0);
  }
  out.push(0x3b);
  return new Uint8Array(out);
}

/** 为调色板建立精确映射 + 就近匹配（抗锯齿边缘像素）的 RGB→索引器。 */
export function paletteMapper(palette) {
  const exact = new Map();
  for (let i = 0; i < palette.length; i++) {
    const c = palette[i];
    exact.set((c[0] << 16) | (c[1] << 8) | c[2], i);
  }
  return (r, g, b) => {
    const hit = exact.get((r << 16) | (g << 8) | b);
    if (hit !== undefined) return hit;
    let best = 0;
    let bestDist = Infinity;
    for (let i = 0; i < palette.length; i++) {
      const c = palette[i];
      const dr = r - c[0];
      const dg = g - c[1];
      const db = b - c[2];
      const d = dr * dr + dg * dg + db * db;
      if (d < bestDist) {
        bestDist = d;
        best = i;
      }
    }
    return best;
  };
}
