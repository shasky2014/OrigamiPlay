//! 约束三角化（`doc/05` 算法 1）：平面线段 arrangement → 面片 → 刚性三角面片。
//!
//! 输入：SVG 解析出的轮廓边（黑）+ 折痕边（红 / 蓝 / 品红，带折痕 id）+ 非折痕图形（贴图）。
//! 输出：`Face` 列表（展开态 `z = 0` 的三角面片）、`vertex_count`、以及贴图归属面片。
//!
//! 实现步骤：
//! 1. 线段 arrangement：所有线段两两求交（含 T 型接头），在交点处切分；端点按容差吸附为顶点；
//! 2. 剪除悬空的度 1 边（无效折痕 / 游离碎片）；
//! 3. 半边遍历提取最小面（逆时针环，正面积）；
//! 4. 每个多边形面耳切（ear clipping）三角化，折痕边上的三角形填 `crease_ids`；
//! 5. 贴图按"线段中点落在哪个三角形"归属 `face_id`（跨折痕切分留到 M4-T2）。
//!
//! 坐标约定：输入为 2D 逻辑坐标（x 右 y 上，原点在 viewBox 左下角），与契约 §2.1 一致。

use std::collections::HashMap;

use origami_core::types::{Decoration, Face, Vec2, Vec3};

use crate::steps::ParseIssue;
use crate::ParseError;

/// 相对容差（按 viewBox 最大边长缩放）。
const REL_TOL: f32 = 1e-5;

/// 一条待处理的原始线段。
struct RawSegment {
    a: Vec2,
    b: Vec2,
    /// 所属折痕 id（轮廓边为 `None`）。
    crease: Option<i32>,
}

/// arrangement 中的一条无向边及其上的折痕 id。
#[derive(Default)]
struct EdgeInfo {
    creases: Vec<i32>,
}

/// 三角化结果。
#[derive(Debug, Clone)]
pub struct Triangulation {
    /// 三角面片（展开态，`z = 0`）。
    pub faces: Vec<Face>,
    /// arrangement 顶点数（校验用）。
    pub vertex_count: i32,
}

