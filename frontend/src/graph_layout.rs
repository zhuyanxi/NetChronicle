//! Deterministic node-link layout for the graph explorer and query views.
//!
//! Positions are computed on the server so the initial HTML already contains
//! the full SVG (no client layout flash, no charting dependency). The
//! algorithm is a bounded Fruchterman–Reingold relaxation:
//!
//! 1. Connected components are packed into shelf rectangles so separate
//!    subgraphs do not pile on top of each other.
//! 2. Nodes start on a circle inside their rectangle.
//! 3. Repulsion between all pairs and attraction along edges relax the layout
//!    for a fixed number of cooling iterations.
//!
//! Determinism matters: the same graph must produce the same picture on every
//! render so screenshots and tests are stable.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Logical SVG viewBox width. The rendered SVG scales to its container.
pub const CANVAS_WIDTH: f64 = 960.0;
/// Logical SVG viewBox height.
pub const CANVAS_HEIGHT: f64 = 580.0;

const OUTER_PADDING: f64 = 64.0;
const INNER_PADDING: f64 = 44.0;
/// Maximum nodes drawn in the visualization; tables always show everything.
pub const MAX_LAYOUT_NODES: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub width: f64,
    pub height: f64,
    pub positions: BTreeMap<u64, Point>,
}

impl Layout {
    pub fn point(&self, id: u64) -> Option<Point> {
        self.positions.get(&id).copied()
    }
}

/// Lays out nodes and edges into the fixed `CANVAS_WIDTH × CANVAS_HEIGHT` viewBox.
///
/// `nodes` is `(id, kind)`, `edges` is `(src, dst)`. Unknown endpoints, duplicate
/// nodes and self-loops are ignored for layout purposes.
pub fn layout_graph(nodes: &[(u64, &str)], edges: &[(u64, u64)]) -> Layout {
    let mut ordered: Vec<u64> = Vec::new();
    let mut seen: HashSet<u64> = HashSet::new();
    let mut kinds: HashMap<u64, &str> = HashMap::new();
    for &(id, kind) in nodes {
        if seen.insert(id) {
            ordered.push(id);
            kinds.insert(id, kind);
        }
    }
    if ordered.is_empty() {
        return Layout {
            width: CANVAS_WIDTH,
            height: CANVAS_HEIGHT,
            positions: BTreeMap::new(),
        };
    }

    let index: HashMap<u64, usize> = ordered.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); ordered.len()];
    let mut force_edges: Vec<(usize, usize)> = Vec::new();
    let mut edge_seen: HashSet<(usize, usize)> = HashSet::new();
    for &(src, dst) in edges {
        if src == dst {
            continue;
        }
        let (Some(&a), Some(&b)) = (index.get(&src), index.get(&dst)) else {
            continue;
        };
        adjacency[a].push(b);
        adjacency[b].push(a);
        let pair = if a < b { (a, b) } else { (b, a) };
        if edge_seen.insert(pair) {
            force_edges.push(pair);
        }
    }

    // Connected components, in deterministic order of first appearance.
    let mut component_of: Vec<Option<usize>> = vec![None; ordered.len()];
    let mut components: Vec<Vec<usize>> = Vec::new();
    for start in 0..ordered.len() {
        if component_of[start].is_some() {
            continue;
        }
        let component_index = components.len();
        let mut members = Vec::new();
        let mut queue = VecDeque::new();
        component_of[start] = Some(component_index);
        queue.push_back(start);
        while let Some(current) = queue.pop_front() {
            members.push(current);
            for &next in &adjacency[current] {
                if component_of[next].is_none() {
                    component_of[next] = Some(component_index);
                    queue.push_back(next);
                }
            }
        }
        members.sort_unstable();
        components.push(members);
    }
    // Largest component first so it gets the most central/best rectangle.
    components.sort_by_key(|members| std::cmp::Reverse(members.len()));

    let rects = pack_components(&components, &adjacency);
    let mut positions: HashMap<usize, Point> = HashMap::new();
    for (component, rect) in components.iter().zip(rects.iter()) {
        let local = layout_component(component, &adjacency, rect.w, rect.h);
        for (index, point) in component.iter().zip(local.iter()) {
            positions.insert(
                *index,
                Point {
                    x: rect.x + point.x,
                    y: rect.y + point.y,
                },
            );
        }
    }

    let mut out = BTreeMap::new();
    for (i, id) in ordered.iter().enumerate() {
        if let Some(point) = positions.get(&i) {
            out.insert(*id, *point);
        }
    }
    Layout {
        width: CANVAS_WIDTH,
        height: CANVAS_HEIGHT,
        positions: out,
    }
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// Shelf-packs component boxes into the canvas, scaling down if the pack
/// would not fit. One component simply gets the whole canvas.
fn pack_components(components: &[Vec<usize>], adjacency: &[Vec<usize>]) -> Vec<Rect> {
    let area_w = CANVAS_WIDTH - 2.0 * OUTER_PADDING;
    let area_h = CANVAS_HEIGHT - 2.0 * OUTER_PADDING;
    if components.len() == 1 {
        return vec![Rect {
            x: OUTER_PADDING,
            y: OUTER_PADDING,
            w: area_w,
            h: area_h,
        }];
    }

    let mut sizes: Vec<(f64, f64)> = Vec::with_capacity(components.len());
    for members in components {
        let n = members.len() as f64;
        let degree: usize = members
            .iter()
            .map(|&i| adjacency[i].len())
            .max()
            .unwrap_or(0);
        // More nodes and hubs want bigger cells; isolates get compact cells.
        let scale = (n.sqrt() * 78.0).max(96.0) + (degree.min(4) as f64) * 8.0;
        sizes.push((scale.min(area_w), scale.min(area_h)));
    }

    // Shelf layout.
    let gap = 18.0;
    let mut cursor_x = 0.0;
    let mut cursor_y = 0.0;
    let mut row_height = 0.0;
    let mut placed: Vec<(f64, f64)> = Vec::with_capacity(sizes.len());
    for &(w, h) in &sizes {
        if cursor_x > 0.0 && cursor_x + w > area_w {
            cursor_x = 0.0;
            cursor_y += row_height + gap;
            row_height = 0.0;
        }
        placed.push((cursor_x, cursor_y));
        cursor_x += w + gap;
        row_height = row_height.max(h);
    }
    let mut used_w = 0.0_f64;
    let mut used_h = 0.0_f64;
    for ((x, y), &(w, h)) in placed.iter().zip(sizes.iter()) {
        used_w = used_w.max(x + w);
        used_h = used_h.max(y + h);
    }
    let scale = (area_w / used_w.max(1.0))
        .min(area_h / used_h.max(1.0))
        .min(1.0);
    let offset_x = OUTER_PADDING + (area_w - used_w * scale) / 2.0;
    let offset_y = OUTER_PADDING + (area_h - used_h * scale) / 2.0;
    placed
        .iter()
        .zip(sizes.iter())
        .map(|((x, y), (w, h))| Rect {
            x: offset_x + x * scale,
            y: offset_y + y * scale,
            w: (w * scale).max(64.0),
            h: (h * scale).max(64.0),
        })
        .collect()
}

