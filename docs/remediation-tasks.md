# NetChronicle 修复任务清单（Remediation Tasks）

- **生成日期**：2026-12-14（2026-12-15 纳入前端应用联动复核）
- **依据**：2026-12-14 项目状态分析（只读审计 + 实测复现）；2026-12-15 前端应用（`frontend/`）审计
- **范围**：`crates/nc-core`、`crates/nc-meta`、`crates/nc-server`、`frontend/`、`docs/`（含 `docs/frontend-api-inventory.md`）、`examples/`、`website/` 及工程化基建
- **状态**：P0（NC-001–NC-005）已完成；P1 的 NC-006–NC-015 已完成；P2 的 NC-016–NC-022 已完成（2026-12-15/16/17/18/19）；修复计划的全部任务已收口，发布候选 v0.2 的 gate 见 [docs/release-checklist.md](release-checklist.md) 与 [CHANGELOG.md](../CHANGELOG.md)；前端 app 已落地（2026-12-15，基于提交 `2827049` 复核）
- **规模估算**：S（≤0.5 天）、M（1–2 天）、L（3–5 天），单人估算，仅用于排序参考

## 0. 优先级与执行约定

| 优先级 | 定义 | 完成时点 |
|---|---|---|
| **P0** | 发布阻断：可导致已 ACK 数据丢失、启动失败、实体身份/标签污染 | 任何对外发布或承载真实数据之前必须全部完成 |
| **P1** | 高风险：在错误、并发、边界场景下返回错误结果或丢数据，或明显不可扩展 | P0 之后、试点（pilot）之前完成 |
| **P2** | 契约、配置、工程化、性能优化与文档收尾 | 试点到 v0.2 之前完成；部分可并行 |

### 0.1 前端应用（`frontend/`）与任务联动约定

2026-12-15 起仓库包含独立前端应用 **NetChronicle Console**（[frontend/README.md](../frontend/README.md)，Topcoat v0.12.1 SSR，
Rust 1.99 / edition 2024，独立 Cargo workspace，不在根 workspace 中）。浏览器只访问 console，
console 服务端调用全部 19 个 `/v1` JSON 端点（默认无鉴权/CORS；NC-021 起可用服务端 `NC_API_TOKEN` bearer 与可选 `NC_CORS_ORIGINS`）；页面覆盖 `/`、`/graph`、`/traverse`、
`/path`、`/history`、`/metrics`、`/changes`、`/write`、`/jobs`、`/api`。客户端模型/错误处理在
`frontend/src/client/{mod,models}.rs`，页面在 `frontend/src/app/_console/*.rs`，测试在
`frontend/tests/` + `frontend/tests/fixtures/`、`frontend/scripts/smoke_check.py` 与
`frontend/e2e/tests/`；测试基线见 [frontend/docs/testing.md](../frontend/docs/testing.md)，后端 API 审计快照见
[frontend-api-inventory.md](frontend-api-inventory.md)。

当前基线（2026-12-19，NC-008–NC-022 完成后）：

- 后端：默认 `cargo test --workspace` **248 passed / 0 ignored**；`--all-features` **321 passed / 0 ignored**（1.88.0 与 1.99.1 均通过）。
- 前端：103 个 Rust tests（42 unit + 26 routes + 35 pages）、`scripts/smoke.sh` **253** 项 HTTP 检查（配置 `NC_API_TOKEN` 时 260）、
  Playwright E2E 49 个用例（默认 48 通过 + 1 个 auth-only skip；带 token 的 47 个 auth specs 通过；`frontend/docs/testing.md`）。
- 性能（NC-016 后，full 3-run 中位数）：`./scripts/bench.sh --profile smoke` 116/116；
  10,050 实体 / 100,000 关系 / 218,050 版本上 AS OF ~40 ms、DURING ~107 ms、DIFF ~45 ms、
  TRAVERSE 0.87/0.06 ms、PATH 4.84/0.14 ms、200 边 overlay 11.8 ms；console overlay 0.394 s。
  NC-015 对比基线见 `docs/performance-baseline.json`，NC-016 结果见 `docs/performance-nc016.json`
  与 `docs/performance.md`。
- 工程化（NC-019）：`.github/workflows/ci.yml` 覆盖 push/PR：后端 Rust 1.88.0 MSRV 与 1.99.1 两条
  工具链（fmt/clippy/rustdoc -D warnings/test 默认+all-features/--locked）、前端 fmt/clippy/test + 253
  smoke、benchmark smoke、link checker；`.github/workflows/e2e.yml` 每周/手动跑 49 Playwright（默认 48 通过+1 auth-only skip）。
  前端 clippy 27 lib + 4 test lint 已清零；rustdoc 4 warnings 清零；`LICENSE` 由误放的 MIT 文本统一为
  Apache-2.0 并补 NOTICE；`frontend/docs/fixture-refresh.md` 定义 fixture 刷新/门禁。
- 安全与运维（NC-021）：可选 bearer token（`NC_API_TOKEN`，默认关；保护除 3 个健康探针外的 `/v1/*` 与 `/metrics`）、
  可选 CORS（`NC_CORS_ORIGINS`）、每 IP 令牌桶（`NC_RATE_LIMIT_RPS/BURST`）、并发闸门（`NC_MAX_IN_FLIGHT`）、
  请求超时（`NC_REQUEST_TIMEOUT_MS`）、`/v1/health/live` 与 `/v1/health/ready`（200/503 实时存储探测）、
  结构化访问日志/`x-request-id`、Prometheus `/metrics`；console BFF 服务端 token、可配置超时、401/403/408/429/503
  + Retry-After 错误面板、动态 `/api` 安全/limits、Origin/Sec-Fetch-Site CSRF 守卫；运维手册 `docs/operations.md`。
- 前端现有说明：`/api` 页与 README 将单写者、metric 窗口、DURING/history、拓扑 tx 与指标时间边界、查询分页/排序/存在性、统一错误信封与校验、anchor 统计、typed OpenAPI schema/capabilities、change-feed cursor/gap 作为契约说明；
  “无认证/无 CORS、OpenAPI component schema 覆盖范围”等
  契约边界记录在 `frontend/README.md`、`/api` 页或 `docs/frontend-api-inventory.md`。这些必须随对应
  任务一起消除或改写。

联动规则：

1. **每个任务都评估前端影响**。结论分四类：`无代码改动`、`仅回归`、`已完成适配`、`需改`（可附范围说明，
   如轻量：脚本/文档/CI、较大、网站/文档等）；汇总见 1.1，详细动作见各任务“前端联动”与工作项/验收标准。
2. **需改的任务同批交付前端切片**：受影响的前端模型、页面、fixtures、测试、smoke、e2e、README 与
   `/api` 文案必须在同一任务内更新；不得只修后端而让前端继续展示旧 workaround/known issue。
   仅回归的任务至少运行受影响的前端页面测试与 `scripts/smoke.sh`（涉及交互时跑相关 e2e spec）。
3. **前端夹具与审计快照不是活契约**：`frontend/tests/fixtures/` 是 2026-12-15 从真实后端捕获的夹具，
   响应形状变化时必须刷新；`docs/frontend-api-inventory.md` 是同一时期的后端 API 审计快照，
   不自动跟随实现，由 NC-022 统一标注/更新，避免与 `docs/api.md` 冲突。
4. **双工作区/双工具链**：后端 MSRV 1.88（原 1.82 声明经 NC-019 实测不成立：锁定依赖需 1.88），前端要求 Rust 1.99（edition 2024）。根 `cargo test` /
   `cargo clippy` / `cargo fmt` 不覆盖前端；前端统一用 `frontend/scripts/{test,smoke,e2e}.sh`
   或 `cd frontend && cargo ...`。CI 双工具链与前端门禁已由 NC-019 落地（`.github/workflows/ci.yml`）。
5. **不新增独立前端任务编号**：前端切片随对应 NC 任务交付；跨任务 CI/安全/文档/发布分别由
   NC-019 / NC-021 / NC-022 收口；前端自身增强（关系/metric 查询、实时更新、视觉回归等）列入 Backlog。

### 0.2 执行原则

1. **按编号顺序推进**：任务只依赖编号更小的任务；优先级顺序为 P0（NC-001–NC-005）→ P1（NC-006–NC-015）→ P2（NC-016–NC-022）。
2. **测试先行**：NC-001 建立的故障注入/崩溃测试是 P0 修复的验收依据；每个 P0 缺陷先有可稳定复现的失败用例，修复后转绿。
3. **不允许仅靠人工验证**：涉及崩溃、并发、失败路径的验收必须自动化；测试不能依赖 `sleep` 碰运气，使用 failpoint、channel、条件变量或子进程 `SIGKILL`。
4. **契约与文档同改**：涉及 API 语义、配置、错误码、状态统计的变更，必须在同一提交内更新 `README.md`、`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md` 与测试。
5. **默认单写者**：NC-008 已通过 `data.lock` 强制执行单写者；文档/注释不得暗示多个进程可共享同一数据目录或任意进程可 claim 任务。
6. **流程前置说明**：Git 与 LICENSE 已落地（2026-12-15 复核）；NC-019 已完成 CI、双工具链、rustdoc、测试计数与前端门禁（`ci.yml`/`e2e.yml`、`CONTRIBUTING.md`）。
7. **范围控制**：本清单只覆盖状态分析中识别的问题；compaction、t-digest、增量快照、多写者、指标事务时间等列入末尾 Backlog，不在本轮顺手扩张。
8. **前端 app 同步**：涉及 API/CLI 契约、错误/状态字段、已知缺陷修复或页面文案的任务，必须先按 1.1 判断前端联动；标为“需改”的任务必须包含对应 `frontend/` 改动与测试，已修复缺陷不得继续在 `/api`、页面提示或 README 中作为“known issue”保留。
9. **区分两个工作区**：不要把 `frontend/` 并入后端 workspace，也不要让前端 Rust 1.99 的需求改变后端 1.88 MSRV；前端验证走 `frontend/scripts/*`，并确保不把后端 token 暴露到浏览器（BFF 模式）。

## 1. 任务总览（按执行顺序）

| 顺序 | ID | 优先级 | 任务 | 直接依赖 | 规模 | 状态 | 前端联动 |
|---:|---|---|---|---|---|---|---|
| 1 | NC-001 | P0 | 崩溃/并发测试基座与缺陷复现用例 | — | M | 已完成 | 无代码（测试基座） |
| 2 | NC-002 | P0 | 修复 WAL 打开定位、torn-tail 截断与追加语义 | NC-001 | S | 已完成 | 仅回归 |
| 3 | NC-003 | P0 | 恢复图符号表与全部 ID 高水位 | NC-001, NC-002 | M/L | 已完成 | 仅回归 |
| 4 | NC-004 | P0 | 提交路径原子化、全量预校验与 WAL 失败语义 | NC-001, NC-002 | M | 已完成 | 已完成适配 |
| 5 | NC-005 | P0 | checkpoint 原子协议、单飞互斥与失败重挂 | NC-001, NC-002, NC-004 | M | 已完成 | 仅回归 |
| 6 | NC-006 | P1 | 指标 ACK/flush 可见性与失败恢复 | NC-001 | M | 已完成 | 已完成适配 |
| 7 | NC-007 | P1 | 指标 segment/SQLite catalog 一致性、启动对账与 GC 安全 | NC-001, NC-006 | L | 已完成 | 已完成适配 |
| 8 | NC-008 | P1 | 单写者目录锁、worker 租约与任务生命周期保护 | NC-001, NC-005, NC-007 | M | 已完成 | 已完成适配 |
| 9 | NC-009 | P1 | PATH 查询正确性与 metric 窗口语义 | NC-001 | M | 已完成 | 已完成适配 |
| 10 | NC-010 | P1 | DURING 端点不变量与同 `vt_from` 纠正/零长度版本 | NC-001 | S/M | 已完成 | 已完成适配 |
| 11 | NC-011 | P1 | 变更 feed 分页游标、重启/溢出 gap 语义 | NC-001 | S/M | 已完成 | 已完成适配 |
| 12 | NC-012 | P1 | 双时态语义对齐：DURING/DIFF `tx` 支持与指标时间边界 | NC-001 | M | 已完成 | 已完成适配 |
| 13 | NC-013 | P1 | 查询结果契约：存在性、limit/truncated、确定性排序与分页 | NC-001, NC-009, NC-010, NC-012 | M | 已完成 | 已完成适配 |
| 14 | NC-014 | P1 | HTTP 错误信封与请求校验统一 | NC-001, NC-012 | M | 已完成 | 已完成适配 |
| 15 | NC-015 | P1 | 性能基准与规模测试基座 | NC-001, NC-005, NC-007, NC-009, NC-010, NC-013 | M | 已完成 | 已完成回归（console 规模验收） |
| 16 | NC-016 | P2 | 邻接/identity/series 索引与查询路径优化 | NC-015 | L | 已完成 | 已完成回归（无代码改动） |
| 17 | NC-017 | P2 | CLI/配置一致性：`NC_ANCHOR_STRIDE`、`info`/`demo`、配置表 | NC-008 | S | 已完成 | 已完成适配（脚本核对/文档） |
| 18 | NC-018 | P2 | 统计、OpenAPI schema 与 API 文档细节修正 | NC-001, NC-009, NC-010, NC-012, NC-013, NC-014 | M | 已完成 | 已完成适配 |
| 19 | NC-019 | P2 | 工程化基建：Git、LICENSE、CI、MSRV、rustdoc、`.gitignore` | — | S/M | 已完成 | 已完成适配（CI/工具链） |
| 20 | NC-020 | P2 | 网站定位与示例修复（website、smoke.ps1） | NC-012, NC-014, NC-018 | S/M | 已完成 | 已完成适配（网站/文档/示例） |
| 21 | NC-021 | P2 | 安全与运维补强：鉴权、CORS、超时/限流、健康检查、可观测性 | NC-008, NC-014, NC-019 | M | 已完成 | 已完成适配 |
| 22 | NC-022 | P2 | 文档一致性收尾与发布说明 | NC-012, NC-014, NC-017, NC-018, NC-019, NC-020, NC-021 | S | 已完成 | 已完成适配（文档/截图/发布） |

> 说明：状态分析中的 4 个 P0 问题落实为 NC-002–NC-005；NC-001 是验证这些修复所必需的测试基座，列为 P0 前置任务。

### 1.1 前端联动矩阵（逐任务复核）

| ID | 前端结论 | 主要路由 / 前端模块 | 必须联动内容（摘要） |
|---|---|---|---|
| NC-001 | 无代码改动（已有独立测试基座） | `frontend/tests`、`scripts/smoke.sh`、`scripts/e2e.sh` | 前端已有 80 Rust tests / 214 smoke / 47 e2e；由 NC-019 接入 CI，后续契约修复时刷新夹具。 |
| NC-002 | 仅回归 | `/`、`/changes` | 重启后 WAL 恢复与 change-ring 空态提示无需改动；跑前端 smoke/e2e 重启场景。 |
| NC-003 | 仅回归 | 种子/夹具 | 前端依赖全新 data-dir 的固定初始 ID；保持 fresh-dir 夹具，不跨重启硬编码 ID。 |
| NC-004 | 已完成适配 | `/write` | 批量错误保留草稿、整批回滚/非幂等说明已在；NC-014 后复核错误信封与文案。 |
| NC-005 | 仅回归 | `/jobs`、`/` | checkpoint 实际 `commit_seq`/WAL 截断已作为 `detail` 展示；回归 jobs/关机路径。 |
| NC-006 | 已完成适配 | `/write`、`/metrics`、`/api` | ACK 缓冲与持久性文案已在；核对最终措辞，可选补 flush 失败重试说明。 |
| NC-007 | 已完成适配 | `/`、`/api`、`client/models.rs` | `metrics_reconciliation`（含 sidecar 字段）、降级 health 与 warnings 已渲染；可选展示细分计数。 |
| NC-008 | 已完成适配 | `/jobs`、`client/{mod,models}.rs`、`stack.sh`、测试 | 同步 run 响应与 workers-disabled 文案已落地；`/api` 单写者说明、`stack.sh` 锁/优雅退出提示、jobs 测试与 smoke/e2e 已更新。 |
| NC-009 | 已完成适配 | `/path`、`/traverse`、`/api`、测试 | NC-009 告警/规避已删除；metric 窗口 400 契约、缺失样本/负值策略、字段一致性与文档/测试已同步。 |
| NC-010 | 已完成适配 | `/graph` DURING、`/history`、`/api`、测试 | DURING 正长度/有效区间语义与表头已更新；history 移除零长度告警与 NC-010b 说明；`/api` 改为 “DURING and history”；fixtures/pages/e2e/smoke 已同步。 |
| NC-011 | 已完成适配 | `/changes`、`/` 预览、`client/models.rs`、`/api` | `cursor`/`next_cursor`/`has_more`/`gap`/`oldest_cursor` 契约已落地；移除 NC-011 告警与大 limit 重试，新增 gap/resync 与 has_more 展示；fixtures/mock/pages/e2e/smoke 同步。 |
| NC-012 | 已完成适配 | `/graph` DURING/DIFF、`/metrics`、`/api`、测试 | 增加 `tx` 表单/参数/展示；DIFF 快照带 tx；说明 `tx` 仅拓扑、指标无事务时间；旧“无 tx”缺口说明已移除。 |
| NC-013 | 已完成适配 | `/graph`、`/traverse`、`/path`、`/history`、client、测试 | 分页 cursor/next_cursor/limit/total/has_more、确定性排序、存在性 404、exact-fit 修正与 mock/夹具/e2e/smoke 已落地；旧“假阳性 truncated”告警已移除。 |
| NC-014 | 已完成适配 | `client/mod.rs`、`/graph` 校验、`/api`、测试 | 统一 JSON 错误信封（含 405/413/415/422）、错误标题/状态镜像、校验对齐与 `/api` “Errors and validation”；旧双格式 caveat 已清除/更新。 |
| NC-015 | 已完成回归 | 关键页面 | 10,050 实体/100,000 关系夹具下关键页均 HTTP 200/无超时；记录 9.3 s 最慢 overlay 页面与后端 9.06 s 热点；无契约改动。 |
| NC-016 | 已完成回归 | 关键页面 | 索引/缓存优化不改 API 契约；console 复验 9.31→0.394 s；80/214/47 回归通过。 |
| NC-017 | 已完成适配 | `stack.sh`/`dev.sh`、README、配置引用 | 脚本经核对无需改动；README 补全 config 表/范围与 `info`/`demo` 副作用；`/v1/stats.config` 形状未变。 |
| NC-018 | 已完成适配 | `/`、`/api`、`client/models.rs`、`/jobs`、测试/截图 | anchors/full_snapshots/delta/absent、OpenAPI typed schema/capabilities、history 默认窗口、`{id}` 统一与 fixtures/smoke/e2e/截图已落地。 |
| NC-019 | 已完成适配 | `frontend/`、CI、README/测试文档 | 双工具链（后端 1.88.0 / 1.99.1，前端1.99.1）、fmt/clippy/test/smoke/benchmark/link 门禁、e2e 每周/手动、fixture 流程与计数；27 lib+4 test lint 清零；rustdoc -D warnings。 |
| NC-020 | 已完成适配 | `website/`、`examples/`、README | 静态站定位/console 入口/guide/smoke.sh；smoke.ps1 重写 58 断言（rps>=130 跨边）；examples/README；README/zh 网站+示例层；link check。 |
| NC-021 | 已完成适配 | `client/`、`/`、`/api`、`stack.sh`、文档/测试 | 服务端 bearer token（`NC_API_TOKEN`，浏览器不可见）、可配置连接/请求/job 等待超时、401/403/408/429/503 + Retry-After + x-request-id、健康/就绪/存储摘要与 19 行 `/api`、动态安全/limits 文案、CSRF Origin/Sec-Fetch-Site 守卫、auth-enabled smoke/e2e；`docs/operations.md`。 |
| NC-022 | 需改（文档/截图/发布） | README/zh、`frontend/README.md`、`frontend/docs/`、截图 | 全量收口、移除已修复缺陷 caveat、刷新计数/截图/链接、发布门禁包含前端。 |

## 2. 依赖关系图与并行建议

```mermaid
flowchart TD
  subgraph P0["P0 — 阻断项"]
    NC001["NC-001 测试基座"]
    NC002["NC-002 WAL 生命周期"]
    NC003["NC-003 符号与 ID 水位"]
    NC004["NC-004 提交原子性"]
    NC005["NC-005 checkpoint 原子性"]
  end
  subgraph P1["P1 — 高风险"]
    NC006["NC-006 指标 flush 可见性"]
    NC007["NC-007 指标目录一致性/GC"]
    NC008["NC-008 单写者与 worker 保护"]
    NC009["NC-009 PATH 正确性"]
    NC010["NC-010 DURING 语义"]
    NC011["NC-011 changes feed 游标"]
    NC012["NC-012 双时态语义对齐"]
    NC013["NC-013 查询结果契约"]
    NC014["NC-014 错误信封与校验"]
    NC015["NC-015 性能基准"]
  end
  subgraph P2["P2 — 契约与工程化"]
    NC016["NC-016 索引与优化"]
    NC017["NC-017 CLI/配置"]
    NC018["NC-018 统计/OpenAPI/文档细节"]
    NC019["NC-019 工程化基建"]
    NC020["NC-020 网站与示例"]
    NC021["NC-021 安全与运维"]
    NC022["NC-022 文档收尾"]
  end

  NC001 --> NC002
  NC001 --> NC003
  NC002 --> NC003
  NC001 --> NC004
  NC002 --> NC004
  NC001 --> NC005
  NC002 --> NC005
  NC004 --> NC005

  NC001 --> NC006
  NC001 --> NC007
  NC006 --> NC007
  NC001 --> NC008
  NC005 --> NC008
  NC007 --> NC008

  NC001 --> NC009
  NC001 --> NC010
  NC001 --> NC011
  NC001 --> NC012
  NC009 --> NC013
  NC010 --> NC013
  NC012 --> NC013
  NC012 --> NC014
  NC001 --> NC013
  NC001 --> NC014
  NC001 --> NC015
  NC005 --> NC015
  NC007 --> NC015
  NC009 --> NC015
  NC010 --> NC015
  NC013 --> NC015

  NC015 --> NC016
  NC008 --> NC017
  NC001 --> NC018
  NC009 --> NC018
  NC010 --> NC018
  NC012 --> NC018
  NC013 --> NC018
  NC014 --> NC018
  NC012 --> NC020
  NC014 --> NC020
  NC018 --> NC020
  NC008 --> NC021
  NC014 --> NC021
  NC019 --> NC021
  NC012 --> NC022
  NC014 --> NC022
  NC017 --> NC022
  NC018 --> NC022
  NC019 --> NC022
  NC020 --> NC022
  NC021 --> NC022
```

