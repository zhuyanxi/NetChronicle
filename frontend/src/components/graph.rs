//! Server-rendered node-link graph.
//!
//! The layout is computed in Rust ([`crate::graph_layout`]) and emitted as
//! inline SVG, so the first paint contains the full picture and no charting
//! library is needed. Small progressive-enhancement script in `public/app.js`
//! adds pan/zoom; every node and edge is a real link with an accessible name
//! and the pages always render a table alternative beside/below the drawing.

use std::collections::{BTreeMap, HashMap};

use topcoat::{
    Result,
    context::Cx,
    view::{View, component, view},
};

use crate::client::models::{Edge, Node};
use crate::graph_layout::{self, CANVAS_HEIGHT, CANVAS_WIDTH, MAX_LAYOUT_NODES, Point};
use crate::ui::{Icon, icon, kind_tone};
use crate::util::props::{short_key, truncate_chars};

const NODE_RADIUS: f64 = 22.0;
const EDGE_LABEL_LIMIT: usize = 30;

/// One legend entry rendered in the graph footer.
#[derive(Debug, Clone)]
pub struct LegendItem {
    pub label: String,
    pub class: &'static str,
}

impl LegendItem {
    pub fn new(label: impl Into<String>, class: &'static str) -> Self {
        Self {
            label: label.into(),
            class,
        }
    }
}

/// A node to draw. Pages build these from API [`Node`]s and can override the
/// tone (diff state, highlight), badge (depth / route position) and labels.
#[derive(Debug, Clone)]
pub struct GraphNodeInput {
    pub id: u64,
    pub kind: String,
    pub key: String,
    pub label: String,
    pub sub: String,
    pub tone: &'static str,
    pub badge: Option<String>,
    pub href: String,
    pub aria: String,
}

impl GraphNodeInput {
    pub fn from_node(node: &Node, href: impl Into<String>) -> Self {
        let tone = match kind_tone(&node.kind) {
            "container" => "container",
            "service" => "service",
            "db" => "db",
            "cache" => "cache",
            _ => "default",
        };
        Self {
            id: node.id,
            kind: node.kind.clone(),
            key: node.key.clone(),
            label: short_key(&node.key, 16),
            sub: truncate_chars(&node.kind, 14),
            tone,
            badge: None,
            href: href.into(),
            aria: format!("{} {}, open history", node.kind, node.key),
        }
    }

    pub fn with_tone(mut self, tone: &'static str) -> Self {
        self.tone = tone;
        self
    }

    pub fn with_badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    pub fn with_sub(mut self, sub: impl Into<String>) -> Self {
        self.sub = sub.into();
        self
    }

    pub fn with_aria(mut self, aria: impl Into<String>) -> Self {
        self.aria = aria.into();
        self
    }

    pub fn with_href(mut self, href: impl Into<String>) -> Self {
        self.href = href.into();
        self
    }
}

/// An edge to draw.
#[derive(Debug, Clone)]
pub struct GraphEdgeInput {
    pub id: u64,
    pub src: u64,
    pub dst: u64,
    pub rel_type: String,
    pub label: String,
    pub tone: &'static str,
    pub href: String,
    pub aria: String,
}

