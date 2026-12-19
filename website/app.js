const translations = {
  en: {
    navHome: "Overview",
    navDocs: "Docs",
    navExamples: "Examples",
    heroKicker: "TEMPORAL PROPERTY GRAPH / INFRASTRUCTURE OBSERVABILITY",
    heroTitle: "NetChronicle",
    heroSubhead: "Infrastructure topology with a memory.",
    heroBody: "Keep entity lifetimes, relationship history, and edge telemetry in one time-aware query surface. This site is a static documentation browser; the live, interactive UI is the Topcoat console in frontend/.",
    heroDocs: "Explore the docs",
    heroConsole: "Open the console guide",
    heroExamples: "Open the examples",
    sceneStamp: "Historical topology / time scrubber",
    timelineLabel: "VALID TIME",
    timelineTitle: "Move through the graph",
    timeMarks: ["10:35", "10:47", "11:00"],
    metricOne: "time axes",
    metricTwo: "native query shapes",
    metricThree: "topology + telemetry",
    capabilityKicker: "THE QUERY SURFACE",
    capabilityTitle: "Ask what was true, not just what is.",
    capabilityIntro: "Topology and telemetry share the same temporal context, so a path can be evaluated against the graph and measurements that actually existed at that time.",
    queryDescriptions: [
      "Reconstruct the graph at one valid-time instant.",
      "Find relationships present anywhere in a window.",
      "Compare topology and properties between two instants.",
      "Walk historical edges with optional metric predicates.",
      "Find a route by hops or measured cost."
    ],
    architectureKicker: "ONE ENGINE, TWO DATA PLANES",
    architectureTitle: "Structural history stays light. Metric history stays columnar.",
    graphPlane: "GRAPH PLANE",
    graphDescription: "Bitemporal version chains, append-only adjacency, WAL and snapshots.",
    metricPlane: "METRIC PLANE",
    metricDescription: "Numeric series in a hot buffer, then immutable compressed segments.",
    catalogPlane: "SQLITE CATALOG",
    catalogDescription: "IDs, series symbols, segment references and worker state.",
    architectureNote: "Graph state and metric points live outside SQLite. The catalog tracks how to find them.",
    readArchitecture: "Read the architecture",
    startKicker: "START THE ENGINE OR THE CONSOLE",
    startTitle: "Start the engine. Open the console.",
    startBody: "This site only reads repository files. The full interactive UI is the Topcoat console; the quick start below builds the engine, seeds the 2024 demo scenario and prints the console and backend URLs. The API-only smoke tests seed one small sweep and assert the five query shapes.",
    startDocs: "Read the HTTP API",
    startConsole: "Open the console guide",
    startSmoke: "Browse the smoke tests",
    engineTerminalLabel: "ENGINE QUICK START",
    engineTerminalTag: "Rust / CLI",
    consoleTerminalLabel: "CONSOLE QUICK START",
    consoleTerminalTag: "Topcoat / frontend",
    docsEyebrow: "SOURCE DOCUMENTS",
    docsTitle: "Documentation",
    docsIntro: "Browse the project README, API contract, storage architecture, console guide, and the complete design research. These pages read directly from the repository files; the live interactive UI is the Topcoat console.",
    groupProject: "PROJECT",
    groupConsole: "CONSOLE",
    groupReference: "REFERENCE",
    groupResearch: "DESIGN RESEARCH",
    sourceFile: "SOURCE FILE",
    openSource: "Open source",
    loading: "Loading repository document...",
    loadError: "Could not load this file. Open the site through a local HTTP server from the repository root.",
    examplesEyebrow: "WORKING INPUTS",
    examplesTitle: "Examples",
    examplesIntro: "Inspect the exact collector payload and both API-only smoke tests shipped with the repository. Select a file to view or copy it; for the full interactive UI, open the console guide.",
    exampleGuide: "Usage notes",
    exampleSweep: "30-second sweep",
    exampleSmoke: "PowerShell smoke test",
    exampleSmokeSh: "Bash smoke test",
    exampleGuideDesc: "Run order, data dir and smoke test comparison",
    exampleSweepDesc: "Four entities, call edges and metric arrays",
    exampleSmokeDesc: "Readiness wait, seed and strict query assertions",
    exampleSmokeShDesc: "Same assertions with bash and Python 3",
    copy: "Copy",
    copied: "Copied to clipboard",
    copyFailed: "Clipboard unavailable",
    consoleGuide: "Console guide",
    footerText: "Temporal graph storage for infrastructure observability.",
    footerLicense: "Apache-2.0",
    canvasLayer: ["Namespace", "Workload", "Pod", "Container"],
    canvasAsOf: "AS OF",
    statusFrames: ["5 nodes / 5 edges", "4 nodes / 3 edges", "5 nodes / 3 edges"]
  },
  zh: {
    navHome: "概览",
    navDocs: "文档",
    navExamples: "示例",
    heroKicker: "时态属性图 / 基础设施可观测性",
    heroTitle: "NetChronicle",
    heroSubhead: "记得拓扑曾经是什么样的。",
    heroBody: "在同一套时态查询中关联实体生命周期、关系历史与边上的遥测指标。本站是静态文档浏览页；真正可交互的完整界面是 frontend/ 中的 Topcoat 控制台。",
    heroDocs: "浏览项目文档",
    heroConsole: "打开 Console 指南",
    heroExamples: "查看示例",
    sceneStamp: "历史拓扑 / 时间回溯",
    timelineLabel: "有效时间",
    timelineTitle: "沿时间轴查看图",
    timeMarks: ["10:35", "10:47", "11:00"],
    metricOne: "个时间维度",
    metricTwo: "种原生查询",
    metricThree: "拓扑 + 遥测",
    capabilityKicker: "查询能力",
    capabilityTitle: "查询事实曾经如何，而不只是现在如何。",
    capabilityIntro: "拓扑和遥测共享同一时间上下文，因此路径查询使用的是那个时刻真实存在的图结构与测量值。",
    queryDescriptions: [
      "还原某个有效时间点的图快照。",
      "查找窗口内任意时刻存在过的关系。",
      "比较两个时刻之间的拓扑与属性变化。",
      "遍历历史边，并可加入指标条件。",
      "按跳数或实测代价寻找路径。"
    ],
    architectureKicker: "一个引擎，两种数据平面",
    architectureTitle: "结构历史保持轻量，指标历史保持列式。",
    graphPlane: "图数据平面",
    graphDescription: "双时态版本链、只追加邻接表、WAL 与快照。",
    metricPlane: "指标数据平面",
    metricDescription: "数值序列先进入热缓冲，再封存为不可变压缩数据段。",
    catalogPlane: "SQLite 目录",
    catalogDescription: "ID、序列符号、数据段引用与后台任务状态。",
    architectureNote: "图状态和指标点不写入 SQLite；catalog 只记录如何定位它们。",
    readArchitecture: "阅读架构说明",
    startKicker: "启动引擎或控制台",
    startTitle: "启动引擎，打开控制台。",
    startBody: "本站只读取仓库文件。完整交互界面是 Topcoat 控制台——下方快速开始会构建引擎、写入 2024 演示场景，并打印控制台与后端地址。API-only 冒烟测试则写入一轮小规模采样，并断言五类查询的结果。",
    startDocs: "查看 HTTP API",
    startConsole: "打开 Console 指南",
    startSmoke: "浏览冒烟测试",
    engineTerminalLabel: "引擎快速开始",
    engineTerminalTag: "Rust / CLI",
    consoleTerminalLabel: "控制台快速开始",
    consoleTerminalTag: "Topcoat / frontend",
    docsEyebrow: "项目原始文档",
    docsTitle: "文档",
    docsIntro: "浏览 README、HTTP API、存储架构、Console 指南和完整设计研究。页面直接读取仓库中的源文件；真正可交互的界面是 Topcoat 控制台。",
    groupProject: "项目说明",
    groupConsole: "控制台",
    groupReference: "技术参考",
    groupResearch: "设计研究",
    sourceFile: "源文件",
    openSource: "打开源文件",
    loading: "正在读取仓库文档…",
    loadError: "无法读取文件。请从仓库根目录通过本地 HTTP 服务打开站点。",
    examplesEyebrow: "可运行的输入示例",
    examplesTitle: "示例",
    examplesIntro: "查看仓库自带的采集请求和两个 API-only 冒烟测试。选择文件即可阅读或复制；完整交互界面请打开 Console 指南。",
    exampleGuide: "使用说明",
    exampleSweep: "30 秒采样批次",
    exampleSmoke: "PowerShell 冒烟测试",
    exampleSmokeSh: "Bash 冒烟测试",
    exampleGuideDesc: "运行顺序、数据目录与测试分工",
    exampleSweepDesc: "4 个实体、调用边和指标数组",
    exampleSmokeDesc: "就绪等待、写入与严格断言",
    exampleSmokeShDesc: "bash + Python 3 的等价断言",
    copy: "复制",
    copied: "已复制到剪贴板",
    copyFailed: "剪贴板不可用",
    consoleGuide: "Console 指南",
    footerText: "面向基础设施可观测性的时态图存储。",
    footerLicense: "Apache-2.0 许可证",
    canvasLayer: ["命名空间", "工作负载", "Pod", "容器"],
    canvasAsOf: "时刻快照",
    statusFrames: ["5 个节点 / 5 条边", "4 个节点 / 3 条边", "5 个节点 / 3 条边"]
  }
};