/// 约束三角化入口。
///
/// - `outline`：轮廓线段（黑）；为空或不闭合时回退到 viewBox 矩形（若 viewBox 有效）。
/// - `creases`：折痕线段 `(id, a, b)`。
/// - `decorations`：非折痕图形（每项 `uv = [a, b]`），本函数回填 `face_id`。
/// - `viewbox`：SVG viewBox 宽高（用于容差与兜底轮廓）。
pub fn triangulate(
    outline: &[(Vec2, Vec2)],
    creases: &[(i32, Vec2, Vec2)],
    decorations: &mut [Decoration],
    viewbox: (f32, f32),
) -> Result<Triangulation, ParseIssue> {
    let max_dim = viewbox.0.abs().max(viewbox.1.abs()).max(1.0);
    let tol = (max_dim * REL_TOL).max(1e-6);

    // 1. 轮廓：串联闭合环；失败 / 缺失时用 viewBox 矩形兜底。
    let boundary = match closed_loops(outline, tol).into_iter().max_by(|a, b| {
        polygon_area(a).abs().partial_cmp(&polygon_area(b).abs()).unwrap_or(std::cmp::Ordering::Equal)
    }) {
        Some(loop_pts) if loop_pts.len() >= 3 => loop_pts,
        _ => {
            if viewbox.0 > 0.0 && viewbox.1 > 0.0 {
                vec![
                    Vec2 { x: 0.0, y: 0.0 },
                    Vec2 { x: viewbox.0, y: 0.0 },
                    Vec2 { x: viewbox.0, y: viewbox.1 },
                    Vec2 { x: 0.0, y: viewbox.1 },
                ]
            } else {
                return Err(ParseIssue::error(
                    ParseError::SvgParse,
                    "找不到有效轮廓且 viewBox 无效，无法三角化".to_owned(),
                ));
            }
        }
    };

    // 折痕必须落在轮廓内（含边界）：取折痕中点判断；越界报 E_SVG_PARSE（算法 1 边界情况）。
    for (id, a, b) in creases {
        let mid = lerp(*a, *b, 0.5);
        if !point_in_polygon(mid, &boundary, tol) {
            return Err(ParseIssue::error(
                ParseError::SvgParse,
                format!("折痕 #{id} 超出轮廓范围"),
            ));
        }
    }

    // 2. 组装线段：闭合的轮廓环 + 折痕。
    let mut segs: Vec<RawSegment> = Vec::new();
    for i in 0..boundary.len() {
        let a = boundary[i];
        let b = boundary[(i + 1) % boundary.len()];
        if dist(a, b) > tol {
            segs.push(RawSegment { a, b, crease: None });
        }
    }
    for (id, a, b) in creases {
        if dist(*a, *b) <= tol {
            // 零长度线段：丢弃（算法 1 边界情况）。
            continue;
        }
        segs.push(RawSegment {
            a: *a,
            b: *b,
            crease: Some(*id),
        });
    }
    if segs.is_empty() {
        return Ok(Triangulation {
            faces: Vec::new(),
            vertex_count: 0,
        });
    }

    // 3. 线段 arrangement：两两求交，在交点 / T 型接头处切分。
    let mut splits: Vec<Vec<f32>> = segs.iter().map(|_| vec![0.0, 1.0]).collect();
    for i in 0..segs.len() {
        for j in (i + 1)..segs.len() {
            let (a, b) = (segs[i].a, segs[i].b);
            let (c, d) = (segs[j].a, segs[j].b);
            let (left, right) = splits.split_at_mut(j);
            add_intersections(a, b, c, d, tol, &mut left[i], &mut right[0]);
        }
    }

    // 4. 顶点吸附 + 切分后生成无向边。
    let mut pool = VertexPool::new(tol);
    let mut edges: HashMap<(usize, usize), EdgeInfo> = HashMap::new();
    for (si, seg) in segs.iter().enumerate() {
        let mut ts = splits[si].clone();
        ts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let mut prev: Option<usize> = None;
        for t in ts {
            let p = lerp(seg.a, seg.b, t.clamp(0.0, 1.0));
            let vi = pool.intern(p);
            if let Some(pi) = prev {
                if pi != vi {
                    let key = (pi.min(vi), pi.max(vi));
                    let entry = edges.entry(key).or_default();
                    if let Some(cid) = seg.crease {
                        if !entry.creases.contains(&cid) {
                            entry.creases.push(cid);
                        }
                    }
                }
            }
            prev = Some(vi);
        }
    }

    // 5. 剪除悬空边（度 1 顶点迭代删除），避免半边遍历产生退化毛刺环。
    loop {
        let mut degree: HashMap<usize, usize> = HashMap::new();
        for &(u, v) in edges.keys() {
            *degree.entry(u).or_insert(0) += 1;
            *degree.entry(v).or_insert(0) += 1;
        }
        let dangling: Vec<(usize, usize)> = edges
            .keys()
            .copied()
            .filter(|(u, v)| degree.get(u).copied().unwrap_or(0) <= 1 || degree.get(v).copied().unwrap_or(0) <= 1)
            .collect();
        if dangling.is_empty() {
            break;
        }
        for key in dangling {
            edges.remove(&key);
        }
    }

    // 6. 半边遍历提取最小面（逆时针、正面积）。
    let polygons = extract_faces(&pool.points, &edges);

    // 7. 耳切三角化成 Face（id 从 0 递增）。
    let mut faces: Vec<Face> = Vec::new();
    for poly in &polygons {
        for tri in triangulate_polygon(poly, &pool.points, tol) {
            let mut crease_ids: Vec<i32> = Vec::new();
            for (k, &a) in tri.iter().enumerate() {
                let b = tri[(k + 1) % 3];
                let key = (a.min(b), a.max(b));
                if let Some(info) = edges.get(&key) {
                    for &cid in &info.creases {
                        if !crease_ids.contains(&cid) {
                            crease_ids.push(cid);
                        }
                    }
                }
            }
            crease_ids.sort_unstable();
            let vertices = [
                to_vec3(pool.points[tri[0]]),
                to_vec3(pool.points[tri[1]]),
                to_vec3(pool.points[tri[2]]),
            ];
            faces.push(Face {
                id: faces.len() as i32,
                vertices,
                crease_ids,
                decor_ids: Vec::new(),
            });
        }
    }

    // 8. 贴图归属：按线段中点落在哪个三角面片（点不在任何面片内则保持 -1）。
    for decor in decorations.iter_mut() {
        if decor.uv.is_empty() {
            decor.face_id = -1;
            continue;
        }
        let mid = if decor.uv.len() >= 2 {
            lerp(decor.uv[0], decor.uv[1], 0.5)
        } else {
            decor.uv[0]
        };
        let mut found = -1;
        for face in &faces {
            if point_in_triangle(mid, &face.vertices, tol) {
                found = face.id;
                break;
            }
        }
        decor.face_id = found;
        if found >= 0 {
            if let Some(face) = faces.get_mut(found as usize) {
                face.decor_ids.push(decor.id);
            }
        }
    }

    Ok(Triangulation {
        faces,
        vertex_count: pool.points.len() as i32,
    })
}

