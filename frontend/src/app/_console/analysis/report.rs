//! `/analysis/report` — one comparison report with evidence drill-down.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, content::Form, error::see_other, page, query_params},
    view::{View, component, view},
};

use super::{non_empty, number, percent, query_string, report_href, scope_href};
use crate::client::ConsoleState;
use crate::client::analysis::{
    App, Delta, EvidenceRef, Impact, MetricDelta, MetricValue, Report, RunRef, Subject,
};
use crate::components::graph::{GraphEdgeInput, GraphNodeInput, LegendItem, graph_view};
use crate::components::{backend_error, error_status, page_header};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::time::format_ts;

const PAGE_ROWS: usize = 25;
const MAX_FINDINGS: usize = 20;
const MAX_EVIDENCE_ROWS: usize = 100;
const MAX_NOTES: usize = 50;

#[query_params(error = bad_request)]
struct ReportQuery {
    workspace: String,
    app: String,
    id: String,
    service: Option<String>,
    metrics: Option<usize>,
    changes: Option<usize>,
}

/// Codes are plain English in snake case.
fn words(code: &str) -> String {
    let text = code.replace('_', " ").replace("cpu", "CPU");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

fn metric_name(metric: &str) -> &str {
    match metric {
        "latency_p99" => "P99 latency",
        "error_rate" => "Error rate",
        "request_rate" => "Request rate",
        other => other,
    }
}

fn metric_value(metric: &str, side: Option<&MetricValue>) -> String {
    match (side, side.and_then(|side| side.value)) {
        (None, _) => "no data".into(),
        (_, None) => "unknown".into(),
        (_, Some(value)) => match metric {
            "latency_p99" => format!("{value:.2} ms"),
            "error_rate" => format!("{:.3}%", value * 100.0),
            _ => format!("{value:.1} rps"),
        },
    }
}

fn metric_delta(row: &MetricDelta) -> String {
    let Some(absolute) = row.absolute else {
        return "n/a".into();
    };
    let absolute = match row.metric.as_str() {
        "latency_p99" => format!("{absolute:+.2} ms"),
        "error_rate" => format!("{:+.3} pp", absolute * 100.0),
        _ => format!("{absolute:+.1} rps"),
    };
    match row.relative {
        Some(relative) => format!("{absolute} ({:+.1}%)", relative * 100.0),
        None => format!("{absolute} (relative n/a)"),
    }
}

fn signal_badge(signal: &str) -> (&'static str, &'static str) {
    match signal {
        "regressed" => ("badge badge-err", "Regressed"),
        "improved" => ("badge badge-ok", "Improved"),
        "increased" => ("badge badge-info", "Increased"),
        "decreased" => ("badge badge-info", "Decreased"),
        "within_threshold" => ("badge badge-neutral", "Within threshold"),
        _ => ("badge badge-warn", "Not evaluated"),
    }
}

fn signal_order(signal: &str) -> u8 {
    match signal {
        "regressed" => 0,
        "increased" | "decreased" => 1,
        "improved" => 2,
        "within_threshold" => 4,
        _ => 3,
    }
}

fn change_badge(change: &str) -> (&'static str, &'static str) {
    match change {
        "added" => ("badge badge-lime", "Added"),
        "removed" => ("badge badge-coral", "Removed"),
        "changed" => ("badge badge-gold", "Changed"),
        _ => ("badge badge-warn", "Undetermined"),
    }
}

fn impact_badge(status: &str) -> (&'static str, &'static str) {
    match status {
        "also_degraded" => ("badge badge-err", "Also degraded"),
        "no_degradation_observed" => ("badge badge-neutral", "Reachable, within threshold"),
        _ => ("badge badge-warn", "Reachable, not evaluated"),
    }
}

fn change_detail(delta: &Delta) -> String {
    if let Some(reason) = &delta.unknown_reason {
        return words(reason);
    }
    let value = |value: &Option<String>| value.clone().unwrap_or_else(|| "none".into());
    delta
        .fields
        .iter()
        .map(|field| {
            format!(
                "{}: {} → {}",
                field.field,
                value(&field.before),
                value(&field.after)
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Rows of one page, with the numbers its pager needs.
struct Paged<'a, T> {
    rows: Vec<&'a T>,
    range: String,
    previous: Option<String>,
    next: Option<String>,
}

fn paged<'a, T>(
    rows: Vec<&'a T>,
    page: Option<usize>,
    href: impl Fn(usize) -> String,
) -> Paged<'a, T> {
    let total = rows.len();
    let last = total.saturating_sub(1) / PAGE_ROWS + 1;
    let page = page.unwrap_or(1).clamp(1, last);
    let start = (page - 1) * PAGE_ROWS;
    let rows: Vec<&T> = rows.into_iter().skip(start).take(PAGE_ROWS).collect();
    Paged {
        range: if total == 0 {
            "0 rows".into()
        } else {
            format!("{}–{} of {total}", start + 1, start + rows.len())
        },
        previous: (page > 1).then(|| href(page - 1)),
        next: (page < last).then(|| href(page + 1)),
        rows,
    }
}

/// Builds links that keep the report and jump to one of its sections.
struct Links {
    scope: App,
    id: String,
}

impl Links {
    fn service(&self, name: &str) -> String {
        report_href(&self.scope, &self.id, &[("service", name)]) + "#evidence"
    }

    fn page(&self, key: &str, page: usize, service: Option<&str>) -> String {
        let page = page.to_string();
        let mut extra = vec![(key, page.as_str())];
        if let Some(service) = service {
            extra.push(("service", service));
        }
        report_href(&self.scope, &self.id, &extra) + "#" + key
    }

    fn export(&self, format: &str) -> String {
        let query = query_string(&[
            ("workspace", self.scope.workspace.as_str()),
            ("app", self.scope.app.as_str()),
            ("id", self.id.as_str()),
            ("format", format),
        ]);
        format!("/analysis/export?{query}")
    }
}

/// Everything the report says about one service.
struct Evidence<'a> {
    metrics: Vec<&'a MetricDelta>,
    changes: Vec<&'a Delta>,
    callers: Vec<String>,
    callees: Vec<String>,
}

fn evidence<'a>(report: &'a Report, name: &str) -> Evidence<'a> {
    let changes: Vec<&Delta> = (report.topology.services.iter())
        .chain(&report.topology.edges)
        .filter(|delta| delta.subject.touches(name))
        .collect();
    let mut metrics: Vec<&MetricDelta> = (report.metrics.iter())
        .filter(|row| row.subject.touches(name))
        .collect();
    metrics.sort_by_key(|row| signal_order(&row.signal));
    let mut callers = BTreeSet::new();
    let mut callees = BTreeSet::new();
    let subjects = (metrics.iter().map(|row| &row.subject))
        .chain(changes.iter().map(|delta| &delta.subject))
        .chain(report.impact.upstream.iter().map(|item| &item.via));
    for subject in subjects {
        if let Subject::Edge { src, dst, .. } = subject {
            if dst == name {
                callers.insert(src.clone());
            }
            if src == name {
                callees.insert(dst.clone());
            }
        }
    }
    Evidence {
        metrics,
        changes,
        callers: callers.into_iter().collect(),
        callees: callees.into_iter().collect(),
    }
}