const documents = [
  { id: "readme-en", group: "project", path: "../README.md", title: { en: "README · English", zh: "README · English" }, hint: { en: "Project overview", zh: "项目概览（英文原文）" } },
  { id: "readme-zh", group: "project", path: "../README.zh-CN.md", title: { en: "README · 中文", zh: "README · 中文" }, hint: { en: "项目概览", zh: "项目概览（中文原文）" } },
  { id: "api", group: "reference", path: "../docs/api.md", title: { en: "HTTP API", zh: "HTTP API" }, hint: { en: "Endpoints and payloads", zh: "接口与请求格式" } },
  { id: "architecture", group: "reference", path: "../docs/architecture.md", title: { en: "Architecture", zh: "Architecture" }, hint: { en: "Storage and query design", zh: "存储与查询设计" } },
  { id: "research-synthesis", group: "research", path: "../docs/research/00-synthesis.md", title: { en: "Research synthesis", zh: "研究综合报告" }, hint: { en: "Design decisions", zh: "设计决策与经验" } },
  { id: "research-aeong", group: "research", path: "../docs/research/01-aeong.md", title: { en: "AeonG", zh: "AeonG 深度研究" }, hint: { en: "Storage architecture study", zh: "存储架构研究" } },
  { id: "research-aletheia", group: "research", path: "../docs/research/02-aletheiadb.md", title: { en: "AletheiaDB", zh: "AletheiaDB 深度研究" }, hint: { en: "Bitemporal graph study", zh: "双时态图研究" } },
  { id: "research-vmware", group: "research", path: "../docs/research/03-vmware-temporal-graph.md", title: { en: "VMware temporal graph", zh: "VMware 时态图研究" }, hint: { en: "Domain model study", zh: "领域模型研究" } },
  { id: "console", group: "console", path: "../frontend/README.md", title: { en: "Console guide", zh: "Console 指南" }, hint: { en: "Topcoat console: start, pages, tests", zh: "Topcoat 控制台：启动、页面、测试" } }
];