关键路径：

- **P0 主链**：NC-001 → NC-002 → NC-004 → NC-005；NC-003 与 NC-004 可在 NC-002 后并行。
- **指标加固链**：NC-001 → NC-006 → NC-007 → NC-008。
- **查询契约链**：NC-001 → NC-009 / NC-010 / NC-012 → NC-013 / NC-014 → NC-018 → NC-020 / NC-022。
- **性能链**：NC-015 → NC-016。
- **可并行**：NC-019（CI/双工具链/前端门禁/文档计数，已完成）、NC-017（CLI 配置）曾可与相邻波次并行；NC-021→NC-022 收口均已完成。

**前端联动批次（与后端任务同批交付，不单独排到末尾）**：

- **已完成适配/回归，复核即可**：NC-004、NC-006、NC-007、NC-008、NC-009、NC-010、NC-011、NC-012、NC-013、NC-014、NC-015、NC-016、NC-017、NC-018、NC-019、NC-020、NC-021、NC-022。
- **仅回归（待后续任务复核时执行）**：NC-002、NC-003、NC-005；NC-001 的前端测试基座已由 NC-019 接入 CI。
- **需改前端**：无（NC-021 已完成，NC-022 完成文档/截图/发布收口）。
- **同步节奏**：NC-009–NC-022 已完成；发布候选的 gate/证据见 [release-checklist.md](release-checklist.md)，发布说明见 [CHANGELOG.md](../CHANGELOG.md)。

## 3. P0 — 发布阻断（NC-001–NC-005）

### NC-001 — 崩溃/并发测试基座与缺陷复现用例 `P0`

- **规模**：M ｜ **状态**：已完成
- **依赖**：无
- **主要文件**：`crates/nc-core/tests/`、`crates/nc-server/tests/`、测试辅助模块；可能为故障注入新增 Cargo feature 或内部 hook
- **前端联动（2026-12-15 复核）**：**无代码改动**。前端已有独立测试基座（`frontend/tests` 当前 80 Rust tests、`frontend/scripts/smoke.sh` 214 项检查、`frontend/e2e` 47 个 Playwright 用例），但不属于根 Cargo workspace；其 CI 接入已由 NC-019 完成，夹具刷新与发布计数由 NC-019/NC-022 收口。原 9 个 P1 复现已全部转绿并同步过前端 fixtures 与断言。

**问题**：现有 85 个测试主要覆盖顺序 happy path，没有崩溃注入、并发 checkpoint/flush/GC、重启后再写入、失败后恢复等测试；导致 WAL、checkpoint、提交原子性等问题长期未被发现。

**工作项**：

1. 增加测试辅助设施：临时数据目录、启停真实服务子进程（等待 `/v1/health`）、`SIGKILL`/`SIGTERM`、读取 WAL/snapshot/segment 文件状态、清理进程和目录。
2. 增加确定性的故障注入机制：仅测试构建启用（建议 `test-failpoints` feature 或内部可注入 hook），默认生产行为不变；覆盖 WAL append 前后、snapshot 写入前后、WAL detach/truncate 前后、segment 写入前后、SQLite 事务失败、flush 写入失败、GC 删除前后。
3. 先添加“当前已知失败”的复现用例，标记为 `#[ignore = "blocked by NC-xxx"]` 或独立脚本，修复任务完成后取消 ignore 并转绿：
   - 重启后写入 → 再崩溃 → 启动失败（NC-002）；
   - WAL-only 恢复后 kind/type 丢失与身份分裂（NC-003）；
   - 失败批次后继续写入 → 重启失败（NC-004）；
   - 并发提交/checkpoint 丢 ACK 数据（NC-005）；
   - 指标 flush 失败/并发读（NC-006、NC-007）；
   - changes feed 跨 commit 分页丢事件（NC-011）；
   - PATH `max_depth` 反例、DURING 晚到边（NC-009、NC-010）。
4. 约定新增测试文件命名（建议 `durability.rs`、`crash_recovery.rs`、`concurrency.rs`），并把运行方式写入文档/CI。

**验收标准**：

- 至少 P0 四项缺陷在修复前有稳定失败的自动化复现用例；P0 修复完成后全部转绿且无 `ignore` 残留（P1 用例由对应任务转绿）。
- 故障注入机制在默认 release/debug 构建下不生效、不引入外部依赖。
- 崩溃/并发测试可重复运行，不依赖固定 `sleep`；单次 `cargo test --workspace` 时长可控。

**备注**：与 NC-019 的 CI 门禁配合；故障注入 hook 不能只在库的 `#[cfg(test)]` 单测内可用，集成/崩溃测试需要能通过 feature 或测试 API 触发。

**实施记录（2026-12-14）**：

- 新增 `test-failpoints` feature（`nc-core` / `nc-meta` / `nc-server`）与 `nc_core::failpoints` 模块，覆盖 WAL append/truncate、WAL detach/attach、snapshot save、segment write、metrics flush、GC remove、SQLite catalog 写入 hook；默认构建不编译 hook。
- 新增测试支持：`crates/nc-core/tests/support/mod.rs`、`crates/nc-server/tests/support/mod.rs`（真实子进程、SIGKILL/SIGTERM、`/v1/health` 轮询、最小 HTTP 客户端、可重开 `MemCatalog`）。
- 新增复现套件：`crates/nc-core/tests/durability.rs`（7 ignored + 1 通过基线）、`crates/nc-core/tests/concurrency.rs`（5 ignored）、`crates/nc-server/tests/crash_recovery.rs`（3 ignored + 1 通过基线）、`crates/nc-server/tests/regressions.rs`（4 ignored）。
- 新增入口与说明：`./scripts/run-repro-tests.sh` 与 [testing.md](testing.md)；实现时 19 个 `#[ignore]` 复现用例全部稳定失败；NC-002–NC-005 完成后 P0 用例全部转绿；截至 2026-12-15，NC-006–NC-007 也已完成并移除 5 个 ignore，剩余 4 个 P1 复现对应 NC-009–NC-011。

---

### NC-002 — 修复 WAL 打开定位、torn-tail 截断与追加语义 `P0`

- **规模**：S ｜ **状态**：已完成
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/graph/wal.rs`、`crates/nc-core/src/db.rs`、`crates/nc-core/tests/`（新增 durability 用例）
- **前端联动（2026-12-15 复核）**：**仅回归，无代码改动**。前端 `/`、`/changes` 已按“重启后 change ring 为空但 `commit_seq > 0` 需 resync”提示；WAL 恢复修复不改变任何响应字段或路由，`frontend/scripts/smoke.sh`/相关 e2e 覆盖真实栈重启，作为回归验证即可。

**问题**：`WalWriter::open` 打开已有 WAL 后未定位到 EOF，首次 `append` 从偏移 0 覆盖 magic/旧帧；`scan()` 返回的 `valid_bytes` 未用于截断坏尾。实测：写入 → `kill -9` → 重启 → 写入 → `kill -9` 后，第三次启动报 `corrupt wal record at seq 0: bad magic header`。

**工作项**：

1. `WalWriter::open` 在已有文件时正确定位到文件末尾（如 `OpenOptions::append(true)` 或显式 `seek(SeekFrom::End(0))`）；保持 header 校验/修复逻辑一致。
2. 恢复流程使用 `scan.valid_bytes` 截断 torn tail，再打开 WAL 追加；明确并测试坏 magic、mid-file 损坏、1–7 字节残头等策略（至少做到可诊断、不静默错乱）。
3. 检查 `WalWriter::bytes()`、`batches()` 与实际文件大小一致；`truncate()` 后游标/长度正确。
4. 覆盖多轮“打开 → 追加 → 截断 → 再打开”的测试；确认 `checkpoint` 后仅 8 字节头的 WAL 再次打开后追加不会覆盖 magic。
5. 更新 `docs/architecture.md` 中 recovery/torn-tail 描述，使其与实现一致。

**验收标准**：

- 重启后写入不会覆盖既有 WAL；`kill -9` 后再次启动可恢复已 ACK 批次。
- torn-tail 截断后再追加的数据可被下次回放读到。
- 新增单测/集成测试通过；原 `wal_replay_without_snapshot_rebuilds_history` 不回归。

**实施记录（2026-12-14）**：

- `WalWriter::open` 改为 append 模式：校验已有 header 的 magic 后定位到 EOF；0–7 字节残头告警并重新初始化；文件 ≥ 8 字节但 magic 错误时返回 `NcError::Wal`，不覆写原文件。
- `wal::scan` 将 0–7 字节残头报告为 `truncated_tail = true, valid_bytes = 0`；`Database::open` 在回放前按 `valid_bytes` 调用 `wal::truncate_valid_prefix` 截断 torn tail，再打开 WAL 追加。坏 magic 仍中止启动。
- `truncate()` 重置 `batches`，`bytes()` 与实际文件长度同步；补充 7 个 WAL 单测（重开追加、truncate 后重开、torn tail 与 mid-file 损坏截断后再追加、短头、坏 magic、空文件）。
- 取消 NC-002 两个复现用例的 `#[ignore]`：`restart_then_write_recovers_without_corrupting_wal`、`server_restart_then_write_recovers_without_corrupting_wal`（真实子进程 SIGKILL 路径）；新增集成回归 `torn_wal_tail_is_truncated_before_next_append`、`short_wal_header_is_reinitialized_on_open`、`bad_magic_wal_aborts_startup`。
- 更新 `docs/architecture.md` 的 WAL/recovery 语义与 [testing.md](testing.md) 回归矩阵；验证：WAL 单测 11/11、durability 5 passed/6 ignored、crash_recovery 2 passed/2 ignored、all-features 102 passed/17 ignored；剩余 17 个复现仍按预期失败。

---

### NC-003 — 恢复图符号表与全部 ID 高水位 `P0`

- **规模**：M/L ｜ **状态**：已完成
- **依赖**：NC-001, NC-002
- **主要文件**：`crates/nc-core/src/graph/wal.rs`、`crates/nc-core/src/graph/mod.rs`、`crates/nc-core/src/graph/store.rs`、`crates/nc-core/src/db.rs`、`crates/nc-core/src/metrics/store.rs`
- **前端联动（2026-12-15 复核）**：**仅回归，无代码改动**。前端种子与夹具依赖全新 data-dir 的确定性初始 ID（`frontend/README.md` 已写明；重启后新 ID 从 4097/8193 起）。保持 fresh-dir 夹具约定，不得把前端测试改为跨重启硬编码 ID；符号/高水位修复不改变 API 形状。

**问题**：WAL op 只携带数值 `kind`/`rel_type`，`apply_op` 从不重建 interner，恢复流程也未补齐符号表；graph 的 kind/type 名字只存在于 snapshot。实测 WAL-only 恢复后所有 kind/type 为空、按 `kind+key` 查询 404，随后写入 `service:s` 时旧 `pod:p` 被错标为 `service` 并产生重复实体。另：`apply_op` 不回填 `next_entity`/`next_relation`，series 高水位启动时未加载；`alloc_range` 在 reserve 失败前已推进 ceiling，可能导致 ID 未持久化即被使用。

**工作项**：

1. 设计并实现 WAL 符号恢复：在 WAL 中持久化 intern 操作，或让回放结合 snapshot 符号表与 WAL 首次出现顺序重建 interner，并校验数值 id 一致；必须覆盖 snapshot 之后新增的 kind/rel_type，以及无 snapshot 的 WAL-only 恢复。
2. `Database::open` 恢复后校验已加载 kind/relation type 能否解析；发现缺失时拒绝启动或修复，不得以空字符串继续服务。
3. 从 snapshot + WAL 回放后的实际最大 ID 与 SQLite 高水位共同推导 `next_entity`/`next_relation`；同时重置/同步 ceiling；`reserve` 失败不得推进 ceiling，`alloc_range` 仅在 reserve 成功后提交 ceiling。
4. 启动时加载 `IdKind::Series` 高水位并初始化 `next_series`/`series_ceiling`，避免重启复用已预留的 series id；验证 `catalog=None` 的嵌入式路径同样不重号。
5. 排查并测试失败预留、catalog 高水位落后、无 catalog、snapshot 后新增符号等场景。

**验收标准**：

- WAL-only 恢复后节点 kind、边 type、关系类型与崩溃前一致；按 `kind+key` 查询可用。
- 重启后新增同名 kind 不会贴错标签或创建重复实体；ID 不被复用。
- 原 `wal_replay_without_snapshot_rebuilds_history` 扩展为同时断言 kind/type/身份；新增测试通过。
- 文档说明 WAL 符号恢复机制与 ID 预留边界。

**实施记录（2026-12-14）**：

- WAL 帧尾部新增 graph symbol table（`varint(count) + (id, name)*`）；`CommitLog` 增加默认 `append_with_symbols`，`GraphStore::commit` 随批次写入当前完整 interner，`WalWriter::append` 保持兼容（空表）。旧帧无尾部表仍可解码（空符号表）；新帧 CRC 覆盖符号表。
- 回放时在重放每个 WAL 记录前调用 `GraphInner::restore_symbol` 按精确 id 恢复符号（校验名称冲突、乱序、重复名）；回放后 `validate_symbols` 校验所有实体 kind 与关系 rel_type 可解析，缺失时中止启动而非返回空标签。
- ID 高水位：`apply_op` 更新 `next_entity`/`next_relation`；`GraphInner::reconcile_id_counters` 从 snapshot + 回放后的实际最大 id 推导 next 并重置 ceiling；`Database::open` 再与 catalog 的 entity/relation/series 高水位取最大值；series 高水位传入 `restore_catalog` 初始化 `next_series`/`series_ceiling`。
- 预留语义：`alloc_range` 与新增 `alloc_series_id` 仅在 `reserve` 成功后提交 ceiling，失败不推进；无 catalog 路径不再重号。
- 取消两个 NC-003 复现的 `#[ignore]`；新增 6 个 durability 回归（无 catalog id 推导、snapshot+WAL+catalog 落后、entity/series reserve 失败、series 高水位重启、未解析符号中止）、2 个 store 单测、2 个 WAL 单测，并扩展 `wal_replay_without_snapshot_rebuilds_history` 的 kind/type/身份断言。
- 更新 `docs/architecture.md` 与 [testing.md](testing.md)；验证：all-features **114 passed / 15 ignored / 0 failed**，剩余 15 个复现仍按预期失败，fmt/clippy 通过。

---

### NC-004 — 提交路径原子化、全量预校验与 WAL 失败语义 `P0`

- **规模**：M ｜ **状态**：已完成
- **依赖**：NC-001, NC-002
- **主要文件**：`crates/nc-core/src/graph/store.rs`、`crates/nc-core/src/graph/chain.rs`、`crates/nc-server/src/api/ingest.rs`、相关测试
- **前端联动（2026-12-15 复核）**：**已完成适配**。`/write` 已展示后端批量校验错误并保留草稿，说明中写明 `auto_create_entities:false` 缺失端点整批回滚、props 全量替换、图写入非幂等；NC-014 统一错误信封后复核错误面板与文案即可，无本轮强制代码改动。

**问题**：`commit` 先逐个 `apply_op`，全部成功后才 `log.append`。`valid_to < valid_from` 直到 `VersionChain::insert` 才失败，API 未预校验；失败批次会留下已应用节点/幽灵实体、推进 `commit_seq`、跳过 WAL。实测随后为该幽灵节点建关系并写 WAL，`kill -9` 后启动直接失败：`relation 1 references unknown source 1`。同样，`log.append` 失败也会留下不可恢复的内存状态。

**工作项**：

1. 在修改任何状态前完成整批预校验：所有实体/关系区间 `vt_to >= vt_from`、端点解析/`auto_create_entities` 语义、批内重复与自引用、级联关闭集合（含同批创建的关系）、ID 需求与高水位可得性。
2. 将提交改为真正的全有或全无：任一 `apply_op` 或 WAL append 失败时，内存图、`commit_seq`、`total_versions`、change ring、lookup/adjacency 均保持提交前状态；WAL 不应出现该批任何帧；返回明确错误。可评估 WAL-first + 可证明不失败的 apply，或 staging/copy-on-write + 提交后替换，或完整回滚。
3. 修正 `apply_op` 先插入 EntityRecord/lookup 再校验链的行为，避免留下空链实体记录；错误批次不得产生 change event。
4. 处理批内删除与关系创建的级联顺序/去重，确保同批提交语义明确且回放一致。
5. 增加故障注入点测试 WAL append 失败、`apply_op` 校验失败、预留失败等，并扩展 API 测试覆盖非法区间（不仅空数组/非法 op）。

**验收标准**：

- 任何失败请求都不产生可观察状态变化（AS OF/统计/变更 feed/重启恢复均一致）。
- 实测“失败批次 → 建关系 → 重启”路径不再出现幽灵实体或启动失败。
- 新增失败注入测试通过；`docs/api.md` 的 batch atomicity 承诺与实现一致。

**实施记录（2026-12-14）**：

- 预校验先行：`validate_batch` 在任何 interner/id/图写入之前检查全部实体与关系区间、端点解析与 `auto_create_entities` 语义（按批顺序模拟，允许前面关系自动创建的端点），并允许批内重复身份与自环。
- 提交计划化：`build_commit_plan` 统一解析身份/关系与 ID；修复批内重复关系在规划阶段看不到同批新关系而重复分配 ID 的问题（`resolved_relations`）；级联规划移到显式关系之后，基于 staged chain 计算，覆盖同批创建/更新/删除的关系，并对两端删除去重。
- 应用与回滚：`apply_op` 改为先构建/校验 chain 再发布 EntityRecord/lookup（或 relation/lookup/adjacency），失败不留下空链或半条边；`commit` 在应用前捕获被触碰记录，change 事件在 WAL 成功后才发布；planning/apply/WAL 失败时恢复记录、interner、next id/ceiling、`total_versions`、`commit_seq`。
- WAL 失败语义：`WalWriter` 在 write/sync/after 失败时截断回上一帧边界并恢复 `bytes`，`commit` 再恢复内存基线，因此失败批次不出现 WAL 帧；已持久化的预留块可保留为已烧毁。
- 取消 3 个 NC-004 复现的 `#[ignore]`；新增 9 个 durability 回归（缺失端点、批内自动创建顺序、WAL before/after 帧回滚、新关系/级联回滚、已有关系链与级联回滚、批中预留失败、同批删除级联、两端删除去重、重复事件与自环）、2 个 `apply_op` 单测与 HTTP 非法区间原子性测试；`docs/api.md`、`docs/architecture.md` 与 [testing.md](testing.md) 同步。
- 验证：all-features **129 passed / 12 ignored / 0 failed**，默认 **99 passed / 4 ignored**，剩余 12 个复现仍按预期失败，fmt/clippy 通过。

---

### NC-005 — checkpoint 原子协议、单飞互斥与失败重挂 `P0`

- **规模**：M ｜ **状态**：已完成
- **依赖**：NC-001, NC-002, NC-004
- **主要文件**：`crates/nc-core/src/db.rs`、`crates/nc-core/src/graph/snapshot.rs`、`crates/nc-core/src/metrics/segment.rs`、`crates/nc-server/src/workers/mod.rs`、`crates/nc-server/src/main.rs`
- **前端联动（2026-12-15 复核）**：**仅回归，无代码改动**。`/jobs` 已把 `graph.checkpoint` 的 `detail`（实际 `commit_seq`/WAL 是否截断）作为自由文本展示，概览显示 WAL 大小；`frontend/scripts/smoke.sh` 与 e2e 已覆盖 checkpoint 运行与重启，作为回归验证即可。

**问题**：`checkpoint_graph` 在 capture 后释放读锁，再写盘、`detach_log`、`truncate`、`attach_log`：期间提交可能被截断、或在 detach 窗口跳过 WAL 仍返回成功；`truncate()` 失败会提前返回并永久遗留 detached 日志。固定临时文件 `snapshot.tmp` 与多入口（worker、手动任务、关机流程）可并发触发 checkpoint。

**工作项**：