fn impact_graph(impact: &Impact, links: &Links) -> (Vec<GraphNodeInput>, Vec<GraphEdgeInput>) {
    let mut ids: BTreeMap<&str, u64> = BTreeMap::new();
    let mut nodes = Vec::new();
    let services = (impact
        .roots
        .iter()
        .map(|root| (root, "start", "Degraded root")))
    .chain(impact.upstream.iter().map(|item| {
        let (tone, state) = match item.status.as_str() {
            "also_degraded" => ("removed", "Also degraded"),
            "no_degradation_observed" => ("service", "Within threshold"),
            _ => ("default", "Not evaluated"),
        };
        (&item.service, tone, state)
    }));
    for (service, tone, state) in services {
        let id = ids.len() as u64 + 1;
        ids.insert(service, id);
        nodes.push(GraphNodeInput {
            id,
            kind: "service".into(),
            key: service.clone(),
            label: crate::util::props::short_key(service, 16),
            sub: state.to_string(),
            tone,
            badge: None,
            href: links.service(service),
            aria: format!("{service}, {state}, open evidence"),
        });
    }
    let edges = impact
        .upstream
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let Subject::Edge { src, dst, rel } = &item.via else {
                return None;
            };
            Some(GraphEdgeInput {
                id: index as u64 + 1,
                src: *ids.get(src.as_str())?,
                dst: *ids.get(dst.as_str())?,
                rel_type: rel.clone(),
                label: rel.clone(),
                tone: if item.via_observed {
                    "default"
                } else {
                    "muted"
                },
                href: links.service(src),
                aria: format!("{}, open evidence of the caller", item.via.label()),
            })
        })
        .collect();
    (nodes, edges)
}