/// Relaxes one component inside a local `(w, h)` box, returning local centers.
fn layout_component(members: &[usize], adjacency: &[Vec<usize>], w: f64, h: f64) -> Vec<Point> {
    let n = members.len();
    let center = Point {
        x: w / 2.0,
        y: h / 2.0,
    };
    if n == 1 {
        return vec![center];
    }
    let local_index: HashMap<usize, usize> = members
        .iter()
        .enumerate()
        .map(|(i, &global)| (global, i))
        .collect();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for (i, &global) in members.iter().enumerate() {
        for &neighbor in &adjacency[global] {
            if let Some(&j) = local_index.get(&neighbor) {
                if i < j {
                    edges.push((i, j));
                }
            }
        }
    }

    let pad = INNER_PADDING.min(w * 0.2).min(h * 0.2);
    let avail_w = (w - 2.0 * pad).max(20.0);
    let avail_h = (h - 2.0 * pad).max(20.0);
    let radius = (avail_w.min(avail_h) * 0.32).max(8.0);
    let mut pos: Vec<Point> = (0..n)
        .map(|i| {
            let angle =
                std::f64::consts::TAU * (i as f64) / (n as f64) - std::f64::consts::FRAC_PI_2;
            let ring = if n <= 6 {
                1.0
            } else if i % 2 == 0 {
                1.0
            } else {
                0.72
            };
            Point {
                x: center.x + radius * ring * angle.cos(),
                y: center.y + radius * ring * angle.sin(),
            }
        })
        .collect();

    let iterations = match n {
        0..=20 => 150,
        21..=50 => 110,
        _ => 70,
    };
    let k = ((avail_w * avail_h) / n as f64).sqrt() * 0.78;
    let mut temperature = (avail_w.min(avail_h)) * 0.28;
    let cooling = temperature / (iterations as f64 + 1.0);

    let mut displacement: Vec<Point> = vec![Point { x: 0.0, y: 0.0 }; n];
    for _ in 0..iterations {
        for d in displacement.iter_mut() {
            d.x = 0.0;
            d.y = 0.0;
        }
        // Repulsion.
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = pos[i].x - pos[j].x;
                let dy = pos[i].y - pos[j].y;
                let dist_sq = (dx * dx + dy * dy).max(0.01);
                let dist = dist_sq.sqrt();
                let force = (k * k / dist).min(k * 8.0);
                let fx = dx / dist * force;
                let fy = dy / dist * force;
                displacement[i].x += fx;
                displacement[i].y += fy;
                displacement[j].x -= fx;
                displacement[j].y -= fy;
            }
        }
        // Attraction along edges.
        for &(a, b) in &edges {
            let dx = pos[a].x - pos[b].x;
            let dy = pos[a].y - pos[b].y;
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let force = (dist * dist / k).min(k * 8.0);
            let fx = dx / dist * force;
            let fy = dy / dist * force;
            displacement[a].x -= fx;
            displacement[a].y -= fy;
            displacement[b].x += fx;
            displacement[b].y += fy;
        }
        // Weak gravity toward the component center keeps sparse graphs compact.
        for (i, point) in pos.iter_mut().enumerate() {
            let gx = center.x - point.x;
            let gy = center.y - point.y;
            displacement[i].x += gx * 0.06;
            displacement[i].y += gy * 0.06;
        }
        for (i, point) in pos.iter_mut().enumerate() {
            let dx = displacement[i].x;
            let dy = displacement[i].y;
            let length = (dx * dx + dy * dy).sqrt().max(0.001);
            let step = length.min(temperature);
            point.x += dx / length * step;
            point.y += dy / length * step;
            point.x = point.x.clamp(pad, (w - pad).max(pad));
            point.y = point.y.clamp(pad, (h - pad).max(pad));
        }
        temperature = (temperature - cooling).max(0.35);
    }

    // The relaxation settles into a compact cloud; scale it up (uniformly,
    // preserving the shape) so the drawing uses the available space and labels
    // do not collide. Very small components are spread more aggressively.
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for point in &pos {
        min_x = min_x.min(point.x);
        max_x = max_x.max(point.x);
        min_y = min_y.min(point.y);
        max_y = max_y.max(point.y);
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let target_w = (w - 2.0 * pad).max(20.0);
    let target_h = (h - 2.0 * pad).max(20.0);
    let scale = (target_w / span_x).min(target_h / span_y).clamp(1.0, 3.0);
    let cloud_center_x = (min_x + max_x) / 2.0;
    let cloud_center_y = (min_y + max_y) / 2.0;
    for point in &mut pos {
        point.x = center.x + (point.x - cloud_center_x) * scale;
        point.y = center.y + (point.y - cloud_center_y) * scale;
        point.x = point.x.clamp(pad, (w - pad).max(pad));
        point.y = point.y.clamp(pad, (h - pad).max(pad));
    }
    pos
}

