//! SVG 折痕图解析（契约 03 §1 / §3.1）。
//!
//! 从 SVG 字节流提取：viewBox、`data-steps`、描边颜色分类、opacity；
//! 并在解析末调用 [`crate::triangulate`]（算法 1）生成三角面片。
//!
//! 坐标约定：SVG 原生 y 轴向下，解析结果统一转为 2D 逻辑坐标
//! （+x 向右、+y 向上，原点在 viewBox 左下角）：`x' = x`，`y' = height - y`；
//! 对应 3D 舞台展开态平面 `z = 0` 上的 `(x', y', 0)`。

use std::collections::HashMap;

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::steps::{parse_steps, ParseIssue, ParseReport};
use crate::triangulate::triangulate;
use crate::ParseError;
use origami_core::types::{
    Crease, CreasePattern, CreaseType, Cut, Decoration, SvgVisual, Vec2, Vec3,
};

/// 描边颜色分类（契约 03 §1.1）。颜色精确匹配，不区分大小写。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrokeClass {
    Mountain,     // #ff0000 红
    Valley,       // #0000ff 蓝
    Outline,      // #000000 黑
    Auxiliary,    // #ffff00 黄（面折痕 / 三角化辅助线）
    Cut,          // #00ff00 绿
    FreeCrease,   // #ff00ff 品红
    Decoration,   // 其他颜色 → 贴图
}

fn classify_stroke(stroke: &str) -> StrokeClass {
    let s = normalize_hex_color(stroke);
    match s.as_str() {
        "ff0000" | "red" => StrokeClass::Mountain,
        "0000ff" | "blue" => StrokeClass::Valley,
        "000000" | "black" => StrokeClass::Outline,
        "ffff00" | "yellow" => StrokeClass::Auxiliary,
        "00ff00" | "lime" | "green" => StrokeClass::Cut,
        "ff00ff" | "magenta" | "fuchsia" => StrokeClass::FreeCrease,
        _ => StrokeClass::Decoration,
    }
}

/// 归一化描边颜色：去掉 `#`、转小写，并把 CSS 三位十六进制简写（如 `#f00`）
/// 展开成六位（`ff0000`），使 `#f00` 与 `#ff0000` 等价识别。
fn normalize_hex_color(stroke: &str) -> String {
    let s = stroke.trim().trim_start_matches('#').to_ascii_lowercase();
    if s.len() == 3 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        s.chars().flat_map(|c| [c, c]).collect()
    } else {
        s
    }
}

