//! Report v1: deterministic assembly and Markdown rendering.

use std::collections::BTreeSet;
use std::fmt::Write;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::compare::{
    comparability, metrics, topology, Change, Comparability, ComparabilityStatus, Delta,
    DiffCounts, MetricDelta, Signal, TopologyDiff,
};
use crate::digest;
use crate::error::{AnalysisError, AnalysisResult};
use crate::evidence::{
    findings, impact, EvidenceLevel, EvidenceRef, Finding, FindingKind, Impact, ImpactStatus,
    NextCheck, SupportCode,
};
use crate::model::{Diagnostic, MetricName, RunHeader, Subject};
use crate::rules::Rules;
use crate::store::SealedRun;

pub const REPORT_SCHEMA: &str = "netchronicle.report/v1";

/// Bump whenever the same inputs would produce a different report.
pub const ANALYZER: &str = "nc-analysis/1";

const MARKDOWN_ROWS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    RegressionDetected,
    /// No rule fired; `not_evaluated` still has to be read.
    NoRegressionDetected,
    /// Descriptive differences only.
    NotComparable,
    InsufficientEvidence,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RunSummary {
    pub digest: String,
    pub header: RunHeader,
    pub diagnostics: Vec<Diagnostic>,
}

/// Contains no generation time, so equal inputs give equal bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Report {
    pub schema: String,
    pub analyzer: String,
    pub report_id: String,
    pub workspace: String,
    pub app: String,
    pub outcome: Outcome,
    /// Latency and error rows without a verdict, not counting added or
    /// removed subjects.
    pub not_evaluated: usize,
    pub baseline: RunSummary,
    pub candidate: RunSummary,
    pub rules: Rules,
    pub comparability: Comparability,
    pub topology: TopologyDiff,
    pub metrics: Vec<MetricDelta>,
    pub findings: Vec<Finding>,
    pub impact: Impact,
}

pub fn build(baseline: &SealedRun, candidate: &SealedRun, rules: &Rules) -> AnalysisResult<Report> {
    rules.validate()?;
    let (a, b) = (&baseline.run.header, &candidate.run.header);
    if (&a.workspace, &a.app) != (&b.workspace, &b.app) {
        return Err(AnalysisError::invalid(
            "both runs must belong to the same workspace and app",
        ));
    }
    let rules_json =
        serde_json::to_string(rules).map_err(|err| AnalysisError::invalid(err.to_string()))?;
    let identity = [
        REPORT_SCHEMA,
        ANALYZER,
        &baseline.digest,
        &candidate.digest,
        &rules_json,
    ]
    .join("\n");
    let report_id = digest(identity.as_bytes())["sha256:".len()..][..32].to_string();

    let comparability = comparability(&baseline.run, &candidate.run, rules);
    let topology = topology(&baseline.run, &candidate.run, rules);
    let metrics = metrics(&baseline.run, &candidate.run, rules, comparability.status);
    let findings = findings(&candidate.run, &topology, &metrics);
    let impact = impact(&candidate.run, &metrics, &rules.impact);

    let health = || {
        metrics
            .iter()
            .filter(|metric| metric.metric != MetricName::RequestRate)
    };
    let unjudged = || health().filter(|metric| metric.signal == Signal::NotEvaluated);
    // Added and removed subjects have one side by definition.
    let one_sided = one_sided(&topology);
    let not_evaluated = unjudged()
        .filter(|metric| !one_sided.contains(&metric.subject))
        .count();
    let outcome = match comparability.status {
        ComparabilityStatus::NotComparable => Outcome::NotComparable,
        ComparabilityStatus::InsufficientEvidence => Outcome::InsufficientEvidence,
        ComparabilityStatus::Comparable => {
            if health().any(|metric| metric.signal == Signal::Regressed) {
                Outcome::RegressionDetected
            } else if health().count() == unjudged().count() {
                Outcome::InsufficientEvidence
            } else {
                Outcome::NoRegressionDetected
            }
        }
    };
    let summary = |sealed: &SealedRun| RunSummary {
        digest: sealed.digest.clone(),
        header: sealed.run.header.clone(),
        diagnostics: sealed.run.diagnostics.clone(),
    };
    Ok(Report {
        schema: REPORT_SCHEMA.into(),
        analyzer: ANALYZER.into(),
        report_id,
        workspace: a.workspace.clone(),
        app: a.app.clone(),
        outcome,
        not_evaluated,
        baseline: summary(baseline),
        candidate: summary(candidate),
        rules: rules.clone(),
        comparability,
        topology,
        metrics,
        findings,
        impact,
    })
}

