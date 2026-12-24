//! Navigation model, page metadata and inline SVG icons.
//!
//! Icons are tiny hand-written 24×24 stroke SVGs rendered as trusted inline
//! markup; there is no icon font or network request, and they inherit
//! `currentColor` in both themes.

use topcoat::view::Unescaped;

/// Top-level navigation sections of the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Overview,
    Graph,
    Changes,
    Analysis,
    Traverse,
    Path,
    History,
    Metrics,
    Write,
    Jobs,
    Api,
}

/// Sidebar navigation groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavGroup {
    Observe,
    Query,
    Operate,
}

impl NavGroup {
    pub const ALL: [NavGroup; 3] = [NavGroup::Observe, NavGroup::Query, NavGroup::Operate];

    pub const fn label(self) -> &'static str {
        match self {
            NavGroup::Observe => "Observe",
            NavGroup::Query => "Query",
            NavGroup::Operate => "Operate",
        }
    }

    pub const fn sections(self) -> &'static [Section] {
        match self {
            NavGroup::Observe => &[
                Section::Overview,
                Section::Graph,
                Section::Changes,
                Section::Analysis,
            ],
            NavGroup::Query => &[
                Section::Traverse,
                Section::Path,
                Section::History,
                Section::Metrics,
            ],
            NavGroup::Operate => &[Section::Write, Section::Jobs, Section::Api],
        }
    }
}

impl Section {
    pub const ALL: [Section; 11] = [
        Section::Overview,
        Section::Graph,
        Section::Changes,
        Section::Analysis,
        Section::Traverse,
        Section::Path,
        Section::History,
        Section::Metrics,
        Section::Write,
        Section::Jobs,
        Section::Api,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Section::Overview => "Overview",
            Section::Graph => "Graph explorer",
            Section::Changes => "Change feed",
            Section::Analysis => "Release comparison",
            Section::Traverse => "Traverse",
            Section::Path => "Path finder",
            Section::History => "Entity history",
            Section::Metrics => "Relation metrics",
            Section::Write => "Write studio",
            Section::Jobs => "Jobs & workers",
            Section::Api => "API reference",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Section::Overview => "Overview",
            Section::Graph => "Graph",
            Section::Changes => "Changes",
            Section::Analysis => "Compare",
            Section::Traverse => "Traverse",
            Section::Path => "Path",
            Section::History => "History",
            Section::Metrics => "Metrics",
            Section::Write => "Write",
            Section::Jobs => "Jobs",
            Section::Api => "API",
        }
    }

    pub const fn path(self) -> &'static str {
        match self {
            Section::Overview => "/",
            Section::Graph => "/graph",
            Section::Changes => "/changes",
            Section::Analysis => "/analysis",
            Section::Traverse => "/traverse",
            Section::Path => "/path",
            Section::History => "/history",
            Section::Metrics => "/metrics",
            Section::Write => "/write",
            Section::Jobs => "/jobs",
            Section::Api => "/api",
        }
    }

    pub const fn icon_name(self) -> Icon {
        match self {
            Section::Overview => Icon::Overview,
            Section::Graph => Icon::Graph,
            Section::Changes => Icon::Activity,
            Section::Analysis => Icon::Layers,
            Section::Traverse => Icon::Route,
            Section::Path => Icon::Flag,
            Section::History => Icon::Clock,
            Section::Metrics => Icon::Chart,
            Section::Write => Icon::Pen,
            Section::Jobs => Icon::Cpu,
            Section::Api => Icon::Book,
        }
    }
}

/// Per-page route context: drives the sidebar active state, top-bar crumb and
/// page heading. Attached with `#[page(with(PageMeta::new(...)))]`.
#[derive(Debug, Clone, Copy)]
pub struct PageMeta {
    pub section: Section,
    pub title: &'static str,
    pub tagline: &'static str,
}

impl PageMeta {
    pub const fn new(section: Section, title: &'static str, tagline: &'static str) -> Self {
        Self {
            section,
            title,
            tagline,
        }
    }

    pub const fn overview() -> Self {
        Self::new(
            Section::Overview,
            "Operations overview",
            "Live health, storage counters and the demo timeline for this NetChronicle engine.",
        )
    }

    pub const fn graph() -> Self {
        Self::new(
            Section::Graph,
            "Graph explorer",
            "Read the topology as it existed at one instant (AS OF), during a window (DURING), or between two instants (DIFF).",
        )
    }