const examples = [
  { id: "guide", path: "../examples/README.md", format: "markdown", titleKey: "exampleGuide", hintKey: "exampleGuideDesc" },
  { id: "sweep", path: "../examples/sweep.json", format: "json", titleKey: "exampleSweep", hintKey: "exampleSweepDesc" },
  { id: "smoke", path: "../examples/smoke.ps1", format: "powershell", titleKey: "exampleSmoke", hintKey: "exampleSmokeDesc" },
  { id: "smoke-sh", path: "../examples/smoke.sh", format: "bash", titleKey: "exampleSmokeSh", hintKey: "exampleSmokeShDesc" }
];

const sourceCache = new Map();
const app = document.querySelector("#main");
const footer = document.querySelector("#site-footer");
let language = localStorage.getItem("netchronicle-site-language") === "zh" ? "zh" : "en";
let renderVersion = 0;
let currentExampleText = "";
let sceneFrame = 0;
let sceneMoment = 0;
let toastTimer = 0;

function text(key) {
  return translations[language][key];
}

function routeFromHash() {
  const [page, id] = location.hash.replace(/^#\/?/, "").split("/");
  if (page === "docs") return { page, id: id || "api" };
  if (page === "examples") return { page, id: id || "sweep" };
  return { page: "home", id: "" };
}

function updateHeader(route) {
  document.documentElement.lang = language === "zh" ? "zh-CN" : "en";
  document.title = language === "zh"
    ? "NetChronicle | 基础设施时态图"
    : "NetChronicle | Temporal graph for infrastructure";
  document.querySelector('[data-nav="home"]').textContent = text("navHome");
  document.querySelector('[data-nav="docs"]').textContent = text("navDocs");
  document.querySelector('[data-nav="examples"]').textContent = text("navExamples");
  document.querySelectorAll("[data-nav]").forEach((link) => {
    const active = link.dataset.nav === route.page || (route.page === "home" && link.dataset.nav === "home");
    if (active) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  });
  document.querySelectorAll("[data-lang]").forEach((button) => {
    button.setAttribute("aria-pressed", String(button.dataset.lang === language));
  });
  footer.innerHTML = `
    <span>${text("footerText")}</span>
    <div class="footer-links">
      <a href="#docs/readme-en">README</a>
      <a href="#docs/api">${text("navDocs")}</a>
      <a href="#docs/console">${text("consoleGuide")}</a>
      <span>${text("footerLicense")}</span>
    </div>`;
}

function homeTemplate() {
  const times = text("timeMarks");
  const queries = ["AS OF", "DURING", "DIFF", "TRAVERSE", "PATH"];
  const queryNames = language === "zh"
    ? ["时刻快照", "窗口查询", "时态比较", "指标遍历", "代价路径"]
    : ["AS OF", "DURING", "DIFF", "TRAVERSE", "PATH"];
  const quickStart = "cargo build --release\n./target/release/netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080";
  const consoleQuickStart = "cd frontend\n./scripts/dev.sh\n# Console : http://127.0.0.1:<port>\n# Backend : http://127.0.0.1:<port>";
  return `
    <section class="home-hero" aria-labelledby="hero-title">
      <canvas class="hero-canvas" id="topology-canvas" aria-label="Interactive temporal graph showing Namespace, Workload, Pod and Container entities with changing call edges"></canvas>
      <div class="hero-copy">
        <span class="eyebrow"><span class="eyebrow-dot"></span>${text("heroKicker")}</span>
        <h1 id="hero-title">${text("heroTitle")}</h1>
        <h2>${text("heroSubhead")}</h2>
        <p>${text("heroBody")}</p>
        <div class="hero-actions">
          <a class="button-primary" href="#docs/api">${text("heroDocs")} <span aria-hidden="true">-&gt;</span></a>
          <a class="button-secondary" href="#docs/console">${text("heroConsole")} <span aria-hidden="true">-&gt;</span></a>
          <a class="button-secondary" href="#examples/sweep">${text("heroExamples")}</a>
        </div>
      </div>
      <div class="hero-stamp"><span class="status-dot"></span>${text("sceneStamp")}</div>
      <div class="hero-timeline">
        <div class="timeline-copy">
          <span>${text("timelineLabel")}</span>
          <strong>${text("timelineTitle")}</strong>
        </div>
        <div>
          <input class="timeline-range" id="time-scrubber" type="range" min="0" max="2" step="1" value="0" aria-label="Scrub graph valid time">
          <div class="timeline-marks"><span>${times[0]}</span><span>${times[1]}</span><span>${times[2]}</span></div>
        </div>
        <div class="timeline-state">
          <span>${text("canvasAsOf")}</span>
          <strong id="timeline-output">${text("statusFrames")[0]}</strong>
        </div>
      </div>
    </section>
    <section class="section-wrap" aria-label="Project facts">
      <div class="metric-strip">
        <div class="metric-cell"><span class="metric-value">02</span><span class="metric-caption">${text("metricOne")}</span></div>
        <div class="metric-cell"><span class="metric-value">05</span><span class="metric-caption">${text("metricTwo")}</span></div>
        <div class="metric-cell"><span class="metric-value">01</span><span class="metric-caption">${text("metricThree")}</span></div>
      </div>
    </section>
    <section class="section-block section-wrap">
      <span class="eyebrow"><span class="eyebrow-dot"></span>${text("capabilityKicker")}</span>
      <h2 class="section-title">${text("capabilityTitle")}</h2>
      <p class="section-intro">${text("capabilityIntro")}</p>
      <div class="query-list">
        ${queries.map((query, index) => `
          <a class="query-row" href="#docs/api">
            <span class="query-code">0${index + 1}</span>
            <span class="query-name">${queryNames[index]}</span>
            <span class="query-description">${text("queryDescriptions")[index]}</span>
            <span class="query-arrow" aria-hidden="true">-&gt;</span>
          </a>`).join("")}
      </div>
    </section>
    <section class="architecture-band">
      <div class="section-wrap">
        <span class="eyebrow"><span class="eyebrow-dot"></span>${text("architectureKicker")}</span>
        <h2 class="section-title">${text("architectureTitle")}</h2>
        <div class="plane-diagram" aria-label="Storage architecture">
          <div class="plane-node graph-node"><span class="micro-label">01 / ${text("graphPlane")}</span><strong>Version chains</strong><p>${text("graphDescription")}</p></div>
          <span class="plane-arrow" aria-hidden="true">-&gt;</span>
          <div class="plane-node metric-node"><span class="micro-label">02 / ${text("metricPlane")}</span><strong>Metric series</strong><p>${text("metricDescription")}</p></div>
          <span class="plane-arrow" aria-hidden="true">-&gt;</span>
          <div class="plane-node"><span class="micro-label">03 / ${text("catalogPlane")}</span><strong>SQLite</strong><p>${text("catalogDescription")}</p></div>
        </div>
        <div class="architecture-note"><span>${text("architectureNote")}</span><a href="#docs/architecture">${text("readArchitecture")} -&gt;</a></div>
      </div>
    </section>
    <section class="start-section section-wrap">
      <div class="start-grid">
        <div class="start-copy">
          <span class="eyebrow"><span class="eyebrow-dot"></span>${text("startKicker")}</span>
          <h2 class="section-title">${text("startTitle")}</h2>
          <p>${text("startBody")}</p>
          <div class="start-actions">
            <a class="button-primary" href="#docs/api">${text("startDocs")} <span aria-hidden="true">-&gt;</span></a>
            <a class="start-text-link" href="#docs/console">${text("startConsole")} <span aria-hidden="true">-&gt;</span></a>
            <a class="start-text-link" href="#examples/smoke-sh">${text("startSmoke")} <span aria-hidden="true">-&gt;</span></a>
          </div>
        </div>
        <div class="terminal-stack">
          <div class="terminal-block">
            <div class="terminal-head"><span>${text("engineTerminalLabel")}</span><span>${text("engineTerminalTag")}</span></div>
            <pre><code>${escapeHtml(quickStart)}</code></pre>
          </div>
          <div class="terminal-block">
            <div class="terminal-head"><span>${text("consoleTerminalLabel")}</span><span>${text("consoleTerminalTag")}</span></div>
            <pre><code>${escapeHtml(consoleQuickStart)}</code></pre>
          </div>
        </div>
      </div>
    </section>`;
}

function docsTemplate(selected) {
  const groups = [
    { key: "project", label: text("groupProject") },
    { key: "console", label: text("groupConsole") },
    { key: "reference", label: text("groupReference") },
    { key: "research", label: text("groupResearch") }
  ];
  return `
    <section class="page-intro">
      <span class="eyebrow"><span class="eyebrow-dot"></span>${text("docsEyebrow")}</span>
      <h1>${text("docsTitle")}</h1>
      <p>${text("docsIntro")}</p>
    </section>
    <section class="docs-layout">
      <aside class="docs-sidebar" aria-label="Document index">
        ${groups.map((group) => `
          <div class="sidebar-group">
            <span class="sidebar-label">${group.label}</span>
            ${documents.filter((doc) => doc.group === group.key).map((doc) => `
              <button type="button" class="doc-link" data-doc="${doc.id}" aria-current="${doc.id === selected.id ? "page" : "false"}">
                <strong>${doc.title[language]}</strong><small>${doc.hint[language]}</small>
              </button>`).join("")}
          </div>`).join("")}
      </aside>
      <article class="doc-reader">
        <div class="reader-toolbar">
          <span class="reader-path">${text("sourceFile")} / ${selected.path.replace("../", "")}</span>
          <div class="reader-actions">
            <a href="${selected.path}" target="_blank" rel="noopener">${text("openSource")}</a>
          </div>
        </div>
        <div class="markdown-body" data-doc-content aria-live="polite"><div class="loading-state">${text("loading")}</div></div>
      </article>
    </section>`;
}

function examplesTemplate(selected) {
  return `
    <section class="page-intro">
      <span class="eyebrow"><span class="eyebrow-dot"></span>${text("examplesEyebrow")}</span>
      <h1>${text("examplesTitle")}</h1>
      <p>${text("examplesIntro")}</p>
    </section>
    <section class="examples-layout">
      <aside class="examples-sidebar" aria-label="Example files">
        <div class="sidebar-group">
          <span class="sidebar-label">examples/</span>
          ${examples.map((example) => `
            <button type="button" class="example-link" data-example="${example.id}" aria-current="${example.id === selected.id ? "page" : "false"}">
              <strong>${text(example.titleKey)}</strong><small>${text(example.hintKey)}</small>
            </button>`).join("")}
        </div>
      </aside>
      <article class="example-reader">
        <p class="example-summary">${text(selected.hintKey)}</p>
        <div class="reader-toolbar">
          <span class="reader-path">${text("sourceFile")} / ${selected.path.replace("../", "")}</span>
          <div class="reader-actions"><a href="${selected.path}" target="_blank" rel="noopener">${text("openSource")}</a></div>
        </div>
        <div data-example-content><div class="loading-state">${text("loading")}</div></div>
      </article>
    </section>`;
}

async function loadSource(path) {
  if (sourceCache.has(path)) return sourceCache.get(path);
  const response = await fetch(path);
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  const contents = await response.text();
  sourceCache.set(path, contents);
  return contents;
}

async function render() {
  const version = ++renderVersion;
  stopScene();
  const route = routeFromHash();
  updateHeader(route);

  if (route.page === "docs") {
    const selected = documents.find((doc) => doc.id === route.id) || documents[2];
    app.innerHTML = docsTemplate(selected);
    try {
      const contents = await loadSource(selected.path);
      if (version !== renderVersion) return;
      const target = document.querySelector("[data-doc-content]");
      target.innerHTML = renderMarkdown(contents, selected.path);
    } catch (error) {
      if (version !== renderVersion) return;
      document.querySelector("[data-doc-content]").innerHTML = `<div class="error-state">${text("loadError")}</div>`;
    }
    return;
  }

  if (route.page === "examples") {
    const selected = examples.find((example) => example.id === route.id) || examples[1];
    app.innerHTML = examplesTemplate(selected);
    try {
      const contents = await loadSource(selected.path);
      if (version !== renderVersion) return;
      const target = document.querySelector("[data-example-content]");
      if (selected.format === "markdown") {
        target.innerHTML = `<div class="markdown-body example-markdown">${renderMarkdown(contents, selected.path)}</div>`;
      } else {
        currentExampleText = contents;
        target.innerHTML = `
          <div class="code-viewer">
            <div class="code-viewer-head"><span>${selected.format.toUpperCase()}</span><button class="text-button" type="button" data-copy>${text("copy")}</button></div>
            <pre><code>${escapeHtml(contents)}</code></pre>
          </div>`;
      }
    } catch (error) {
      if (version !== renderVersion) return;
      document.querySelector("[data-example-content]").innerHTML = `<div class="error-state">${text("loadError")}</div>`;
    }
    return;
  }

  app.innerHTML = homeTemplate();
  startScene();
}

function escapeHtml(value) {
  return String(value).replace(/[&<>"']/g, (char) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;"
  })[char]);
}