fn one_sided(topology: &TopologyDiff) -> BTreeSet<&Subject> {
    topology
        .services
        .iter()
        .chain(&topology.edges)
        .filter(|delta| matches!(delta.change, Change::Added | Change::Removed))
        .map(|delta| &delta.subject)
        .collect()
}

/// Chinese text for a reason or issue code; unknown codes pass through.
fn code_name(code: &str) -> String {
    for (prefix, side) in [("baseline_", "Baseline "), ("candidate_", "Candidate ")] {
        if let Some(rest) = code.strip_prefix(prefix) {
            let text = match rest {
                "missing" => "没有该指标",
                "unknown" => "数值未知",
                "samples_unknown" => "样本量未知",
                "low_samples" => "样本量不足",
                _ => return cell(code),
            };
            return format!("{side}{text}");
        }
    }
    let text = match code {
        "runs_not_comparable" => "两次运行不可比",
        "comparability_not_established" => "可比性未确认",
        "source_differs" => "指标来源不同",
        "method_differs" => "计算方法不同",
        "bucket_bounds_differ" => "直方图分桶不同",
        "scenario_differs" => "场景不同",
        "scenario_config_differs" => "场景配置不同",
        "scenario_config_unknown" => "场景配置摘要缺失",
        "environment_differs" => "环境不同",
        "environment_unknown" => "环境信息缺失",
        "target_ccu_differs" => "目标 CCU 不同",
        "target_ccu_unknown" => "目标 CCU 缺失",
        "actual_ccu_differs" => "实际 CCU 超出容差",
        "actual_ccu_unknown" => "实际 CCU 缺失",
        "throughput_differs" => "吞吐量超出容差",
        "throughput_unknown" => "吞吐量缺失",
        "request_mix_differs" => "请求配比超出容差",
        "request_mix_unknown" => "请求配比缺失",
        "duration_differs" => "稳态时长超出容差",
        "window_too_short" => "稳态窗口过短",
        "topology_coverage_low" | "coverage_low" => "拓扑覆盖率不足",
        "topology_coverage_unknown" | "coverage_unknown" => "拓扑覆盖率未知",
        "metric_coverage_low" => "指标覆盖率不足",
        "metric_coverage_unknown" => "指标覆盖率未知",
        "sources_differ" => "数据源类型不同",
        "sampling_differs" => "采样率不同",
        "sampling_unknown" => "采样率未知",
        "sampled_low_traffic" => "采样且流量过低",
        "source_missing" => "另一次运行没有对应数据源",
        "cluster_unmapped" => "集群缺少显式映射",
        _ => return cell(code),
    };
    text.into()
}

/// Escapes customer-controlled text for a Markdown table cell.
fn cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '|' | '`' | '*' | '_' | '[' | ']' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn subject(subject: &Subject) -> String {
    match subject {
        Subject::Service { service } => cell(service),
        Subject::Edge { src, dst, rel } => {
            format!("{} → {}（{}）", cell(src), cell(dst), cell(rel))
        }
    }
}

fn metric_name(metric: MetricName) -> &'static str {
    match metric {
        MetricName::LatencyP99 => "P99 延迟",
        MetricName::ErrorRate => "错误率",
        MetricName::RequestRate => "请求量",
    }
}

fn metric_value(metric: MetricName, value: Option<f64>) -> String {
    let Some(value) = value else {
        return "未知".into();
    };
    match metric {
        MetricName::LatencyP99 => format!("{value:.2} ms"),
        MetricName::ErrorRate => format!("{:.3}%", value * 100.0),
        MetricName::RequestRate => format!("{value:.1} rps"),
    }
}

fn metric_delta(row: &MetricDelta) -> String {
    let Some(absolute) = row.absolute else {
        return "不适用".into();
    };
    let absolute = match row.metric {
        MetricName::LatencyP99 => format!("{absolute:+.2} ms"),
        MetricName::ErrorRate => format!("{:+.3} 个百分点", absolute * 100.0),
        MetricName::RequestRate => format!("{absolute:+.1} rps"),
    };
    match row.relative {
        Some(relative) => format!("{absolute}（{:+.1}%）", relative * 100.0),
        None => format!("{absolute}（相对差不适用）"),
    }
}

fn signal_name(signal: Signal) -> &'static str {
    match signal {
        Signal::Regressed => "**退化**",
        Signal::Improved => "改善",
        Signal::Increased => "上升",
        Signal::Decreased => "下降",
        Signal::WithinThreshold => "阈值内",
        Signal::NotEvaluated => "未判定",
    }
}