1. 建立 checkpoint 互斥（进程内单飞；跨进程由 NC-008 目录锁兜底）；临时文件名唯一化或在单飞保护下复用。
2. 修复 capture → WAL 截断窗口：推荐在快照写盘后重新获取 graph 写锁，校验当前 `commit_seq` 是否仍等于快照序号；仅在无新提交时截断 WAL，否则保留 WAL，下次 checkpoint 再清理。也可采用 WAL generation/轮转方案，但不得截断未入快照的帧。
3. 消除 detach 期间的提交无 WAL 窗口：避免通过 detach 实现截断，或在 graph 写锁内完成校验与日志状态切换。
4. 任何错误路径（snapshot save、truncate、attach）均保证日志仍 attach 且后续写入安全；失败需可重试。
5. snapshot/segment 写入并 rename 后对父目录 fsync；补齐掉电顺序说明。
6. 修正 `graph.checkpoint` 作业报告：返回实际快照覆盖的 `commit_seq`，而不是 checkpoint 前的近似统计。
7. 增加测试：在 capture 后注入暂停并并发提交，断言重启恢复所有 ACK 批次；truncate 失败后继续写并重启；并发触发 checkpoint；关机路径。

**验收标准**：

- 并发提交 + checkpoint 在任意故障点不丢失已 ACK 提交；不会因 truncated WAL 缺失快照后提交。
- `truncate` 失败不会让日志永久 detached；重复/失败 checkpoint 可恢复。
- 并发 checkpoint 不会相互覆盖/交错截断；新增测试通过；架构文档同步更新。

**实施记录（2026-12-15）**：

- 单飞互斥：`Database` 新增 `checkpoint_lock`，worker、手动任务与关机路径共用 `checkpoint_graph_report`；快照/段/WAL 临时文件改用唯一 sibling 名（`fsutil::temp_sibling`），消除固定 `snapshot.tmp` 竞争。
- 原子协议：快照先在读锁下 capture，写唯一 temp、fsync、rename、fsync 父目录后释放；随后重新获取 graph 写锁，仅当 `commit_seq == snapshot.commit_seq` 时在锁内 detach → `wal.truncate()` → attach，否则保留 WAL。detach 期间 commits 被写锁阻塞，不再有无 WAL 窗口。
- 失败重挂：`snapshot.save.*`、`wal.detach.*`、`wal.truncate.*`、`wal.attach.*` 所有错误路径均重新 attach；`wal.truncate()` 改为“临时 header 文件 + fsync + rename + 父目录 fsync”原子替换，失败不破坏旧 WAL，成功后切换 writer 句柄。失败后同一进程可继续写入，重试 checkpoint 可清理 WAL。
- 报告与关机：新增 `CheckpointReport { bytes, commit_seq, wal_truncated }` 与 `checkpoint_graph_report`（`checkpoint_graph` 保留返回 bytes 兼容）；`graph.checkpoint` 作业报告实际快照 `commit_seq` 与 WAL 是否保留；关机路径在 checkpoint 后补 `sync_wal()`。
- 取消 3 个 NC-005 复现的 `#[ignore]`；新增 2 个 durability（空闲/连续 checkpoint 截断与报告、8 个故障点后重挂重试）、2 个 concurrency（竞争提交报告与 WAL 保留、并发 checkpoint 串行化）及 1 个 crash_recovery（作业报告）测试，并扩展优雅关机测试断言快照/WAL/图恢复。
- 验证：all-features **137 passed / 9 ignored / 0 failed**，默认 **99 passed / 4 ignored**，剩余 9 个 P1 复现仍按预期失败，fmt/clippy 通过；架构、API 与测试文档同步。

---

## 4. P1 — 高风险（NC-006–NC-015）

### NC-006 — 指标 ACK/flush 可见性与失败恢复 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-15）
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/metrics/store.rs`、`crates/nc-core/src/db.rs`、`crates/nc-server/src/api/ingest.rs`、相关文档
- **前端联动（2026-12-15 复核）**：**已完成适配**。前端 `/write`、`/metrics`、`/api` 与 `frontend/README.md` 已明确“Metrics ACK is buffered, not durable：accepted 只进入内存热缓冲，flush/优雅关机后持久，硬杀可丢，`--no-workers` 不自动 flush”。无字段/路由变更；保留这些文案并在 NC-006 最终文档定稿时核对措辞（可选在 `/api` 补充 flush 失败保留 buffer/重试说明）。

**问题**：指标 ACK 只写入内存 buffer，flush 前崩溃即丢失（实测 `kill -9` 后 1 条已 ACK 点丢失）；`flush()` 先 `mem::take` 再写文件，写失败会永久丢弃已 ACK 点；写文件期间并发读既看不到 buffer 也看不到新 segment。

**工作项**：

1. 调整 `flush` 生命周期：保留原 buffer 直到 segment 文件成功落盘并可发布；写失败时可保留/重试，不丢已 ACK 点。
2. 消除 flush 期间读空窗：采用“保留原 buffer + 新 segment 发布后去重合并”或等价机制，保证并发 `range`/`aggregate` 始终看到完整点集；并发 flush 串行化。
3. 明确并文档化 ACK/持久性语义：flush 前为内存缓冲，进程崩溃可能丢失；workers 关闭或任务失败时窗口扩大。README、API 文档、架构文档同步。
4. 明确“ACK 即落盘”是否需要支持；若需要，另立独立设计任务（指标 WAL/同步写），本轮不隐含承诺。
5. 测试：注入 segment 写失败并验证 buffer 保留/重试成功；flush 进行中并发读；并发 flush；重启持久化场景。

**验收标准**：

- 写失败不丢已 ACK 点；并发读不出现空窗/部分结果；重复 flush 不产生重复点。
- 文档明确指标 ACK 语义与丢失窗口；新增测试通过。
- 与 NC-007 一起完成目录一致性后，正常 flush + 重启路径保持稳定。

**实施记录（2026-12-15）**：

- **ACK/持久性契约**：`POST /v1/metrics` 的 ACK 仅表示进入内存热缓冲；本轮不引入指标 WAL，不承诺“ACK 即落盘”。文档明确 flush 前崩溃可丢失、`--no-workers` 或 `metrics.flush` 持续失败会扩大窗口、优雅关机会触发最终 flush；README（中英）、`docs/api.md`、`docs/architecture.md` 同步。
- **flush 生命周期**：`MetricStore::prepare_flush` 在读锁下克隆并规范化待封存点、记录各 series 的已封存前缀长度，原 buffer 保留；文件写入失败直接返回错误并保留全部 buffer、segment id 不推进；只有 segment 文件与目录行全部持久化后 `commit_flush` 才在写锁内发布 block、drain 已封存前缀并推进 `next_segment`。写失败重试复用同一 segment id，不丢点、不重复。
- **可见性与并发**：`range` 全程持有 metric store 读锁读取 buffer + segment，提交在写锁内原子切换，flush 期间无读空窗；flush 期间新 ingest 追加在 sealed 前缀之后并保留到下一次 flush；`Database::flush_metrics` / `persist_metric_catalog` / `gc_metrics` 由 maintenance 锁串行化，store 的 `flush_lock` 同时串行化直接 `MetricStore::flush` 与 GC。并发 flush 仅一个封存，另一个返回 `None`。
- **失败点语义**：`METRICS_FLUSH_BEFORE`、`METRICS_FLUSH_BEFORE_WRITE`、`SEGMENT_WRITE_BEFORE` 失败保留 buffer；`SEGMENT_WRITE_AFTER` 在文件发布后失败时保留 buffer + 文件 + sidecar，供同进程重试或启动恢复；`META_SAVE_*` / `METRICS_FLUSH_AFTER` 的行为与 NC-007 的 sidecar/启动对账协议一并验证。
- **测试**：取消 2 个 NC-006 `#[ignore]`（buffer 保留、flush 进行中并发读）；新增 2 个 concurrency（flush 中并发 ingest 完整保留、并发 flush 串行化）及 4 个 durability（写失败重试、元数据失败重试、after hook 失败状态、正常 flush+重启稳定）；README/API/架构/测试文档同步。
- **验证**：all-features **169 passed / 4 ignored / 0 failed**，默认 **102 passed / 4 ignored / 0 failed**；剩余 4 个复现均为 NC-009–NC-011（P1 后续任务）；fmt/clippy 通过。

---

### NC-007 — 指标 segment/SQLite catalog 一致性、启动对账与 GC 安全 `P1`

- **规模**：L ｜ **状态**：已完成（2026-12-15）
- **依赖**：NC-001, NC-006
- **主要文件**：`crates/nc-core/src/metrics/store.rs`、`crates/nc-core/src/metrics/segment.rs`、`crates/nc-core/src/db.rs`、`crates/nc-meta/src/store.rs`
- **前端联动（2026-12-15 复核）**：**已完成适配**。`frontend/src/client/models.rs` 的 `Health.metrics_reconciliation` 已包含全部字段（含 `sidecars_recovered`/`orphan_sidecars_removed` 默认值），概览展示 scanned/valid/imported/quarantined 与 startup warnings，降级 health 渲染与测试已覆盖（`frontend/tests/routes.rs`、健康夹具）；`/api` 页展示 warnings。无不兼容改动；可选在概览补充 sidecar/repaired/missing 细分计数（非必需，若做归入 NC-022 文案/截图）。

**问题**：segment 文件先 fsync/rename 落盘，随后目录行、series、symbols 在独立事务中写入；启动只加载 catalog、不扫描目录对账；GC 先删文件后删内存/目录行；缺文件/孤儿段/悬空 catalog 行没有恢复策略，可能导致 ACK 数据不可见、孤儿累积、查询 503 或跨 series 污染。

**工作项**：

1. 设计并实现可恢复的写入顺序：例如“写临时文件 → 单事务写入 segment/series/symbols（及必要意图）→ rename 发布”，或“先落盘 + 启动可从文件与元数据重建”；明确每个崩溃点行为。
2. 启动对账：双向扫描 `metrics/*.ncm` 与 catalog（检查文件存在、CRC/头部、series/symbols 行）；孤儿按策略导入或隔离，缺文件/损坏显式标记并暴露 warning/health；`restore_catalog` 不应把损坏/缺失静默忽略。
3. GC 安全：与 `range` 并发保护（tombstone/引用计数/读写锁）；先标记/删 catalog 行再删文件或采用可恢复顺序；避免 `gc_metrics` 的残留空循环；清理不再被引用的目录行。
4. 与 NC-003 协同验证 series 高水位；确保孤儿段 id 不会被后续 flush 复用覆盖（或复用前先对账处理）。
5. 增加 failpoint 测试：segment 写后/catalog 前、segment 行后/series 前、GC 删文件后/删行前崩溃；并发 `range` + `gc`；启动后查询恢复/错误行为。

**验收标准**：

- 每个定义的崩溃点重启后数据库自洽：要么恢复数据，要么明确隔离/报错，不静默丢已 ACK 数据、不产生悬空行。
- GC 与读并发不产生 IO 错误；启动日志/health 可见对账结果。
- 新增故障注入与并发测试通过；文档描述恢复策略与已知窗口。

**实施记录（2026-12-15）**：

- **写入顺序（可恢复）**：`flush_metrics` 采用“sidecar → segment 文件（临时→fsync→rename→父目录 fsync）→ metric symbols → series 行 → segment 行 → 内存发布 → 移除 sidecar”的顺序。sidecar（`seg-<id>.ncm.sidecar`，JSON）在 segment 文件之前原子写入，携带符号表与本次 segment 的 `(series, owner, metric)` 映射；即使 symbols/series 事务尚未落库，崩溃重启也能从 sidecar 重建 owner/指标映射并导入 segment，避免丢点或 `Relation(0)` 猜主。
- **启动双向对账**：`Database::open` 调用 `metrics::reconcile` 扫描 `metrics/` 与 catalog：清理 `.tmp`、校验 segment 头/CRC/逐 block 解码/点数、检查 series 存在且 metric 匹配、合并 sidecar 元数据并修复缺失 symbols/series、导入有效孤儿段、修复元数据不一致的行；损坏/无法映射/文件头 id 不符/重复 id 隔离为 `*.corrupt` 并删除对应行；缺文件的目录行删除；所有已见 id（含隔离/删除行）推进 `next_segment`，后续 flush 不复用；孤儿 sidecar 移除并报错；无 catalog 时保留 segment 文件并显式报 issue。`restore_catalog` 不再静默忽略缺失/损坏/未知 series。
- **GC 安全**：GC 在 `flush_lock` 下筛选 doomed 段，并在写锁内完成文件 unlink + 内存段/blocks 移除；`range` 全程持读锁，因此并发读不会遇到被 unlink 的文件。`Database::gc_metrics` 无论 GC 成功或失败都会在之后清理“不在内存且文件缺失”的目录行；`METRICS_GC_REMOVE_AFTER` / `META_DELETE_SEGMENT_BEFORE` 失败后可在进程内重试或由启动对账清理悬空行；移除了 `gc_metrics` 中的空循环。
- **可观测性**：`MetricRecovery` 汇总扫描/有效段/孤儿导入/行修复/缺失行/损坏行/隔离文件/sidecar 恢复/孤儿 sidecar/清理临时文件与 issues；启动日志逐条 warn 并输出汇总；`/v1/health` 增加 `metrics_ok`、`metrics_reconciliation`、`warnings`，并在任一问题存在时将 `status` 置为 `degraded`。
- **测试**：取消 3 个 NC-007 `#[ignore]`（GC 并发读、catalog segment/series 失败恢复）；新增 18 个 durability（sidecar 崩溃重建、无重试/重试恢复、孤儿导入/隔离、损坏/缺失对账、任意 `.ncm` 损坏扫描、series/symbol 缺失隔离、sidecar 异常、GC before/after/delete 失败与重启对账、无 catalog 报告等）、1 个 store 单测（`restore_catalog` 校验）与 2 个 HTTP 测试（损坏段降级查询仍可用、孤儿段导入后健康）；`MemCatalog` 镜像 meta failpoint 以覆盖核心故障注入。
- **验证**：all-features **169 passed / 4 ignored / 0 failed**，默认 **102 passed / 4 ignored / 0 failed**；`./scripts/run-repro-tests.sh` 仅剩 NC-009–NC-011 共 4 个预期失败；fmt/clippy 通过；架构/API/测试文档同步。

---

### NC-008 — 单写者目录锁、worker 租约与任务生命周期保护 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-16）
- **依赖**：NC-001, NC-005, NC-007
- **主要文件**：`crates/nc-server/src/state.rs`、`crates/nc-core/src/db.rs`、`crates/nc-meta/src/jobs.rs`、`crates/nc-server/src/workers/mod.rs`、`crates/nc-server/src/main.rs`、`crates/nc-server/src/api/admin.rs`、`frontend/src/app/_console/jobs.rs`、`frontend/src/client/{mod,models}.rs`、`frontend/tests/pages.rs`、`frontend/scripts/{stack.sh,smoke_check.py}`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-16；原复核结论：需改）**：① `RunJobResponse` 增加 `status/detail/error`，`/jobs` 对 `queued:false` 同步响应直接 PRG 跳转（不轮询），同步失败渲染 error flash；移除 `wait_for_run_via_list` 兜底与陈旧注释；`JobRun.job` 注释/`/v1/jobs/{name}` 字段对齐。② 更新 workers-disabled 告警/超时/失败文案为“manual runs execute synchronously；periodic jobs do not fire”，`/api` 增加单写者/手动任务说明；`stack.sh` 支持 `NC_NO_WORKERS=1`、锁冲突提示与 20s 优雅退出等待；README/testing 文档同步。③ 新增同步成功/失败 page 测试（jobs 相关 page 测试共 6 个），fixture 补齐 `job/worker/queued_at`，smoke 增加单写者文案断言，e2e jobs 2 个用例去除对历史 run 的前置依赖并更新标题。④ 前端 76 Rust tests、140 smoke、44 e2e 全通过。

**问题**：数据目录没有进程锁，但代码/注释按“多进程共享 SQLite、任意进程 claim”描述；两个进程共享目录会双写 WAL/segment 并互相 truncate。Worker 租约固定 15s 且无续租/fencing，长 flush/checkpoint 可能被再次 claim 并发执行；`complete`/`fail` 不校验 owner/lease；关机未等待在途任务；`--no-workers` 下手动任务永远 `pending`。

**工作项**：

1. 在 `AppState::open`/`Database::open` 获取数据目录独占锁（如 `data.lock` + `flock`/`create_new`，记录 PID）；第二个进程启动失败并输出明确错误；文档更新“single-writer enforced”。
2. 统一跨进程表述：修正 `jobs.rs`/架构文档注释与 README 的 single-writer 说明；若暂不支持跨进程，不宣称“任意进程可 claim”。
3. Worker 租约加心跳/续租与 fencing（attempt/token）；`complete`/`fail` 仅当前 owner 且 lease 有效时可提交；防止过期 worker 覆盖结果；长任务（flush/checkpoint/catalog persist）不被重入。
4. 关机流程：停止 claim、等待/取消在途任务，完成最终 flush/checkpoint，再释放 lease；处理最终 flush 与在途 `metrics.flush` 的竞争。
5. `--no-workers` 手动任务语义：同步执行并返回结果，或返回明确错误（如 409/503）；更新 CLI help、API 文档与测试，禁止静默排队。
6. 调度器 lease 获取改为原子操作（SQLite 事务/条件 upsert），消除 SELECT→UPDATE 跨进程 TOCTOU。
7. 测试：双 `AppState` 同目录启动失败；长任务续租/不可重入；stale worker 提交被拒；SIGTERM 等待在途任务；workers 关闭时手动触发行为。
8. 前端联动（与后端同批）：按最终 `--no-workers` 与 lease/状态契约更新 `frontend/src/client/{mod,models}.rs`、`frontend/src/app/_console/jobs.rs`、`frontend/scripts/stack.sh`、jobs 页面测试/fixtures、smoke、e2e 与 `frontend/README.md`/`/api` 文案。

**验收标准**：

- 同一数据目录同时只允许一个写进程；第二实例失败信息清晰。
- 无租约过期重入、无 stale worker 覆盖完成状态、关机无在途任务竞争。
- `--no-workers` 手动任务行为与 help/docs 一致；新增测试通过。
- 前端 `/jobs` 在 workers 关闭、锁冲突/优雅关机、run 状态变化下与后端最终语义一致；相关前端 Rust 测试、smoke 与 e2e jobs 用例通过。

**实施记录（2026-12-16）**：

- **目录锁**：新增 `crates/nc-core/src/dir_lock.rs`（`DataDirLock`，纯 std + serde，`#![forbid(unsafe_code)]` 兼容）：`data.lock` 记录 `{pid, role, created_at_ms, token}`，`create_new(true)` 原子创建并 fsync；失效/损坏锁通过 `data.lock.reclaim` guard 串行回收，PID 存活检测兼容 Linux `/proc` 与 `kill -0`（EPERM 视为存活；无法探测时保守拒绝）；`Drop` 仅删除 token 匹配的锁。`AppState::open` 在数据目录根获取 `server` 锁并新增 shutdown watch channel；`Database::open` 在 engine 目录获取 `engine` 锁；第二实例返回包含占用 PID、role、创建时间、锁路径与 single-writer 说明的错误。`AppState::open` 持锁后调用 `Scheduler::recover_after_restart` 清除前驱 lease 并将残留 `running` 行置为即时可 reclaim（attempt 保留并在 claim 时递增），避免重启后等待旧 lease 过期。`--no-workers` 不再启动周期 worker；CLI help 说明已更新为“Disable periodic background workers; manual job runs then execute synchronously inside the HTTP request”。
- **调度器与 fencing**：`Scheduler::acquire_lease` 改为单条条件 `INSERT … ON CONFLICT DO UPDATE … WHERE leases.owner = excluded.owner OR leases.expires_at < ?`，消除 SELECT→UPDATE TOCTOU。新增 `claim_run`（精确 claim 指定 run，供同步手动执行）、`renew_run`、`complete_owned`、`fail_owned`、`recover_after_restart`；`complete_owned`/`fail_owned` 在同一事务中要求 `status='running' AND worker=? AND attempt=? AND lease_until >= now`，成功后更新 job 汇总；陈旧/过期返回 `false` 且不覆盖状态。保留 `complete`/`fail` 兼容签名供既有调用方与测试使用，但仅允许 `attempt=1` 且 live lease（陈旧 attempt/过期返回错误）。`claim`/`claim_run` 仍为原子条件 UPDATE + RETURNING，过期重领 attempt+1。
- **Worker 生命周期**：`workers::spawn` 仍返回 `JoinHandle<()>`；循环持有 scheduler lease（owner 才入队/claim），使用 `JoinSet` 管理在途任务，长任务启动心跳每 `lease/3`（钳制 10ms–5s）调用 `renew_run`；完成/失败通过 `complete_owned`/`fail_owned`，lease 丢失时记录 warn 并丢弃结果。收到 `AppState::request_shutdown()`（watch）后停止 claim、等待所有在途任务完成，再退出；`--no-workers` 下 api handler 走 `claim_run` + `spawn_blocking(run_job_sync)` + fenced 完成/失败，返回 `queued:false, status, attempt, worker, detail, error`（执行失败亦以 HTTP 200 + `status:"failed"` 记录，不静默 pending）。`main::serve` 在 serve 返回后先 request_shutdown、await worker drain，再执行最终 `flush_metrics`/`checkpoint_graph`/`sync_wal`，最后 `release_lease("scheduler", …)`；`GET /v1/jobs/{name}` 的 runs 补齐 `job/worker/queued_at`。
- **测试**：
  - `nc-meta/tests/scheduler.rs`：新增 6 个（原子 lease 并发竞争、`claim_run` 精确选择、心跳续租防重领、live lease/current attempt 校验、stale worker 提交拒绝、legacy helper 拒绝陈旧 attempt/过期）；原 8 个保持通过。
  - `nc-core`：`dir_lock` 3 个单测（互斥/释放、陈旧锁回收、损坏锁回收）+ `engine.rs` `database_directory_lock_rejects_a_second_engine`。
  - `nc-server/tests/http.rs`：更新 `jobs_are_listed_and_manually_triggerable`（同步 flush 成功/无缓冲/历史字段）并新增 `second_app_state_on_same_data_dir_fails_until_released`；`crash_recovery.rs` 新增 6 个：真实双 server 锁失败 + SIGKILL 陈旧锁回收/PID 校验、no-workers 同步真实进程结果、同步失败后重试、短 lease 长任务心跳防重入、关机 drain 且不 claim 下一条、重启即时恢复 orphan run + stale fencing。
  - 前端：新增 2 个 page 测试（同步成功不轮询、同步失败 error flash）；更新 workers-disabled 文案断言、fixture、smoke 单写者断言、e2e jobs 稳定性；`stack.sh` 支持 `NC_NO_WORKERS=1`。