fn conditions(report: &Report) -> Vec<(String, String, String)> {
    let (a, b) = (&report.baseline.header, &report.candidate.header);
    let seconds = |window: &crate::client::analysis::Window| {
        format!("{} s", (window.to_us - window.from_us) as f64 / 1e6)
    };
    let mut rows = vec![
        (
            "Run".to_string(),
            format!("{}@{}", a.run_id, a.revision),
            format!("{}@{}", b.run_id, b.revision),
        ),
        ("Version".into(), a.version.clone(), b.version.clone()),
        (
            "Scenario".into(),
            a.scenario.id.clone(),
            b.scenario.id.clone(),
        ),
        (
            "Target CCU".into(),
            number(a.load.target_ccu),
            number(b.load.target_ccu),
        ),
        (
            "Actual CCU".into(),
            number(a.load.actual_ccu),
            number(b.load.actual_ccu),
        ),
        (
            "Throughput (rps)".into(),
            number(a.load.throughput_rps),
            number(b.load.throughput_rps),
        ),
        (
            "Window start (UTC)".into(),
            format_ts(a.window.from_us),
            format_ts(b.window.from_us),
        ),
        (
            "Window length".into(),
            seconds(&a.window),
            seconds(&b.window),
        ),
        (
            "Topology coverage".into(),
            percent(a.coverage.topology),
            percent(b.coverage.topology),
        ),
        (
            "Metric coverage".into(),
            percent(a.coverage.metrics),
            percent(b.coverage.metrics),
        ),
    ];
    let keys: BTreeSet<&String> = a.environment.keys().chain(b.environment.keys()).collect();
    for key in keys {
        let value = |environment: &BTreeMap<String, String>| {
            environment
                .get(key)
                .cloned()
                .unwrap_or_else(|| "unknown".into())
        };
        rows.push((
            format!("Environment: {key}"),
            value(&a.environment),
            value(&b.environment),
        ));
    }
    rows
}

#[component]
async fn metric_table(
    cx: &Cx,
    rows: &[&MetricDelta],
    links: &Links,
    label: &str,
    caption: &str,
    #[default] detailed: bool,
) -> Result<impl View> {
    let samples = |side: &Option<MetricValue>| {
        side.as_ref()
            .and_then(|side| side.samples)
            .map_or("unknown".to_string(), |samples| samples.to_string())
    };
    let source = |row: &MetricDelta| {
        let mut sources: Vec<&str> = [&row.baseline, &row.candidate]
            .into_iter()
            .flatten()
            .map(|side| side.source.as_str())
            .collect();
        sources.dedup();
        sources.join(", ")
    };
    Ok(view! {
        <div class="table-region" role="region" aria-label=(label) tabindex="0">
            <table class="data-table">
                <caption>(caption)</caption>
                <thead>
                    <tr>
                        <th scope="col">"Subject"</th>
                        <th scope="col">"Metric"</th>
                        <th scope="col">"Baseline"</th>
                        <th scope="col">"Candidate"</th>
                        <th scope="col">"Difference"</th>
                        <th scope="col">"Verdict"</th>
                        if detailed {
                            <th scope="col">"Samples"</th>
                            <th scope="col">"Source"</th>
                        }
                    </tr>
                </thead>
                <tbody>
                    for row in rows {
                        let (class, verdict) = signal_badge(&row.signal);
                        let issues = row.issues.iter().map(|issue| words(issue)).collect::<Vec<_>>().join("; ");
                        <tr>
                            <th scope="row"><a href=(links.service(row.subject.focus()))>(row.subject.label())</a></th>
                            <td class="nowrap">(metric_name(&row.metric))</td>
                            <td class="num">(metric_value(&row.metric, row.baseline.as_ref()))</td>
                            <td class="num">(metric_value(&row.metric, row.candidate.as_ref()))</td>
                            <td class="num">(metric_delta(row))</td>
                            <td>
                                <span class=(class)>(verdict)</span>
                                if !issues.is_empty() {
                                    " "<span class="subtle xsmall">(issues.as_str())</span>
                                }
                            </td>
                            if detailed {
                                <td class="num">(format!("{} / {}", samples(&row.baseline), samples(&row.candidate)))</td>
                                <td class="mono">(source(row))</td>
                            }
                        </tr>
                    }
                </tbody>
            </table>
        </div>
    })
}