/// 顶点池：按容差吸附（网格哈希 + 邻格线性比较），返回稳定顶点索引。
struct VertexPool {
    points: Vec<Vec2>,
    cells: HashMap<(i64, i64), Vec<usize>>,
    tol: f32,
}

impl VertexPool {
    fn new(tol: f32) -> Self {
        Self {
            points: Vec::new(),
            cells: HashMap::new(),
            tol,
        }
    }

    fn intern(&mut self, p: Vec2) -> usize {
        let cx = (p.x / self.tol).floor() as i64;
        let cy = (p.y / self.tol).floor() as i64;
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(list) = self.cells.get(&(cx + dx, cy + dy)) {
                    for &idx in list {
                        if dist(self.points[idx], p) <= self.tol {
                            return idx;
                        }
                    }
                }
            }
        }
        let idx = self.points.len();
        self.points.push(p);
        self.cells.entry((cx, cy)).or_default().push(idx);
        idx
    }
}

/// 线段对求交：把交点参数追加到两条线段的切分表（含 T 型接头 / 共线重叠）。
fn add_intersections(a: Vec2, b: Vec2, c: Vec2, d: Vec2, tol: f32, ti: &mut Vec<f32>, tj: &mut Vec<f32>) {
    let r = sub(b, a);
    let s = sub(d, c);
    let r_len = len(r);
    let s_len = len(s);
    if r_len <= tol || s_len <= tol {
        return;
    }
    let qp = sub(c, a);
    let denom = cross(r, s);
    // 相对 eps：避免近平行时的数值噪声。
    let para_eps = 1e-7 * r_len * s_len;
    if denom.abs() > para_eps {
        let t = cross(qp, s) / denom;
        let u = cross(qp, r) / denom;
        let e = 1e-6;
        if t >= -e && t <= 1.0 + e && u >= -e && u <= 1.0 + e {
            ti.push(t.clamp(0.0, 1.0));
            tj.push(u.clamp(0.0, 1.0));
        }
    } else if cross(qp, r).abs() <= tol * r_len {
        // 共线：把双方端点互相投影到对方线段上（处理重叠 / T 型）。
        for p in [c, d] {
            let t = dot(sub(p, a), r) / (r_len * r_len);
            if t > 0.0 && t < 1.0 {
                ti.push(t);
            }
        }
        for p in [a, b] {
            let t = dot(sub(p, c), s) / (s_len * s_len);
            if t > 0.0 && t < 1.0 {
                tj.push(t);
            }
        }
    }
}