impl GraphEdgeInput {
    pub fn from_edge(edge: &Edge, href: impl Into<String>) -> Self {
        Self {
            id: edge.id,
            src: edge.src,
            dst: edge.dst,
            rel_type: edge.rel_type.clone(),
            label: edge.rel_type.clone(),
            tone: "default",
            href: href.into(),
            aria: format!(
                "Relation {} of type {}, open metrics",
                edge.id, edge.rel_type
            ),
        }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    pub fn with_tone(mut self, tone: &'static str) -> Self {
        self.tone = tone;
        self
    }

    pub fn with_aria(mut self, aria: impl Into<String>) -> Self {
        self.aria = aria.into();
        self
    }

    pub fn with_href(mut self, href: impl Into<String>) -> Self {
        self.href = href.into();
        self
    }
}

struct EdgeRender {
    href: String,
    aria: String,
    tone: &'static str,
    label: String,
    show_label: bool,
    is_loop: bool,
    loop_d: String,
    start: Point,
    end: Point,
    arrow: String,
    label_point: Point,
}

fn arrow_points(tip: Point, dir: Point, perp: Point) -> String {
    let base = Point {
        x: tip.x - dir.x * 10.0,
        y: tip.y - dir.y * 10.0,
    };
    format!(
        "{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}",
        tip.x,
        tip.y,
        base.x + perp.x * 4.6,
        base.y + perp.y * 4.6,
        base.x - perp.x * 4.6,
        base.y - perp.y * 4.6,
    )
}

fn build_edges(
    edges: &[&GraphEdgeInput],
    positions: &BTreeMap<u64, Point>,
    show_labels: bool,
) -> Vec<EdgeRender> {
    let mut pair_total: HashMap<(u64, u64), usize> = HashMap::new();
    for edge in edges {
        if edge.src != edge.dst
            && positions.contains_key(&edge.src)
            && positions.contains_key(&edge.dst)
        {
            let key = ordered(edge.src, edge.dst);
            *pair_total.entry(key).or_insert(0) += 1;
        }
    }
    let mut pair_seen: HashMap<(u64, u64), usize> = HashMap::new();
    let labels_on = show_labels && edges.len() <= EDGE_LABEL_LIMIT;
    let mut out = Vec::with_capacity(edges.len());

    for edge in edges {
        let (Some(src), Some(dst)) = (positions.get(&edge.src), positions.get(&edge.dst)) else {
            continue;
        };
        let label = truncate_chars(&edge.label, 26);
        if edge.src == edge.dst {
            // Self-loop drawn above the node.
            let x = src.x;
            let y = src.y;
            let loop_d = format!(
                "M{:.2},{:.2} C{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}",
                x - 10.0,
                y - 18.0,
                x - 42.0,
                y - 62.0,
                x + 42.0,
                y - 62.0,
                x + 10.0,
                y - 18.0
            );
            let tip = Point {
                x: x + 9.0,
                y: y - 16.0,
            };
            let dir = Point { x: 0.6, y: 0.8 };
            let perp = Point {
                x: -dir.y,
                y: dir.x,
            };
            out.push(EdgeRender {
                href: edge.href.clone(),
                aria: edge.aria.clone(),
                tone: edge.tone,
                label: label.clone(),
                show_label: labels_on,
                is_loop: true,
                loop_d,
                start: *src,
                end: *dst,
                arrow: arrow_points(tip, dir, perp),
                label_point: Point { x, y: y - 64.0 },
            });
            continue;
        }

        let mut dir = Point {
            x: dst.x - src.x,
            y: dst.y - src.y,
        };
        let dist = (dir.x * dir.x + dir.y * dir.y).sqrt().max(0.001);
        dir.x /= dist;
        dir.y /= dist;
        let perp = Point {
            x: -dir.y,
            y: dir.x,
        };
        let key = ordered(edge.src, edge.dst);
        let total = pair_total.get(&key).copied().unwrap_or(1);
        let seen = pair_seen.entry(key).or_insert(0);
        let index = *seen;
        *seen += 1;
        let offset = if total > 1 {
            (index as f64 - (total as f64 - 1.0) / 2.0) * 20.0
        } else {
            0.0
        };
        let start = Point {
            x: src.x + dir.x * (NODE_RADIUS + 2.0) + perp.x * offset,
            y: src.y + dir.y * (NODE_RADIUS + 2.0) + perp.y * offset,
        };
        let end = Point {
            x: dst.x - dir.x * (NODE_RADIUS + 4.0) + perp.x * offset,
            y: dst.y - dir.y * (NODE_RADIUS + 4.0) + perp.y * offset,
        };
        let arrow = arrow_points(end, dir, perp);
        let mid = Point {
            x: (start.x + end.x) / 2.0,
            y: (start.y + end.y) / 2.0,
        };
        let label_shift = 11.0 + offset.abs() * 0.25;
        let label_point = Point {
            x: mid.x
                + perp.x
                    * (offset
                        + if offset >= 0.0 {
                            label_shift
                        } else {
                            -label_shift
                        }),
            y: mid.y
                + perp.y
                    * (offset
                        + if offset >= 0.0 {
                            label_shift
                        } else {
                            -label_shift
                        }),
        };
        out.push(EdgeRender {
            href: edge.href.clone(),
            aria: edge.aria.clone(),
            tone: edge.tone,
            label,
            show_label: labels_on,
            is_loop: false,
            loop_d: String::new(),
            start,
            end,
            arrow,
            label_point,
        });
    }
    out
}

fn ordered(a: u64, b: u64) -> (u64, u64) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Renders the node-link graph, zoom controls and legend footer.
#[component]
pub async fn graph_view(
    cx: &Cx,
    nodes: &[GraphNodeInput],
    edges: &[GraphEdgeInput],
    legend: &[LegendItem],
    empty_message: &str,
    #[default(true)] show_edge_labels: bool,
    #[default("Nodes link to history; edges link to relation metrics.")] link_note: &str,
) -> Result<impl View> {
    let total_nodes = nodes.len();
    let total_edges = edges.len();
    let truncated_nodes = total_nodes > MAX_LAYOUT_NODES;
    let shown_nodes: Vec<&GraphNodeInput> = nodes.iter().take(MAX_LAYOUT_NODES).collect();
    let shown_ids: std::collections::HashSet<u64> =
        shown_nodes.iter().map(|node| node.id).collect();
    let shown_edges: Vec<&GraphEdgeInput> = edges
        .iter()
        .filter(|edge| shown_ids.contains(&edge.src) && shown_ids.contains(&edge.dst))
        .collect();

    let node_pairs: Vec<(u64, &str)> = shown_nodes
        .iter()
        .map(|node| (node.id, node.kind.as_str()))
        .collect();
    let edge_pairs: Vec<(u64, u64)> = shown_edges
        .iter()
        .map(|edge| (edge.src, edge.dst))
        .collect();
    let layout = graph_layout::layout_graph(&node_pairs, &edge_pairs);
    let edge_renders = build_edges(&shown_edges, &layout.positions, show_edge_labels);
    let show_sublabels = shown_nodes.len() <= 24;
    let empty = shown_nodes.is_empty();
    let effective_empty = if empty_message.is_empty() {
        "No nodes to draw."
    } else {
        empty_message
    };
    let aria_label = format!(
        "Node-link diagram with {} nodes and {} edges. A table with the same elements follows.",
        shown_nodes.len(),
        shown_edges.len()
    );
    let view_box = format!("0 0 {CANVAS_WIDTH} {CANVAS_HEIGHT}");
    let count_note = if truncated_nodes {
        format!(
            "Showing the first {} of {} nodes and {} of {} edges · the drawing is capped at {} nodes; tables list everything",
            shown_nodes.len(),
            total_nodes,
            shown_edges.len(),
            total_edges,
            MAX_LAYOUT_NODES
        )
    } else {
        format!(
            "{} node(s) · {} edge(s)",
            shown_nodes.len(),
            shown_edges.len()
        )
    };

    Ok(view! {
        <div class="graph-panel">
            <div class="graph-toolbar">
                <div class="graph-toolbar-left">
                    <span class="badge badge-neutral">(shown_nodes.len())" nodes"</span>
                    <span class="badge badge-neutral">(shown_edges.len())" edges"</span>
                </div>
                <div class="graph-legend" aria-label="Legend">
                    for item in legend {
                        <span class="legend-item">
                            <span class=(item.class) aria-hidden="true"></span>
                            (item.label.as_str())
                        </span>
                    }
                </div>
            </div>

            if empty {
                <div class="graph-empty">
                    <div class="stack-sm">
                        <span class="empty-icon">(icon(Icon::Graph))</span>
                        <span>(effective_empty)</span>
                    </div>
                </div>
            } else {
                <div class="graph-canvas" data-graph="true">
                    <svg
                        class="graph-svg"
                        viewBox=(view_box.as_str())
                        role="group"
                        aria-label=(aria_label.as_str())
                    >
                        for edge in &edge_renders {
                            <a
                                class=(format!("graph-edge edge-tone-{}", edge.tone))
                                href=(edge.href.as_str())
                                aria-label=(edge.aria.as_str())
                            >
                                <title>(edge.aria.as_str())</title>
                                if edge.is_loop {
                                    <path class="edge-hit" d=(edge.loop_d.as_str())></path>
                                    <path class="edge-line" d=(edge.loop_d.as_str())></path>
                                } else {
                                    <line
                                        class="edge-hit"
                                        x1=(edge.start.x)
                                        y1=(edge.start.y)
                                        x2=(edge.end.x)
                                        y2=(edge.end.y)
                                    ></line>
                                    <line
                                        class="edge-line"
                                        x1=(edge.start.x)
                                        y1=(edge.start.y)
                                        x2=(edge.end.x)
                                        y2=(edge.end.y)
                                    ></line>
                                }
                                <polygon class="edge-arrow" points=(edge.arrow.as_str())></polygon>
                                if edge.show_label {
                                    <text
                                        class="edge-label"
                                        x=(edge.label_point.x)
                                        y=(edge.label_point.y)
                                    >(edge.label.as_str())</text>
                                }
                            </a>
                        }
                        for node in &shown_nodes {
                            if let Some(point) = layout.positions.get(&node.id) {
                                let node_class = format!("graph-node node-tone-{}", node.tone);
                                let label_y = (point.y + 37.0).min(CANVAS_HEIGHT - 28.0);
                                let sub_y = (point.y + 49.0).min(CANVAS_HEIGHT - 14.0);
                                <a
                                    class=(node_class)
                                    href=(node.href.as_str())
                                    aria-label=(node.aria.as_str())
                                >
                                    <title>(node.aria.as_str())</title>
                                    <circle class="node-halo" cx=(point.x) cy=(point.y) r="27"></circle>
                                    <circle class="node-shape" cx=(point.x) cy=(point.y) r="22"></circle>
                                    if let Some(badge) = node.badge.as_deref() {
                                        <circle
                                            class="node-badge"
                                            cx=(point.x + 16.0)
                                            cy=(point.y - 16.0)
                                            r="9.5"
                                        ></circle>
                                        <text
                                            class="node-badge-text"
                                            x=(point.x + 16.0)
                                            y=(point.y - 16.0)
                                        >(badge)</text>
                                    }
                                    <text class="node-label" x=(point.x) y=(label_y)>(node.label.as_str())</text>
                                    if show_sublabels {
                                        <text class="node-sub" x=(point.x) y=(sub_y)>(node.sub.as_str())</text>
                                    }
                                </a>
                            }
                        }
                    </svg>
                    <div class="graph-controls" role="group" aria-label="Graph zoom controls">
                        <button
                            type="button"
                            class="icon-button"
                            data-graph-zoom="in"
                            aria-label="Zoom in"
                            title="Zoom in"
                        >
                            (icon(Icon::ZoomIn))
                        </button>
                        <button
                            type="button"
                            class="icon-button"
                            data-graph-zoom="out"
                            aria-label="Zoom out"
                            title="Zoom out"
                        >
                            (icon(Icon::ZoomOut))
                        </button>
                        <button
                            type="button"
                            class="icon-button"
                            data-graph-zoom="reset"
                            aria-label="Reset zoom and pan"
                            title="Reset zoom and pan"
                        >
                            (icon(Icon::Fit))
                        </button>
                    </div>
                    <span class="graph-hint hide-sm" aria-hidden="true">
                        "Drag to pan · Ctrl/⌘ + scroll to zoom"
                    </span>
                </div>
            }

            <div class="graph-footer">
                <span class="table-note">(count_note.as_str())</span>
                <span class="table-note">(link_note)</span>
            </div>
        </div>
    })
}