function slugify(value) {
  return value.toLowerCase().replace(/[^a-z0-9\u4e00-\u9fff]+/g, "-").replace(/^-|-$/g, "") || "section";
}

function findDocumentForUrl(url) {
  return documents.find((doc) => new URL(doc.path, document.baseURI).pathname === url.pathname);
}

function findExampleForUrl(url) {
  return examples.find((example) => new URL(example.path, document.baseURI).pathname === url.pathname);
}

function renderLink(label, rawHref, sourcePath) {
  const href = rawHref.trim();
  if (href.startsWith("#")) {
    return `<a href="#" data-doc-anchor="${escapeHtml(slugify(decodeURIComponent(href.slice(1))))}">${label}</a>`;
  }
  let url;
  try {
    url = new URL(href, new URL(sourcePath, document.baseURI));
  } catch (error) {
    return label;
  }
  if (!["http:", "https:", "mailto:"].includes(url.protocol)) return label;
  const doc = findDocumentForUrl(url);
  if (doc) return `<a href="#docs/${doc.id}">${label}</a>`;
  const example = findExampleForUrl(url);
  if (example) return `<a href="#examples/${example.id}">${label}</a>`;
  const external = url.origin !== location.origin;
  return `<a href="${escapeHtml(url.href)}"${external ? ' target="_blank" rel="noopener noreferrer"' : ""}>${label}</a>`;
}