/// 把轮廓线段（或任意闭合线段集合）串成闭环多边形（算法 1 的边界输入）。
fn closed_loops(segments: &[(Vec2, Vec2)], tol: f32) -> Vec<Vec<Vec2>> {
    let mut pool = VertexPool::new(tol);
    let mut adj: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(a, b) in segments {
        let u = pool.intern(a);
        let v = pool.intern(b);
        if u != v {
            adj.entry(u).or_default().push(v);
            adj.entry(v).or_default().push(u);
        }
    }
    let mut visited: HashMap<(usize, usize), bool> = HashMap::new();
    let mut loops: Vec<Vec<Vec2>> = Vec::new();
    let mut starts: Vec<usize> = adj.keys().copied().collect();
    starts.sort_unstable();
    for start in starts {
        loop {
            // 从 start 出发找一条未访问的边。
            let Some(first) = adj
                .get(&start)
                .and_then(|nbrs| nbrs.iter().copied().find(|n| !*visited.get(&(start.min(*n), start.max(*n))).unwrap_or(&false)))
            else {
                break;
            };
            let mut path = vec![start];
            let mut prev = start;
            let mut cur = first;
            visited.insert((prev.min(cur), prev.max(cur)), true);
            path.push(cur);
            let mut closed = false;
            while let Some(next) = adj.get(&cur).and_then(|nbrs| {
                nbrs.iter().copied().find(|n| {
                    let key = (cur.min(*n), cur.max(*n));
                    !visited.get(&key).copied().unwrap_or(false)
                })
            }) {
                visited.insert((cur.min(next), cur.max(next)), true);
                if next == start {
                    closed = true;
                    break;
                }
                path.push(next);
                prev = cur;
                cur = next;
            }
            let _ = prev;
            if closed && path.len() >= 3 {
                loops.push(path.iter().map(|&i| pool.points[i]).collect());
            }
        }
    }
    loops
}