- **验证**：默认 `cargo test --workspace` **113 passed / 4 ignored / 0 failed**；`--all-features` **186 passed / 4 ignored / 0 failed**；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；前端 `cargo fmt --all -- --check`、`cargo test` **76 passed**（29+15+32）、`./scripts/smoke.sh` **140/140**、`./scripts/e2e.sh` **44/44**；文档同步：`README.md`/`README.zh-CN.md`、`docs/architecture.md`、`docs/api.md`、`docs/testing.md`、`frontend/README.md`、`frontend/docs/testing.md`、`frontend/src/app/_console/api.rs`、`docs/frontend-api-inventory.md` 顶部审计说明。

---

### NC-009 — PATH 查询正确性与 metric 窗口语义 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-16）
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-server/src/api/query.rs`、`README.md`、`docs/api.md`、`frontend/src/app/_console/{path,traverse,api}.rs`、`frontend/tests/pages.rs`、`frontend/tests/fixtures/`、`frontend/e2e/tests/03-query.spec.mjs`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-16；原复核结论：需改）**：① `/path` 移除 `nc009` 检测、告警 badge/alert、“route approximate” 与“按 route 边数推导跳数”的规避，直接从一致的 `hops/cost/nodes/edges` 渲染；模块/表单/空态文案改为“metric 权重必须提供非空窗口；缺失样本或无 series 计 1.0、负聚合值钳制 0.0”。② 窗口契约：前端 `/path` 继续本地拒绝缺失/倒置窗口，新增后端 400 窗口错误回显测试；`/traverse` 文案明确后端对 metric 谓词要求非空窗口（表单默认最近 1 小时并本地校验 from < to）；`/api` 移除 NC-009 caveat 与 badge 中的 NC-009，新增 “Metric windows” 设计说明。③ fixtures 增加 `hops == edges.length` / `nodes == hops+1` 一致性断言；`03-query.spec.mjs` 验证 metric 无窗口本地拒绝、不再出现旧告警；`04-ops.spec.mjs` 与 smoke 更新 API 页与无窗口检查；README/testing 文档同步。

**问题**：`weight=metric` + `max_depth` 下 Dijkstra 只按节点保存最优成本，且过期堆条目仍会展开并覆盖前驱；实测返回 `cost=11, hops=2` 但 `nodes` 5 个/`edges` 4 条，真正的 2 跳路径未返回。另：无 `window` 时默认 `(at,at)` 使所有边成本回退 1.0，静默退化为 hop 权重，而 README/docs 的 metric path 示例均未传 `window`。

**工作项**：

1. 修正 Dijkstra：以 `(node, hops)` 或等价状态保存最优值，弹出时校验 stale 条目；确保前驱、cost、hops、nodes、edges 来自同一条路径；保证 `cost` 等于路径边权之和、`edges.len() == hops`、`nodes.len() == hops + 1`。
2. 明确 metric 权重与窗口契约：`weight=metric` 时要求或校验 `window`（或定义明确非空默认）；不得静默退化为 hop；无样本 cost=1.0、负值处理策略在文档说明。
3. 同步检查 `traverse` 的 metric predicate 在缺失窗口时的默认行为，避免只返回起点。
4. 更新 README 与 API 文档示例（补齐 `window`），并说明 `max_depth` 与 metric 权重的语义。
5. 测试：构造 `max_depth` 反例并断言返回真实可行 2 跳路径；路径字段自洽；缺失窗口的 4xx/既定行为；无样本边；无 metric 的 hop 路径回归。
6. 前端联动：移除 `/path` 的 NC-009 检测/告警与旧规避，按最终契约更新窗口校验/表单/说明、`PathRequest`/`PathResponse`（若字段变化）、fixtures、pages/e2e/smoke 与 README/`/api`；同步 `traverse` metric 窗口行为。

**验收标准**：

- 原反例不再返回矛盾结果；返回路径与 cost/hops/nodes/edges 一致且满足深度约束。
- metric 权重不再静默退化；文档示例可直接得到加权结果；新增测试通过。
- 前端 `/path` 不再显示 NC-009 告警/规避，字段与窗口校验和后端一致；相关前端测试、fixtures、e2e 与文档同步并通过。

**实施记录（2026-12-16）**：

- **Dijkstra 状态与重建**：`QueryEngine::path` 改为以 `(node, hops)` 为状态保存最低成本与前驱 `(prev_state, edge)`；弹出时跳过 `cost > known_cost` 的 stale 条目；重建沿 `(dst,hops)` 前驱链回到 `(src,0)`，`debug_assert!` 校验链与长度，再写入 `cost/hops/nodes/edges`。这样 `max_depth` 限深时不会丢失“更贵但更短”的可行路线；同一路径的 `cost`、`hops`、`nodes`、`edges` 必然自洽（`hops == edges.len()`、`nodes.len() == hops + 1`）。
- **metric 窗口契约**：新增引擎级 `metric_window` 校验。`weight=metric` 的 PATH 与带 metric 谓词的 TRAVERSE 必须提供 `from < to` 的窗口，否则返回 `NcError::Invalid`；HTTP 层在 `post_path`/`post_traverse` 预先校验并返回 `400 invalid_argument`（`weight=metric requires a non-empty window`、`metric predicate requires a non-empty window`、`window must be non-empty: from < to`）；提供的窗口即使未启用 metric 也校验非空。`at` 默认仍为 now（文档提示历史查询显式传入）。不再用 `[at,at)` 静默退化。
- **权重策略**：抽取 `metric_weight`：series 缺失、窗口内无样本、聚合非有限值计 `1.0`；负聚合值钳制 `0.0`；metric PATH 的 cost 始终非负。TRAVERSE 谓词对无样本边仍返回 `None` 并跳过该边。
- **文档/契约**：`README.md`/`README.zh-CN.md` PATH 示例补 `window`/`max_depth` 并说明窗口、缺失样本、负值与字段一致性；`docs/api.md` 重写 TRAVERSE/PATH 字段表与契约；`docs/architecture.md` 更新查询复杂度与 `(node,hops)` 状态/窗口说明；`frontend/README.md`、`frontend/docs/testing.md` 移除 NC-009 告警说明并新增 metric window 契约；`docs/frontend-api-inventory.md` 顶部审计快照说明补充 NC-009 已修复；`/api` 页 `Metric windows` 说明（badge 改为 NC-010 · NC-011）。
- **测试**：
  - 取消 `regressions.rs` NC-009 `#[ignore]`（`path_metric_max_depth_returns_consistent_route`）。
  - `nc-core/tests/engine.rs`：新增 `metric_path_respects_max_depth_with_consistent_fields`、`metric_path_missing_samples_cost_one_and_negative_weights_clamp_to_zero`、`metric_queries_require_a_non_empty_window`；`path_finds_shortest_route` 补充字段一致性断言。
  - `nc-server/tests/http.rs`：新增 `metric_queries_require_non_empty_windows`、`metric_path_costs_missing_samples_as_one_and_traverse_skips_them`；`traverse_and_path` 补充字段一致性断言。
  - 前端：pages 测试替换为 `path_mirrors_backend_metric_window_rejection`，补充缺失窗口本地校验与 P2 无旧告警断言；fixtures 一致性断言；e2e/smoke 更新；`frontend/tests/pages.rs` 仍 32 个、Rust tests 76。
- **验证**：默认 `cargo test --workspace` **119 passed / 3 ignored / 0 failed**；`--all-features` **192 passed / 3 ignored / 0 failed**；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；前端 `cargo fmt --all -- --check`、`cargo test` **76 passed**、`./scripts/smoke.sh` **145/145**、`./scripts/e2e.sh` **44/44**；文档同步：`README.md`/`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md`、`docs/testing.md`、`frontend/README.md`、`frontend/docs/testing.md`、`frontend/src/app/_console/{path,traverse,api}.rs`、`docs/frontend-api-inventory.md`。

---

### NC-010 — DURING 端点不变量与同 `vt_from` 纠正/零长度版本 `P1`

- **规模**：S/M ｜ **状态**：已完成（2026-12-16）
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-core/src/graph/chain.rs`、`crates/nc-core/src/api/query.rs`、相关文档、`frontend/src/app/_console/{graph,history,api}.rs`、`frontend/tests/pages.rs`、`frontend/tests/fixtures/`、`frontend/e2e/tests/{02-graph,03-query}.spec.mjs`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-16；原复核结论：需改）**：① `/graph` DURING 文案改为“earliest positive-length overlapping version / effective interval”，表头改为 resolved/effective interval (not clipped)，明确关系区间为 relation ∩ 两端实体存活区间、晚写边在端点死亡期间被排除；移除“只在 version start 检查端点、需与 AS OF 对照”的旧说明。② `/history` 移除 `zero_length` 检测、badge、告警与 NC-010b 说明，改为正长度解析区间、零长度省略、AS OF/DURING/history 对同 `valid_from` 纠正一致的文案。③ `/api` 移除 NC-010 caveat 与 badge 中的 NC-010，新增 “DURING and history” 设计说明；`write.rs` 同步同 `valid_from` 纠正说明。④ fixtures 增加 DURING/history 正长度断言；pages/routes/e2e/smoke 更新（smoke 148/148、e2e 44/44）。

**问题**：实测关系在端点删除后补写（`valid_from=1500`，A 于 2000 删除）：AS OF 2500 正确隐藏，但 DURING `[2500,3000)` 仍返回该边，因为只在 `view.vt_from` 检查端点。另一实测：同一 `vt_from` 的后续纠正产生 `[t,t)` 零长度 `present` 版本，DURING 返回旧 props，history 同时展示两个 present 版本。

**工作项**：

1. `during` 对节点/边按窗口内真实存在性过滤：端点不变量必须在窗口重叠处检查，而非仅 `view.vt_from`；晚到边/端点死亡后的边不得出现在 DURING，节点与边规则一致。
2. 处理零长度版本：`intervals_in` 跳过 `start >= end` 的版本，或明确其展示语义；DURING 选择窗口内正长度的 `present` 版本；AS OF、DURING、history 对同 `vt_from` 纠正的解读一致。
3. 明确 DURING 返回的 `props` 与 `valid_from`/`valid_to` 语义（原始区间还是窗口裁剪），写入 API 文档。
4. 测试：补写边且端点死亡；同 `vt_from` 纠正；多段存在/缺失；窗口边界（半开区间）。
5. 前端联动：更新 `/graph` DURING 与 `/history` 的语义解释/列展示，移除 NC-010a/010b 告警与零长度兜底（或按最终契约保留必要防御），更新前端测试/fixtures/smoke/e2e、README 与 `/api` caveats。

**验收标准**：

- 上述两个实测反例返回正确结果；DURING 不再出现窗口内不存在的端点关系或陈旧 props。
- history 无意外零长度 present 版本（或按文档明确展示）；新增测试通过。
- 前端 `/graph`/`/history` 按最终 DURING/history 语义展示，不再保留 NC-010a/010b known-issue 提示；相关测试、夹具与文档同步通过。

**实施记录（2026-12-16）**：

- **链层正长度区间**：`VersionChain` 新增私有 `resolved_intervals(tx)`，跳过 `effective_end <= vt_from` 的零长度条目；`intervals_in` 基于它按半开窗口过滤（`start < to && end > from`），并新增 `present_intervals(tx)` 供 DURING 使用。同 `vt_from` 纠正的前驱在最新 belief 下为 `[t,t)` 被跳过；较早 `tx` 隐藏纠正时前驱仍为正长度；显式 `valid_to == valid_from` 同样不可观测。`as_of` 原本按最后一个提交版本解析，与该规则一致。
- **DURING 端点不变量**：节点返回与 `[from,to)` 重叠的最早正长度 present 版本；关系将关系版本区间与两端实体的正长度存活区间之并（相邻版本合并）求交，按时间序取最早与窗口重叠的有效存在区间，并将该有效区间与关系版本 props 一并返回。返回的 `valid_from/valid_to` **不裁剪到窗口**（节点=版本区间；关系=有效存在区间）。窗口重叠严格半开；端点全程死亡的晚写边、以及端点缺失空档内的边被排除；规范种子场景的 DURING 结果不变。
- **契约文档**：`docs/api.md` 重写 DURING 与 history 语义（正长度、不裁剪、effective interval、零长度省略、`tx` 历史信念与 AS OF/DURING/history 一致性），AS OF 段落补充同 `valid_from` 纠正说明；`docs/architecture.md` 补充零长度推导、DURING 有效区间、查询复杂度与不变量 #3/#13；`README.md`/`README.zh-CN.md` 补充 DURING/history 段落。
- **测试**：
  - 取消 `regressions.rs` 2 个 NC-010 `#[ignore]`：`during_hides_edge_after_endpoint_death`、`during_uses_corrected_props_for_same_valid_from`。
  - `nc-core/src/graph/chain.rs`：新增 `same_vt_from_correction_skips_zero_length_predecessor`、`explicit_zero_length_interval_is_not_observable`、`intervals_in_uses_half_open_window_boundaries`（lib 单测 +3）。
  - `nc-core/tests/engine.rs`：新增 `during_uses_effective_edge_intervals_and_half_open_boundaries`（两段存活+空档、晚写边、多窗口/半开边界/不裁剪）与 `during_and_as_of_agree_on_same_vt_from_corrections`（节点/关系纠正、history 单正长度版本、旧 tx 前驱）。
  - `nc-server/tests/http.rs`：新增 `during_filters_edges_by_endpoint_liveness_and_window_boundaries`（HTTP 级有效区间、边界与多段）。
  - 前端：pages 历史断言改为正长度/无零长度告警；routes fixtures 增加 DURING/history 正长度断言；DURING 文案断言、e2e `02-graph`/`03-query`/`04-ops` 与 smoke 更新；`frontend/tests/pages.rs` 仍 32 个、Rust tests 76。
- **验证**：默认 `cargo test --workspace` **127 passed / 1 ignored / 0 failed**；`--all-features` **200 passed / 1 ignored / 0 failed**（剩余 `#[ignore]` 仅 NC-011）；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；前端 `cargo fmt --all -- --check`、`cargo test` **76 passed**、`./scripts/smoke.sh` **148/148**、`./scripts/e2e.sh` **44/44**；文档同步：`README.md`/`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md`、`docs/testing.md`、`frontend/README.md`、`frontend/docs/testing.md`、`frontend/src/app/_console/{graph,history,api,write}.rs`、`docs/frontend-api-inventory.md`。

---

### NC-011 — 变更 feed 分页游标、重启/溢出 gap 语义 `P1`

- **规模**：S/M ｜ **状态**：已完成（2026-12-17）
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/graph/store.rs`、`crates/nc-server/src/api/query.rs`、`docs/api.md`、`frontend/src/app/_console/{changes,api}.rs`、`frontend/src/app/_console.rs`（概览预览）、`frontend/src/client/{mod,models}.rs`、`frontend/tests/`、`frontend/e2e/tests/04-ops.spec.mjs`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-17；原复核结论：需改）**：① `ChangesResponse` 改为 `cursor`/`next_cursor`/`has_more`/`gap`/`oldest_cursor`，`Change` 增加 `event_index`；`ApiClient::changes` 改用 `cursor` 参数；概览预览改用 `cursor=0&limit=6` 并展示 `next_cursor`/`has_more`/`gap`。② `/changes` 表单/链接/URL/`follow` 全部改用 `cursor`（兼容旧 `since` 入口并在本地拒绝非法/冲突 cursor）；移除 NC-011 告警与 100000-limit 重试，新增 `has_more` 提示、分页按钮（Load next page / Load newer）与 `gap` 告警（`oldest_cursor` 恢复、Continue from latest、Resync via AS OF、Open entity history）；空页区分“已追平”与“ring 为空/重置”。③ `/api` 移除 NC-011 caveat 与 warn badge，改为 “Change feed cursor and gaps” 契约说明；`frontend/README.md`、`frontend/docs/testing.md` 同步。④ fixtures/mock 支持 commit 内游标、`has_more` 与边界归一化；pages/e2e/smoke 更新（smoke 156/156、e2e 44/44）。

**问题**：实测一个 commit 含 3 个事件，`limit=2` 返回前两条且 `next_since=1`；下一次 `since=1` 返回空，第 3 条永久丢失。feed 仅在内存环形缓冲中：重启清空、溢出无 gap/truncated 信号。

**工作项**：

1. 引入能表达 commit 内位置的光标（例如 `(commit_seq, event_index)`、单调 event id 或 opaque cursor），`limit` 截断在 commit 中间时不丢弃同 commit 剩余事件；设计 `since` 的向后兼容或版本化方案。
2. 重启/环形缓冲溢出时返回明确信号（如 `gap: true`、`oldest_cursor`、`truncated`），让客户端区分“无变更”和“已丢失”；更新 API 文档中的轮询方法。
3. 修正 `next_since`/`next_cursor` 的命名与空结果行为；与 NC-013 的通用分页命名保持一致。
4. 测试：commit 内多次分页遍历完整无重；重启后 gap 信号；溢出/`since` 过旧；limit 边界。
5. 前端联动：按最终 cursor/gap 契约更新 `/changes`、概览预览、客户端模型与 URL/状态；移除 NC-011 告警与大 limit 规避，新增 gap/resync 展示；刷新 fixtures、测试、smoke、e2e 与 README/`/api`。

**验收标准**：

- 任意 `limit` 下持续轮询可拿到全部未丢失事件，无跳过、无重复。
- 重启/溢出不会静默丢事件；客户端可检测 gap；文档更新；新增测试通过。
- 前端 `/changes` 不再依赖“大 limit 绕过 NC-011”，能按新光标/gap 契约正确分页与提示 resync；相关 Rust 测试、fixtures、smoke、e2e 通过。

**实施记录（2026-12-17）**：

- **光标**：新增 `ChangeCursor { commit_seq, event_index }`（`event_index == u32::MAX` 表示该 commit 全部事件之后）；token 为 `<commit_seq>` 或 `<commit_seq>.<event_index>`，支持解析/规范化/排序与 `before_event`。`ChangeEvent` 发布时记录稳定的 commit 内 `event_index`（即使 ring 丢弃同 commit 较早事件也不改变剩余事件位置）。
- **分页**：`GraphStore::change_page(cursor, limit)` 按 `(commit_seq,event_index)` 升序取事件；`next_cursor` 指向最后返回事件之后，若该事件是所在 commit 最后一个事件则归一化为 commit 边界 `<commit_seq>`，否则保留 `<commit_seq>.<event_index>`；空页 `next_cursor == cursor`。`has_more` 独立于 `count == limit`。`changes_since` 保留为旧 `commit_seq > since` 的兼容包装。
- **gap / 重启 / 溢出**：ring 非空时 `oldest_cursor = before_event(最老保留事件)`，cursor 小于它则 `gap=true`；ring 为空且 `commit_seq > 0` 时 cursor 早于最新 commit 边界即 `gap=true`（`oldest_cursor=null`），处于最新边界则无误报。WAL 恢复与 `apply_ops` 重放改为 `ring_cap=0`（不再向 feed 发布事件），使“in-memory ring 重启清空”成为真实契约；恢复后旧 cursor 得到 gap/oldest_cursor 或空 ring 重同步提示。
- **API**：`GET /v1/changes` 响应改为 `cursor/next_cursor/count/has_more/gap/oldest_cursor/changes`（每项含 `event_index`）；请求接受 `cursor` 与旧 `since` 别名，非法 token 或冲突位置返回 `400 invalid_argument`；移除响应中的 `since`/`next_since`。`docs/api.md` 重写字段、语义与推荐轮询/重同步流程；`docs/architecture.md` 说明 Phase 5 change ring、WAL 重放不复建 feed 与 cursor/gap；`docs/frontend-api-inventory.md` 顶部说明同步。
- **测试**：
  - 取消最后一个 `#[ignore]`：`changes_feed_pagination_does_not_drop_commit_siblings`（改跟随 `next_cursor`，验证同 commit 3 事件无丢无重与末端空页）。
  - `nc-core/src/graph/store.rs` 新增 4 个单测：`change_cursor_parses_and_orders`、`change_page_splits_commit_events_without_loss`、`change_page_reports_ring_overflow_gap`、`change_page_reports_gap_after_ring_reset`。
  - `nc-server/tests/http.rs` 新增 2 个：`change_feed_paginates_within_commit_and_reports_ring_gap`（ring cap 2、溢出 gap/oldest_cursor、commit 内分页、边界归一化、legacy since、非法/冲突 cursor）、`change_feed_reports_gap_after_restart`（真实 AppState 重开：ring 空、cursor 0 gap=true、最新边界 gap=false）；更新 `history_and_change_feed`。
  - 前端：pages 测试更新为 commit 内分页/`has_more`/gap+oldest_cursor/空 ring/已追平/非法 cursor；routes 概览断言 `next_cursor: 2.0`、`more available`；fixtures 改为新字段并带 `event_index`；mock 实现 cursor 分页与归一化；e2e 覆盖 `1.1 → 1.3 → 2.0` 跨页无丢失与边界归一化；smoke 新增 commit 内分页检查并更新 `/api` 断言。