    pub const fn changes() -> Self {
        Self::new(
            Section::Changes,
            "Change feed",
            "Incremental commit log for keeping a live view in sync. The feed is an in-memory ring and resets when the backend restarts.",
        )
    }

    pub const fn analysis() -> Self {
        Self::new(
            Section::Analysis,
            "Release comparison",
            "Compare two sealed load-test runs and review what changed between them.",
        )
    }

    pub const fn analysis_import() -> Self {
        Self::new(
            Section::Analysis,
            "Import a load-test run",
            "Seal a k6 summary and its Prometheus service-graph exports as one immutable run.",
        )
    }

    pub const fn analysis_report() -> Self {
        Self::new(
            Section::Analysis,
            "Comparison report",
            "Observations and leads from two sealed runs. Nothing here proves a cause.",
        )
    }

    pub const fn traverse() -> Self {
        Self::new(
            Section::Traverse,
            "Traverse",
            "Breadth-first walk over the graph as it was, optionally following only edges whose metrics pass a predicate.",
        )
    }

    pub const fn path() -> Self {
        Self::new(
            Section::Path,
            "Path finder",
            "Find the cheapest route between two entities by hop count, or by an aggregated edge metric under a time constraint.",
        )
    }

    pub const fn history() -> Self {
        Self::new(
            Section::History,
            "Entity history",
            "Resolved version intervals for one entity, including disappearance markers and property changes.",
        )
    }

    pub const fn metrics() -> Self {
        Self::new(
            Section::Metrics,
            "Relation metrics",
            "Read, aggregate and downsample the columnar metric series attached to a relation.",
        )
    }

    pub const fn write() -> Self {
        Self::new(
            Section::Write,
            "Write studio",
            "Send entities, relations and metric batches through the public write API, or seed the canonical demo scenario.",
        )
    }

    pub const fn jobs() -> Self {
        Self::new(
            Section::Jobs,
            "Jobs & workers",
            "Inspect the four scheduled jobs, trigger manual runs and review execution history.",
        )
    }

    pub const fn api() -> Self {
        Self::new(
            Section::Api,
            "API reference",
            "The HTTP surface this console consumes, with links to the backend's Swagger UI, OpenAPI document and capabilities.",
        )
    }
}

/// Inline SVG icon set (24×24 viewBox, stroke = currentColor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Overview,
    Graph,
    Activity,
    Route,
    Flag,
    Clock,
    Chart,
    Pen,
    Cpu,
    Book,
    Menu,
    Close,
    Sun,
    Moon,
    Monitor,
    Check,
    ArrowRight,
    External,
    Refresh,
    Play,
    Alert,
    Info,
    Copy,
    ZoomIn,
    ZoomOut,
    Fit,
    ChevronRight,
    ChevronDown,
    Database,
    Layers,
    Search,
    Link,
    Spark,
    Terminal,
}