/// 解析 SVG 字节流，产出 `CreasePattern` + `SvgVisual`。
///
/// - 语法非法 → `Err(E_SVG_PARSE)`（阻断）。
/// - 折痕级 `data-steps` 错误 → 记入返回的问题列表、剔除该折痕的 steps，其余照常（契约 §4）。
/// - clamp / 无轮廓 → warning，不阻断。
pub fn parse_svg(input: &[u8]) -> Result<ParseReport<(CreasePattern, SvgVisual)>, ParseIssue> {
    let text = std::str::from_utf8(input).map_err(|e| {
        ParseIssue::error(
            ParseError::SvgParse,
            format!("SVG 不是合法 UTF-8: {e}"),
        )
    })?;

    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut width = 0.0f32;
    let mut height = 0.0f32;
    let mut creases: Vec<Crease> = Vec::new();
    let mut outline_segments: Vec<(Vec2, Vec2)> = Vec::new();
    let mut cuts: Vec<Cut> = Vec::new();
    let mut decorations: Vec<Decoration> = Vec::new();
    let mut opacity: HashMap<i32, f32> = HashMap::new();
    let mut warnings: Vec<ParseIssue> = Vec::new();
    let mut next_id = 0i32;
    let mut has_outline = false;
    // 只解析 <svg> 根（level 1）及其直接子元素（level 2）。
    // <g> 等容器内的图形不生成折痕 / 装饰几何，仅由 resvg 作为贴图渲染。
    let mut depth = 0usize;

    loop {
        let event = reader.read_event().map_err(|e| {
            ParseIssue::error(ParseError::SvgParse, format!("XML 解析失败: {e}"))
        })?;
        let level = match &event {
            Event::Start(_) => {
                depth += 1;
                depth
            }
            Event::Empty(_) => depth + 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => 0,
        };
        match event {
            Event::Eof => break,
            Event::Start(e) | Event::Empty(e) if level <= 2 => {
                let tag = String::from_utf8_lossy(&e.local_name().into_inner()).into_owned();
                let attrs = collect_attrs(&e);
                if tag == "svg" {
                    if let Some(vb) = attrs.get("viewbox").or_else(|| attrs.get("viewBox")) {
                        let parts: Vec<f32> = vb
                            .split(|c: char| c == ',' || c.is_whitespace())
                            .filter(|s| !s.is_empty())
                            .filter_map(|s| s.parse().ok())
                            .collect();
                        if parts.len() >= 4 {
                            width = parts[2];
                            height = parts[3];
                        }
                    }
                    if let Some(w) = attrs.get("width").and_then(|s| parse_len(s)) {
                        width = w;
                    }
                    if let Some(h) = attrs.get("height").and_then(|s| parse_len(s)) {
                        height = h;
                    }
                } else if matches!(
                    tag.as_str(),
                    "line" | "path" | "polyline" | "polygon" | "rect"
                ) {
                    let raw_segments = element_segments(&tag, &attrs);
                    if raw_segments.is_empty() {
                        continue;
                    }
                    // SVG 原生 y 向下 → 逻辑坐标 y 向上（原点在 viewBox 左下角）。
                    let segments: Vec<(Vec2, Vec2)> = raw_segments
                        .into_iter()
                        .map(|(a, b)| (flip_y(a, height), flip_y(b, height)))
                        .collect();
                    let stroke = attrs.get("stroke").cloned().unwrap_or_default();
                    let cls = classify_stroke(&stroke);
                    let op = attrs
                        .get("opacity")
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or(1.0);

                    match cls {
                        StrokeClass::Outline => {
                            has_outline = true;
                            outline_segments.extend(segments);
                        }
                        StrokeClass::Mountain | StrokeClass::Valley | StrokeClass::FreeCrease => {
                            // 每个图元可能拆出多条线段（polyline / path / polygon…），
                            // 每条线段作为一条独立折痕，共用同一份 data-steps。
                            let steps: Vec<origami_core::types::Step> =
                                if let Some(ds) = attrs.get("data-steps") {
                                    match parse_steps(ds) {
                                        Ok(report) => {
                                            warnings.extend(report.warnings);
                                            report.value
                                        }
                                        Err(issue) => {
                                            // 折痕级错误：剔除该折痕的 steps，其余照常（§4）。
                                            warnings.push(ParseIssue::error(
                                                issue.code,
                                                format!("折痕级 data-steps 错误: {}", issue.message),
                                            ));
                                            Vec::new()
                                        }
                                    }
                                } else {
                                    Vec::new()
                                };
                            let crease_type = match cls {
                                StrokeClass::Mountain => CreaseType::Mountain,
                                StrokeClass::Valley => CreaseType::Valley,
                                StrokeClass::FreeCrease => CreaseType::Free,
                                _ => unreachable!(),
                            };
                            for (a, b) in segments {
                                let id = next_id;
                                next_id += 1;
                                opacity.insert(id, op);
                                creases.push(Crease {
                                    id,
                                    crease_type,
                                    a: Vec3 { x: a.x, y: a.y, z: 0.0 },
                                    b: Vec3 { x: b.x, y: b.y, z: 0.0 },
                                    steps: steps.clone(),
                                });
                            }
                        }
                        StrokeClass::Cut => {
                            for (a, b) in segments {
                                let id = next_id;
                                next_id += 1;
                                opacity.insert(id, op);
                                cuts.push(Cut { id, a, b });
                            }
                        }
                        StrokeClass::Auxiliary => {
                            // 黄色辅助线只用于三角化提示，第一版不参与面片切分；
                            // 仍分配 id + opacity 保持线 id 连续（2D 原图由 resvg 渲染）。
                            for _ in segments {
                                let id = next_id;
                                next_id += 1;
                                opacity.insert(id, op);
                            }
                        }
                        StrokeClass::Decoration => {
                            for (a, b) in segments {
                                let id = next_id;
                                next_id += 1;
                                opacity.insert(id, op);
                                decorations.push(Decoration {
                                    id,
                                    face_id: -1, // 三角化后回填所属面片
                                    uv: vec![a, b],
                                });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // 无黑色轮廓 → warning（三角化会尝试用 viewBox 矩形兜底；无效则按 E_SVG_PARSE 阻断）。
    if !has_outline {
        warnings.push(ParseIssue::error(
            ParseError::NoOutline,
            "未找到黑色轮廓".to_owned(),
        ));
    }

    let n = creases
        .iter()
        .flat_map(|c| c.steps.iter())
        .map(|s| s.step_no)
        .max()
        .unwrap_or(0);

    // M1-T3 约束三角化（算法 1）：产出面片、贴图归属与顶点数。
    let crease_segments: Vec<(i32, Vec2, Vec2)> = creases
        .iter()
        .map(|c| {
            (
                c.id,
                Vec2 { x: c.a.x, y: c.a.y },
                Vec2 { x: c.b.x, y: c.b.y },
            )
        })
        .collect();
    let tri = triangulate(
        &outline_segments,
        &crease_segments,
        &mut decorations,
        (width, height),
    )?;

    let pattern = CreasePattern {
        faces: tri.faces,
        creases,
        cuts,
        decorations,
        vertex_count: tri.vertex_count,
        n,
    };
    let visual = SvgVisual {
        width,
        height,
        raw: text.to_owned(),
        opacity,
    };

    Ok(ParseReport {
        value: (pattern, visual),
        warnings,
    })
}

/// 收集元素属性，key 统一转小写（属性名大小写不敏感，如 viewBox）。
fn collect_attrs(e: &quick_xml::events::BytesStart<'_>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for attr in e.attributes().flatten() {
        let key = String::from_utf8_lossy(&attr.key.local_name().into_inner()).to_ascii_lowercase();
        let value = String::from_utf8_lossy(&attr.value).into_owned();
        map.insert(key, value);
    }
    map
}

/// 解析长度（如 "100", "100px"）。
fn parse_len(s: &str) -> Option<f32> {
    let trimmed = s.trim();
    let num: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    num.parse().ok()
}

/// SVG 坐标（y 向下）→ 2D 逻辑坐标（y 向上，原点在 viewBox 左下角）。
fn flip_y(p: Vec2, height: f32) -> Vec2 {
    Vec2 {
        x: p.x,
        y: height - p.y,
    }
}

/// 从元素属性提取线段列表（SVG 原生坐标，y 向下）。
///
/// 支持 `line` / `polyline` / `polygon` / `rect` / `path`：
/// - `polyline` / `polygon`：顶点序列相邻连线（polygon 额外闭合）；
/// - `rect`：四条边；
/// - `path`：支持 `M/m` `L/l` `H/h` `V/v` `Z/z` 的直线段，曲线命令参数跳过不处理。
fn element_segments(tag: &str, attrs: &HashMap<String, String>) -> Vec<(Vec2, Vec2)> {
    let mut segs: Vec<(Vec2, Vec2)> = Vec::new();
    match tag {
        "line" => {
            let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                attrs.get("x1").and_then(|s| s.parse::<f32>().ok()),
                attrs.get("y1").and_then(|s| s.parse::<f32>().ok()),
                attrs.get("x2").and_then(|s| s.parse::<f32>().ok()),
                attrs.get("y2").and_then(|s| s.parse::<f32>().ok()),
            ) else {
                return segs;
            };
            segs.push((Vec2 { x: x1, y: y1 }, Vec2 { x: x2, y: y2 }));
        }
        "polyline" | "polygon" => {
            let Some(pts) = attrs.get("points").map(|s| points(s)) else {
                return segs;
            };
            for w in pts.windows(2) {
                segs.push((w[0], w[1]));
            }
            if tag == "polygon" && pts.len() >= 3 {
                segs.push((pts[pts.len() - 1], pts[0]));
            }
        }
        "rect" => {
            let x = attrs.get("x").and_then(|s| parse_len(s)).unwrap_or(0.0);
            let y = attrs.get("y").and_then(|s| parse_len(s)).unwrap_or(0.0);
            let w = attrs.get("width").and_then(|s| parse_len(s)).unwrap_or(0.0);
            let h = attrs.get("height").and_then(|s| parse_len(s)).unwrap_or(0.0);
            if w > 0.0 && h > 0.0 {
                let a = Vec2 { x, y };
                let b = Vec2 { x: x + w, y };
                let c = Vec2 { x: x + w, y: y + h };
                let d = Vec2 { x, y: y + h };
                segs.extend([(a, b), (b, c), (c, d), (d, a)]);
            }
        }
        "path" => {
            if let Some(d) = attrs.get("d") {
                segs.extend(path_segments(d));
            }
        }
        _ => {}
    }
    segs
}

/// 解析 `path` 的 `d` 属性为直线段列表（仅 M/L/H/V/Z，忽略曲线命令的参数）。
fn path_segments(d: &str) -> Vec<(Vec2, Vec2)> {
    // 词法切分：命令字母 + 紧随其后的数字序列。
    let bytes = d.as_bytes();
    let mut tokens: Vec<(char, Vec<f32>)> = Vec::new();
    let mut j = 0usize;
    while j < bytes.len() {
        let c = bytes[j] as char;
        if c.is_ascii_alphabetic() {
            tokens.push((c, Vec::new()));
            j += 1;
            continue;
        }
        while j < bytes.len()
            && matches!(bytes[j], b' ' | b',' | b'\t' | b'\n' | b'\r')
        {
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        let start = j;
        if matches!(bytes[j], b'-' | b'+') {
            j += 1;
        }
        let mut seen_dot = false;
        while j < bytes.len() {
            let ch = bytes[j] as char;
            if ch.is_ascii_digit() {
                j += 1;
            } else if ch == '.' && !seen_dot {
                seen_dot = true;
                j += 1;
            } else if ch == 'e' || ch == 'E' {
                j += 1;
                if j < bytes.len() && matches!(bytes[j], b'-' | b'+') {
                    j += 1;
                }
            } else {
                break;
            }
        }
        if j == start {
            j += 1;
            continue;
        }
        if let Ok(n) = d[start..j].parse::<f32>() {
            if let Some(last) = tokens.last_mut() {
                last.1.push(n);
            }
        }
    }

    let mut out: Vec<(Vec2, Vec2)> = Vec::new();
    let mut cur = Vec2 { x: 0.0, y: 0.0 };
    let mut start = cur;
    for (cmd, nums) in tokens {
        match cmd {
            'M' | 'm' => {
                let rel = cmd == 'm';
                let mut idx = 0usize;
                let mut first = true;
                while idx + 1 < nums.len() {
                    let nx = nums[idx] + if rel { cur.x } else { 0.0 };
                    let ny = nums[idx + 1] + if rel { cur.y } else { 0.0 };
                    let p = Vec2 { x: nx, y: ny };
                    if first {
                        cur = p;
                        start = p;
                        first = false;
                    } else {
                        out.push((cur, p));
                        cur = p;
                    }
                    idx += 2;
                }
            }
            'L' | 'l' => {
                let rel = cmd == 'l';
                let mut idx = 0usize;
                while idx + 1 < nums.len() {
                    let nx = nums[idx] + if rel { cur.x } else { 0.0 };
                    let ny = nums[idx + 1] + if rel { cur.y } else { 0.0 };
                    let p = Vec2 { x: nx, y: ny };
                    out.push((cur, p));
                    cur = p;
                    idx += 2;
                }
            }
            'H' | 'h' => {
                for &n in &nums {
                    let nx = if cmd == 'h' { cur.x + n } else { n };
                    let p = Vec2 { x: nx, y: cur.y };
                    out.push((cur, p));
                    cur = p;
                }
            }
            'V' | 'v' => {
                for &n in &nums {
                    let ny = if cmd == 'v' { cur.y + n } else { n };
                    let p = Vec2 { x: cur.x, y: ny };
                    out.push((cur, p));
                    cur = p;
                }
            }
            'Z' | 'z' => {
                if (cur.x - start.x).abs() > f32::EPSILON || (cur.y - start.y).abs() > f32::EPSILON {
                    out.push((cur, start));
                }
                cur = start;
            }
            _ => {
                // 曲线命令（C/S/Q/T/A）第一版不细分，忽略其参数。
            }
        }
    }
    out
}

fn points(s: &str) -> Vec<Vec2> {
    let nums: Vec<f32> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|p| p.parse().ok())
        .collect();
    nums.chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| Vec2 { x: c[0], y: c[1] })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_svg() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <line x1="0" y1="0" x2="100" y2="0" stroke="#000000"/>
            <line x1="10" y1="10" x2="90" y2="90" stroke="#ff0000" data-steps="1:0.5,4:-0.5"/>
            <line x1="0" y1="50" x2="100" y2="50" stroke="#0000ff" data-steps="2:-1"/>
        </svg>"##;
        let report = parse_svg(svg.as_bytes()).unwrap();
        assert!(report.warnings.is_empty());
        let (cp, visual) = report.value;
        assert_eq!(cp.n, 4);
        assert_eq!(cp.creases.len(), 2);
        assert_eq!(cp.creases[0].crease_type, CreaseType::Mountain);
        assert_eq!(cp.creases[0].steps.len(), 2);
        assert_eq!(cp.creases[1].crease_type, CreaseType::Valley);
        assert_eq!(visual.width, 100.0);
        assert_eq!(visual.height, 100.0);
        assert_eq!(visual.raw, svg);
    }

    #[test]
    fn parse_converts_y_to_up() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 80">
            <line x1="10" y1="20" x2="90" y2="60" stroke="#ff0000" data-steps="1:0.5"/>
        </svg>"##;
        let (cp, _) = parse_svg(svg.as_bytes()).unwrap().value;
        // SVG (10,20)→(90,60) 在 y 向上逻辑坐标中为 (10,60)→(90,20)。
        assert_eq!(cp.creases[0].a, Vec3 { x: 10.0, y: 60.0, z: 0.0 });
        assert_eq!(cp.creases[0].b, Vec3 { x: 90.0, y: 20.0, z: 0.0 });
    }

    #[test]
    fn parse_colors_case_insensitive() {
        let svg = r##"<svg viewBox="0 0 10 10">
            <line x1="0" y1="0" x2="1" y2="1" stroke="#000000"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#FF0000"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#00FF00"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#FF00FF"/>
        </svg>"##;
        let (cp, _) = parse_svg(svg.as_bytes()).unwrap().value;
        assert_eq!(cp.creases.len(), 2); // 红 + 品红
        assert_eq!(cp.cuts.len(), 1);
        assert_eq!(cp.creases[1].crease_type, CreaseType::Free);
    }

    #[test]
    fn parse_shorthand_hex_colors() {
        let svg = r##"<svg viewBox="0 0 10 10">
            <line x1="0" y1="0" x2="1" y2="1" stroke="#000"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#f00" data-steps="1:-0.5"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#00f"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#0f0"/>
        </svg>"##;
        let (cp, _) = parse_svg(svg.as_bytes()).unwrap().value;
        // #f00 等同 #ff0000 → 山折；#00f → 谷折；#0f0 → 切口；#000 → 轮廓。
        assert_eq!(cp.creases.len(), 2);
        assert_eq!(cp.creases[0].crease_type, CreaseType::Mountain);
        assert_eq!(cp.creases[1].crease_type, CreaseType::Valley);
        assert_eq!(cp.cuts.len(), 1);
        assert_eq!(cp.n, 1);
    }

    #[test]
    fn parse_opacity() {
        let svg = r##"<svg viewBox="0 0 10 10">
            <line x1="0" y1="0" x2="1" y2="1" stroke="#000000"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#ff0000" opacity="0.5"/>
        </svg>"##;
        let (cp, visual) = parse_svg(svg.as_bytes()).unwrap().value;
        assert_eq!(visual.opacity.get(&cp.creases[0].id), Some(&0.5));
    }

    #[test]
    fn parse_rect_outline_and_cross_builds_faces() {
        // 黑色 rect 轮廓 + 横竖两条折痕 → 4 个矩形面片，各切成 2 个三角形（8 个 Face）。
        let svg = r##"<svg viewBox="0 0 100 100">
            <rect x="0" y="0" width="100" height="100" fill="none" stroke="#000000"/>
            <line x1="0" y1="50" x2="100" y2="50" stroke="#ff0000" data-steps="1:0.5"/>
            <line x1="50" y1="0" x2="50" y2="100" stroke="#0000ff" data-steps="2:-0.5"/>
        </svg>"##;
        let report = parse_svg(svg.as_bytes()).unwrap();
        let (cp, _) = report.value;
        assert_eq!(cp.faces.len(), 8);
        assert_eq!(cp.vertex_count, 9);
        // 每个三角形都是刚性三角（3 个顶点、z = 0），且折痕边已回填。
        for face in &cp.faces {
            assert_eq!(face.vertices.len(), 3);
            assert!(face.vertices.iter().all(|v| v.z == 0.0));
        }
        assert!(cp.faces.iter().any(|f| f.crease_ids.contains(&0)));
        assert!(cp.faces.iter().any(|f| f.crease_ids.contains(&1)));
        // 8 个三角形面积和 = 100 * 100。
        let area: f32 = cp
            .faces
            .iter()
            .map(|f| {
                let (a, b, c) = (f.vertices[0], f.vertices[1], f.vertices[2]);
                ((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)).abs() * 0.5
            })
            .sum();
        assert!((area - 10000.0).abs() < 1e-1, "area = {area}");
    }

    #[test]
    fn parse_polyline_creases_and_decoration_face() {
        // polyline 两条边各成一条折痕；红色斜线 + 贴图线段分属不同面片。
        let svg = r##"<svg viewBox="0 0 100 100">
            <rect x="0" y="0" width="100" height="100" fill="none" stroke="#000000"/>
            <polyline points="0,50 100,50" stroke="#ff0000" data-steps="1:0.5"/>
            <line x1="10" y1="80" x2="30" y2="90" stroke="#123456" opacity="0.7"/>
        </svg>"##;
        let report = parse_svg(svg.as_bytes()).unwrap();
        let (cp, visual) = report.value;
        assert_eq!(cp.creases.len(), 1);
        assert_eq!(cp.faces.len(), 4);
        // 贴图被归属到上半区的某个面片（逻辑坐标 y 向上：SVG y=80..90 → 逻辑 y=10..20）。
        assert_eq!(cp.decorations.len(), 1);
        let face_id = cp.decorations[0].face_id;
        assert!(face_id >= 0);
        let face = &cp.faces[face_id as usize];
        assert!(face.vertices.iter().all(|p| p.y <= 50.1));
        assert_eq!(visual.opacity.get(&cp.decorations[0].id), Some(&0.7));
    }

    #[test]
    fn nested_group_elements_are_ignored() {
        // 只解析 <svg> 直接子元素；<g> 内的折痕与装饰图形不生成几何。
        let svg = r##"<svg viewBox="0 0 100 100">
            <rect x="0" y="0" width="100" height="100" fill="none" stroke="#000000"/>
            <line x1="0" y1="50" x2="100" y2="50" stroke="#ff0000" data-steps="1:0.5"/>
            <g transform="translate(10,10)">
                <line x1="0" y1="0" x2="100" y2="0" stroke="#0000ff" data-steps="1:-0.5"/>
                <path d="M0 0 L10 10" fill="#010101"/>
            </g>
        </svg>"##;
        let report = parse_svg(svg.as_bytes()).unwrap();
        let (cp, _) = report.value;
        assert_eq!(cp.creases.len(), 1);
        assert!(cp.decorations.is_empty());
    }

    #[test]
    fn no_outline_warning() {
        let svg = r##"<svg viewBox="0 0 10 10">
            <line x1="0" y1="0" x2="1" y2="1" stroke="#ff0000"/>
        </svg>"##;
        let report = parse_svg(svg.as_bytes()).unwrap();
        assert!(report.warnings.iter().any(|w| w.code == ParseError::NoOutline));
    }

    #[test]
    fn invalid_steps_keeps_crease_without_steps() {
        let svg = r##"<svg viewBox="0 0 10 10">
            <line x1="0" y1="0" x2="1" y2="1" stroke="#000000"/>
            <line x1="0" y1="0" x2="1" y2="1" stroke="#ff0000" data-steps="bad"/>
        </svg>"##;
        let report = parse_svg(svg.as_bytes()).unwrap();
        assert_eq!(report.value.0.creases.len(), 1);
        assert!(report.value.0.creases[0].steps.is_empty());
        assert!(report.warnings.iter().any(|w| w.code == ParseError::StepsSyntax));
    }

    #[test]
    fn invalid_xml_blocked() {
        let svg = b"<svg><line></svg>";
        let e = parse_svg(svg).unwrap_err();
        assert_eq!(e.code, ParseError::SvgParse);
    }
}