/// 半边遍历提取最小面：返回逆时针（正面积）内部面多边形（顶点索引环）。
fn extract_faces(points: &[Vec2], edges: &HashMap<(usize, usize), EdgeInfo>) -> Vec<Vec<usize>> {
    let mut adj: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(u, v) in edges.keys() {
        adj.entry(u).or_default().push(v);
        adj.entry(v).or_default().push(u);
    }
    // 每个顶点出边按极角升序（CCW）。
    for (&v, nbrs) in adj.iter_mut() {
        let p = points[v];
        nbrs.sort_by(|&a, &b| {
            let aa = (points[a].y - p.y).atan2(points[a].x - p.x);
            let ab = (points[b].y - p.y).atan2(points[b].x - p.x);
            aa.partial_cmp(&ab).unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    let mut visited: HashMap<(usize, usize), bool> = HashMap::new();
    let mut faces: Vec<Vec<usize>> = Vec::new();
    let mut half_edges: Vec<(usize, usize)> = Vec::new();
    for &(u, v) in edges.keys() {
        half_edges.push((u, v));
        half_edges.push((v, u));
    }
    half_edges.sort_unstable();

    for &(start_u, start_v) in &half_edges {
        if visited.get(&(start_u, start_v)).copied().unwrap_or(false) {
            continue;
        }
        let mut poly: Vec<usize> = Vec::new();
        let mut u = start_u;
        let mut v = start_v;
        let mut guard = 0usize;
        let max_steps = half_edges.len() + 1;
        loop {
            visited.insert((u, v), true);
            poly.push(u);
            // 到达 v 后，取下一条边：在 v 的出边里找 v→u，取它 CCW 序的前一个（顺时针最近的出边）。
            let next = match adj.get(&v) {
                Some(nbrs) => {
                    let Some(pos) = nbrs.iter().position(|&n| n == u) else {
                        break;
                    };
                    let deg = nbrs.len();
                    nbrs[(pos + deg - 1) % deg]
                }
                None => break,
            };
            u = v;
            v = next;
            guard += 1;
            if u == start_u && v == start_v {
                break;
            }
            if guard > max_steps {
                break;
            }
        }
        if !(u == start_u && v == start_v) || poly.len() < 3 {
            continue;
        }
        let pts: Vec<Vec2> = poly.iter().map(|&i| points[i]).collect();
        // 只保留正面积（逆时针）的内部面；负 / 零面积为外轮廓或退化环。
        if polygon_area(&pts) > 0.0 {
            faces.push(poly);
        }
    }
    faces
}

/// 耳切三角化：对简单多边形（任意凹凸）按 CCW 切出三角形（顶点索引三元组）。
fn triangulate_polygon(poly: &[usize], points: &[Vec2], tol: f32) -> Vec<[usize; 3]> {
    let mut ring: Vec<usize> = poly.to_vec();
    // 统一为逆时针。
    let pts: Vec<Vec2> = ring.iter().map(|&i| points[i]).collect();
    if polygon_area(&pts) < 0.0 {
        ring.reverse();
    }
    let mut tris: Vec<[usize; 3]> = Vec::new();
    let area_eps = tol * tol;

    while ring.len() > 3 {
        let n = ring.len();
        let mut clipped = false;
        // 先清理共线 / 退化顶点。
        for i in 0..n {
            let p_prev = points[ring[(i + n - 1) % n]];
            let p_cur = points[ring[i]];
            let p_next = points[ring[(i + 1) % n]];
            if cross(sub(p_cur, p_prev), sub(p_next, p_cur)).abs() <= area_eps {
                ring.remove(i);
                clipped = true;
                break;
            }
        }
        if clipped {
            continue;
        }
        // 找耳朵：凸顶点且三角形内不含其它顶点。
        for i in 0..n {
            let i_prev = ring[(i + n - 1) % n];
            let i_cur = ring[i];
            let i_next = ring[(i + 1) % n];
            let (a, b, c) = (points[i_prev], points[i_cur], points[i_next]);
            if cross(sub(b, a), sub(c, b)) <= area_eps {
                continue; // 凹顶点不是耳
            }
            let tri = [a, b, c];
            let mut contains = false;
            for &other in &ring {
                if other == i_prev || other == i_cur || other == i_next {
                    continue;
                }
                if point_in_tri_raw(points[other], &tri, tol) {
                    contains = true;
                    break;
                }
            }
            if contains {
                continue;
            }
            tris.push([i_prev, i_cur, i_next]);
            ring.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            // 数值兜底：取最凸顶点强切，避免死循环。
            let mut best = 0usize;
            let mut best_cross = f32::NEG_INFINITY;
            for i in 0..n {
                let i_prev = ring[(i + n - 1) % n];
                let i_cur = ring[i];
                let i_next = ring[(i + 1) % n];
                let (a, b, c) = (points[i_prev], points[i_cur], points[i_next]);
                let cr = cross(sub(b, a), sub(c, b));
                if cr > best_cross {
                    best_cross = cr;
                    best = i;
                }
            }
            let i_prev = ring[(best + n - 1) % n];
            let i_cur = ring[best];
            let i_next = ring[(best + 1) % n];
            if best_cross > 0.0 {
                tris.push([i_prev, i_cur, i_next]);
            }
            ring.remove(best);
        }
    }
    if ring.len() == 3 {
        let (a, b, c) = (points[ring[0]], points[ring[1]], points[ring[2]]);
        if cross(sub(b, a), sub(c, a)) > area_eps {
            tris.push([ring[0], ring[1], ring[2]]);
        }
    }
    tris
}

/// 多边形是否有向面积（CCW 为正）。
fn polygon_area(poly: &[Vec2]) -> f32 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let p = poly[i];
        let q = poly[(i + 1) % n];
        sum += p.x * q.y - q.x * p.y;
    }
    sum * 0.5
}

/// 点是否在多边形内（含边界，容差 `tol`）。
fn point_in_polygon(p: Vec2, poly: &[Vec2], tol: f32) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if dist_to_segment(p, a, b) <= tol {
            return true;
        }
    }
    let mut inside = false;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if p.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// 点是否在三角形内（含边界，容差 `tol`）。