fn change_name(change: Change) -> &'static str {
    match change {
        Change::Added => "新增",
        Change::Removed => "移除",
        Change::Changed => "属性变化",
        Change::Unknown => "不可判定",
    }
}

fn support_name(code: SupportCode) -> &'static str {
    match code {
        SupportCode::OtherCallersDegraded => "其他服务调用它时也退化",
        SupportCode::CalleeLoadIncreased => "被调方请求量上升",
        SupportCode::CallVolumeIncreased => "这条调用的请求量上升",
        SupportCode::CallerDegraded => "调用方同步退化",
        SupportCode::NewCallerOnCallee => "被调方出现新的调用来源",
        SupportCode::NewCallFromCaller => "调用方新增了其他依赖",
    }
}

fn check_name(check: NextCheck) -> &'static str {
    match check {
        NextCheck::InspectTraces => "查看这条调用的 Trace",
        NextCheck::InspectDatabaseCalls => "检查相关数据库调用",
        NextCheck::CaptureCpuProfile => "采集 CPU Profiling",
        NextCheck::ReviewCallIntroduction => "核对引入该调用的代码或配置变更",
    }
}

fn gap_name(gap: &str) -> &str {
    match gap {
        "no_baseline_for_new_dependency" => "新依赖没有基线，不能判断变慢",
        "caller_health_not_evaluated" => "调用方健康状况未判定",
        "callee_health_not_evaluated" => "被调方健康状况未判定",
        "cpu_profile_not_collected" => "未接入 CPU Profiling",
        other => other,
    }
}

fn evidence_list(evidence: &[EvidenceRef]) -> String {
    evidence
        .iter()
        .map(|item| match item.metric {
            Some(metric) => format!("{} {}", subject(&item.subject), metric_name(metric)),
            None => subject(&item.subject),
        })
        .collect::<Vec<_>>()
        .join("；")
}

/// Renders rows up to the limit and says how many were left out.
fn rows<T>(out: &mut String, items: &[T], render: impl Fn(&T) -> String) {
    for item in items.iter().take(MARKDOWN_ROWS) {
        out.push_str(&render(item));
        out.push('\n');
    }
    if items.len() > MARKDOWN_ROWS {
        let _ = writeln!(
            out,
            "\n> 此处只显示前 {MARKDOWN_ROWS} 行，共 {} 行，完整内容见 JSON。",
            items.len()
        );
    }
    out.push('\n');
}

pub fn render_markdown(report: &Report, digest: &str) -> String {
    let mut out = String::new();
    let (a, b) = (&report.baseline.header, &report.candidate.header);
    let _ = writeln!(
        out,
        "# 性能回归对照报告：{} {} → {}\n",
        cell(&report.app),
        cell(&a.version),
        cell(&b.version)
    );
    let verdict = match report.outcome {
        Outcome::RegressionDetected => "检测到性能回归",
        Outcome::NoRegressionDetected => "已判定的指标未触发回归规则",
        Outcome::NotComparable => "两次运行条件不同，仅作差异描述，不判定回归",
        Outcome::InsufficientEvidence => "证据不足，不能判定是否回归",
    };
    let _ = writeln!(out, "**结论：{verdict}。**\n");
    if report.not_evaluated > 0 {
        let _ = writeln!(
            out,
            "有 {} 项延迟或错误率未判定，未判定不等于通过。\n",
            report.not_evaluated
        );
    }
    out.push_str("报告只列出观测事实和关联线索，不构成根因证明。\n\n");

    render_conditions(&mut out, report);
    render_topology(&mut out, &report.topology);
    render_metrics(&mut out, report);
    render_findings(&mut out, &report.findings);
    render_impact(&mut out, &report.impact);
    render_provenance(&mut out, report, digest);
    out
}