/// Assigns positions for a subset, falling back to a simple circle when the
/// layout map is missing entries (e.g. non-visualized nodes).
pub fn fallback_positions(ids: &[u64]) -> BTreeMap<u64, Point> {
    let mut out = BTreeMap::new();
    let n = ids.len().max(1) as f64;
    for (i, id) in ids.iter().enumerate() {
        let angle = std::f64::consts::TAU * (i as f64) / n - std::f64::consts::FRAC_PI_2;
        out.insert(
            *id,
            Point {
                x: CANVAS_WIDTH / 2.0 + 220.0 * angle.cos(),
                y: CANVAS_HEIGHT / 2.0 + 180.0 * angle.sin(),
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_graph_is_empty() {
        let layout = layout_graph(&[], &[]);
        assert!(layout.positions.is_empty());
        assert_eq!(layout.width, CANVAS_WIDTH);
    }

    #[test]
    fn single_node_sits_in_the_middle() {
        let layout = layout_graph(&[(7, "container")], &[]);
        let point = layout.point(7).unwrap();
        assert!((point.x - CANVAS_WIDTH / 2.0).abs() < 1.0);
        assert!((point.y - CANVAS_HEIGHT / 2.0).abs() < 1.0);
    }

    #[test]
    fn is_deterministic_and_bounded() {
        let nodes = [
            (1, "container"),
            (2, "container"),
            (3, "service"),
            (4, "service"),
        ];
        let edges = [(1, 2), (2, 3), (3, 1), (1, 4)];
        let first = layout_graph(&nodes, &edges);
        let second = layout_graph(&nodes, &edges);
        assert_eq!(first.positions, second.positions);
        for point in first.positions.values() {
            assert!(point.x > 20.0 && point.x < CANVAS_WIDTH - 20.0);
            assert!(point.y > 20.0 && point.y < CANVAS_HEIGHT - 20.0);
        }
        // The four nodes should be spread out, not collapsed on one spot.
        let points: Vec<Point> = first.positions.values().copied().collect();
        let mut min_distance = f64::MAX;
        for i in 0..points.len() {
            for j in (i + 1)..points.len() {
                let d = ((points[i].x - points[j].x).powi(2) + (points[i].y - points[j].y).powi(2))
                    .sqrt();
                min_distance = min_distance.min(d);
            }
        }
        assert!(min_distance > 30.0, "nodes collapsed: {min_distance}");
    }

    #[test]
    fn disconnected_components_are_separated() {
        let nodes = [(1, "a"), (2, "a"), (3, "b"), (4, "b"), (5, "c")];
        let edges = [(1, 2), (3, 4)];
        let layout = layout_graph(&nodes, &edges);
        let a = (layout.point(1).unwrap().x + layout.point(2).unwrap().x) / 2.0;
        let b = (layout.point(3).unwrap().x + layout.point(4).unwrap().x) / 2.0;
        assert!((a - b).abs() > 40.0, "components overlap: {a} vs {b}");
    }

    #[test]
    fn ignores_unknown_endpoints_and_self_loops() {
        let layout = layout_graph(&[(1, "a"), (2, "a")], &[(1, 1), (1, 99), (1, 2)]);
        assert!(layout.point(1).is_some());
        assert!(layout.point(2).is_some());
        assert!(layout.point(99).is_none());
    }
}