fn point_in_triangle(p: Vec2, tri: &[Vec3; 3], tol: f32) -> bool {
    let a = Vec2 { x: tri[0].x, y: tri[0].y };
    let b = Vec2 { x: tri[1].x, y: tri[1].y };
    let c = Vec2 { x: tri[2].x, y: tri[2].y };
    point_in_tri_raw(p, &[a, b, c], tol)
}

fn point_in_tri_raw(p: Vec2, tri: &[Vec2; 3], tol: f32) -> bool {
    let (a, b, c) = (tri[0], tri[1], tri[2]);
    let d1 = cross(sub(b, a), sub(p, a));
    let d2 = cross(sub(c, b), sub(p, b));
    let d3 = cross(sub(a, c), sub(p, c));
    let eps = tol * tol;
    let has_neg = d1 < -eps || d2 < -eps || d3 < -eps;
    let has_pos = d1 > eps || d2 > eps || d3 > eps;
    !(has_neg && has_pos)
}

fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = sub(b, a);
    let len2 = dot(ab, ab);
    if len2 <= f32::EPSILON {
        return dist(p, a);
    }
    let t = (dot(sub(p, a), ab) / len2).clamp(0.0, 1.0);
    let proj = Vec2 {
        x: a.x + ab.x * t,
        y: a.y + ab.y * t,
    };
    dist(p, proj)
}