- **验证**：默认 `cargo test --workspace` **134 passed / 0 ignored / 0 failed**；`--all-features` **207 passed / 0 ignored / 0 failed**（全部 9 个 P1 复现已转绿）；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；前端 `cargo fmt --all -- --check`、`cargo test` **76 passed**、`./scripts/smoke.sh` **156/156**、`./scripts/e2e.sh` **44/44**；文档同步：`docs/api.md`、`docs/architecture.md`、`docs/testing.md`、`frontend/README.md`、`frontend/docs/testing.md`、`frontend/src/app/_console/{changes,api}.rs`、`frontend/src/app/_console.rs`、`frontend/src/client/{mod,models}.rs`、`frontend/scripts/seed-canonical.py`、`docs/frontend-api-inventory.md`。

---

### NC-012 — 双时态语义对齐：DURING/DIFF `tx` 支持与指标时间边界 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-core/src/graph/chain.rs`、`crates/nc-server/src/api/dto.rs`、`crates/nc-server/src/api/query.rs`、`README.md`、`docs/architecture.md`、`docs/api.md`、`frontend/src/client/mod.rs`、`frontend/src/app/_console/{graph,metrics,api}.rs`、`frontend/tests/`、`frontend/e2e/tests/02-graph.spec.mjs`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-18；原复核结论：需改）**：① `/graph` 的 AS OF/DURING/DIFF 表单都提供 `Belief (tx)`，`DuringQuery`/`DiffQuery` 携带 `tx`；DIFF 的 `diff` 调用与 before/after 两个 AS OF 快照使用同一 `tx`，响应回显并显示 `tx N`/`latest belief`，tab、reverse diff、AS OF window-end、history/traverse/path 表格 action 链接保留 `tx`。② `/metrics` 表单说明与“Reading this series”增加有效时间/latest-wins/无 transaction time、`tx` 仅拓扑、此端点无 `tx` 参数的说明；`/api` 新增 “Topology tx and metric time” 设计说明，更新 DURING/history、Bitemporal 行与 during/diff endpoint 描述，移除旧 tx 缺口；`/graph` 的 AS OF/DURING/DIFF tx hint 同步。③ fixtures 的 during/diff 增加 `"tx": null`，mock 回显 `tx`；routes/pages/e2e/smoke 更新（smoke 172/172、e2e 44/44）。④ 为 graph SVG 边增加透明宽度命中区，避免表单 hint 变长后浏览器/Playwright 点击边中心落到 SVG 根元素（真实 UX 与 e2e 都更稳）。

**问题**：`README` 称 “Every answer is bitemporal”，但 DURING、DIFF 没有 `tx` 参数；指标样本没有 commit 序号，`as_of?tx=N&metrics=true`、TRAVERSE/PATH 的 `tx` 只过滤拓扑，指标仍取最新。

**工作项**：

1. 为 DURING、DIFF 增加 `tx` 参数并贯通到 `effective_end`、`intervals_in`、端点存在性检查与过滤逻辑；补齐响应语义与测试。
2. 明确指标面的时间语义：指标为有效时间、latest-wins、无 transaction time；`tx` 仅作用于拓扑。更新 README、API、架构文档，避免组合语义误解。
3. 若产品要求指标 bitemporal（样本 commit 序号、查询与存储设计），另立设计/Epic 放入 Backlog，本轮不实现。
4. 测试：DURING/DIFF 在旧 `tx` 下的历史信念；`tx` 与指标窗口组合的预期行为；现有 AS OF/TRAVERSE/PATH `tx` 回归。
5. 前端联动：为 `/graph` DURING/DIFF 增加 `tx` 表单/查询/响应展示；DIFF 快照带 `tx`；更新 `/metrics` 与 `/api`/README 的指标时间边界说明；刷新 fixtures、测试、smoke/e2e。

**验收标准**：

- DURING/DIFF 的 `tx` 行为与 API 文档一致，并有测试覆盖。
- README “Every answer is bitemporal” 等表述改为精确描述；架构/API 文档说明指标时间边界。
- 无指标事务时间方面的隐含承诺；Backlog 中记录扩展入口。
- 前端 `/graph` 可对 DURING/DIFF 指定并显示 `tx`，DIFF 快照一致；清理“DURING/DIFF 无 tx”旧 caveat，相关页面测试/fixtures/e2e 通过。

**实施记录（2026-12-18）**：

- **引擎**：新增 `QueryEngine::during_with_tx(from, to, tx, kinds, rel_types, limit)` 与 `diff_with_tx(t1, t2, tx, kinds, rel_types)`（旧 `during`/`diff` 变为 `tx=None` 包装）。DURING 在 `tx` 下计算 `intervals_in`、端点 `entity_present_intervals(..., tx)` 与属性，并移除会错误依赖最新信念的 `intersects` 预过滤；DIFF 对两个合取快照与 `endpoints_present(..., tx)` 使用同一个 `tx`。`as_of` 的 metric overlay 注释明确 `tx` 仅过滤拓扑。
- **API**：`DuringParams`/`DiffParams` 增加可选 `tx`，`get_during`/`get_diff` 调 `during_with_tx`/`diff_with_tx` 并在响应回显 `"tx"`（缺省 `null`）；`MetricParams` 文档明确指标无 `tx`。`docs/api.md` 新增 “Time semantics: topology tx vs metric valid time”，补齐 DURING/DIFF `tx`、响应示例、AS OF 指标 overlay、TRAVERSE/PATH 与 metrics 端点的边界说明；`docs/architecture.md` 增加 metric time boundary、DIFF 同一 `tx` 与不变式 14；README/zh 将 “Every answer is bitemporal” 改为精确的 topology bitemporal / metrics valid-time-only 表述；Backlog 保留 bitemporal metrics 扩展入口。
- **测试**：
  - `nc-core/tests/engine.rs` 新增 `during_and_diff_follow_the_belief_tx`：提交 1 建图、提交 2 在 vt=2000 更新 C 与 A→B、提交 3 在 vt=3000 删除 B；验证 tx=0 空、tx=1 旧属性/开放区间、tx=2 新属性但无删除、tx=3 端点有效区间 [2000,3000)、tx=2 下 DIFF 仅 changed、tx=3 下 B 与边 removed，`tx=None` 最新信念一致。
  - `nc-server/tests/http.rs` 新增 `during_and_diff_accept_tx_and_report_the_belief`（5 个 HTTP 提交，tx=0..5 与 latest 的 DURING/DIFF、响应 tx 回显）与 `tx_filters_topology_but_metric_values_stay_latest_wins`（提交 2 后采样 10@1000，提交 3 改拓扑后采样 100@1500；tx=2 的 AS OF overlay 仍 avg 55；TRAVERSE/PATH 在 tx=2 用新拓扑+最新指标、tx=1 无边；metrics 响应无 tx）。
  - 前端：`routes` 新增/扩展 DURING/DIFF/AS OF `tx` 请求与响应断言（DIFF 两个 as-of 请求均带 tx、tab/链接/表单保留 tx、malformed tx 本地 400）；`pages` 增加 `/metrics` 与 `/api` 指标时间边界文案断言；fixtures sanity 断言 during/diff `tx: null`。E2E 扩展 DURING `tx=1`（5 节点 0 边、链接保留 tx、AS OF window end 带 tx）、DIFF `tx=1`（空 diff、AS OF t2 与 reverse 保留 tx）、`/metrics`、`/api` 文案；smoke 新增 during/diff tx=1、metrics/api 时间边界断言。
- **验证**：默认 `cargo test --workspace` **137 passed / 0 ignored / 0 failed**；`--all-features` **210 passed / 0 ignored / 0 failed**；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；前端 `cargo fmt --all -- --check`、`cargo test` **76 passed**、`./scripts/smoke.sh` **172/172**、`./scripts/e2e.sh` **44/44**（29.6 s）；文档同步：`README.md`/`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md`、`docs/testing.md`、`frontend/README.md`、`frontend/docs/testing.md`、`docs/frontend-api-inventory.md`、`frontend/src/app/_console/{graph,metrics,api}.rs`、`frontend/src/client/{mod,models}.rs`、`frontend/src/components/graph.rs`、`frontend/public/app.css`、`frontend/tests/fixtures/{during-k0-k20,diff-k5-k17}.json`、`frontend/scripts/smoke_check.py`。

---