fn render_conditions(out: &mut String, report: &Report) {
    let (a, b) = (&report.baseline.header, &report.candidate.header);
    let number = |value: Option<f64>| value.map_or("未知".into(), |value| format!("{value}"));
    let share = |value: Option<f64>| {
        value.map_or("未知".into(), |value| format!("{:.1}%", value * 100.0))
    };
    out.push_str("## 对比条件\n\n| 项目 | Baseline | Candidate |\n|---|---|---|\n");
    for (name, x, y) in [
        (
            "运行",
            format!("{}@{}", cell(&a.run_id), a.revision),
            format!("{}@{}", cell(&b.run_id), b.revision),
        ),
        ("场景", cell(&a.scenario.id), cell(&b.scenario.id)),
        (
            "目标 CCU",
            number(a.load.target_ccu),
            number(b.load.target_ccu),
        ),
        (
            "实际 CCU",
            number(a.load.actual_ccu),
            number(b.load.actual_ccu),
        ),
        (
            "稳态时长（秒）",
            format!("{}", a.window.length_us() as f64 / 1e6),
            format!("{}", b.window.length_us() as f64 / 1e6),
        ),
        (
            "拓扑覆盖率",
            share(a.coverage.topology),
            share(b.coverage.topology),
        ),
        (
            "指标覆盖率",
            share(a.coverage.metrics),
            share(b.coverage.metrics),
        ),
    ] {
        let _ = writeln!(out, "| {name} | {x} | {y} |");
    }
    let status = match report.comparability.status {
        ComparabilityStatus::Comparable => "可比",
        ComparabilityStatus::InsufficientEvidence => "证据不足",
        ComparabilityStatus::NotComparable => "不可比",
    };
    let _ = writeln!(out, "\n可比性：**{status}**\n");
    for reason in &report.comparability.reasons {
        let _ = writeln!(
            out,
            "- {}：{}",
            code_name(&reason.code),
            cell(&reason.detail)
        );
    }
    if !report.comparability.changed_variables.is_empty() {
        let _ = writeln!(
            out,
            "- 已登记的实验变量发生变化：{}",
            cell(&report.comparability.changed_variables.join(", "))
        );
    }
    out.push('\n');
}

fn render_topology(out: &mut String, topology: &TopologyDiff) {
    out.push_str("## 拓扑变化\n\n| 对象 | Baseline | Candidate | 净变化 | 新增 | 移除 | 属性变化 | 不可判定 |\n|---|---:|---:|---:|---:|---:|---:|---:|\n");
    let mut counts = |name: &str, c: &DiffCounts| {
        let _ = writeln!(
            out,
            "| {name} | {} | {} | {:+} | {} | {} | {} | {} |",
            c.baseline_total, c.candidate_total, c.net, c.added, c.removed, c.changed, c.unknown
        );
    };
    counts("服务", &topology.service_counts);
    counts("依赖", &topology.edge_counts);
    out.push('\n');
    let deltas: Vec<&Delta> = topology.services.iter().chain(&topology.edges).collect();
    if deltas.is_empty() {
        out.push_str("两次运行的拓扑一致。\n\n");
        return;
    }
    out.push_str("| 变化 | 对象 | 说明 |\n|---|---|---|\n");
    rows(out, &deltas, |delta| {
        let detail = match &delta.unknown_reason {
            Some(reason) => code_name(reason),
            None => delta
                .fields
                .iter()
                .map(|field| {
                    format!(
                        "{}：{} → {}",
                        cell(&field.field),
                        cell(field.before.as_deref().unwrap_or("无")),
                        cell(field.after.as_deref().unwrap_or("无"))
                    )
                })
                .collect::<Vec<_>>()
                .join("；"),
        };
        format!(
            "| {} | {} | {detail} |",
            change_name(delta.change),
            subject(&delta.subject)
        )
    });
}

fn render_metrics(out: &mut String, report: &Report) {
    let priority = |signal: Signal| match signal {
        Signal::Regressed => 0,
        Signal::Increased | Signal::Decreased => 1,
        Signal::Improved => 2,
        Signal::NotEvaluated => 3,
        Signal::WithinThreshold => 4,
    };
    let one_sided = one_sided(&report.topology);
    let mut metrics: Vec<&MetricDelta> = report.metrics.iter().collect();
    metrics.retain(|row| !one_sided.contains(&row.subject));
    let hidden = report.metrics.len() - metrics.len();
    metrics.sort_by_key(|row| priority(row.signal));
    out.push_str("## 指标对照\n\n");
    if metrics.is_empty() {
        out.push_str("没有可对照的指标。\n\n");
        return;
    }
    out.push_str("| 对象 | 指标 | Baseline | Candidate | 差异 | 判定 | 未判定原因 |\n|---|---|---:|---:|---:|---|---|\n");
    rows(out, &metrics, |row| {
        let value = |side: &Option<crate::compare::MetricValue>| {
            side.as_ref().map_or("无数据".into(), |side| {
                metric_value(row.metric, side.value)
            })
        };
        format!(
            "| {} | {} | {} | {} | {} | {} | {} |",
            subject(&row.subject),
            metric_name(row.metric),
            value(&row.baseline),
            value(&row.candidate),
            metric_delta(row),
            signal_name(row.signal),
            row.issues
                .iter()
                .map(|issue| code_name(issue))
                .collect::<Vec<_>>()
                .join("；")
        )
    });
    if hidden > 0 {
        let _ = writeln!(
            out,
            "新增或移除的对象只有单侧数据，对应 {hidden} 行指标见 JSON。\n"
        );
    }
}