#[component]
async fn change_table(cx: &Cx, rows: &[&Delta], links: &Links, label: &str) -> Result<impl View> {
    Ok(view! {
        <div class="table-region" role="region" aria-label=(label) tabindex="0">
            <table class="data-table compact">
                <caption>"Undetermined means seen in one run only, without proof that it was absent from the other"</caption>
                <thead>
                    <tr>
                        <th scope="col">"Subject"</th>
                        <th scope="col">"Change"</th>
                        <th scope="col">"Detail"</th>
                    </tr>
                </thead>
                <tbody>
                    for delta in rows {
                        let (class, change) = change_badge(&delta.change);
                        <tr>
                            <th scope="row"><a href=(links.service(delta.subject.focus()))>(delta.subject.label())</a></th>
                            <td><span class=(class)>(change)</span></td>
                            <td>(change_detail(delta))</td>
                        </tr>
                    }
                </tbody>
            </table>
        </div>
    })
}

#[component]
async fn pager(
    cx: &Cx,
    label: &str,
    range: &str,
    previous: &Option<String>,
    next: &Option<String>,
) -> Result<impl View> {
    Ok(view! {
        <div class="row wrap between pager" role="navigation" aria-label=(label)>
            <span class="subtle xsmall">(range)</span>
            <div class="row wrap">
                if let Some(href) = previous {
                    <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Previous page"</a>
                }
                if let Some(href) = next {
                    <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next page"(icon(Icon::ArrowRight))</a>
                }
            </div>
        </div>
    })
}

#[component]
async fn evidence_links(cx: &Cx, items: &[EvidenceRef], links: &Links) -> Result<impl View> {
    Ok(view! {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                "; "
            }
            <a href=(links.service(item.subject.focus()))>
                (item.subject.label())
                if let Some(metric) = &item.metric {
                    " · "(metric_name(metric))
                }
            </a>
        }
    })
}

#[component]
async fn service_links(cx: &Cx, names: &[String], links: &Links) -> Result<impl View> {
    Ok(view! {
        if names.is_empty() {
            <span class="subtle">"none in this report"</span>
        } else {
            <span class="chip-row">
                for name in names {
                    <a class="chip" href=(links.service(name))>(name.as_str())</a>
                }
            </span>
        }
    })
}