### NC-013 — 查询结果契约：存在性、limit/truncated、确定性排序与分页 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-001, NC-009, NC-010, NC-012
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-server/src/api/query.rs`、`crates/nc-server/src/state.rs`、`docs/api.md`、`frontend/src/client/{mod,models}.rs`、`frontend/src/app/_console/{graph,traverse,path,history,api}.rs`、`frontend/tests/`、`frontend/tests/fixtures/`、`frontend/e2e/tests/`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-18；原复核结论：需改较大）**：① 共享 `PageMeta` 与各响应分页字段（cursor/next_cursor/offset/next_offset/limit/total/count/has_more/truncated；graph/diff 另含 total_nodes/total_edges；traverse start_count）；mock 按 cursor/offset/limit 分页，fixtures 按 id 排序并补齐元数据。② `/graph` AS OF/DURING/DIFF 与 `/traverse`、`/history` 增加 First/Previous/Next pager、`rows|nodes|versions X–Y of total`、`more pages` 徽标与 URL 状态（保留 tx/window/filters/limit；表单提交重置 cursor）；DIFF 表单新增 limit，HISTORY 表单新增 limit。③ 移除 `truncated · raise limit`、“exact boundary false positive”、`Traversal may be truncated` 等旧文案；`truncated` 仅作 has_more 别名。④ 存在性：TRAVERSE/PATH 的未知或该时刻不在场 start/dst 展示统一 404 面板；`/path` 空态改为“两端点在 at/tx 存在但无路线”，并明确不存在端点 404；`limit=0` 仍本地 400、后端 clamp 文档写明。⑤ `/api` 新增 “Query pagination and ordering”；README/testing/fixtures/smoke/e2e 全同步（80 Rust tests、209 smoke、47 e2e；`seed-canonical.py` 的 dead start/path 改断言 404 + as-of 分页）。

**问题**：实测 `at=-5`（S 尚不存在）查询 `S→S` 返回 `found=true`；TRAVERSE 把不存在的起点放进结果；`{id}` 选择器绕过存在性检查；`limit` 对节点、边分别截断，正好等于 limit 时 `truncated` 即为 true；无 cursor/offset，HashMap 顺序不确定，截断结果不可复现。

**工作项**：

1. 起点/终点存在性：TRAVERSE 所有 start（以及 PATH src/dst）在 `at`/`tx` 时不存在时的语义统一（推荐 404 或明确空结果，并文档化）；`{id}` 选择器校验实体存在；PATH src==dst 不存在时不返回 `found=true`。
2. 统一 limit 语义：明确是节点/边分别限制还是总数限制；`truncated` 仅在确有更多匹配结果时为 true；不返回引用被截断节点的悬空边；TRAVERSE starts 超过 limit 的处理明确。
3. 输出确定性：节点/边按稳定键排序（如 id）；提供 cursor 或 offset 分页并文档化；与 NC-011 的游标命名/格式统一。
4. 评估 `limit` 上限/最小值与 0 值行为；核对 `state.limit()` 的 clamp 规则与文档一致。
5. 测试：不存在 start/dst；by-id 校验；exact-fit limit；超过 limit 的节点/边一致性；重复请求排序稳定；分页遍历完整无重。
6. 前端联动：按最终存在性/limit/truncated/排序/分页契约更新模型、表单/分页控件、URL 状态、空/错状态与本地校验；清理旧假阳性/无分页 caveat；刷新 fixtures、测试、smoke、e2e 与 README/`/api`。

**验收标准**：

- 查询结果与文档契约一致；不存在实体不产生 `found=true` 或虚假结果。
- `truncated`/limit 无误报漏报；同一请求结果顺序稳定；分页可完整遍历。
- `as_of`、`during`、`traverse`、`path`、`history` 均覆盖；新增测试通过。
- 前端相关页面按最终契约展示结果/分页/错误，不再保留“exact-fit truncated”“无分页/不稳定排序”等旧规避；相关前端测试、fixtures、e2e 与文档同步通过。

**实施记录（2026-12-18）**：

- **引擎**：`as_of`/`during` 排序（节点 id、边 id）后按“节点后接边”的合并行流应用 `limit`（`apply_row_limit`，节点被截断时不返回边）；`diff` 节点/边 delta 按 id 排序；`traverse` 邻接按 `(rel_id,rel_type)` 排序、唯一 starts 去重保序、starts 超 `max_nodes` 返回 `Invalid`、多发现一行判定精确 `truncated`（exact-fit 不误报）；`path` 邻接同样排序、缺失端点返回空结果而不伪造 `found=true`。
- **API**：AS OF/DURING/DIFF/TRAVERSE/HISTORY 增加 offset 游标分页（`cursor`/`offset` → 400 on invalid/conflict；响应 `cursor/next_cursor/offset/next_offset/limit/total/count/has_more/truncated`，graph/diff + `total_nodes/total_edges`，traverse + `start_count`）。AS OF/DURING/DIFF 先读取完整有序结果再由 handler 切片；TRAVERSE 完整 BFS 后切 visited nodes、`edges` 由当前页 `via` 重建；HISTORY `version_count` 为完整匹配数；`limit` 保持 `state.limit()` clamp（1..=100000，0→1）。`resolve_selectors` 校验 id/kind+key 冲突、缺失、未知及在 `at`/`tx` 不存在（404 not_found）。`docs/api.md` 新增 “Pagination and ordering”。
- **测试**：engine `query_limits_are_sorted_combined_and_exact_fit`；http `graph_queries_sort_deterministically_and_paginate_without_dangling_edges`、`traverse_enforces_existence_starts_limit_and_stable_pagination`、`history_paginates_versions_and_keeps_valid_time_order`；前端 routes `graph_pagination_is_combined_ordered_and_url_preserving`、pages `traverse_paginates_nodes_without_false_positive_truncation` / `history_paginates_versions_and_preserves_window_and_tx`；e2e 02-graph 分页、03-query traverse/history 分页与 path 404/no-route 更新、seed/smoke 同步。
- **验证**：默认 **143 passed / 0 ignored**；`--all-features` **216 passed / 0 ignored**；前端 80 Rust tests、smoke 209/209、e2e 47/47（31.6 s）；fmt/clippy 通过。

---

### NC-014 — HTTP 错误信封与请求校验统一 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-001, NC-012
- **主要文件**：`crates/nc-server/src/api/error.rs`、`crates/nc-server/src/api/mod.rs`、`crates/nc-server/src/api/query.rs`、`crates/nc-server/src/api/ingest.rs`、`docs/api.md`、`frontend/src/client/mod.rs`、`frontend/src/components/mod.rs`、`frontend/src/app/_console/{graph,api}.rs`、`frontend/tests/`、`frontend/scripts/smoke_check.py`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-18；原复核结论：需改）**：① `backend_error` 为 405/413/415/422 增加明确标题（方法不允许/body 过大/内容类型不支持/请求体被拒），统一渲染后端 `code`/`message` 与状态码，并提供 Retry/API reference；routes 测试覆盖四类状态面板。② `/graph` overlay 维持前端预校验（缺窗口时不发送 `metrics=true` 并保留提示）；后端新增 `metrics=true` 必须 from/to 且 from<to、from/to 成对、history/traverse/path/metrics 窗口与负 step、枚举/selector 校验；`/path` 空态与 `/traverse` start 提示对齐存在性 404 语义。③ `/api` 新增 “Errors and validation”，改写 No CORS/OPTIONS、Metric windows，移除旧双格式 caveat；`docs/api.md` Errors 表、`docs/frontend-api-inventory.md` 标注、README/testing 同步。④ smoke/e2e 直接对真实 backend 覆盖 400/405/413/415/422 与窗口/存在性校验的 JSON 信封。

**问题**：`docs/api.md` 承诺所有失败返回 `{error:{code,message}}`，但实测 malformed JSON 400、类型错误 422、缺 content-type 415、缺 query 400、405 空 body 均为 plain text/空响应；`as_of?metrics=true` 缺 from/to 返回 200 且 `metrics:null`（文档说 required）；多处 `from>=to` 未校验。

**工作项**：

1. 为 JSON/Query/Path/body-limit 拒绝、405/415/413/422 实现统一错误响应（自定义 extractor 或中间件），保持 `{error:{code,message}}`；更新错误码表。
2. 补齐校验：`as_of?metrics=true` 必须提供 from/to 且 from<to；traverse/path window 校验；history from<to；relation metrics 负 step；未知字段策略（`deny_unknown_fields` 或明确忽略）与非法枚举/direction/weight/op/agg 的错误信息统一。
3. 确保 handler 内部错误与 extractor 错误的状态码/文案风格一致；避免泄露不必要内部细节（存储错误仍应可诊断）。
4. 与 NC-009/NC-012 协调 window 契约，避免重复/冲突校验。
5. 测试：malformed JSON、类型错误、缺 content-type、缺 query、非法 path 参数、过大 body、405、未知字段、各 window 边界；全部断言 JSON 信封与状态码。
6. 前端联动：统一后简化 `ApiClient` 错误解析与展示、覆盖 405/413/415/422；对齐 `/graph` overlay 与各表单的窗口/参数校验；清理旧双格式 caveat；更新 fixtures/测试/smoke/e2e/README。

**验收标准**：

- 所有已列失败场景返回统一 JSON 信封与正确 HTTP 状态码；文档承诺成立。
- 必要参数/window/step 校验齐全；新增测试通过；`docs/api.md` 错误表更新。
- 前端对所有错误状态均显示统一错误面板并镜像状态码，表单校验/overlay 行为与后端一致；旧错误格式 caveat/文档说明移除或更新，相关前端测试/smoke/e2e 通过。

**实施记录（2026-12-18）**：

- **提取器/路由**：新增 `crates/nc-server/src/api/extract.rs` 的 `ApiJson<T>`/`ApiQuery<T>`/`ApiPath<T>`（`FromRequest`/`FromRequestParts`，拒绝映射为 `ApiError`），替换 query/ingest/admin 中所有 `Json`/`Query`/`Path` 提取；`ApiError` 新增 `method_not_allowed`(405)、`payload_too_large`(413)、`unsupported_media_type`(415)、`unprocessable`(422 `invalid_body`)；`router()` 注册 `method_not_allowed_fallback`（保留 `Allow`），未知路由 fallback 维持 404 `route_not_found`。
- **映射**：`JsonSyntaxError`→400 `invalid_argument`；`JsonDataError`→422 `invalid_body`；`MissingJsonContentType`→415；`BytesRejection` 超限→413，其余→400；Query/Path 拒绝→400 `invalid_argument`（保留原 serde 细节到 message）。
- **校验**：as_of metrics 窗口（成对+非空）、history 窗口、metrics 负 step/空 name、traverse/path 枚举与 metric name、PATH/TRAVERSE 存在性、selector 冲突/缺失；未知 query 参数与 JSON 字段明确忽略并测试；`limit` clamp 文档化。
- **测试**：http `extractor_and_method_failures_use_json_envelopes`（malformed JSON/错类型/缺字段/缺或错 content-type/缺 query/非法 path/405+Allow/OPTIONS/未知路由/未知字段/charset/413）、`request_validation_covers_windows_steps_and_enums`（as_of overlay 窗口、history、负 step、traverse/path 枚举与类型、未知字段忽略）；前端 routes `backend_error_panels_cover_unified_4xx_statuses`；e2e 04-ops 真实 backend 错误信封；smoke 8 项 API 错误 envelope 检查。
- **验证**：默认 **143 passed / 0 ignored**；`--all-features` **216 passed / 0 ignored**；前端 80 Rust tests、smoke 209/209、e2e 47/47（31.6 s）；fmt/clippy 通过；`docs/api.md` 错误码表与校验规则、`docs/architecture.md` §4.1/不变式 16、README、frontend docs、inventory 同步。

---

### NC-015 — 性能基准与规模测试基座 `P1`

- **规模**：M ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-001, NC-005, NC-007, NC-009, NC-010, NC-013
- **主要文件**：`benches/` 或 `crates/*/benches/`、`docs/performance.md`（新增）、README 状态说明、`frontend/docs/testing.md`（可选基线记录）
- **前端联动（已完成回归，2026-12-18；原结论：仅回归可选页面基线）**。未改前端契约/代码：用 `--keep-dir` 的 10,050 实体/100,000 关系数据目录 + release backend + debug console 实测 `/`、`/graph`、diff、`/traverse`、`/path`、`/metrics` 全部 HTTP 200 无超时（`/` 0.155 s、`/graph` 0.166 s、`/graph` overlay 9.308 s、diff 0.223 s、`/traverse` 0.807 s、`/path` 0.867 s、`/metrics` 1.894 s——overlay 最慢）。明细/原因（handler 分页前物化全量结果，overlay 9.06 s 后端）已记录于 `docs/performance.md`，作为 NC-016/NC-021 的量化目标；不新增前端 benchmark 框架。

**问题**：项目没有 benchmark；测试数据均为个位数/几十节点；README 的“tens of thousands of entities”只基于部分扫描的推断。`adjacency()` 每跳扫描全部邻接 bucket（最坏 O(V·E)），`as_of?metrics=true` 每条边扫描全部 series 并逐边解码 segment，`entity_id`/`find_series` 线性扫描 interner。

**工作项**：

1. 建立可重复运行的 benchmark（Criterion 或自定义 binary/脚本），覆盖：图批量写入、WAL 回放、snapshot capture/save/load、AS OF/DURING/DIFF、TRAVERSE（含/不含 metric）、PATH（hops/metric）、指标 ingest/flush/range/aggregate/downsample、GC、checkpoint。
2. 构造规模夹具：如 1k/10k 实体、1万/10万边、每边 1–10 series、多版本链；记录耗时与内存占用。
3. 将基线写入文档（`docs/performance.md` 或 `benches/README.md`），标注最差路径（邻接扫描、series 查找、逐边指标解码等），作为 NC-016 优化依据。
4. 增加短时 smoke benchmark（或 `#[ignore]` 的规模测试），可在 CI/手动运行；完整 benchmark 手动执行。
5. README 中性能相关表述改为引用真实基线或明确“待测”。
6. 前端联动（回归/可选）：在规模夹具上跑 console 关键页面，确认不超时且结果仍正确；可选记录页面延迟基线。无需前端契约改动。

**验收标准**：

- 一键运行 benchmark 并产出可复现报告；基线数据入库。
- 明确列出声量增长下的瓶颈与目标阈值；NC-016 有可量化对比基准。
- 新增 benchmark 不改变现有测试语义。
- 规模夹具下 console 关键页面可正常加载、不超时（结果记录于性能文档或测试说明；不新增前端契约变更）。

**实施记录（2026-12-18）**：

- **交付**：新增 `crates/nc-core/examples/bench.rs`（确定性夹具、35 项测量、116 条 sanity 断言、15 个 FNV-1a 校验和、RSS 采样、JSON 报告，不新增依赖）、`scripts/bench.sh`（`--profile smoke|full`、`--out`、`--keep-dir`，自动记录 rustc/cargo/CPU/OS/git 与命令）、`docs/performance.md`、`docs/performance-baseline.json`（真实 full 运行，revision `cd446b70b839`，其他 NC 任务并行期间 `git_dirty_tracked: yes`）。
- **覆盖**：图批量写入/实体+关系版本 churn、WAL replay reopen、snapshot capture/encode/decode/save/load、AS OF（plain/metrics overlay）、DURING、DIFF、TRAVERSE（plain/metric）、PATH（hops/metric）、metrics ingest/flush/range/aggregate/downsample、GC、checkpoint、identity/series/adjacency 查找；smoke profile 约 1k 实体/5k 关系（0.4 s），full profile 10,050 实体/100,000 关系/218,050 版本/31 commits/9,000 series/90,000 points（measured 2358.7 ms，wall 2713.7 ms）。
- **full 基线摘要**：AS OF plain 106–134 ms、DURING 104 ms、DIFF 205 ms、AS OF metrics overlay 611.6 ms（200 边 engine）、TRAVERSE 3.4/12.4 ms、PATH 18.5/23.4 ms、range 98.6 ms、aggregate 97.9 ms、downsample 10.0 ms、GC 0.7 ms、WAL replay 112.4 ms、checkpoint+reopen 81.4/36.8 ms；RSS 采样峰值 579.8 MiB（进程级含 harness 副本）。最差路径：`adjacency()` 每跳全 key 扫描、`entity_id`/`relation_id` interner 线性扫描、`metric_snapshot` 对每条边 `series_of` 全量扫描并逐 series `aggregate` 解码、HTTP handler 在分页前物化全量结果。NC-016 目标阈值与风险详见 `docs/performance.md`。
- **console 规模验收**：`--keep-dir` + release backend（`--no-workers`、`NC_RETENTION_DAYS=0`，sidecar 导入健康）+ debug console，`/`、`/graph`、`/graph` overlay（limit=10250）、diff、`/traverse`、`/path`、`/metrics` 全部 HTTP 200 无超时；最慢 overlay 页面 9.308 s（后端调用 9.06 s，因分页前以 `usize::MAX` 取全量并对 3000 条受监控 route 边算 overlay），记录为 NC-016/021 定量目标；结果计数（10050 nodes、100000 relations、218050 versions、9000 series 等）正确。
- **验证**：`./scripts/bench.sh --profile smoke` PASS 116/116（约 0.4 s，复跑校验和一致）；full PASS 116/116；`cargo test --workspace` 187 / `--all-features` 260；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；README/zh 性能表述改为引用真实基线。

---

## 5. P2 — 契约、工程化与规模化（NC-016–NC-022）

### NC-016 — 邻接/identity/series 索引与查询路径优化 `P2`

- **规模**：L ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-015
- **主要文件**：`crates/nc-core/src/graph/store.rs`、`crates/nc-core/src/query/engine.rs`、`crates/nc-core/src/metrics/store.rs`、相关测试/benchmark、`frontend/tests/`（回归）
- **前端联动（已完成回归，2026-12-18；原结论：仅回归，无代码改动）**。未改前端代码/契约：前端 Rust tests 80、smoke 214/214、e2e 47/47（30.6 s）全部通过；console 规模复验全页 HTTP 200：overlay 页 9.308 s→**0.394 s**（后端 9.064→0.066 s），overview 0.060、graph default 0.082、diff 0.088、traverse 0.714/0.752、path 0.712/0.723、metrics picker 1.762 s（54 MB）。traverse/path 页 ~0.72 s 仍为 BFF 解析全量 snapshot 标签的既有瓶颈（后端查询已 <0.01 s），按任务约定列入 backlog/后续（非 NC-016 后端契约变更）。

**问题**：基于代码审计与 NC-015 量化的查询热点；当前 `out_adj`/`in_adj` 为 `HashMap<(node, rel_type), Vec<RelationId>>`，`adjacency()` 每次遍历全部 key 过滤 `k.0 == node`；owner→series、kind/key→entity 也存在线性扫描。

**工作项**：

1. 将邻接访问改为按 `(node, type)` 直接索引（或增加 node→type 二级索引），优化 `adjacency()` 与 `incident_relations()`；注意只增不减的历史语义不变。
2. 指标侧建立 owner→series 索引、metric name→id 反向索引，避免 `series_of`/`find_series`/`entity_id` 全表/全 interner 扫描。
3. 优化 `as_of?metrics=true`：批量按需聚合、减少重复解码；在结果未截断前避免对不需要的边做工作。
4. 如 benchmark 证明版本链扫描是主瓶颈，再评估每实体存在区间索引（interval index）或等价结构。
5. 用 NC-015 benchmark 对比优化前后；补充语义回归与内存占用说明；文档更新复杂度/限制。
6. 前端回归：确认关键页面结果、排序/限制（按 NC-013 契约）与 fixtures 一致；不需要改前端代码。

**验收标准**：

- NC-015 基线中的目标场景达到明确提升（在基准文档中定义阈值），如 TRAVERSE/PATH 在 10k 边上显著下降。
- 现有语义测试（含历史边、删除边）全部通过；无新增竞态/内存泄漏；文档说明取舍。
- 前端关键页在优化后结果与限制语义一致，测试/smoke 回归通过。

**实施记录（2026-12-18）**：

- **图索引**：`GraphInner` 保留 `out_adj`/`in_adj`，新增 `out_adj_by_node`/`in_adj_by_node`（node→sorted rel_type）；`add_relation_adjacency`/`remove_relation_adjacency` 在 apply_op、commit rollback、snapshot `into_inner` 中一致维护（rollback 只在 bucket 空时移除 type）；engine `adjacency`、`GraphStore::adjacency`（改为 `(rel_id, rel_type)` 确定排序）、`incident_relations` 仅遍历索引 bucket；snapshot/WAL 格式未变。`entity_lookup` 改嵌套 `kind→key→id`；`Interner::id_of`（当前 map + ≤8 symbols 有界快路径）替代全部图/查询 interner 线性扫描。
- **liveness/指标**：`chain_exists_at` 与 `as_of(...).is_some()` 语义一致但不物化 props（网格测试），用于 TRAVERSE/PATH/`endpoints_present`；`QueryEngine::metric_snapshot` 改为 pub。Metric `by_owner` 索引 + `Interner::id_of`；`MetricStore.decoded` 缓存 `segment::read_all`，上限 32 segments / 1,000,000 points，FIFO；range 保留窗口/优先级/latest-wins；GC、flush、register_segment、restore 在 inner→decoded 锁序下失效；错误不缓存。`docs/performance.md` 记录缓存边界/锁序/风险（含 corrupt non-target block 也会 Err）。
- **HTTP**：`get_as_of` 仍读完整结果保证精确 totals，但仅对 `page_rows` 后当前页 edges 调 `metric_snapshot`；新增 HTTP 测试（limit 3 节点页、limit 4 节点+首边、cursor 页、exact-fit、逐页与全页 metrics 一致）。`GET /v1/graph/as-of?metrics=true&limit=10250`：9.064 s→0.066 s，响应仍是 200 edges。
- **对照（full 3-run 中位数；116/116 与 15 checksums 与基线一致）**：adjacency 4.19→0.13 ms（32×）、traverse_plain 3.23→0.87、traverse_metric 12.23→0.06、path_hops 17.74→4.84、path_metric 23.52→0.14、overlay 613→11.8 ms、series_of 1.82→0.11、range 97.6→0.17、aggregate 97.2→0.07、downsample 9.7→0.01、as_of_late 102→40、diff198→45、during102.7→107.2（≤115）、wal replay113→114.5、build fixture553→568（≤880）、RSS 582→535 MiB、serving RSS 138.7 MiB；console overlay 9.31→0.394 s。未达/边界：`reopen.after_checkpoint` 37.4→44.3 ms（目标≤44，差0.3 ms，索引重建约 +7 ms，仍≤1.2×）；identity 微查略增（entity_id 0.92→1.03 ms/10k，计时循环含 key 构造）；`metrics.gc` 0.82→1.64 ms。均写入 `docs/performance.md`，未放宽目标。
- **测试**：16 个新回归（graph store 3、snapshot 1、engine unit 2、integration 2、metrics store 7、HTTP 1）；默认 **203 passed / 0 ignored**、all-features **276 passed / 0 ignored**；clippy/fmt 通过；frontend 80/214/47（30.6 s）回归通过、截图无变化（e2e 后回退）。交付：`docs/performance-nc016.json`（3-run 候选报告之一）与 `docs/performance-baseline.json` 并存。
- **文档**：`docs/performance.md` 新增 NC-016 结果/阈值对照/console 复验/边界与复现；`docs/architecture.md` §2.3/§3.4/不变式 20–22；README/zh、docs/testing、frontend README/testing、inventory 同步。

---

### NC-017 — CLI/配置一致性：`NC_ANCHOR_STRIDE`、`info`/`demo`、配置表 `P2`

- **规模**：S ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-008
- **主要文件**：`crates/nc-server/src/main.rs`、`crates/nc-server/src/config.rs`、`README.md`、`README.zh-CN.md`、`frontend/scripts/{stack.sh,dev.sh,seed-canonical.py}`、`frontend/README.md`、`frontend/src/app/_console/{jobs,api}.rs`
- **前端联动（已完成适配，2026-12-18；原结论：需改脚本/文档）**。核对 `frontend/scripts/stack.sh`、`dev.sh`、`seed-canonical.py`：`NC_RETENTION_DAYS=0`、`--no-workers`、`--data-dir`/`--bind` 均仍有效，无需改动；`stack.sh` 同时重定向 stdout/stderr，stderr 日志不影响。`frontend/README.md` 增加 `info` 只读/`--create`、`demo` fresh/`--force`/`--windows` 与 CLI 副作用说明；README 配置表全面重写。`/v1/stats.config` 形状未变 → `EngineConfig`/概览/`/jobs`/`/api` 无需模型改动；stack/smoke 通过（214/214）。

**问题**：实测 `NC_ANCHOR_STRIDE=16 netchronicle serve` 仍使用 8（clap 默认值覆盖 env）；README 配置表缺少多个 `NC_*` 变量；`info` 会隐式创建数据目录/job 行；`demo` 复用目录时非幂等、`--windows` 无上限；`NC_WORKERS` 非法值被当作 false。

**工作项**：

1. 修复 `--anchor-stride` 与 env 的优先级：使用 `Option<u32>` 或自定义解析，保证 flag > env > default；非法 env 值输出明确错误/warning 而非静默回落。
2. 统一 `NC_WORKERS` 等布尔/数值解析策略；`--no-workers` help 与 NC-008 的最终行为一致。
3. 补齐配置文档：README/README.zh 配置表覆盖 `NC_CHANGE_RING`、`NC_COMPRESS_METRICS`、`NC_WORKER_CONCURRENCY`、`NC_CATALOG_PERSIST_SECS`、`NC_RETENTION_SECS`、`NC_WAL_SYNC` 等，注明默认值与限制。
4. `info`：不隐式创建目录/写入 job（或提供 `--create` 语义）；`demo`：明确空目录/复用目录行为，限制 `--windows` 上限，输出与 README 一致。
5. 测试：flag/env/default 优先级；非法 env；README 配置表与 `ServerConfig` 字段核对；CLI 回归。
6. 前端联动：核对/更新 `frontend/scripts/{stack.sh,dev.sh,seed-canonical.py}` 的启动参数与 env 说明、`frontend/README.md` 的配置/retention/`--no-workers` 文案以及 `jobs.rs`/`api.rs` 的配置提示；若 `/v1/stats.config` 形状变化则更新前端模型与概览；跑 console stack/smoke 验证。

**验收标准**：

- `NC_ANCHOR_STRIDE=16` 在 `serve` 下生效；非法配置有可观察反馈。
- `info`/`demo` 不再有未文档化的副作用；配置表完整准确；测试通过。
- 前端启动脚本、README 与配置/retention/`--no-workers` 文案与后端最终配置一致；stack/smoke 通过。

**实施记录（2026-12-18）**：

- **配置解析**：`ServerConfig::from_lookup` 纯函数、`from_env`/`try_from_env` 返回 `Result`、`validate()`；非法/越界数值、非布尔、非法 `NC_WAL_SYNC` 退出码 2 并指出变量/允许范围（不 clamp/不当作 false）；补全 `NC_COMPRESS_METRICS`、`NC_CHANGE_RING`、`NC_WORKER_CONCURRENCY`、`NC_MAX_BODY_BYTES`、`NC_DEFAULT_LIMIT`、`NC_CATALOG_PERSIST_SECS`、`NC_RETENTION_SECS`、`NC_LEASE_MS` 等 env；布尔统一 `true/false|1/0|yes/no|on/off`，`NC_LOG` 非法→stderr 警告并回退 info。
- **CLI**：五个配置 flag 均改全局（`--data-dir`/`--bind`/`--anchor-stride`/`--sync-wal`/`--no-workers`），`resolve_config` 实现 flag>env>default；`NC_ANCHOR_STRIDE=16 serve` 实测 `/v1/stats.config.anchor_stride=16`，`--anchor-stride 32` 覆盖 env；日志改 stderr 保持 `info` JSON/demo transcript stdout 干净。
- **info/demo**：`info` 默认只读（不建目录、不开 SQLite、不取锁、不写 job；输出 full config + `data_dir{path,exists,initialized}` + `read_only:true` + `stats:null`），`info --create` 显式打开/创建并输出 stats；`demo` 默认拒绝非空目录并说明非幂等，`--force` 显式追加，`--windows` clap 范围 1..=1000（默认 20）；demo transcript 的 anchors 行随 NC-018 更新为 33 versions（13 anchors=39%, 17 delta, 3 absent markers）。
- **测试**：config 12 unit、main 13 unit、`crates/nc-server/tests/cli.rs` 12 binary 集成（info 无副作用/已有空目录不变、env 生效与 flag 覆盖、非法 env、demo 非空拒绝/--force、windows 0/1001 拒绝）；`cargo test -p nc-server` 78、默认 187、all-features 260；clippy/fmt 通过。
- **文档/前端**：README/zh 配置表补全范围/默认值、全局 flag、info/demo 语义；frontend/README 加 CLI 副作用说明；`frontend/scripts/*` 经核对无需改动（`NC_RETENTION_DAYS=0`、`--no-workers` 等仍有效）；`/v1/stats.config` 未变，EngineConfig/概览无需 NC-017 改动。

---

### NC-018 — 统计、OpenAPI schema 与 API 文档细节修正 `P2`

- **规模**：M ｜ **状态**：已完成（2026-12-18）
- **依赖**：NC-001, NC-009, NC-010, NC-012, NC-013, NC-014
- **主要文件**：`crates/nc-core/src/graph/chain.rs`、`crates/nc-server/src/api/admin.rs`、`crates/nc-server/src/api/openapi.rs`、`crates/nc-server/src/api/dto.rs`、`docs/api.md`、`README.md`、`frontend/src/client/models.rs`、`frontend/src/app/_console.rs`、`frontend/src/app/_console/{api,jobs}.rs`、`frontend/tests/{routes.rs,pages.rs}`、`frontend/tests/fixtures/{stats.json,capabilities.json,jobs.json}`、`frontend/docs/screenshots/`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-18；原结论：需改）**。① `GraphStats` 增加 `full_snapshots`/`delta_versions`/`absent_markers`；概览显示 `14 anchors · 70.0% full snapshots · 4 absent markers`（canonical 20 版本），`stats.json` 与 routes 断言同步；不把 Absent 标记称为 full snapshots。② `Capabilities` 增加 `job_endpoints`/`docs_endpoints`，`/api` 渲染 write/read/job/docs 四组 endpoint，删除 “read list omits jobs”“lacks component schemas” 旧 caveat，改写 OpenAPI typed schema/ErrorEnvelope 说明；fixtures/pages/e2e/smoke 同步。③ 核对 `GET /v1/jobs/{name}`：run 对象已含 `job`/`worker`/`queued_at`，`jobs.rs` 已无 `wait_for_run_via_list` 兜底（`wait_for_run` 经 `GET /v1/jobs/{name}` 轮询，非 list 兜底），保留并注明原因。④ history 页仍显式发送 `from`/`to`，不依赖服务端默认；后端默认 `to` 改为 now 并测 `[now-1h, now)`。⑤ fixtures/smoke 214/214/e2e 47/47（31.3 s）/截图 15 张已刷新并人工审阅；README/frontend docs 同步。

**问题**：`anchors`/`anchor_ratio` 把 Absent 消失标记计为 full snapshot（demo 的 16 anchors 实际只有 13 个完整快照）；OpenAPI 请求/响应体全为 `Value`，没有字段/必填/枚举 schema；history 默认 `to=now+1`、路由 `{rel_id}` 与文档 `{id}`、capabilities 未列 job 端点等细节不一致。

**工作项**：

1. 统计修正：`anchors` / `anchor_ratio` 只统计 Anchor 版本（或新增 `full_snapshots` 并清晰区分 Absent）；同步 demo 输出、README 示例数字与 `/v1/stats` 文档。
2. OpenAPI：为核心请求/响应 DTO 实现 `ToSchema` 并替换 `Value`；补错误信封 schema、状态码、必填字段、枚举；确保 Swagger Try-it-out 仍可用；测试断言 schema 字段而非仅路径存在。
3. API 文档细节：统一 `{rel_id}`/`{id}`；明确 history 默认窗口（改代码为 `to=now` 或改文档）；capabilities 补充 job/自身端点或注明范围；与 NC-009/010/012/013/014 的契约同步。
4. 检查所有 endpoint 示例请求/响应可解析且与实现一致。
5. 测试：stats anchors 单测；OpenAPI 结构测试；docs 示例/字段对照。
6. 前端联动：更新 `Stats`/`Capabilities` 等模型、概览 anchors/full_snapshots 展示、`/api` 页 OpenAPI/capabilities/端点路径/默认窗口文案、job run payload 兜底清理，以及 fixtures、tests、smoke/e2e、截图与 README。

**验收标准**：

- `/api-doc/openapi.json` 对核心端点包含真实字段 schema 与错误模型；Swagger 可用。
- `anchors` 语义与文档一致，demo 数字同步；文档细节无矛盾；测试通过。
- 前端概览/`/api`/jobs 按新统计、OpenAPI、capabilities 与 run payload 契约展示，旧 anchors/“无 schema/端点缺失”等 caveat 移除；fixtures、测试与截图同步通过。

**实施记录（2026-12-18）**：

- **anchors 统计**：`VersionBody::is_full_snapshot()`/`is_patch()`；`VersionChain::anchor_count()` 只计 Anchor（Absent 仍终止重建）、`delta_count()` 只计 Patch、新增 `absent_count()`；`GraphStats`/`DbStats` 新增 `full_snapshots`、`delta_versions`、`absent_markers`，`anchors` 不再含 Absent，`anchor_ratio=anchors/versions`；snapshot/reopen 守恒已测（chain/store/db 三层 + HTTP）。canonical 20 版本：`{version:20, anchors:14, full_snapshots:14, delta_versions:2, absent_markers:4, anchor_ratio:0.7}`；demo：`33 versions (13 anchors=39%, 17 delta, 3 absent markers)`，README/zh transcript 同步。
- **OpenAPI**：新增 `crates/nc-server/src/api/schema.rs`，请求 DTO 在 `dto.rs` derive `ToSchema`/`Serialize`；17 个 operation 200 全 `$ref` typed response（AsOfResponse/DuringResponse/DiffResponse/TraverseResponse/PathResponse/HistoryResponse/RelationMetricsResponse/ChangesResponse/StatsResponse/CapabilitiesResponse/HealthResponse/JobsResponse/JobDetailResponse/JobRunResponse/EntitiesResponse/RelationsResponse/MetricsResponse 等），所有非 200 响应 `$ref` 共享 `ErrorEnvelope`；必填字段、分页字段、TimeSpec oneOf integer|string、枚举 Direction/Aggregation/CompareOp/PathWeight/EntityOp/Resolution/ChangeKind；请求体 `$ref` 五个请求类型；`/v1/relations/{id}/metrics` 统一 `{id}`；Swagger try-it-out 保留并有测试；测试断言 components/required/enum/$ref 而非仅 paths。
- **history/capabilities**：history 默认 `to=now`（原 now+1），默认窗口 `[now-1h, now)`，新增时钟范围测试；capabilities read_endpoints 12（追加 jobs）+ `job_endpoints`(3) + `docs_endpoints`(3) + coverage note；测试断言列表/并集覆盖 17 JSON 操作。
- **前端**：`GraphStats` 加 full_snapshots/delta_versions/absent_markers；概览 `14 anchors · 70.0% full snapshots · 4 absent markers`；`Capabilities` 加 job/docs，`/api` 渲染四组并删除旧 “lacks component schemas/omits jobs” caveat，改写 typed schema/ErrorEnvelope 说明；stats/capabilities fixtures、routes/pages 断言、smoke（214/214）、e2e（47/47, 31.3 s）与 15 张截图刷新；README/frontend README/testing 同步。
- **文档**：`docs/api.md` 新 OpenAPI 文档节、stats/capabilities 实测示例、anchors 守恒、history 默认窗口、`{id}` 统一；`docs/architecture.md` 不变式 17–19；inventory post-audit 注记与旧数字标注；remediation/testing 本记录。

---

### NC-019 — 工程化基建：Git、LICENSE、CI、MSRV、rustdoc、`.gitignore` `P2`

- **规模**：S/M ｜ **状态**：已完成（2026-12-19）
- **MSRV 变更**：任务原文写 1.82；实测当前锁定依赖要求最高 1.88，最终 `Cargo.toml` 设 **1.88**，CI 同时验证 1.88.0（MSRV）与 1.99.1（current）；见实施记录。
- **依赖**：无（Git/LICENSE 已落地；流程上建议在其他代码任务前完成 CI/前端门禁最小集）
- **主要文件**：仓库根、`.github/workflows/`（新增）、`.gitignore`、`LICENSE`、`README.md`、`README.zh-CN.md`、`crates/*/lib.rs`、`Cargo.toml`、`frontend/Cargo.toml`、`frontend/scripts/`、`frontend/tests/`、`frontend/README.md`、`frontend/docs/testing.md`
- **前端联动（已完成适配，2026-12-19；原结论：需改 CI/工具链）**。前端 workspace 已纳入 `.github/workflows/ci.yml` 的 `frontend` job（Rust1.99.1/Node24/Python3）：fmt、`cargo clippy --all-targets --locked -- -D warnings`、`cargo test --locked`（80）、bundle、release backend、`smoke.sh`（214）；Playwright 47 在 `.github/workflows/e2e.yml` 每周/手动（非逐 PR 门禁）。前端 clippy 27 lib + 4 test-target lint 清零且无 `#[allow]`；fixture 流程见 `frontend/docs/fixture-refresh.md` 并由 CI cargo test + smoke 共同守门；README/frontend docs 计数与 CI 状态同步。