function renderImage(alt, rawHref, sourcePath) {
  let url;
  try {
    url = new URL(rawHref.trim(), new URL(sourcePath, document.baseURI));
  } catch (error) {
    return escapeHtml(alt);
  }
  if (!["http:", "https:"].includes(url.protocol)) return escapeHtml(alt);
  const source = escapeHtml(url.href);
  return `<a href="${source}" target="_blank" rel="noopener"><img src="${source}" alt="${escapeHtml(alt)}" loading="lazy"></a>`;
}

function renderInline(raw, sourcePath) {
  const tokens = [];
  const preserve = (html) => {
    const index = tokens.push(html) - 1;
    return `\u0000${index}\u0000`;
  };
  let line = raw.replace(/`([^`]+)`/g, (_, code) => preserve(`<code>${escapeHtml(code)}</code>`));
  line = line.replace(/!\[([^\]]*)\]\(([^)]+)\)/g, (_, alt, href) => preserve(renderImage(alt, href, sourcePath)));
  line = escapeHtml(line);
  line = line.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, label, href) => preserve(renderLink(label, href, sourcePath)));
  line = line.replace(/\*\*(.+?)\*\*/g, "<strong>$1</strong>");
  line = line.replace(/\*(.+?)\*/g, "<em>$1</em>");
  line = line.replace(/\u0000(\d+)\u0000/g, (_, index) => tokens[Number(index)]);
  return line;
}

function isBlockStart(line) {
  return /^\s*(#{1,6}\s|```|~~~|>|[-*+]\s|\d+\.\s)/.test(line) || /^\s*\|.*\|\s*$/.test(line) || /^\s*(---+|___+|\*\*\*+)\s*$/.test(line);
}