#[component]
async fn report_screen(
    cx: &Cx,
    report: &Report,
    digest: &str,
    links: &Links,
    service: Option<&str>,
    metrics_page: Option<usize>,
    changes_page: Option<usize>,
) -> Result<impl View> {
    let (verdict_class, verdict_icon, verdict) = match report.outcome.as_str() {
        "regression_detected" => ("alert alert-error", Icon::Alert, "Regression detected"),
        "no_regression_detected" => (
            "alert alert-ok",
            Icon::Check,
            "No regression rule fired on the evaluated metrics",
        ),
        "not_comparable" => (
            "alert alert-warn",
            Icon::Alert,
            "The runs are not comparable, so there is no verdict",
        ),
        _ => (
            "alert alert-warn",
            Icon::Alert,
            "Insufficient evidence for a verdict",
        ),
    };
    let comparability = &report.comparability;
    let comparability_class = if comparability.status == "comparable" {
        "badge badge-ok"
    } else {
        "badge badge-warn"
    };
    let mut metrics: Vec<&MetricDelta> = report.metrics.iter().collect();
    metrics.sort_by_key(|row| signal_order(&row.signal));
    let metrics = paged(metrics, metrics_page, |page| {
        links.page("metrics", page, service)
    });
    let changes = (report.topology.services.iter())
        .chain(&report.topology.edges)
        .collect();
    let changes = paged(changes, changes_page, |page| {
        links.page("changes", page, service)
    });
    let focus = service.map(|name| (name, evidence(report, name)));
    let (nodes, edges) = impact_graph(&report.impact, links);
    let legend = [
        LegendItem::new("degraded root", "legend-swatch start"),
        LegendItem::new("also degraded", "legend-swatch removed"),
        LegendItem::new("within threshold", "legend-swatch service"),
        LegendItem::new("not evaluated", "legend-swatch other"),
    ];
    let sides = [
        ("Baseline", &report.baseline),
        ("Candidate", &report.candidate),
    ];

    Ok(view! {
        page_header(
            meta: PageMeta::analysis_report(),
            <a class="btn btn-ghost" href=(scope_href(&links.scope, &[]))>"All runs"</a>
            <a class="btn" href=(links.export("json"))>"Export JSON"</a>
            <a class="btn btn-primary" href=(links.export("markdown"))>"Export Markdown"</a>
        )

        <div class="stack">
            <div class=(verdict_class) role="status">
                (icon(verdict_icon))
                <div class="alert-body">
                    <p class="alert-title">(verdict)</p>
                    <p>(format!("{} {} → {}", report.app, report.baseline.header.version, report.candidate.header.version))</p>
                </div>
            </div>
            if report.not_evaluated > 0 {
                <div class="alert alert-warn" role="note">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">(report.not_evaluated)" latency or error comparisons have no verdict"</p>
                        <p>"Not evaluated does not mean passed. The metric table names the reason for each."</p>
                    </div>
                </div>
            }
            if report.impact.truncated {
                <div class="alert alert-warn" role="note">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"The impact list is truncated"</p>
                        <p>(format!("More callers exist beyond {} hops or {} services.", report.impact.max_depth, report.impact.max_services))</p>
                    </div>
                </div>
            }

            <section class="card" aria-labelledby="conditions-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="conditions-title">"Conditions"</h2>
                        <p class="card-desc">"A verdict needs both runs to be made under equal, known conditions."</p>
                    </div>
                    <span class=(comparability_class)>(words(&comparability.status))</span>
                </div>
                <div class="card-body">
                    if !comparability.reasons.is_empty() {
                        <ul class="small">
                            for reason in &comparability.reasons {
                                <li><strong>(words(&reason.code))</strong>": "(reason.detail.as_str())</li>
                            }
                        </ul>
                    }
                    if !comparability.changed_variables.is_empty() {
                        <p class="form-note">"Registered experiment variables that changed: "(comparability.changed_variables.join(", "))</p>
                    }
                    <details class="sample-details" open=(comparability.status != "comparable")>
                        <summary>
                            (icon(Icon::ChevronRight))
                            "Load, window, coverage and environment"
                        </summary>
                    <div class="table-region" role="region" aria-label="Conditions table" tabindex="0">
                        <table class="data-table compact">
                            <caption>"Recorded conditions of both runs"</caption>
                            <thead>
                                <tr>
                                    <th scope="col">"Condition"</th>
                                    <th scope="col">"Baseline"</th>
                                    <th scope="col">"Candidate"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for (name, a, b) in conditions(report) {
                                    <tr>
                                        <th scope="row">(name)</th>
                                        <td>(a)</td>
                                        <td>(b)</td>
                                    </tr>
                                }
                            </tbody>
                        </table>
                    </div>
                    </details>
                </div>
            </section>

            <section class="card" aria-labelledby="findings-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="findings-title">"Check first"</h2>
                        <p class="card-desc">"Leads ordered by the evidence that supports them. Verify each one before acting."</p>
                    </div>
                    <span class="badge badge-neutral">(report.findings.len())" lead(s)"</span>
                </div>
                <div class="card-body">
                    if report.findings.is_empty() {
                        <div class="feed-empty">"No call stands out in this comparison."</div>
                    } else {
                        <ol class="run-list" aria-label="Leads">
                            for finding in report.findings.iter().take(MAX_FINDINGS) {
                                <li class="run-item">
                                    <span class="run-icon">(finding.rank)</span>
                                    <div class="run-main">
                                        <div class="run-title">
                                            <a class="run-job" href=(links.service(finding.subject.focus()))>(finding.subject.label())</a>
                                            <span class="badge badge-neutral">(words(&finding.kind))</span>
                                            <span class="badge badge-info">(words(&finding.level))</span>
                                        </div>
                                        <ul class="small">
                                            <li>
                                                "Raised by: "
                                                evidence_links(items: &finding.trigger, links: links)
                                            </li>
                                            for support in &finding.supports {
                                                <li>
                                                    (words(&support.code))": "
                                                    evidence_links(items: &support.evidence, links: links)
                                                </li>
                                            }
                                            if !finding.gaps.is_empty() {
                                                <li>"Missing: "(finding.gaps.iter().map(|gap| words(gap)).collect::<Vec<_>>().join("; "))</li>
                                            }
                                            <li>"Next: "(finding.next_checks.iter().map(|check| words(check)).collect::<Vec<_>>().join("; "))</li>
                                        </ul>
                                    </div>
                                </li>
                            }
                        </ol>
                        if report.findings.len() > MAX_FINDINGS {
                            <p class="table-note">(format!("Showing the first {MAX_FINDINGS} of {} leads; the JSON export has all of them.", report.findings.len()))</p>
                        }
                    }
                </div>
            </section>

            if let Some((name, evidence)) = &focus {
                <section class="card" id="evidence" aria-labelledby="evidence-title">
                    <div class="card-head">
                        <div class="card-head-text">
                            <h2 class="card-title" id="evidence-title">"Evidence for "(*name)</h2>
                            <p class="card-desc">"Every metric and topology change in this report that touches the service."</p>
                        </div>
                        <a class="btn btn-sm btn-ghost" href=(report_href(&links.scope, &links.id, &[]))>"Close evidence"</a>
                    </div>
                    <div class="card-body">
                        if evidence.metrics.is_empty() && evidence.changes.is_empty() {
                            <div class="feed-empty">"This report has no data about that service."</div>
                        } else {
                            <dl class="kv">
                                <dt>"Callers"</dt>
                                <dd>service_links(names: &evidence.callers, links: links)</dd>
                                <dt>"Callees"</dt>
                                <dd>service_links(names: &evidence.callees, links: links)</dd>
                            </dl>
                            if !evidence.metrics.is_empty() {
                                metric_table(
                                    rows: &evidence.metrics[..evidence.metrics.len().min(MAX_EVIDENCE_ROWS)],
                                    links: links,
                                    label: "Evidence metrics table",
                                    caption: "Samples are baseline / candidate",
                                    detailed: true,
                                )
                            }
                            if evidence.metrics.len() > MAX_EVIDENCE_ROWS {
                                <p class="table-note">(format!("Showing {MAX_EVIDENCE_ROWS} of {} rows; the JSON export has all of them.", evidence.metrics.len()))</p>
                            }
                            if !evidence.changes.is_empty() {
                                change_table(
                                    rows: &evidence.changes[..evidence.changes.len().min(MAX_EVIDENCE_ROWS)],
                                    links: links,
                                    label: "Evidence topology table",
                                )
                            }
                            if evidence.changes.len() > MAX_EVIDENCE_ROWS {
                                <p class="table-note">(format!("Showing {MAX_EVIDENCE_ROWS} of {} changes; the JSON export has all of them.", evidence.changes.len()))</p>
                            }
                        }
                    </div>
                </section>
            }

            <section class="card" id="metrics" aria-labelledby="metrics-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="metrics-title">"Metrics"</h2>
                        <p class="card-desc">"Regressions first. Open a subject to see its samples and sources."</p>
                    </div>
                    <span class="badge badge-neutral">(metrics.range.as_str())</span>
                </div>
                <div class="card-body">
                    if metrics.rows.is_empty() {
                        <div class="feed-empty">"Neither run has metrics to compare."</div>
                    } else {
                        metric_table(
                            rows: &metrics.rows,
                            links: links,
                            label: "Metric comparison table",
                            caption: "Unknown and missing values are never treated as zero",
                        )
                        pager(label: "Metric pages", range: &metrics.range, previous: &metrics.previous, next: &metrics.next)
                    }
                </div>
            </section>

            <section class="card" id="changes" aria-labelledby="topology-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="topology-title">"Topology changes"</h2>
                        <p class="card-desc">"Net is the plain difference of totals; read it together with added and removed."</p>
                    </div>
                    <span class="badge badge-neutral">(changes.range.as_str())</span>
                </div>
                <div class="card-body">
                    <div class="table-region" role="region" aria-label="Topology totals table" tabindex="0">
                        <table class="data-table">
                            <caption>"Totals of the complete comparison"</caption>
                            <thead>
                                <tr>
                                    <th scope="col">"Kind"</th>
                                    <th scope="col">"Baseline"</th>
                                    <th scope="col">"Candidate"</th>
                                    <th scope="col">"Net"</th>
                                    <th scope="col">"Added"</th>
                                    <th scope="col">"Removed"</th>
                                    <th scope="col">"Changed"</th>
                                    <th scope="col">"Undetermined"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for (name, counts) in [("Services", &report.topology.service_counts), ("Calls", &report.topology.edge_counts)] {
                                    <tr>
                                        <th scope="row">(name)</th>
                                        <td class="num">(counts.baseline_total)</td>
                                        <td class="num">(counts.candidate_total)</td>
                                        <td class="num">(format!("{:+}", counts.net))</td>
                                        <td class="num">(counts.added)</td>
                                        <td class="num">(counts.removed)</td>
                                        <td class="num">(counts.changed)</td>
                                        <td class="num">(counts.unknown)</td>
                                    </tr>
                                }
                            </tbody>
                        </table>
                    </div>
                    if changes.rows.is_empty() {
                        <div class="feed-empty">"Both runs have the same topology."</div>
                    } else {
                        change_table(rows: &changes.rows, links: links, label: "Topology changes table")
                        pager(label: "Topology pages", range: &changes.range, previous: &changes.previous, next: &changes.next)
                    }
                </div>
            </section>

            <section class="card" aria-labelledby="impact-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="impact-title">"Upstream impact"</h2>
                        <p class="card-desc">"Reachable callers may be affected. Only those marked as degraded were seen to degrade."</p>
                    </div>
                    <span class="badge badge-neutral">(report.impact.upstream.len())" caller(s)"</span>
                </div>
                <div class="card-body">
                    if report.impact.roots.is_empty() {
                        <div class="feed-empty">"No evaluated regression, so there is no impact to trace."</div>
                    } else {
                        <p class="form-note">"Traced upstream from "(report.impact.roots.join(", "))(format!(", at most {} hops and {} services.", report.impact.max_depth, report.impact.max_services))</p>
                        graph_view(
                            nodes: &nodes,
                            edges: &edges,
                            legend: &legend,
                            empty_message: "No upstream callers were found.",
                            link_note: "Nodes and edges open the evidence for a service.",
                        )
                        if !report.impact.upstream.is_empty() {
                            <div class="table-region" role="region" aria-label="Upstream impact table" tabindex="0">
                                <table class="data-table compact">
                                    <caption>"Callers by distance from the degraded service"</caption>
                                    <thead>
                                        <tr>
                                            <th scope="col">"Service"</th>
                                            <th scope="col">"Hops"</th>
                                            <th scope="col">"Via"</th>
                                            <th scope="col">"State"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        for item in &report.impact.upstream {
                                            let (class, state) = impact_badge(&item.status);
                                            <tr>
                                                <th scope="row"><a href=(links.service(&item.service))>(item.service.as_str())</a></th>
                                                <td class="num">(item.depth)</td>
                                                <td>
                                                    (item.via.label())
                                                    if !item.via_observed {
                                                        " (declared only)"
                                                    }
                                                </td>
                                                <td><span class=(class)>(state)</span></td>
                                            </tr>
                                        }
                                    </tbody>
                                </table>
                            </div>
                        }
                    }
                </div>
            </section>

            <section class="card" aria-labelledby="sources-title">
                <div class="card-head">
                    <div class="card-head-text">
                        <h2 class="card-title" id="sources-title">"Sources and identity"</h2>
                        <p class="card-desc">"The report depends only on the two sealed runs, the rules and the analyzer version."</p>
                    </div>
                </div>
                <div class="card-body">
                    <div class="table-region" role="region" aria-label="Sources table" tabindex="0">
                        <table class="data-table compact">
                            <caption>"Where the measurements came from"</caption>
                            <thead>
                                <tr>
                                    <th scope="col">"Run"</th>
                                    <th scope="col">"Source"</th>
                                    <th scope="col">"Kind"</th>
                                    <th scope="col">"Sampling"</th>
                                    <th scope="col">"Reference"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for (side, run) in sides {
                                    for source in &run.header.sources {
                                        <tr>
                                            <th scope="row">(side)</th>
                                            <td class="mono">(source.id.as_str())</td>
                                            <td>(source.kind.as_str())</td>
                                            <td class="num">(percent(source.sampling_ratio))</td>
                                            <td>(source.reference.as_str())</td>
                                        </tr>
                                    }
                                }
                            </tbody>
                        </table>
                    </div>
                    for (side, run) in sides {
                        if !run.diagnostics.is_empty() {
                            <details class="sample-details">
                                <summary>
                                    (icon(Icon::ChevronRight))
                                    (format!("{side}: {} data-quality note(s)", run.diagnostics.len()))
                                </summary>
                                <ul class="small">
                                    for note in run.diagnostics.iter().take(MAX_NOTES) {
                                        <li><strong>(words(&note.code))</strong>" · "(note.subject.as_str())": "(note.detail.as_str())</li>
                                    }
                                </ul>
                                if run.diagnostics.len() > MAX_NOTES {
                                    <p class="table-note">(format!("Showing the first {MAX_NOTES}; the JSON export has all of them."))</p>
                                }
                            </details>
                        }
                    }
                    <dl class="kv">
                        <dt>"Report id"</dt>
                        <dd class="mono">(report.report_id.as_str())</dd>
                        <dt>"Report digest"</dt>
                        <dd class="mono">(digest)</dd>
                        <dt>"Baseline digest"</dt>
                        <dd class="mono">(report.baseline.digest.as_str())</dd>
                        <dt>"Candidate digest"</dt>
                        <dd class="mono">(report.candidate.digest.as_str())</dd>
                        <dt>"Rules / analyzer"</dt>
                        <dd class="mono">(format!("{} / {}", report.rules.version, report.analyzer))</dd>
                    </dl>
                </div>
            </section>
        </div>
    })
}