**问题**：Git 与 Apache-2.0 `LICENSE` 已于 2026-12-15 落地；当前无 CI、无 MSRV 验证、无 benchmark/崩溃测试门禁；根 `.gitignore` 已含默认数据目录，但需核对前端产物（`frontend/target`、`frontend/e2e/node_modules` 已由 `frontend/.gitignore` 覆盖）；README 测试数 84 与当前后端默认 119（all-features 192）及前端 76 不符；`cargo doc` 仍有 3 个 intra-doc 链接警告。前端独立 workspace 与后端 1.82 MSRV 不同（需 Rust 1.99），尚不在根 CI/命令中，smoke/e2e 未纳入门禁。

**工作项**：

1. 核对 Git 远端/提交策略与当前基线；`.gitignore` 已含 `/netchronicle-data`、常见 IDE/OS 与 `frontend` 产物忽略，确认 `frontend/Cargo.lock`、`frontend/e2e/package-lock.json` 等应跟踪；补基础 PR/Issue 模板与提交规范（可选）。
2. 核对已落地的 Apache-2.0 `LICENSE` 与必要 NOTICE；核对各 `Cargo.toml` repository/authors/description。
3. 建立 CI（GitHub Actions 或等价）：后端 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo test --workspace --all-features`、`cargo doc --workspace --no-deps`（修完警告后可 `RUSTDOCFLAGS=-D warnings`）、`--locked` 校验；可选 `cargo test --release`、`cargo-deny`。
4. MSRV/工具链：固定/验证后端 Rust 1.82 与依赖兼容性；前端单独验证 Rust 1.99（edition 2024）；不要用根 `rust-toolchain.toml` 强制 1.99 而破坏后端 MSRV；可用 CI matrix 或 `frontend/rust-toolchain.toml`，记录决策。
5. 修正 3 个 rustdoc 链接警告；README/zh 测试数改为准确值或去掉硬编码（当前后端默认 119 / all-features 192、前端 76；如保留数字需说明命令）；`frontend/docs/testing.md` 与 `frontend/README.md` 同步。
6. 前端 CI 门禁：独立 job 执行 `cd frontend && cargo fmt --all -- --check`、清理 25 个 Rust 1.99 lib lint 后执行 `cargo clippy --all-targets -- -D warnings`、`cargo test`；`scripts/bundle.sh` 后运行 `scripts/smoke.sh`（需 Python 3 与后端二进制）；Playwright e2e（Node + Chrome）作为独立/定时 job 或明确手动门禁；缓存两层 Cargo target 与 npm。
7. 前端契约夹具门禁：定义 `frontend/tests/fixtures/` 刷新流程/检查（避免夹具长期偏离后端）；后端契约任务合入时要求运行前端 Rust 测试；e2e/截图可按门禁或人工执行；记录已知缺口（跨浏览器、视觉回归、负载测试）。

**验收标准**：

- Git 历史/CI 可运行；后端 `fmt`、`clippy`、`test`（默认 + all-features）、`doc` 门禁通过；`cargo doc` 无警告。
- `LICENSE`/`.gitignore`/README 数字正确；双工具链（后端 1.82 / 前端 1.99）结论明确并记录。
- 前端独立 workspace 纳入 CI：fmt、Rust tests、清理后的 clippy、smoke 通过；Playwright e2e 的门禁/定时/手动策略明确并记录；fixture 刷新流程有约定。
- 后续所有任务可基于 Git 提交/PR 评审，并同时看到后端与前端门禁结果。

**实施记录（2026-12-19）**：

- **CI**：新增 `.github/workflows/ci.yml` — `backend` matrix（Rust 1.88.0 MSRV / 1.99.1 current：默认+all-features 测试 `--locked`；current 另 fmt、`clippy --workspace --all-targets --all-features --locked -- -D warnings`、`RUSTDOCFLAGS=-D warnings cargo doc --workspace --no-deps --locked`）、`frontend`（1.99.1/Node24/Python3.12：fmt、`cargo clippy --all-targets --locked -- -D warnings`、`cargo test --locked`、locked release backend、bundle、`smoke.sh` 214）、`benchmark-smoke`（116）、`links`（`scripts/check-links.py`）、`summary`；`permissions: contents: read`、concurrency、timeouts。`.github/workflows/e2e.yml`：每周日 04:00 UTC + workflow_dispatch，Node24 + Chrome guard + `npm ci` + locked metadata + release backend + bundle + 47 Playwright，失败上传 test-results/stack logs；**e2e 非逐 PR 门禁**（PR 由 Rust 测试+214 smoke 覆盖）。两 workflow 通过 actionlint 1.7.12 + shellcheck 0.10.0 静态校验；GitHub runner 未实跑。
- **MSRV/元数据**：Rust1.82.0 无法解析当前 lock（`block-buffer 0.12.1` edition2024；icu 2.4/sha2 0.11/zopfli 等到 1.88）。`Cargo.toml` `rust-version` 上调 **1.88**，补 `authors=["NetChronicle contributors"]`，repository 修正为 `https://github.com/zhuyanxi/NetChronicle`（crates/frontend 补齐继承）；`cargo +1.88.0 test --workspace --locked` 203 / `--all-features --locked` 276 通过，1.99.1 也通过；不设根 `rust-toolchain.toml`。审计发现 LICENSE 文本实为 MIT 而 manifests/README 声明 Apache-2.0：统一为 Apache-2.0 全文（Copyright 2026 zhuyanxi），加 NOTICE；**owner 已于 2026-12-19 确认采用 Apache-2.0**。
- **rustdoc/clippy**：修复 4 个 rustdoc warning（GraphStore/MetricStore 链接、`Self::claim`、`VersionBody::is_anchor`），`-D warnings` doc 通过。前端 clippy 27 lib + 4 test lint 清零（collapsible_if、needless_borrow、redundant_closure、large_enum_variant→Box、类型别名、too_many_arguments→参数结构体、sort_by_key 等，无 allow、无删测试），`cargo test --locked` 80 通过。
- **fixture/门禁**：新增 `frontend/docs/fixture-refresh.md`（何时刷新/canonical 捕获/映射/必跑命令/diff 审阅/CI 与缺口）；`CONTRIBUTING.md`、PR 模板（测试证据+契约/fixture 勾选）、bug/feature issue forms；`scripts/check-links.py`（Markdown/HTML/website JS 路径与 id 检查，当前 169 targets OK）；README/zh 计数 203/276、80/214/47 与工具链、CI 说明；docs/testing §7 改为实际 CI 矩阵。复核 `.gitignore`：`frontend/Cargo.lock`、`frontend/e2e/package-lock.json`、`frontend/tools/bundle/Cargo.lock` 均被跟踪，`target/`、`frontend/e2e/node_modules`、`test-results` 与本地 data/log 已忽略。
- **验证**：默认 203 / all-features 276（1.88.0、1.99.1）、前端 80、smoke 214、e2e 47（25.4 s）、bench smoke 116/116；`RUSTDOCFLAGS=-D warnings cargo doc` 通过；fmt/clippy 通过。

---

### NC-020 — 网站定位与示例修复（website、smoke.ps1） `P2`

- **规模**：S/M ｜ **状态**：已完成（2026-12-19）
- **依赖**：NC-012, NC-014, NC-018
- **主要文件**：`website/`、`examples/smoke.ps1`、`examples/sweep.json`、`examples/README.md`、`README.md`、`README.zh-CN.md`、`frontend/README.md`（链接/文案）、`frontend/scripts/{dev.sh,stack.sh}`（文档引用）
- **前端联动（已完成适配，2026-12-19；原结论：需改网站/文档/示例，console 本体复用）**。未改 console 业务代码：website 增加 console CTA/`#docs/console` 指南/quick start/`#examples/smoke-sh` 并明确静态站定位（不调用 API，画布/时间轴是演示帧）；`examples/smoke.ps1` 重写（58 断言、rps>=130 真正跨边、就绪等待/新鲜检查），新增 `examples/smoke.sh` 等价脚本（两者 58/58 通过）；README/zh 新增 Website/examples 分层与开发 CI 章节、frontend README 增反向链接；`scripts/check-links.py` 169 targets OK；frontend 80/214/47 回归通过。

**问题**：`website/` 是纯静态文档/落地页，仅通过相对路径 `fetch` 读取 Markdown，画布/时间轴为硬编码演示帧，未调用 API，且 README/docs 未说明如何启动、也未链接现有 `frontend/` 控制台；`nc-server` 没有静态路由。`examples/smoke.ps1` 的 `rps >= 200` 高于 `sweep.json` 所有 rps（实测最高约 158），指标 TRAVERSE 实际只演示到起点；脚本无断言、无就绪等待。

**工作项**：

1. 更新 website 定位：保持纯静态，但补明确本地启动方式（从仓库根目录起 HTTP 服务）、修复相对路径/文档链接，并把现有 `frontend/` console 作为“完整交互界面”入口写入 website 与 README（`cd frontend && ./scripts/dev.sh` 或 `scripts/stack.sh up`）。不再计划另立 UI 任务；如后续希望 website 嵌入真实数据，归入 Backlog。
2. 修复 `smoke.ps1`：
   - `rps` 阈值改为能命中 `sweep.json` 的值（从 `api-7d9` 出发建议 `>= 130`，恰好只保留一条边，可与无过滤结果对比；以实际数据计算为准）；验证 metric TRAVERSE 确实跨边；
   - 增加断言（如 AS OF/DIFF 计数、PATH found/hops、TRAVERSE 结果）并在失败时退出非零；
   - 增加服务就绪等待；可选提供 bash/curl 等价脚本，便于非 PowerShell 环境；
3. 核对 `examples/README.md`、`frontend/README.md` 与实际运行输出：说明 `examples/smoke.ps1`（API-only smoke）与 `frontend/scripts/smoke.sh`/`e2e.sh`（完整 UI 回归）的分工、`NC_RETENTION_DAYS=0` 与 canonical seed 用法；记录一次完整运行结果；检查所有文档/示例/website 链接。
4. 若 demo 输出/示例数值受 NC-018 影响，同步更新 website/README/examples 中的示例数字与 anchors 说明。

**验收标准**：

- website 的定位、启动方式与现有 console 入口有明确文档；不再宣称没有前端或计划另立 UI；所有站内/文档链接有效。
- `smoke.ps1` 在全新数据目录上可运行、断言有效、metric TRAVERSE 不再空演示；示例数据与文档一致。
- console 的 smoke/e2e 仍作为前端回归入口（本任务不修改 console 业务代码）；website 与 console 的入口/分工说明一致。

**实施记录（2026-12-19）**：

- **website**：新增 `website/README.md`（静态文档/解释站定位：无 API 调用，canvas/时间轴为硬编码演示；console 是完整交互 UI，不再另立 UI；仓库根 `python3 -m http.server 8000` → `/website/`；hash 路由表、文件/链接图、更新说明、限制）。`website/app.js` 中英双语更新 hero/start 文案、console CTA、`CONSOLE` 文档组 `#docs/console`→`../frontend/README.md`、console quick-start（`cd frontend && ./scripts/dev.sh`）、`#examples/smoke-sh`、footer 链接、Markdown 图片渲染；favicon + CSS；修复 `/favicon.ico` 404。Playwright 实测 24 项（home、9 docs 路由、4 examples 路由、zh、CTA、图片、375px、无 console/page error/失败请求）通过。
- **examples smoke**：`examples/smoke.ps1` 重写：`-Base`/`-TimeoutSeconds 30`、health 就绪等待、fresh 数据检查、ingest/AS OF/DURING/DIFF/TRAVERSE（metric `rps avg >= 130` 从 api-7d9 仅 edge2=133.0，通过 vs 无过滤对比）/PATH/stats 全套断言、失败 exit1。新增 `examples/smoke.sh`（bash+Python3 stdlib，`BASE_URL`/`TIMEOUT_SECONDS`，同 58 assertions）。实测两者 **58/58 PASS**：4 entities/4 relations/versions8/commit2/series16（4×4 metric 名；修正任务文本 series=4 的笔误）/64 samples；traverse nodes [1,4] edges[2] examined2，无过滤 nodes[1,3,4] edges[1,2]；PATH found true hops1 cost1.0 nodes[1,3] edges[1]。校验了非 fresh 目录与 health 超时 exit1；PowerShell 7.7.1 通过 portable 包在本机实跑（macOS arm64；未在 Windows 验证）。
- **文档/链接**：`examples/README.md` 重写（用法、阈值计算、assertion 表、记录结果、5 层 smoke 分工：examples 58 / console smoke 214 / e2e47 / canonical seed / unit tests）；README/zh 增加 Website/examples/smoke 分层与开发 CI 章节，项目布局/命令/工具链同步；frontend README 引 website/examples/fixture/CI；docs/api capabilities 段链到 examples smoke；docs/testing/remediation 同步。`python3 scripts/check-links.py` 169 targets OK；`node --check website/app.js`、`bash -n examples/smoke.sh`、PS parser、`git diff --check` 通过。
- **验证**：website 24 项浏览器验证；两 smoke 58/58；frontend 80/214/47 回归；无 console 业务代码改动。

---

### NC-021 — 安全与运维补强：鉴权、CORS、超时/限流、健康检查、可观测性 `P2`

- **规模**：M ｜ **状态**：已完成（2026-12-19）
- **依赖**：NC-008, NC-014, NC-019
- **主要文件**：`crates/nc-server/src/config.rs`、`crates/nc-server/src/api/mod.rs`、`crates/nc-server/src/api/admin.rs`、`crates/nc-server/src/main.rs`、文档、`frontend/src/client/{mod,models}.rs`、`frontend/src/app/_console.rs`、`frontend/src/app/_console/{api,jobs}.rs`、`frontend/scripts/stack.sh`、`frontend/tests/`、`frontend/README.md`
- **前端联动（已完成适配，2026-12-19；原结论：需改）**。console 服务端 `NC_API_TOKEN` bearer 注入（浏览器/HTML/日志/URL 不出现 token）、`NC_API_CONNECT_TIMEOUT_MS`/`NC_API_TIMEOUT_MS`/`NC_JOB_WAIT_MS`、401/403/408/429/503 错误面板 + `Retry-After`/`x-request-id`、504 超时映射；Health 模型/概览增加 live/ready/storage/shutting_down 与存储摘要；`/api` 19 行 endpoint、按 live health 动态渲染认证/CORS/limits 与 `/metrics`/新错误码（默认和 auth/CORS 模式均测、无 token 泄漏）；CSRF Origin/Sec-Fetch-Site 守卫 + SameSite 主题 cookie + 非回环 HOST 告警；`stack.sh`/seed/smoke/e2e 支持 `NC_API_TOKEN`（不写 token 到 env.sh）。测试：frontend 103（42+26+35）、smoke 253 默认 / 260 auth、e2e 默认 48 通过+1 auth-only skip / auth 47、14 张截图按默认模式重生成审阅；`docs/operations.md` + README/zh + docs 同步。

**问题**：当前无鉴权、CORS、限流、请求超时；`/v1/health` 仅执行 SQLite `SELECT 1`，不检查 WAL/snapshot/segment 完整性；无结构化访问日志/运行指标/Prometheus 指标。默认回环与“无鉴权”虽在文档中声明，但暴露到网络前缺少基本防护。前端 console 及 `scripts/stack.sh` 当前假设后端完全无鉴权，`/api` 页与 README 也把“无鉴权/无 CORS”作为固定事实；后端一旦启用 token/限流/新健康端点，BFF 客户端、错误处理与文档必须同步。

**工作项**：

1. 配置化安全：可选 bearer token/静态密钥鉴权（默认对回环开发模式关闭或明确 dev 模式），保护写/管理端点；CORS 策略可配置（配合静态站/浏览器客户端）；文档写明部署建议。
2. 资源保护：请求超时、限流/并发上限（尤其批量写与大查询）、请求体/条目数上限、`--windows`/demo 等参数限制。
3. 健康与就绪：区分 liveness/readiness；检查 SQLite、WAL 尾部/快照可读性、catalog 与 segment 对账状态（对接 NC-007）；暴露存储 warning。
4. 可观测性：结构化访问日志、基础运行指标（请求量/延迟/错误率、query 时长、job 执行、存储指标）；可选 `/metrics`（Prometheus 文本）。
5. 运维文档：备份/恢复、单写者约束、保留策略、磁盘满/损坏处理、升级步骤。
6. 测试：鉴权开关/拒绝、CORS、超时/限流、健康检查故障注入、日志/指标输出。
7. 前端/BFF 联动：为 console 增加服务端 token 配置与 401/403/408/429/503 处理；可配置客户端超时与 job 等待；按新健康/liveness/readiness/`/metrics` 更新模型、概览与 `/api` 端点表；更新 `stack.sh`、README 部署/安全拓扑与 `/api` caveat；补 mock/auth smoke/e2e 测试。若 console 非回环暴露，明确反向代理认证或可选 console 登录方案，并为写操作表单加 CSRF/Origin/SameSite 防护，不把后端 token 暴露给浏览器。

**验收标准**：

- 安全与资源限制可通过配置启用，默认值与文档一致；未启用时行为兼容。
- 健康检查能发现存储异常；运维文档覆盖备份/恢复与常见故障；新增测试通过。
- 前端 BFF 在启用鉴权/限流/新健康端点的模式下能正确认证/展示错误与 health/readiness，默认未启用时行为兼容；`stack.sh`、README、`/api` 与 mock/auth 测试同步通过。

**实施记录（2026-12-19）**：