function splitTableRow(line) {
  return line.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((cell) => cell.trim());
}

function renderMarkdown(markdown, sourcePath) {
  const lines = markdown.replace(/\r/g, "").split("\n");
  const output = [];
  const headingCounts = new Map();
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (!line.trim()) {
      index += 1;
      continue;
    }
    const fence = line.match(/^\s*(```+|~~~+)\s*([\w+-]*)/);
    if (fence) {
      const body = [];
      index += 1;
      while (index < lines.length && !new RegExp(`^\\s*${fence[1][0]}{${fence[1].length},}\\s*$`).test(lines[index])) {
        body.push(lines[index]);
        index += 1;
      }
      index += 1;
      const lang = fence[2] ? ` data-language="${escapeHtml(fence[2])}"` : "";
      output.push(`<pre${lang}><code>${escapeHtml(body.join("\n"))}</code></pre>`);
      continue;
    }
    const heading = line.match(/^\s*(#{1,6})\s+(.+?)\s*#*\s*$/);
    if (heading) {
      const level = heading[1].length;
      const title = heading[2];
      const baseId = slugify(title.replace(/`/g, ""));
      const count = headingCounts.get(baseId) || 0;
      headingCounts.set(baseId, count + 1);
      const id = count ? `${baseId}-${count + 1}` : baseId;
      output.push(`<h${level} id="${id}">${renderInline(title, sourcePath)}</h${level}>`);
      index += 1;
      continue;
    }
    if (/^\s*(---+|___+|\*\*\*+)\s*$/.test(line)) {
      output.push("<hr>");
      index += 1;
      continue;
    }
    if (/^\s*\|.*\|\s*$/.test(line) && index + 1 < lines.length && /^\s*\|?\s*:?-{3,}/.test(lines[index + 1])) {
      const headers = splitTableRow(line);
      index += 2;
      const rows = [];
      while (index < lines.length && /^\s*\|.*\|\s*$/.test(lines[index])) {
        rows.push(splitTableRow(lines[index]));
        index += 1;
      }
      output.push(`<table><thead><tr>${headers.map((cell) => `<th>${renderInline(cell, sourcePath)}</th>`).join("")}</tr></thead><tbody>${rows.map((row) => `<tr>${headers.map((_, cellIndex) => `<td>${renderInline(row[cellIndex] || "", sourcePath)}</td>`).join("")}</tr>`).join("")}</tbody></table>`);
      continue;
    }
    if (/^\s*>/.test(line)) {
      const quote = [];
      while (index < lines.length && /^\s*>/.test(lines[index])) {
        quote.push(lines[index].replace(/^\s*>\s?/, ""));
        index += 1;
      }
      output.push(`<blockquote>${quote.map((part) => `<p>${renderInline(part, sourcePath)}</p>`).join("")}</blockquote>`);
      continue;
    }
    const listMatch = line.match(/^\s*((?:[-*+])|(?:\d+\.))\s+(.+)$/);
    if (listMatch) {
      const ordered = /^\d/.test(listMatch[1]);
      const items = [];
      while (index < lines.length) {
        const item = lines[index].match(/^\s*((?:[-*+])|(?:\d+\.))\s+(.+)$/);
        if (!item || /^\d/.test(item[1]) !== ordered) break;
        items.push(`<li>${renderInline(item[2], sourcePath)}</li>`);
        index += 1;
      }
      const tag = ordered ? "ol" : "ul";
      output.push(`<${tag}>${items.join("")}</${tag}>`);
      continue;
    }
    const paragraph = [line.trim()];
    index += 1;
    while (index < lines.length && lines[index].trim() && !isBlockStart(lines[index])) {
      paragraph.push(lines[index].trim());
      index += 1;
    }
    output.push(`<p>${renderInline(paragraph.join(" "), sourcePath)}</p>`);
  }
  return output.join("\n");
}