fn lerp(a: Vec2, b: Vec2, t: f32) -> Vec2 {
    Vec2 {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

fn sub(a: Vec2, b: Vec2) -> Vec2 {
    Vec2 {
        x: a.x - b.x,
        y: a.y - b.y,
    }
}

fn dot(a: Vec2, b: Vec2) -> f32 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

fn len(a: Vec2) -> f32 {
    (a.x * a.x + a.y * a.y).sqrt()
}

fn dist(a: Vec2, b: Vec2) -> f32 {
    len(sub(a, b))
}

fn to_vec3(p: Vec2) -> Vec3 {
    Vec3 {
        x: p.x,
        y: p.y,
        z: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f32, y: f32) -> Vec2 {
        Vec2 { x, y }
    }

    fn seg(a: (f32, f32), b: (f32, f32)) -> (Vec2, Vec2) {
        (v(a.0, a.1), v(b.0, b.1))
    }

    fn rect_outline(w: f32, h: f32) -> Vec<(Vec2, Vec2)> {
        vec![
            seg((0.0, 0.0), (w, 0.0)),
            seg((w, 0.0), (w, h)),
            seg((w, h), (0.0, h)),
            seg((0.0, h), (0.0, 0.0)),
        ]
    }

    fn total_area(faces: &[Face]) -> f32 {
        faces
            .iter()
            .map(|f| {
                let pts: Vec<Vec2> = f.vertices.iter().map(|p| v(p.x, p.y)).collect();
                polygon_area(&pts)
            })
            .sum()
    }

    #[test]
    fn square_with_cross_splits_into_8_triangles() {
        let outline = rect_outline(100.0, 100.0);
        let creases = vec![
            (0, v(0.0, 50.0), v(100.0, 50.0)),
            (1, v(50.0, 0.0), v(50.0, 100.0)),
        ];
        let mut decors = Vec::new();
        let out = triangulate(&outline, &creases, &mut decors, (100.0, 100.0)).unwrap();
        // 4 个矩形面，各切成 2 个三角形。
        assert_eq!(out.faces.len(), 8);
        // 顶点：4 角 + 4 边中点 + 1 中心 = 9。
        assert_eq!(out.vertex_count, 9);
        assert!((total_area(&out.faces) - 10000.0).abs() < 1e-2);
        // 两条折痕都出现在面片边上（每条折痕被切成两段，每段两邻接面各出现一次）。
        for cid in [0, 1] {
            let count = out
                .faces
                .iter()
                .filter(|f| f.crease_ids.contains(&cid))
                .count();
            assert!(count >= 4, "折痕 {cid} 应出现在 ≥4 个面片上，实际 {count}");
        }
    }

    #[test]
    fn t_junction_splits_host_edge() {
        let outline = rect_outline(100.0, 100.0);
        // 横折痕贯穿；竖折痕从底边到中心（T 型接头落在横折痕中点）。
        let creases = vec![
            (0, v(0.0, 50.0), v(100.0, 50.0)),
            (1, v(50.0, 0.0), v(50.0, 50.0)),
        ];
        let mut decors = Vec::new();
        let out = triangulate(&outline, &creases, &mut decors, (100.0, 100.0)).unwrap();
        // 3 个面（左上 / 右上 / 下方矩形）→ 6 个三角形。
        assert_eq!(out.faces.len(), 6);
        assert!((total_area(&out.faces) - 10000.0).abs() < 1e-2);
        // 折痕 1 两邻接面。
        let c1 = out
            .faces
            .iter()
            .filter(|f| f.crease_ids.contains(&1))
            .count();
        assert!(c1 >= 2, "折痕 1 应出现在 ≥2 个面片，实际 {c1}");
    }

    #[test]
    fn diagonal_crease_makes_two_triangles() {
        let outline = rect_outline(100.0, 100.0);
        let creases = vec![(7, v(0.0, 0.0), v(100.0, 100.0))];
        let mut decors = Vec::new();
        let out = triangulate(&outline, &creases, &mut decors, (100.0, 100.0)).unwrap();
        assert_eq!(out.faces.len(), 2);
        assert_eq!(out.vertex_count, 4);
        assert!(out.faces.iter().all(|f| f.crease_ids.contains(&7)));
        assert!((total_area(&out.faces) - 10000.0).abs() < 1e-2);
    }

    #[test]
    fn dangling_crease_is_pruned() {
        let outline = rect_outline(100.0, 100.0);
        // 悬空折痕两端都不接边界 / 其它折痕 → 剪除，只留完整矩形（2 个三角形）。
        let creases = vec![(0, v(10.0, 10.0), v(30.0, 30.0))];
        let mut decors = Vec::new();
        let out = triangulate(&outline, &creases, &mut decors, (100.0, 100.0)).unwrap();
        assert_eq!(out.faces.len(), 2);
        assert!((total_area(&out.faces) - 10000.0).abs() < 1e-2);
        assert!(out.faces.iter().all(|f| f.crease_ids.is_empty()));
    }

    #[test]
    fn crease_outside_outline_is_rejected() {
        let outline = rect_outline(100.0, 100.0);
        let creases = vec![(0, v(120.0, 10.0), v(150.0, 30.0))];
        let mut decors = Vec::new();
        let err = triangulate(&outline, &creases, &mut decors, (100.0, 100.0)).unwrap_err();
        assert_eq!(err.code, ParseError::SvgParse);
    }

    #[test]
    fn missing_outline_falls_back_to_viewbox() {
        let creases = vec![(0, v(0.0, 50.0), v(80.0, 50.0))];
        let mut decors = Vec::new();
        let out = triangulate(&[], &creases, &mut decors, (80.0, 100.0)).unwrap();
        // 兜底矩形被横折痕分成上下两个矩形，各 2 个三角形。
        assert_eq!(out.faces.len(), 4);
        assert!((total_area(&out.faces) - 8000.0).abs() < 1e-2);
    }

    #[test]
    fn decoration_assigned_to_containing_face() {
        let outline = rect_outline(100.0, 100.0);
        let creases = vec![(0, v(0.0, 50.0), v(100.0, 50.0))];
        let mut decors = vec![Decoration {
            id: 5,
            face_id: -1,
            uv: vec![v(10.0, 80.0), v(30.0, 90.0)],
        }];
        let out = triangulate(&outline, &creases, &mut decors, (100.0, 100.0)).unwrap();
        let face_id = decors[0].face_id;
        assert!(face_id >= 0);
        let face = &out.faces[face_id as usize];
        assert!(face.decor_ids.contains(&5));
        // 贴图所在三角形应在上半区（y 都 ≥ 50）。
        assert!(face.vertices.iter().all(|p| p.y >= 49.9));
    }
}