- **配置/边界**：`ServerConfig` 新增 `api_token`（`NC_API_TOKEN`，仅 env；默认无；≤4096 字节、无空白/控制符；错误用 `<redacted>`、`info` 只输出 `auth_enabled`）、`cors_origins`（`NC_CORS_ORIGINS`，默认空；`*` 或规范化绝对 origin；重复/无效拒绝）、`request_timeout_ms`（`NC_REQUEST_TIMEOUT_MS`，默认 30000，0 关）、`rate_limit_rps`/`rate_limit_burst`（`NC_RATE_LIMIT_RPS/BURST`，默认 0 关；burst 0→rps）、`max_in_flight`（`NC_MAX_IN_FLIGHT`，默认 0 关）。`info` config JSON 16→22 键（无 token）并有 CLI 泄漏测试。默认关闭的鉴权/CORS/限流/并发保持行为兼容；30s 超时对正常请求透明。
- **中间件**（`crates/nc-server/src/guard.rs`/`observe.rs`）：request id → CORS → 每对端 IP token bucket → 并发 semaphore → bearer auth → timeout → handler；健康探针 public 且免限流/并发（仍走请求超时）。401 `unauthorized`/`invalid_token` + `WWW-Authenticate`；403 `cors_origin_denied`；408 `request_timeout`；429 `rate_limited` + Retry-After/X-RateLimit-*；503 `overloaded` + Retry-After:1。所有响应带 `x-request-id`（32 hex）与 `x-content-type-options: nosniff`；结构化 `http request` 日志（route 用 MatchedPath 模板）不记录 header/token。`serve` 用 `into_make_service_with_connect_info`。`/metrics` 也在 auth 范围内（能力 note 已明确）。
- **健康**：`/v1/health/live`（200 轻量）；`/v1/health/ready`（完整 health payload，200 ready / 503 not_ready，唯一非 ErrorEnvelope 的非 2xx）；`/v1/health` 保留旧字段并加 `live/ready/storage_ok/shutting_down/storage/security/limits/checks`，始终 200。`Database::storage_check()` 读快照（magic/len/CRC+decode）、WAL（torn tail/坏帧）、各 segment 文件存在；`MetaStore::integrity_ok()` 用 `PRAGMA quick_check(1)`+`SELECT 1`。测试覆盖 corrupt snapshot/WAL/missing segment → ready=false、shutdown、既有 metric reconciliation degraded 兼容。
- **可观测性**：`/metrics` Prometheus text（非 JSON，不在 19 JSON 操作/OpenAPI 内），指标族：build_info/uptime/in_flight、`http_requests_total{method,route,status}`、`http_request_duration_seconds` summary、`query_duration_seconds`（8 条读/查询路由）、`job_runs_total{job,status}` + `job_duration_seconds`（worker 与同步路径）、graph/metric storage gauges、`metrics_recovery_healthy`；HELP/TYPE/转义/排序解析测试；请求响应后记录（当前 scrape 不计入自身）。runtime 计数/限流为进程内（重启清零）。
- **OpenAPI/能力**：19 JSON 操作（+live/ready）、新增 Health 子 schemas；capabilities read_endpoints 12→14、新增 health/auth/CORS/metrics notes；全仓 17→19 文案/fixture/e2e/smoke 同步。
- **前端 BFF**：`ApiClient` 服务端 Bearer（Debug 脱敏）、三个超时 env（100..=600000，非法警告回退）、`retry_after`/`request_id` 解析（秒+HTTP-date）、超时 504/连接失败 502/后端状态镜像；错误面板 401/403/408/429/503 + Retry-After/request-id；`load_health` 区分 auth/rate/unavailable；概览 live/ready/storage/shutting_down/WAL/缺失段；`/api` 19 行 + 动态 auth/CORS/limits + `/metrics`/新错误码/重试说明；CSRF 守卫（Origin authority 对 Host 或 `NC_CONSOLE_ALLOWED_ORIGINS`；`Sec-Fetch-Site: cross-site` 403；无 Origin 的 CLI/测试不受影响）+ HttpOnly/SameSite=Lax + 非回环 HOST 告警。`stack.sh`/`seed-canonical.py`/`smoke_check.py`/Playwright config 支持 `NC_API_TOKEN`（token 不写 env.sh；Playwright extraHTTPHeaders）；fixtures（health/capabilities/stats）按 seeded NC-021 backend 刷新。
- **测试/结果**：后端 **+45**（config 4、guard 9、observe 6、main 3、CLI 1、HTTP 15、nc-core db 6、nc-meta 1）→ 默认 **248** / all-features **321**（1.88.0 与 1.99.1 均通过）；fmt/clippy all-targets all-features `-D warnings`/rustdoc `-D warnings` 通过。前端 80→**103**（42 unit/26 routes/35 pages）；smoke 214→**253**（auth **260**）；e2e 默认 **48 通过 + 1 auth-only skip（49 tests，25.7 s）**、auth 01–04 **47/47（16.3 s）**；14 张截图按默认模式重生成并审阅（api/home 等 NC-021 区域；未在 auth 模式重跑 00-screenshots）。`scripts/check-links.py` 通过；运维手册 `docs/operations.md`（安全配置、探针、Prometheus、备份/恢复、磁盘满/损坏、升级、console 部署）新增；docs/api/testing/architecture/README/zh/frontend docs 同步。
- **已知边界**：单静态 token（无 RBAC/轮换/多租户）；限流按 socket peer IP、不读 X-Forwarded-For；408 不取消已进入 `spawn_blocking` 的写；readiness 每次读快照/WAL（按 10s 级探针）；CORS 无 credentials；console 无内置登录，非回环需反向代理认证/TLS；CORS-enabled real-stack smoke 未单独跑（backend 测试 + frontend mock 覆盖）；一次 1.88 all-features 全量遇到既有 `server_no_workers_manual_run_reports_terminal_result` free-port 竞态 flake，重跑与 5 次 target 通过；GitHub runner 未实跑。

---

### NC-022 — 文档一致性收尾与发布说明 `P2`

- **规模**：S ｜ **状态**：已完成（2026-12-19）
- **依赖**：NC-012, NC-014, NC-017, NC-018, NC-019, NC-020, NC-021
- **主要文件**：`README.md`、`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md`、`docs/performance.md`、发布说明（新增）、`frontend/README.md`、`frontend/docs/testing.md`、`frontend/src/app/_console/api.rs`、`frontend/docs/screenshots/`、`docs/frontend-api-inventory.md`
- **前端联动（已完成适配，2026-12-19；原结论：需改文档/截图/发布）**。根 README/zh 增设 Release status（v0.2 RC/internal preview，非生产就绪）、CHANGELOG/release-checklist/operations 链接与 NC-021 支持边界；`frontend/README.md`、`frontend/docs/testing.md`、`fixture-refresh`、`/api` 页与 14 张默认模式截图同步到 103 Rust tests / 253(260) smoke / 49 e2e（48+1skip；auth 47）；修正 `/api` 的 CORS/OPTIONS（auth-only 时匿名 OPTIONS 401）、`/v1/health/ready` 503 非 ErrorEnvelope 例外、精准 Retry-After 说明、17 个 console 消费端点 + 2 探针、Swagger 无 bearer scheme 限制、Health warnings 标签；`docs/frontend-api-inventory.md` 顶部/§0/§3.1/§4.2/§7.1 明确标注 2026-12-15 历史审计快照；e2e npm 脚本路径修正。发布 gate 记录后端与 frontend test/smoke/e2e。

**问题**：分析中发现 README/docs 存在多处过度声明或与实现失配（双时态、84 tests、配置表、错误信封、PATH window、history 默认值、metrics 窗口、网站/示例未提及等）；引入前端后，根 README 与 `frontend/README.md`/`frontend/docs/testing.md` 的测试计数、已知缺陷/caveat、截图与审计快照（`docs/frontend-api-inventory.md`）也会随 NC-009–NC-021 过期；各修复合并后需统一收口。

**工作项**：

1. 全量校对中英文 README、API、架构、研究文档与实现及测试：测试数、demo 输出、配置表、错误码、`tx`/window 语义、ACK 持久性语义、单写者、已知限制、website/examples 入口。
2. 编写发布说明/变更记录：列出行为变化、兼容性影响、尚未解决的问题与 Backlog；明确版本定位（如在 P0 全部修复前保持 internal preview，不宣称生产可用）。
3. 增加“运维/恢复”章节或独立文档，描述备份、目录布局、故障恢复、监控与 retention。
4. 执行文档链接检查与示例命令 smoke；确保 README 中英文一致（可加检查脚本/CI）。
5. 发布前检查清单：P0 全绿、P1 关闭、CI 通过、文档无冲突、性能基线可复现。
6. 前端文档/证据收口：更新根 README/zh、`frontend/README.md`、`frontend/docs/testing.md`、`/api` 页与 `docs/frontend-api-inventory.md`（标注审计快照/更新缺陷状态）；NC-009/010/011 的提示与 workaround 已随各任务移除，NC-012 的 topology tx 与指标时间边界、NC-013/014 的查询分页/排序/存在性与统一错误信封已落地，继续记录 NC-008/018/021 引入的新契约与已知限制；重生成截图并审阅；链接检查覆盖 frontend；发布说明与 gate 包含前端测试/smoke（及 e2e 环境/结果）。

**验收标准**：

- README/README.zh/docs 与实现无已知冲突；所有示例可运行；链接检查通过。
- 发布说明明确支持边界与升级/恢复注意事项；发布 gate 有记录。
- 前端 README/docs/`/api`/截图与当前 UI/API 一致，已修复缺陷不再以 known issue 出现；前端测试/smoke（及约定的 e2e）结果记录在发布 gate 中。

**实施记录（2026-12-19）**：

- **全量审计**：对 README/zh、api/architecture/operations/performance/testing/remediation、research、CONTRIBUTING/CI、website/examples、frontend README/testing/fixture-refresh、inventory 与 `/api` 页做代码对照审计（两路只读审计 + lead 复核），逐项修复；含测试计数（248/321、103、253/260、49/48+1/47）、配置表/超时语义、鉴权/CORS/健康契约、存储布局与 schema 版本说明。
- **契约/代码修正**：`/v1/relations/{rel_id}/metrics` 路由模板改为 `{id}`，使 `netchronicle_query_duration_seconds{route="/v1/relations/{id}/metrics"}` 正确计数（Prometheus 测试新增断言）；capabilities note 明确“除本端点自身外的全部 JSON 操作”，fixture/docs 同步；修复 e2e `package.json` 中不存在的 `smoke.spec.mjs`/`screenshots.spec.mjs` 脚本路径。另将 5 个真实子进程 `crash_recovery` 测试通过 `serialize_server_processes()` 串行化，消除既有 `free-port` check-then-use 竞态（3 次连续 target 运行及后续 1.99.1/1.88.0 all-features 全量通过）。
- **文档修正（审计 P0/P1）**：OpenAPI 不再宣称 path 列出 401/403/408/429（明确这些 middleware 拒绝为跨切面、共享 ErrorEnvelope；Swagger 无 bearer securityScheme 的限制写明）；`/v1/health/ready` 的 503 是唯一非 ErrorEnvelope 的 JSON API 响应，且 readiness 只实时检测 snapshot/WAL 与“segment 文件存在”，segment 内容损坏在访问时 503/500 或下次启动对账（修正 docs/api）；30 s 默认超时不再写成“行为不变”；`internal`/`unavailable` 错误映射、`engine/data.lock` 布局、`meta.db` schema version 仅信息性、`NC_CORS_ORIGINS` 无凭据、health 超时仍生效、OPTIONS 在 auth 下的 401/405、CORS preflight 204/403 等按实现写清；研究文档加历史设计快照 banner；inventory 加显著历史快照 banner 并逐节标注旧 defects/17 endpoints/无鉴权/无 data.lock 均为历史。
- **发布文档（新增）**：[CHANGELOG.md](../CHANGELOG.md)（v0.2 release candidate：highlights、兼容/升级、新增 env、API 变化、已知限制/Backlog、验证、文档地图）；[docs/release-checklist.md](release-checklist.md)（P0/P1/P2 gate、后端/前端/性能/文档证据、截图 15 tracked/14 changed、CI 未实跑 caveat、release blocker 与 sign-off）；README/zh 顶部 Release status。`docs/operations.md` 升级步骤链到 CHANGELOG。
- **前端证据**：`/api` CORS 文案按 auth 模式分支（auth-only OPTIONS 401 不再写成 405；CORS enabled 不再在无 token 时要求 browser token）；错误面板/错误说明加入 `health/ready` 503 例外与精准 Retry-After；`Startup warnings` → `Health warnings`；README 写明 17 个 console 消费端点+2 个探针、15 张截图/14 changed、`NC_BACKEND_BIN`、`/api` 绝对 backend 链接与 Swagger 无 token 的运营限制。默认与 auth-only/CORS-noauth 页面测试均通过（测试数仍 103）；默认 e2e 重跑 48 passed + 1 auth-only skipped（49，约 25.7 s）并重生成 14 张截图审阅；auth 模式 47/47 未受文案修改影响（重跑确认见 gate）。default/auth smoke（253/260）复跑通过。
- **验证**：`python3 scripts/check-links.py` 通过（最终 250 个相对目标）；`git diff --check` 通过；demo 输出与 README/zh 字节一致（33 versions/13 anchors/17 delta/3 absent/15 series/1 segment/300 points）；后端默认 248 / all-features 321（1.88.0 与 1.99.1）与 fmt/clippy/rustdoc `-D warnings` 通过；前端 fmt/clippy/103 tests、253/260 smoke、49（48+1skip）/47 auth e2e 通过；benchmark smoke 116/116。发布 gate 详见 [docs/release-checklist.md](release-checklist.md)；GitHub Actions hosted run 未在本环境观测，tag/版本号 bump 仍待 maintainer。
- **发布定位**：v0.2 release candidate / internal preview（workspace `0.1.0` 保持到 tag）；非生产就绪；Backlog 与安全/规模边界写进 CHANGELOG 与 release checklist。

---

## 6. 完成定义（Definition of Done）

对每个任务：

- [ ] 后端代码实现完成，保持现有风格和 `#![forbid(unsafe_code)]` 约束；前端改动保持 `frontend/` 的服务端渲染/无 JS 降级与现有风格。
- [ ] 新增/更新的自动化测试通过，且能覆盖对应问题的失败路径或边界。
- [ ] 后端 `cargo test --workspace` 与 `cargo test --workspace --all-features` 全绿；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- [ ] 1.1 中标注“需改”的任务（含轻量/较大/领域子类）：受影响的前端模型、页面、fixtures、测试、smoke、e2e、README 与 `/api` 文案已同步；已修复缺陷的 workaround/known-issue 提示已移除或按新契约改写。
- [ ] 前端验证：`cd frontend && ./scripts/test.sh` 全绿；涉及真实栈/页面跑 `./scripts/smoke.sh`；涉及交互/布局跑相关 `./scripts/e2e.sh`（无 Chrome 的 CI 环境需记录为人工或定时任务）；受影响截图与测试计数同步。
- [ ] 相关文档/示例/OpenAPI 与 `frontend/README.md`、`frontend/docs/testing.md` 已同步更新；`docs/frontend-api-inventory.md` 的审计快照状态已标注/更新。
- [ ] 无新增 flaky 测试（禁止用长 sleep 掩盖竞态）；并发/崩溃测试可重复。
- [ ] 不引入未在 Backlog 说明的功能扩张。

阶段性 Gate：

- **Gate P0**：NC-001–NC-005 完成，P0 回归用例全绿，单机崩溃/并发/重启恢复测试通过，文档明确 ACK 与恢复语义 → 可考虑内部试点。
- **Gate P1**：NC-006–NC-015 完成，指标持久性/对账、单写者/worker、查询正确性、API 契约与性能基线就绪（NC-015：smoke 116/116、full 10k 实体/100k 关系基线与 NC-016 阈值、console 规模页验收）；NC-008–NC-014 的前端契约/页面切片同步，NC-009/010/011 的旧 workaround、NC-012 的 tx 缺口、NC-013/014 的旧截断/双错误格式缺口已全部清除（topology tx / metric valid-time、query pagination/order/existence、unified JSON errors 边界已明确），`frontend/scripts/test.sh` + `smoke.sh` 通过 → 可进入小规模试点。
- **Gate P2**：NC-016–NC-022 完成，性能优化、工程化（含前端 CI/双工具链）、安全运维、文档与示例收口；NC-016 已完成（索引/decoded cache/按页 overlay，full 3-run 对照与 console 复验见 `docs/performance.md`、`docs/performance-nc016.json`），NC-017/018 已完成（CLI/config、anchors/OpenAPI/capabilities + 前端切片），**NC-019 已完成**（ci.yml 两条后端工具链 + 前端 fmt/clippy/test/smoke + benchmark-smoke + links；e2e 每周/手动；LICENSE 统一 Apache-2.0；rustdoc/clippy 零警告；MSRV 1.88 实证），**NC-020 已完成**（website 静态定位+console 入口/guide，examples smoke.ps1/smoke.sh 58 断言且 rps>=130 跨边，README/zh 与链接同步），**NC-021 已完成**（可选 bearer/CORS/限流/超时、live/ready 存储探测、访问日志/`x-request-id`/Prometheus、console token/错误/健康/CSRF 联动与 `docs/operations.md`；248/321 后端、103 前端、253/260 smoke、48+1skip/47 e2e），**NC-022 已完成**（文档一致性审计与修正、历史快照标注、CHANGELOG v0.2 release candidate、[release-checklist](release-checklist.md) gate 记录；248/321、103、253/260、49 e2e（48+1skip；auth 47）、benchmark smoke 116/116、链接检查通过）。**Gate P2 通过**：发布候选 v0.2（internal preview / 非生产就绪）可进入 tag 评审；剩余仅 maintainer 的 hosted GitHub Actions `CI summary`/定时 e2e 确认与 tag/版本号决策。

## 7. 验证命令（建议纳入本地与 CI）

```bash
# 后端：MSRV 1.88.0 与当前 1.99.1（CI 同款）
cargo +1.88.0 test --workspace --locked
cargo +1.88.0 test --workspace --all-features --locked
cargo +1.99.1 fmt --all -- --check
cargo +1.99.1 clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo +1.99.1 test --workspace --locked
cargo +1.99.1 test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo +1.99.1 doc --workspace --no-deps --locked
cargo run -- demo --data-dir "$(mktemp -d)/nc-demo"

# 前端（独立 Cargo workspace：Rust 1.99.1 / Node24 / Python3）
(cd frontend && cargo fmt --all -- --check)
(cd frontend && cargo clippy --all-targets --locked -- -D warnings)
(cd frontend && cargo test --locked)   # 103 Rust tests（42 unit + 26 routes + 35 pages）
(cd frontend && ./scripts/smoke.sh)    # 真实栈 HTTP smoke（253 checks）
(cd frontend && NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/smoke.sh)  # auth 模式 260 checks
(cd frontend && ./scripts/e2e.sh)      # 49 Playwright tests（默认 48 通过 + 1 auth-only skip）
(cd frontend && NC_API_TOKEN="$(openssl rand -hex 24)" ./scripts/e2e.sh 01-shell.spec.mjs 02-graph.spec.mjs 03-query.spec.mjs 04-ops.spec.mjs) # auth 47/47
python3 scripts/check-links.py         # docs/website/examples 相对链接
./scripts/bench.sh --profile smoke     # 116/116，CI benchmark-smoke
```

崩溃/并发专项测试在 NC-001 中提供独立入口（当前已通过 `--all-features` 纳入常规套件）；benchmark 在 NC-015 中提供独立入口：`./scripts/bench.sh --profile smoke`（CI 必过）/`--profile full`（手动基线，`docs/performance.md`）。前端 clippy 已清零并纳入 `.github/workflows/ci.yml` 的 `frontend` job；e2e 需要 Node24 + 系统 Chrome，按策略在 `.github/workflows/e2e.yml` 每周日 04:00 UTC 与手动触发（非逐 PR 门禁）。

## 8. Backlog（本轮不做，需另行设计/排期）

| 项目 | 说明 |
|---|---|
| 指标事务时间（bitemporal metrics） | 为样本引入 commit 维度、存储与查询支持；NC-012 只明确边界，不实现 |
| Compaction / rollup | 5m/1h 降采样物化、历史压缩；当前保留策略为整段删除 |
| 近似分位数 | t-digest/直方图，替代长窗口 p99 全量解码 |
| 增量快照与分层存储 | 大图/大指标量下的非全量 snapshot、冷热分层 |
| 多写者/分布式 | 分区、复制、WAL 分段；本轮只强制单写者 |
| website 与 console 整合 | 统一静态站与 `frontend/` 控制台的品牌/导航/入口，评估将真实数据或 console 片段嵌入 website；NC-020 仅处理链接、定位与示例修复 |
| 前端实时更新 | SSE/WebSocket/长轮询与后台变化通知、live 更新；当前 `/changes` 为显式 follow + URL 状态，无后台轮询 |
| 前端查询/体验增强 | 关系/metric catalog 查询、实体/关系 lookup、表格分页/排序/虚拟滚动、全局搜索、审计时间轴等；依赖后端新增查询端点（NC-013 只处理基础结果契约/分页） |
| 前端质量补强 | Firefox/Safari 跨浏览器自动化、视觉回归、可访问性审计、前端负载/性能基准；当前仅 Chrome E2E + HTTP smoke + Rust 测试 |
| 控制台发布与部署打包 | release asset bundle 分发、容器/反向代理配置模板、升级/回滚方案、控制台自身会话/RBAC；NC-019/021/022 只覆盖最小 CI/安全/文档 |
| website 真实数据演示 | 当前 website 为静态演示帧；如需真实 API 数据，另立设计或复用 console |
| 企业级认证与多租户 | RBAC、SSO、审计；NC-021 只做基础可选鉴权与资源保护 |
| 在线 schema 迁移 | `MetaStore` 版本升级机制；当前仅 `CREATE TABLE IF NOT EXISTS` |

---

**维护方式**：任务完成时在标题或总览表更新状态（待办 → 进行中 → 已完成），并附提交/PR 链接；若实施中发现新 P0/P1 问题，新增任务并标注发现来源与依赖，回填本表顺序。