function startScene() {
  sceneMoment = 0;
  const slider = document.querySelector("#time-scrubber");
  if (slider) {
    slider.addEventListener("input", () => {
      sceneMoment = Number(slider.value);
      const output = document.querySelector("#timeline-output");
      if (output) output.textContent = text("statusFrames")[sceneMoment];
      drawTopology();
    });
  }
  drawTopology();
  if (!window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
    const animate = () => {
      drawTopology(performance.now());
      sceneFrame = requestAnimationFrame(animate);
    };
    sceneFrame = requestAnimationFrame(animate);
  }
}

function stopScene() {
  if (sceneFrame) cancelAnimationFrame(sceneFrame);
  sceneFrame = 0;
}

function drawTopology(time = 0) {
  const canvas = document.querySelector("#topology-canvas");
  if (!canvas) return;
  const rect = canvas.getBoundingClientRect();
  if (!rect.width || !rect.height) return;
  const ratio = Math.min(window.devicePixelRatio || 1, 2);
  canvas.width = Math.round(rect.width * ratio);
  canvas.height = Math.round(rect.height * ratio);
  const context = canvas.getContext("2d");
  context.setTransform(ratio, 0, 0, ratio, 0, 0);
  context.fillStyle = "#142720";
  context.fillRect(0, 0, rect.width, rect.height);

  const mobile = rect.width < 700;
  const gridStart = mobile ? 0 : rect.width * 0.43;
  context.strokeStyle = "rgba(204, 229, 210, 0.075)";
  context.lineWidth = 1;
  for (let x = gridStart; x < rect.width; x += 38) {
    context.beginPath();
    context.moveTo(x, 0);
    context.lineTo(x, rect.height);
    context.stroke();
  }
  for (let y = 16; y < rect.height; y += 38) {
    context.beginPath();
    context.moveTo(gridStart, y);
    context.lineTo(rect.width, y);
    context.stroke();
  }

  const rawNodes = [
    { id: "ns", x: 0.57, y: 0.23, name: "prod", level: 0, color: "#c9ef5b" },
    { id: "workload", x: 0.72, y: 0.23, name: "checkout", level: 1, color: "#75c9d6" },
    { id: "pod", x: 0.75, y: 0.48, name: "checkout-7d9f", level: 2, color: "#f1bd58" },
    { id: "api", x: 0.91, y: 0.48, name: "api-7d9", level: 3, color: "#f47e67" },
    { id: "db", x: 0.84, y: 0.77, name: "db-1", level: 3, color: "#f47e67" },
    { id: "cache", x: 0.59, y: 0.77, name: "cache-1", level: 3, color: "#f47e67" }
  ];
  const mobilePositions = {
    ns: [0.14, 0.54],
    workload: [0.82, 0.54],
    pod: [0.14, 0.68],
    api: [0.82, 0.68],
    db: [0.82, 0.81],
    cache: [0.14, 0.81]
  };
  const nodes = rawNodes.map((node) => ({
    ...node,
    x: rect.width * (mobile ? mobilePositions[node.id][0] : node.x),
    y: rect.height * (mobile ? mobilePositions[node.id][1] : node.y)
  }));
  const byId = Object.fromEntries(nodes.map((node) => [node.id, node]));
  const hierarchy = [["ns", "workload"], ["workload", "pod"], ["pod", "api"]];
  const callStates = [
    [["api", "db"], ["api", "cache"]],
    [["api", "db"]],
    [["api", "cache"]]
  ];

  function drawEdge(sourceId, targetId, color, width, dashed, pulse) {
    const source = byId[sourceId];
    const target = byId[targetId];
    context.save();
    context.strokeStyle = color;
    context.lineWidth = width;
    context.setLineDash(dashed ? [5, 6] : []);
    context.beginPath();
    context.moveTo(source.x, source.y);
    context.lineTo(target.x, target.y);
    context.stroke();
    context.setLineDash([]);
    if (pulse) {
      const progress = ((time / 2300 + (source.x / rect.width)) % 1);
      const px = source.x + (target.x - source.x) * progress;
      const py = source.y + (target.y - source.y) * progress;
      context.fillStyle = color;
      context.beginPath();
      context.arc(px, py, 3, 0, Math.PI * 2);
      context.fill();
    }
    context.restore();
  }

  hierarchy.forEach(([source, target]) => drawEdge(source, target, "rgba(201, 239, 91, 0.74)", 1.6, false, false));
  callStates[sceneMoment].forEach(([source, target]) => drawEdge(source, target, "rgba(244, 126, 103, 0.9)", 1.8, true, true));

  const levels = text("canvasLayer");
  nodes.forEach((node) => {
    context.fillStyle = node.color;
    context.beginPath();
    context.arc(node.x, node.y, node.level < 2 ? 7 : 6, 0, Math.PI * 2);
    context.fill();
    context.strokeStyle = "rgba(245, 249, 242, 0.45)";
    context.lineWidth = 1;
    context.beginPath();
    context.arc(node.x, node.y, node.level < 2 ? 13 : 12, 0, Math.PI * 2);
    context.stroke();
    const alignRight = mobile
      ? ["workload", "api", "db"].includes(node.id)
      : ["pod", "api"].includes(node.id);
    context.textAlign = alignRight ? "right" : "left";
    const labelX = node.x + (alignRight ? -15 : 15);
    context.fillStyle = "#e5eee7";
    context.font = `${mobile ? 10 : 11}px Cascadia Code, Consolas, monospace`;
    context.fillText(mobile ? node.name : `${node.name} / ${levels[node.level]}`, labelX, node.y - 2);
    if (!mobile) {
      context.fillStyle = "#91a69a";
      context.font = "10px Cascadia Code, Consolas, monospace";
      context.fillText(node.level === 0 ? "kind: Namespace" : `kind: ${["Namespace", "Workload", "Pod", "Container"][node.level]}`, labelX, node.y + 13);
    }
  });

  context.fillStyle = "#9fb5a7";
  context.font = "10px Cascadia Code, Consolas, monospace";
  context.textAlign = "right";
  context.fillText("VALID-TIME SNAPSHOT / 0" + (sceneMoment + 1), rect.width - 26, 34);
}