fn paths(icon: Icon) -> &'static str {
    match icon {
        Icon::Overview => {
            r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>"#
        }
        Icon::Graph => {
            r#"<circle cx="18" cy="5" r="3"/><circle cx="6" cy="12" r="3"/><circle cx="18" cy="19" r="3"/><path d="M8.59 13.51l6.83 3.98M15.41 6.51l-6.82 3.98"/>"#
        }
        Icon::Activity => r#"<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>"#,
        Icon::Route => {
            r#"<circle cx="6" cy="19" r="2.5"/><circle cx="18" cy="5" r="2.5"/><path d="M8.4 17.6l7.2-11.2"/>"#
        }
        Icon::Flag => r#"<path d="M5 21V4"/><path d="M5 4h11l-1.8 4L16 12H5"/>"#,
        Icon::Clock => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.5 2"/>"#,
        Icon::Chart => r#"<path d="M3 3v18h18"/><path d="M7 15l4-5 3 3 5-7"/>"#,
        Icon::Pen => {
            r#"<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/>"#
        }
        Icon::Cpu => {
            r#"<rect x="6" y="6" width="12" height="12" rx="2"/><rect x="10" y="10" width="4" height="4"/><path d="M9 2v2M15 2v2M9 20v2M15 20v2M2 9h2M2 15h2M20 9h2M20 15h2"/>"#
        }
        Icon::Book => {
            r#"<path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z"/>"#
        }
        Icon::Menu => r#"<path d="M4 6h16M4 12h16M4 18h16"/>"#,
        Icon::Close => r#"<path d="M6 6l12 12M18 6L6 18"/>"#,
        Icon::Sun => {
            r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41"/>"#
        }
        Icon::Moon => r#"<path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/>"#,
        Icon::Monitor => {
            r#"<rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/>"#
        }
        Icon::Check => r#"<path d="M20 6L9 17l-5-5"/>"#,
        Icon::ArrowRight => r#"<path d="M5 12h14M13 6l6 6-6 6"/>"#,
        Icon::External => {
            r#"<path d="M15 3h6v6M10 14L21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>"#
        }
        Icon::Refresh => r#"<path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/>"#,
        Icon::Play => r#"<polygon points="7 4 20 12 7 20 7 4" fill="currentColor" stroke="none"/>"#,
        Icon::Alert => {
            r#"<path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><path d="M12 9v4M12 17h.01"/>"#
        }
        Icon::Info => r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4M12 8h.01"/>"#,
        Icon::Copy => {
            r#"<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>"#
        }
        Icon::ZoomIn => {
            r#"<circle cx="11" cy="11" r="8"/><path d="M21 21l-4.3-4.3M11 8v6M8 11h6"/>"#
        }
        Icon::ZoomOut => r#"<circle cx="11" cy="11" r="8"/><path d="M21 21l-4.3-4.3M8 11h6"/>"#,
        Icon::Fit => {
            r#"<path d="M8 3H5a2 2 0 0 0-2 2v3M21 8V5a2 2 0 0 0-2-2h-3M3 16v3a2 2 0 0 0 2 2h3M16 21h3a2 2 0 0 0 2-2v-3"/>"#
        }
        Icon::ChevronRight => r#"<path d="M9 6l6 6-6 6"/>"#,
        Icon::ChevronDown => r#"<path d="M6 9l6 6 6-6"/>"#,
        Icon::Database => {
            r#"<ellipse cx="12" cy="5" rx="9" ry="3"/><path d="M3 5v14c0 1.66 4.03 3 9 3s9-1.34 9-3V5"/><path d="M3 12c0 1.66 4.03 3 9 3s9-1.34 9-3"/>"#
        }
        Icon::Layers => {
            r#"<path d="M12 2 2 7l10 5 10-5-10-5z"/><path d="M2 17l10 5 10-5M2 12l10 5 10-5"/>"#
        }
        Icon::Search => r#"<circle cx="11" cy="11" r="8"/><path d="M21 21l-4.3-4.3"/>"#,
        Icon::Link => {
            r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>"#
        }
        Icon::Spark => {
            r#"<path d="M12 3l1.9 5.6L19.5 10l-5.6 1.9L12 17.5l-1.9-5.6L4.5 10l5.6-1.4z"/><path d="M19 16l.7 2 2 .7-2 .7-.7 2-.7-2-2-.7 2-.7z"/>"#
        }
        Icon::Terminal => r#"<path d="M4 17l6-6-6-6"/><path d="M12 19h8"/>"#,
    }
}

/// Renders a decorative inline SVG icon (hidden from assistive technology).
pub fn icon(icon: Icon) -> Unescaped<String> {
    Unescaped::new_unchecked(format!(
        r#"<svg class="icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">{}</svg>"#,
        paths(icon)
    ))
}

/// Maps an entity kind to a graph node / badge tone.
pub fn kind_tone(kind: &str) -> &'static str {
    let lower = kind.to_ascii_lowercase();
    if lower.contains("container") || lower.contains("pod") || lower.contains("workload") {
        "container"
    } else if lower.contains("service") || lower.contains("gateway") || lower.contains("api") {
        "service"
    } else if lower.contains("db") || lower.contains("database") || lower.contains("postgres") {
        "db"
    } else if lower.contains("cache") || lower.contains("redis") {
        "cache"
    } else {
        "default"
    }
}

/// CSS class for a kind badge.
pub fn kind_badge_class(kind: &str) -> String {
    match kind_tone(kind) {
        "container" => "badge badge-kind badge-kind-container".to_string(),
        "service" => "badge badge-kind badge-kind-service".to_string(),
        "db" => "badge badge-kind badge-kind-db".to_string(),
        "cache" => "badge badge-kind badge-kind-cache".to_string(),
        _ => "badge badge-kind".to_string(),
    }
}

/// Tone for job / health statuses.
pub fn status_tone(status: &str) -> &'static str {
    match status {
        "ok" | "succeeded" | "success" | "healthy" => "ok",
        "degraded" | "queued" | "running" | "claimed" | "pending" | "retrying" => "warn",
        "failed" | "error" | "unreachable" => "err",
        _ => "neutral",
    }
}