#[page(with(PageMeta::analysis_report()))]
async fn show(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<ReportQuery>(cx)?;
    let links = Links {
        scope: App {
            workspace: query.workspace.clone(),
            app: query.app.clone(),
        },
        id: query.id.clone(),
    };
    let result = state.api.report(&links.scope, &links.id).await;
    let status = result.as_ref().err().map_or(StatusCode::OK, error_status);
    let service = non_empty(query.service.as_deref()).map(str::to_string);

    Ok(view! {
        (status)
        match &result {
            Ok((report, digest)) => {
                report_screen(
                    report: report,
                    digest: digest.as_str(),
                    links: &links,
                    service: service.as_deref(),
                    metrics_page: query.metrics,
                    changes_page: query.changes,
                )
            }
            Err(error) => {
                page_header(
                    meta: PageMeta::analysis_report(),
                    <a class="btn btn-ghost" href="/analysis">"All runs"</a>
                )
                backend_error(error: error)
            }
        }
    })
}

#[derive(Debug, Deserialize)]
struct CompareForm {
    workspace: String,
    app: String,
    baseline: String,
    candidate: String,
}

#[page(POST, with(PageMeta::analysis_report()))]
async fn submit(cx: &Cx, Form(form): Form<CompareForm>) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let scope = App {
        workspace: form.workspace,
        app: form.app,
    };
    let runs = RunRef::parse(&form.baseline).zip(RunRef::parse(&form.candidate));
    let error = match &runs {
        None => None,
        Some((baseline, candidate)) => {
            match state.api.compare_runs(&scope, baseline, candidate).await {
                Ok(report) => {
                    return Err(see_other(report_href(&scope, &report.report_id, &[])).into());
                }
                Err(error) => Some(error),
            }
        }
    };
    let status = error.as_ref().map_or(StatusCode::BAD_REQUEST, error_status);

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::analysis_report(),
            <a class="btn" href=(scope_href(&scope, &[]))>"Choose other runs"</a>
        )
        match &error {
            Some(error) => {
                backend_error(error: error)
            }
            None => {
                <div class="alert alert-warn" role="alert">
                    (icon(Icon::Alert))
                    <div class="alert-body">
                        <p class="alert-title">"Check the run names"</p>
                        <p>"Name a run as run or run@revision, for example load-42@2."</p>
                    </div>
                </div>
            }
        }
    })
}