fn render_findings(out: &mut String, findings: &[Finding]) {
    out.push_str("## 优先核查\n\n");
    if findings.is_empty() {
        out.push_str("没有需要优先核查的依赖。\n\n");
        return;
    }
    rows(out, findings, |finding| {
        let title = match finding.kind {
            FindingKind::DegradedDependency => "已有调用退化",
            FindingKind::NewDependency => "新增依赖",
        };
        let level = match finding.level {
            EvidenceLevel::Observation => "观测事实",
            EvidenceLevel::CorrelatedLead => "关联线索，待验证",
        };
        let mut text = format!(
            "{}. **{title}：{}**（{level}）\n",
            finding.rank,
            subject(&finding.subject)
        );
        for support in &finding.supports {
            let _ = writeln!(
                text,
                "   - {}：{}",
                support_name(support.code),
                evidence_list(&support.evidence)
            );
        }
        let gaps: Vec<&str> = finding.gaps.iter().map(|gap| gap_name(gap)).collect();
        let checks: Vec<&str> = finding.next_checks.iter().map(|c| check_name(*c)).collect();
        let _ = writeln!(text, "   - 缺口：{}", gaps.join("；"));
        let _ = write!(text, "   - 建议：{}", checks.join("；"));
        text
    });
}

fn render_impact(out: &mut String, impact: &Impact) {
    out.push_str("## 影响范围\n\n");
    if impact.roots.is_empty() {
        out.push_str("没有已判定的退化，因此不计算影响范围。\n\n");
        return;
    }
    let roots: Vec<String> = impact.roots.iter().map(|root| cell(root)).collect();
    let _ = writeln!(
        out,
        "从 {} 反向查找上游，最多 {} 跳、{} 个服务。可达只表示可能受影响。\n",
        roots.join("、"),
        impact.max_depth,
        impact.max_services
    );
    if impact.truncated {
        out.push_str("**结果已截断，还有更多上游未列出。**\n\n");
    }
    if impact.upstream.is_empty() {
        out.push_str("没有找到上游调用方。\n\n");
        return;
    }
    out.push_str("| 上游服务 | 跳数 | 经由 | 状态 |\n|---|---:|---|---|\n");
    rows(out, &impact.upstream, |service| {
        let status = match service.status {
            ImpactStatus::AlsoDegraded => "**观测到同步退化**",
            ImpactStatus::NoDegradationObserved => "可达，自身指标在阈值内",
            ImpactStatus::NotEvaluated => "可达，自身未判定",
        };
        let declared = if service.via_observed {
            ""
        } else {
            "，仅配置声明"
        };
        format!(
            "| {} | {} | {}{declared} | {status} |",
            cell(&service.service),
            service.depth,
            subject(&service.via)
        )
    });
}

fn render_provenance(out: &mut String, report: &Report, digest: &str) {
    out.push_str("## 数据来源\n\n| 运行 | 来源 | 类型 | 采样率 | 引用 |\n|---|---|---|---:|---|\n");
    for (name, run) in [
        ("Baseline", &report.baseline),
        ("Candidate", &report.candidate),
    ] {
        for source in &run.header.sources {
            let ratio = source
                .sampling_ratio
                .map_or("未知".into(), |ratio| format!("{}%", ratio * 100.0));
            let _ = writeln!(
                out,
                "| {name} | {} | {} | {ratio} | {} |",
                cell(&source.id),
                cell(&source.kind),
                cell(&source.reference)
            );
        }
    }
    out.push('\n');
    for (name, run) in [
        ("Baseline", &report.baseline),
        ("Candidate", &report.candidate),
    ] {
        if !run.diagnostics.is_empty() {
            let _ = writeln!(out, "{name} 数据质量提示：\n");
            rows(out, &run.diagnostics, |item| {
                format!(
                    "- {} · {}：{}",
                    cell(&item.code),
                    cell(&item.subject),
                    cell(&item.detail)
                )
            });
        }
    }
    let _ = writeln!(out, "- Baseline 摘要：`{}`", report.baseline.digest);
    let _ = writeln!(out, "- Candidate 摘要：`{}`", report.candidate.digest);
    let _ = writeln!(
        out,
        "- 规则版本：{}，分析器：{}",
        cell(&report.rules.version),
        cell(&report.analyzer)
    );
    let _ = writeln!(out, "- 报告 ID：`{}`", report.report_id);
    let _ = writeln!(out, "- 报告指纹：`{digest}`");
}