function showToast(message) {
  const toast = document.querySelector("#toast");
  toast.textContent = message;
  toast.classList.add("is-visible");
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => toast.classList.remove("is-visible"), 1800);
}

document.addEventListener("click", async (event) => {
  const languageButton = event.target.closest("[data-lang]");
  if (languageButton) {
    language = languageButton.dataset.lang;
    localStorage.setItem("netchronicle-site-language", language);
    await render();
    return;
  }

  const docButton = event.target.closest("[data-doc]");
  if (docButton) {
    location.hash = `#docs/${docButton.dataset.doc}`;
    return;
  }

  const exampleButton = event.target.closest("[data-example]");
  if (exampleButton) {
    location.hash = `#examples/${exampleButton.dataset.example}`;
    return;
  }

  const anchor = event.target.closest("[data-doc-anchor]");
  if (anchor) {
    event.preventDefault();
    const target = document.getElementById(anchor.dataset.docAnchor);
    target?.scrollIntoView({ behavior: "smooth", block: "start" });
    return;
  }

  if (event.target.closest("[data-copy]")) {
    try {
      await navigator.clipboard.writeText(currentExampleText);
      showToast(text("copied"));
    } catch (error) {
      showToast(text("copyFailed"));
    }
  }
});

window.addEventListener("hashchange", render);
window.addEventListener("resize", () => {
  if (routeFromHash().page === "home") drawTopology();
});
render();
