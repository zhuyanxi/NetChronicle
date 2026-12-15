# NetChronicle 修复任务清单（Remediation Tasks）

- **生成日期**：2026-12-14
- **依据**：2026-12-14 项目状态分析（只读审计 + 实测复现）
- **范围**：`crates/nc-core`、`crates/nc-meta`、`crates/nc-server`、`docs/`、`examples/`、`website/` 及工程化基建
- **状态**：P0（NC-001–NC-005）已完成；P1 的 NC-006–NC-007 已完成（2026-12-15）；其余 P1/P2 待办；完成时更新任务状态并附提交/PR 链接
- **规模估算**：S（≤0.5 天）、M（1–2 天）、L（3–5 天），单人估算，仅用于排序参考

## 0. 优先级与执行约定

| 优先级 | 定义 | 完成时点 |
|---|---|---|
| **P0** | 发布阻断：可导致已 ACK 数据丢失、启动失败、实体身份/标签污染 | 任何对外发布或承载真实数据之前必须全部完成 |
| **P1** | 高风险：在错误、并发、边界场景下返回错误结果或丢数据，或明显不可扩展 | P0 之后、试点（pilot）之前完成 |
| **P2** | 契约、配置、工程化、性能优化与文档收尾 | 试点到 v0.2 之前完成；部分可并行 |

执行原则：

1. **按编号顺序推进**：任务只依赖编号更小的任务；优先级顺序为 P0（NC-001–NC-005）→ P1（NC-006–NC-015）→ P2（NC-016–NC-022）。
2. **测试先行**：NC-001 建立的故障注入/崩溃测试是 P0 修复的验收依据；每个 P0 缺陷先有可稳定复现的失败用例，修复后转绿。
3. **不允许仅靠人工验证**：涉及崩溃、并发、失败路径的验收必须自动化；测试不能依赖 `sleep` 碰运气，使用 failpoint、channel、条件变量或子进程 `SIGKILL`。
4. **契约与文档同改**：涉及 API 语义、配置、错误码、状态统计的变更，必须在同一提交内更新 `README.md`、`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md` 与测试。
5. **默认单写者**：在 NC-008 完成前，不将跨进程共享数据目录视为支持能力；该能力未实现时不得在文档/注释中暗示可用。
6. **流程前置说明**：当前仓库没有 Git。建议在开始任何代码修改前，先执行 NC-019 中的 Git 初始化、`.gitignore` 修正与 CI 最小门禁；它按运行时风险列为 P2，但属于所有改动的工作流前置，可与 NC-001 并行启动。
7. **范围控制**：本清单只覆盖状态分析中识别的问题；compaction、t-digest、增量快照、多写者、指标事务时间等列入末尾 Backlog，不在本轮顺手扩张。

## 1. 任务总览（按执行顺序）

| 顺序 | ID | 优先级 | 任务 | 直接依赖 | 规模 | 状态 |
|---:|---|---|---|---|---|---|
| 1 | NC-001 | P0 | 崩溃/并发测试基座与缺陷复现用例 | — | M | 已完成 |
| 2 | NC-002 | P0 | 修复 WAL 打开定位、torn-tail 截断与追加语义 | NC-001 | S | 已完成 |
| 3 | NC-003 | P0 | 恢复图符号表与全部 ID 高水位 | NC-001, NC-002 | M/L | 已完成 |
| 4 | NC-004 | P0 | 提交路径原子化、全量预校验与 WAL 失败语义 | NC-001, NC-002 | M | 已完成 |
| 5 | NC-005 | P0 | checkpoint 原子协议、单飞互斥与失败重挂 | NC-001, NC-002, NC-004 | M | 已完成 |
| 6 | NC-006 | P1 | 指标 ACK/flush 可见性与失败恢复 | NC-001 | M | 已完成 |
| 7 | NC-007 | P1 | 指标 segment/SQLite catalog 一致性、启动对账与 GC 安全 | NC-001, NC-006 | L | 已完成 |
| 8 | NC-008 | P1 | 单写者目录锁、worker 租约与任务生命周期保护 | NC-001, NC-005, NC-007 | M | 待办 |
| 9 | NC-009 | P1 | PATH 查询正确性与 metric 窗口语义 | NC-001 | M | 待办 |
| 10 | NC-010 | P1 | DURING 端点不变量与同 `vt_from` 纠正/零长度版本 | NC-001 | S/M | 待办 |
| 11 | NC-011 | P1 | 变更 feed 分页游标、重启/溢出 gap 语义 | NC-001 | S/M | 待办 |
| 12 | NC-012 | P1 | 双时态语义对齐：DURING/DIFF `tx` 支持与指标时间边界 | NC-001 | M | 待办 |
| 13 | NC-013 | P1 | 查询结果契约：存在性、limit/truncated、确定性排序与分页 | NC-001, NC-009, NC-010, NC-012 | M | 待办 |
| 14 | NC-014 | P1 | HTTP 错误信封与请求校验统一 | NC-001, NC-012 | M | 待办 |
| 15 | NC-015 | P1 | 性能基准与规模测试基座 | NC-001, NC-005, NC-007, NC-009, NC-010, NC-013 | M | 待办 |
| 16 | NC-016 | P2 | 邻接/identity/series 索引与查询路径优化 | NC-015 | L | 待办 |
| 17 | NC-017 | P2 | CLI/配置一致性：`NC_ANCHOR_STRIDE`、`info`/`demo`、配置表 | NC-008 | S | 待办 |
| 18 | NC-018 | P2 | 统计、OpenAPI schema 与 API 文档细节修正 | NC-001, NC-009, NC-010, NC-012, NC-013, NC-014 | M | 待办 |
| 19 | NC-019 | P2 | 工程化基建：Git、LICENSE、CI、MSRV、rustdoc、`.gitignore` | — | S/M | 待办 |
| 20 | NC-020 | P2 | 网站定位与示例修复（website、smoke.ps1） | NC-012, NC-014, NC-018 | S/M | 待办 |
| 21 | NC-021 | P2 | 安全与运维补强：鉴权、CORS、超时/限流、健康检查、可观测性 | NC-008, NC-014, NC-019 | M | 待办 |
| 22 | NC-022 | P2 | 文档一致性收尾与发布说明 | NC-012, NC-014, NC-017, NC-018, NC-019, NC-020, NC-021 | S | 待办 |

> 说明：状态分析中的 4 个 P0 问题落实为 NC-002–NC-005；NC-001 是验证这些修复所必需的测试基座，列为 P0 前置任务。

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
- **可并行**：NC-019（Git/CI/许可证）、NC-011（changes feed）、NC-017（CLI 配置）可与相邻波次并行；NC-019 建议最早启动。

## 3. P0 — 发布阻断（NC-001–NC-005）

### NC-001 — 崩溃/并发测试基座与缺陷复现用例 `P0`

- **规模**：M ｜ **状态**：已完成
- **依赖**：无
- **主要文件**：`crates/nc-core/tests/`、`crates/nc-server/tests/`、测试辅助模块；可能为故障注入新增 Cargo feature 或内部 hook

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

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001, NC-005, NC-007
- **主要文件**：`crates/nc-server/src/state.rs`、`crates/nc-core/src/db.rs`、`crates/nc-meta/src/jobs.rs`、`crates/nc-server/src/workers/mod.rs`、`crates/nc-server/src/main.rs`、`crates/nc-server/src/api/admin.rs`

**问题**：数据目录没有进程锁，但代码/注释按“多进程共享 SQLite、任意进程 claim”描述；两个进程共享目录会双写 WAL/segment 并互相 truncate。Worker 租约固定 15s 且无续租/fencing，长 flush/checkpoint 可能被再次 claim 并发执行；`complete`/`fail` 不校验 owner/lease；关机未等待在途任务；`--no-workers` 下手动任务永远 `pending`。

**工作项**：

1. 在 `AppState::open`/`Database::open` 获取数据目录独占锁（如 `data.lock` + `flock`/`create_new`，记录 PID）；第二个进程启动失败并输出明确错误；文档更新“single-writer enforced”。
2. 统一跨进程表述：修正 `jobs.rs`/架构文档注释与 README 的 single-writer 说明；若暂不支持跨进程，不宣称“任意进程可 claim”。
3. Worker 租约加心跳/续租与 fencing（attempt/token）；`complete`/`fail` 仅当前 owner 且 lease 有效时可提交；防止过期 worker 覆盖结果；长任务（flush/checkpoint/catalog persist）不被重入。
4. 关机流程：停止 claim、等待/取消在途任务，完成最终 flush/checkpoint，再释放 lease；处理最终 flush 与在途 `metrics.flush` 的竞争。
5. `--no-workers` 手动任务语义：同步执行并返回结果，或返回明确错误（如 409/503）；更新 CLI help、API 文档与测试，禁止静默排队。
6. 调度器 lease 获取改为原子操作（SQLite 事务/条件 upsert），消除 SELECT→UPDATE 跨进程 TOCTOU。
7. 测试：双 `AppState` 同目录启动失败；长任务续租/不可重入；stale worker 提交被拒；SIGTERM 等待在途任务；workers 关闭时手动触发行为。

**验收标准**：

- 同一数据目录同时只允许一个写进程；第二实例失败信息清晰。
- 无租约过期重入、无 stale worker 覆盖完成状态、关机无在途任务竞争。
- `--no-workers` 手动任务行为与 help/docs 一致；新增测试通过。

---

### NC-009 — PATH 查询正确性与 metric 窗口语义 `P1`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-server/src/api/query.rs`、`README.md`、`docs/api.md`

**问题**：`weight=metric` + `max_depth` 下 Dijkstra 只按节点保存最优成本，且过期堆条目仍会展开并覆盖前驱；实测返回 `cost=11, hops=2` 但 `nodes` 5 个/`edges` 4 条，真正的 2 跳路径未返回。另：无 `window` 时默认 `(at,at)` 使所有边成本回退 1.0，静默退化为 hop 权重，而 README/docs 的 metric path 示例均未传 `window`。

**工作项**：

1. 修正 Dijkstra：以 `(node, hops)` 或等价状态保存最优值，弹出时校验 stale 条目；确保前驱、cost、hops、nodes、edges 来自同一条路径；保证 `cost` 等于路径边权之和、`edges.len() == hops`、`nodes.len() == hops + 1`。
2. 明确 metric 权重与窗口契约：`weight=metric` 时要求或校验 `window`（或定义明确非空默认）；不得静默退化为 hop；无样本 cost=1.0、负值处理策略在文档说明。
3. 同步检查 `traverse` 的 metric predicate 在缺失窗口时的默认行为，避免只返回起点。
4. 更新 README 与 API 文档示例（补齐 `window`），并说明 `max_depth` 与 metric 权重的语义。
5. 测试：构造 `max_depth` 反例并断言返回真实可行 2 跳路径；路径字段自洽；缺失窗口的 4xx/既定行为；无样本边；无 metric 的 hop 路径回归。

**验收标准**：

- 原反例不再返回矛盾结果；返回路径与 cost/hops/nodes/edges 一致且满足深度约束。
- metric 权重不再静默退化；文档示例可直接得到加权结果；新增测试通过。

---

### NC-010 — DURING 端点不变量与同 `vt_from` 纠正/零长度版本 `P1`

- **规模**：S/M ｜ **状态**：待办
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-core/src/graph/chain.rs`、`crates/nc-core/src/api/query.rs`、相关文档

**问题**：实测关系在端点删除后补写（`valid_from=1500`，A 于 2000 删除）：AS OF 2500 正确隐藏，但 DURING `[2500,3000)` 仍返回该边，因为只在 `view.vt_from` 检查端点。另一实测：同一 `vt_from` 的后续纠正产生 `[t,t)` 零长度 `present` 版本，DURING 返回旧 props，history 同时展示两个 present 版本。

**工作项**：

1. `during` 对节点/边按窗口内真实存在性过滤：端点不变量必须在窗口重叠处检查，而非仅 `view.vt_from`；晚到边/端点死亡后的边不得出现在 DURING，节点与边规则一致。
2. 处理零长度版本：`intervals_in` 跳过 `start >= end` 的版本，或明确其展示语义；DURING 选择窗口内正长度的 `present` 版本；AS OF、DURING、history 对同 `vt_from` 纠正的解读一致。
3. 明确 DURING 返回的 `props` 与 `valid_from`/`valid_to` 语义（原始区间还是窗口裁剪），写入 API 文档。
4. 测试：补写边且端点死亡；同 `vt_from` 纠正；多段存在/缺失；窗口边界（半开区间）。

**验收标准**：

- 上述两个实测反例返回正确结果；DURING 不再出现窗口内不存在的端点关系或陈旧 props。
- history 无意外零长度 present 版本（或按文档明确展示）；新增测试通过。

---

### NC-011 — 变更 feed 分页游标、重启/溢出 gap 语义 `P1`

- **规模**：S/M ｜ **状态**：待办
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/graph/store.rs`、`crates/nc-server/src/api/query.rs`、`docs/api.md`

**问题**：实测一个 commit 含 3 个事件，`limit=2` 返回前两条且 `next_since=1`；下一次 `since=1` 返回空，第 3 条永久丢失。feed 仅在内存环形缓冲中：重启清空、溢出无 gap/truncated 信号。

**工作项**：

1. 引入能表达 commit 内位置的光标（例如 `(commit_seq, event_index)`、单调 event id 或 opaque cursor），`limit` 截断在 commit 中间时不丢弃同 commit 剩余事件；设计 `since` 的向后兼容或版本化方案。
2. 重启/环形缓冲溢出时返回明确信号（如 `gap: true`、`oldest_cursor`、`truncated`），让客户端区分“无变更”和“已丢失”；更新 API 文档中的轮询方法。
3. 修正 `next_since`/`next_cursor` 的命名与空结果行为；与 NC-013 的通用分页命名保持一致。
4. 测试：commit 内多次分页遍历完整无重；重启后 gap 信号；溢出/`since` 过旧；limit 边界。

**验收标准**：

- 任意 `limit` 下持续轮询可拿到全部未丢失事件，无跳过、无重复。
- 重启/溢出不会静默丢事件；客户端可检测 gap；文档更新；新增测试通过。

---

### NC-012 — 双时态语义对齐：DURING/DIFF `tx` 支持与指标时间边界 `P1`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-core/src/graph/chain.rs`、`crates/nc-server/src/api/dto.rs`、`crates/nc-server/src/api/query.rs`、`README.md`、`docs/architecture.md`、`docs/api.md`

**问题**：`README` 称 “Every answer is bitemporal”，但 DURING、DIFF 没有 `tx` 参数；指标样本没有 commit 序号，`as_of?tx=N&metrics=true`、TRAVERSE/PATH 的 `tx` 只过滤拓扑，指标仍取最新。

**工作项**：

1. 为 DURING、DIFF 增加 `tx` 参数并贯通到 `effective_end`、`intervals_in`、端点存在性检查与过滤逻辑；补齐响应语义与测试。
2. 明确指标面的时间语义：指标为有效时间、latest-wins、无 transaction time；`tx` 仅作用于拓扑。更新 README、API、架构文档，避免组合语义误解。
3. 若产品要求指标 bitemporal（样本 commit 序号、查询与存储设计），另立设计/Epic 放入 Backlog，本轮不实现。
4. 测试：DURING/DIFF 在旧 `tx` 下的历史信念；`tx` 与指标窗口组合的预期行为；现有 AS OF/TRAVERSE/PATH `tx` 回归。

**验收标准**：

- DURING/DIFF 的 `tx` 行为与 API 文档一致，并有测试覆盖。
- README “Every answer is bitemporal” 等表述改为精确描述；架构/API 文档说明指标时间边界。
- 无指标事务时间方面的隐含承诺；Backlog 中记录扩展入口。

---

### NC-013 — 查询结果契约：存在性、limit/truncated、确定性排序与分页 `P1`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001, NC-009, NC-010, NC-012
- **主要文件**：`crates/nc-core/src/query/engine.rs`、`crates/nc-server/src/api/query.rs`、`crates/nc-server/src/state.rs`、`docs/api.md`

**问题**：实测 `at=-5`（S 尚不存在）查询 `S→S` 返回 `found=true`；TRAVERSE 把不存在的起点放进结果；`{id}` 选择器绕过存在性检查；`limit` 对节点、边分别截断，正好等于 limit 时 `truncated` 即为 true；无 cursor/offset，HashMap 顺序不确定，截断结果不可复现。

**工作项**：

1. 起点/终点存在性：TRAVERSE 所有 start（以及 PATH src/dst）在 `at`/`tx` 时不存在时的语义统一（推荐 404 或明确空结果，并文档化）；`{id}` 选择器校验实体存在；PATH src==dst 不存在时不返回 `found=true`。
2. 统一 limit 语义：明确是节点/边分别限制还是总数限制；`truncated` 仅在确有更多匹配结果时为 true；不返回引用被截断节点的悬空边；TRAVERSE starts 超过 limit 的处理明确。
3. 输出确定性：节点/边按稳定键排序（如 id）；提供 cursor 或 offset 分页并文档化；与 NC-011 的游标命名/格式统一。
4. 评估 `limit` 上限/最小值与 0 值行为；核对 `state.limit()` 的 clamp 规则与文档一致。
5. 测试：不存在 start/dst；by-id 校验；exact-fit limit；超过 limit 的节点/边一致性；重复请求排序稳定；分页遍历完整无重。

**验收标准**：

- 查询结果与文档契约一致；不存在实体不产生 `found=true` 或虚假结果。
- `truncated`/limit 无误报漏报；同一请求结果顺序稳定；分页可完整遍历。
- `as_of`、`during`、`traverse`、`path`、`history` 均覆盖；新增测试通过。

---

### NC-014 — HTTP 错误信封与请求校验统一 `P1`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001, NC-012
- **主要文件**：`crates/nc-server/src/api/error.rs`、`crates/nc-server/src/api/mod.rs`、`crates/nc-server/src/api/query.rs`、`crates/nc-server/src/api/ingest.rs`、`docs/api.md`

**问题**：`docs/api.md` 承诺所有失败返回 `{error:{code,message}}`，但实测 malformed JSON 400、类型错误 422、缺 content-type 415、缺 query 400、405 空 body 均为 plain text/空响应；`as_of?metrics=true` 缺 from/to 返回 200 且 `metrics:null`（文档说 required）；多处 `from>=to` 未校验。

**工作项**：

1. 为 JSON/Query/Path/body-limit 拒绝、405/415/413/422 实现统一错误响应（自定义 extractor 或中间件），保持 `{error:{code,message}}`；更新错误码表。
2. 补齐校验：`as_of?metrics=true` 必须提供 from/to 且 from<to；traverse/path window 校验；history from<to；relation metrics 负 step；未知字段策略（`deny_unknown_fields` 或明确忽略）与非法枚举/direction/weight/op/agg 的错误信息统一。
3. 确保 handler 内部错误与 extractor 错误的状态码/文案风格一致；避免泄露不必要内部细节（存储错误仍应可诊断）。
4. 与 NC-009/NC-012 协调 window 契约，避免重复/冲突校验。
5. 测试：malformed JSON、类型错误、缺 content-type、缺 query、非法 path 参数、过大 body、405、未知字段、各 window 边界；全部断言 JSON 信封与状态码。

**验收标准**：

- 所有已列失败场景返回统一 JSON 信封与正确 HTTP 状态码；文档承诺成立。
- 必要参数/window/step 校验齐全；新增测试通过；`docs/api.md` 错误表更新。

---

### NC-015 — 性能基准与规模测试基座 `P1`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001, NC-005, NC-007, NC-009, NC-010, NC-013
- **主要文件**：`benches/` 或 `crates/*/benches/`、`docs/performance.md`（新增）、README 状态说明

**问题**：项目没有 benchmark；测试数据均为个位数/几十节点；README 的“tens of thousands of entities”只基于部分扫描的推断。`adjacency()` 每跳扫描全部邻接 bucket（最坏 O(V·E)），`as_of?metrics=true` 每条边扫描全部 series 并逐边解码 segment，`entity_id`/`find_series` 线性扫描 interner。

**工作项**：

1. 建立可重复运行的 benchmark（Criterion 或自定义 binary/脚本），覆盖：图批量写入、WAL 回放、snapshot capture/save/load、AS OF/DURING/DIFF、TRAVERSE（含/不含 metric）、PATH（hops/metric）、指标 ingest/flush/range/aggregate/downsample、GC、checkpoint。
2. 构造规模夹具：如 1k/10k 实体、1万/10万边、每边 1–10 series、多版本链；记录耗时与内存占用。
3. 将基线写入文档（`docs/performance.md` 或 `benches/README.md`），标注最差路径（邻接扫描、series 查找、逐边指标解码等），作为 NC-016 优化依据。
4. 增加短时 smoke benchmark（或 `#[ignore]` 的规模测试），可在 CI/手动运行；完整 benchmark 手动执行。
5. README 中性能相关表述改为引用真实基线或明确“待测”。

**验收标准**：

- 一键运行 benchmark 并产出可复现报告；基线数据入库。
- 明确列出声量增长下的瓶颈与目标阈值；NC-016 有可量化对比基准。
- 新增 benchmark 不改变现有测试语义。

---

## 5. P2 — 契约、工程化与规模化（NC-016–NC-022）

### NC-016 — 邻接/identity/series 索引与查询路径优化 `P2`

- **规模**：L ｜ **状态**：待办
- **依赖**：NC-015
- **主要文件**：`crates/nc-core/src/graph/store.rs`、`crates/nc-core/src/query/engine.rs`、`crates/nc-core/src/metrics/store.rs`、相关测试/benchmark

**问题**：基于代码审计与 NC-015 量化的查询热点；当前 `out_adj`/`in_adj` 为 `HashMap<(node, rel_type), Vec<RelationId>>`，`adjacency()` 每次遍历全部 key 过滤 `k.0 == node`；owner→series、kind/key→entity 也存在线性扫描。

**工作项**：

1. 将邻接访问改为按 `(node, type)` 直接索引（或增加 node→type 二级索引），优化 `adjacency()` 与 `incident_relations()`；注意只增不减的历史语义不变。
2. 指标侧建立 owner→series 索引、metric name→id 反向索引，避免 `series_of`/`find_series`/`entity_id` 全表/全 interner 扫描。
3. 优化 `as_of?metrics=true`：批量按需聚合、减少重复解码；在结果未截断前避免对不需要的边做工作。
4. 如 benchmark 证明版本链扫描是主瓶颈，再评估每实体存在区间索引（interval index）或等价结构。
5. 用 NC-015 benchmark 对比优化前后；补充语义回归与内存占用说明；文档更新复杂度/限制。

**验收标准**：

- NC-015 基线中的目标场景达到明确提升（在基准文档中定义阈值），如 TRAVERSE/PATH 在 10k 边上显著下降。
- 现有语义测试（含历史边、删除边）全部通过；无新增竞态/内存泄漏；文档说明取舍。

---

### NC-017 — CLI/配置一致性：`NC_ANCHOR_STRIDE`、`info`/`demo`、配置表 `P2`

- **规模**：S ｜ **状态**：待办
- **依赖**：NC-008
- **主要文件**：`crates/nc-server/src/main.rs`、`crates/nc-server/src/config.rs`、`README.md`、`README.zh-CN.md`

**问题**：实测 `NC_ANCHOR_STRIDE=16 netchronicle serve` 仍使用 8（clap 默认值覆盖 env）；README 配置表缺少多个 `NC_*` 变量；`info` 会隐式创建数据目录/job 行；`demo` 复用目录时非幂等、`--windows` 无上限；`NC_WORKERS` 非法值被当作 false。

**工作项**：

1. 修复 `--anchor-stride` 与 env 的优先级：使用 `Option<u32>` 或自定义解析，保证 flag > env > default；非法 env 值输出明确错误/warning 而非静默回落。
2. 统一 `NC_WORKERS` 等布尔/数值解析策略；`--no-workers` help 与 NC-008 的最终行为一致。
3. 补齐配置文档：README/README.zh 配置表覆盖 `NC_CHANGE_RING`、`NC_COMPRESS_METRICS`、`NC_WORKER_CONCURRENCY`、`NC_CATALOG_PERSIST_SECS`、`NC_RETENTION_SECS`、`NC_WAL_SYNC` 等，注明默认值与限制。
4. `info`：不隐式创建目录/写入 job（或提供 `--create` 语义）；`demo`：明确空目录/复用目录行为，限制 `--windows` 上限，输出与 README 一致。
5. 测试：flag/env/default 优先级；非法 env；README 配置表与 `ServerConfig` 字段核对；CLI 回归。

**验收标准**：

- `NC_ANCHOR_STRIDE=16` 在 `serve` 下生效；非法配置有可观察反馈。
- `info`/`demo` 不再有未文档化的副作用；配置表完整准确；测试通过。

---

### NC-018 — 统计、OpenAPI schema 与 API 文档细节修正 `P2`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-001, NC-009, NC-010, NC-012, NC-013, NC-014
- **主要文件**：`crates/nc-core/src/graph/chain.rs`、`crates/nc-server/src/api/admin.rs`、`crates/nc-server/src/api/openapi.rs`、`crates/nc-server/src/api/dto.rs`、`docs/api.md`、`README.md`

**问题**：`anchors`/`anchor_ratio` 把 Absent 消失标记计为 full snapshot（demo 的 16 anchors 实际只有 13 个完整快照）；OpenAPI 请求/响应体全为 `Value`，没有字段/必填/枚举 schema；history 默认 `to=now+1`、路由 `{rel_id}` 与文档 `{id}`、capabilities 未列 job 端点等细节不一致。

**工作项**：

1. 统计修正：`anchors` / `anchor_ratio` 只统计 Anchor 版本（或新增 `full_snapshots` 并清晰区分 Absent）；同步 demo 输出、README 示例数字与 `/v1/stats` 文档。
2. OpenAPI：为核心请求/响应 DTO 实现 `ToSchema` 并替换 `Value`；补错误信封 schema、状态码、必填字段、枚举；确保 Swagger Try-it-out 仍可用；测试断言 schema 字段而非仅路径存在。
3. API 文档细节：统一 `{rel_id}`/`{id}`；明确 history 默认窗口（改代码为 `to=now` 或改文档）；capabilities 补充 job/自身端点或注明范围；与 NC-009/010/012/013/014 的契约同步。
4. 检查所有 endpoint 示例请求/响应可解析且与实现一致。
5. 测试：stats anchors 单测；OpenAPI 结构测试；docs 示例/字段对照。

**验收标准**：

- `/api-doc/openapi.json` 对核心端点包含真实字段 schema 与错误模型；Swagger 可用。
- `anchors` 语义与文档一致，demo 数字同步；文档细节无矛盾；测试通过。

---

### NC-019 — 工程化基建：Git、LICENSE、CI、MSRV、rustdoc、`.gitignore` `P2`

- **规模**：S/M ｜ **状态**：待办（建议最早并行启动）
- **依赖**：无（流程上建议在其他代码任务前完成 Git/CI 最小集）
- **主要文件**：仓库根、`.github/workflows/`（新增）、`.gitignore`、`LICENSE`（新增）、`README.md`、`README.zh-CN.md`、`crates/*/lib.rs`、`Cargo.toml`

**问题**：仓库无 `.git`；无 `LICENSE` 文件；无 CI、无 MSRV 验证、无 benchmark/崩溃测试门禁；`.gitignore` 漏掉默认数据目录 `./netchronicle-data`；README 测试数 84 与实测 85 不符；`cargo doc` 有 3 个 intra-doc 链接警告。

**工作项**：

1. 初始化 Git（由项目所有者决定远端/提交策略）；提交当前基线作为对照；`.gitignore` 增加 `/netchronicle-data`、常见 IDE/OS 条目。
2. 添加 Apache-2.0 `LICENSE` 与必要 NOTICE；核对 `Cargo.toml` repository/authors/description。
3. 建立 CI（GitHub Actions 或等价）：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo doc --workspace --no-deps`（修完警告后可 `RUSTDOCFLAGS=-D warnings`）、`cargo test --release` 可选、`--locked` 校验。
4. MSRV：固定/验证 Rust 1.82 可构建（含依赖兼容性检查）；若无法满足，调整 `rust-version` 并记录决策；增加 `rust-toolchain.toml` 或 CI toolchain 固定。
5. 修正 3 个 rustdoc 链接警告；README/zh 测试数改为准确值或去掉硬编码；可选接入 `cargo-deny`（advisory/license）。
6. 增加基础 PR/Issue 模板与提交规范（可选）。

**验收标准**：

- Git 历史/CI 可运行；`fmt`、`clippy`、`test`、`doc` 门禁通过；`cargo doc` 无警告。
- `LICENSE`/`.gitignore`/README 数字正确；MSRV 结论明确并记录。
- 后续所有任务可基于 Git 提交/PR 评审。

---

### NC-020 — 网站定位与示例修复（website、smoke.ps1） `P2`

- **规模**：S/M ｜ **状态**：待办
- **依赖**：NC-012, NC-014, NC-018
- **主要文件**：`website/`、`examples/smoke.ps1`、`examples/sweep.json`、`examples/README.md`、`README.md`、`README.zh-CN.md`

**问题**：`website/` 是纯静态文档/落地页，仅通过相对路径 `fetch` 读取 Markdown，画布/时间轴为硬编码演示帧，未调用 API，且 README/docs 未说明如何启动；`nc-server` 没有静态路由。`examples/smoke.ps1` 的 `rps >= 200` 高于 `sweep.json` 所有 rps（最大 174），指标 TRAVERSE 实际只演示到起点；脚本无断言、无就绪等待。

**工作项**：

1. 与项目所有者确认 website 定位：
   - 方案 A（最小）：保持纯静态，补明确的本地启动方式（从仓库根目录起 HTTP 服务）与 README 链接，修复相对路径/文档链接检查；
   - 方案 B（如需真实 API）：评估并实现 `nc-server` 可选静态托管或独立前端接入真实 `/v1` 接口，另立 UI 任务，不在本次顺手扩张。
2. 修复 `smoke.ps1`：
   - `rps` 阈值改为能命中 `sweep.json` 的值（从 `api-7d9` 出发建议 `>= 130`，恰好只保留一条边，可与无过滤结果对比；以实际数据计算为准）；验证 metric TRAVERSE 确实跨边；
   - 增加断言（如 AS OF/DIFF 计数、PATH found/hops、TRAVERSE 结果）并在失败时退出非零；
   - 增加服务就绪等待；可选提供 bash/curl 等价脚本，便于非 PowerShell 环境；
3. 核对 `examples/README.md` 与实际运行输出；记录一次完整运行结果；检查所有文档/示例链接。
4. 若 demo 输出/示例数值受 NC-018 影响，同步更新。

**验收标准**：

- website 的定位和启动方式有明确文档；所有站内/文档链接有效。
- `smoke.ps1` 在全新数据目录上可运行、断言有效、metric TRAVERSE 不再空演示；示例数据与文档一致。
- 若选择方案 B，有独立后续任务，不阻塞本任务完成。

---

### NC-021 — 安全与运维补强：鉴权、CORS、超时/限流、健康检查、可观测性 `P2`

- **规模**：M ｜ **状态**：待办
- **依赖**：NC-008, NC-014, NC-019
- **主要文件**：`crates/nc-server/src/config.rs`、`crates/nc-server/src/api/mod.rs`、`crates/nc-server/src/api/admin.rs`、`crates/nc-server/src/main.rs`、文档

**问题**：当前无鉴权、CORS、限流、请求超时；`/v1/health` 仅执行 SQLite `SELECT 1`，不检查 WAL/snapshot/segment 完整性；无结构化访问日志/运行指标/Prometheus 指标。默认回环与“无鉴权”虽在文档中声明，但暴露到网络前缺少基本防护。

**工作项**：

1. 配置化安全：可选 bearer token/静态密钥鉴权（默认对回环开发模式关闭或明确 dev 模式），保护写/管理端点；CORS 策略可配置（配合静态站/浏览器客户端）；文档写明部署建议。
2. 资源保护：请求超时、限流/并发上限（尤其批量写与大查询）、请求体/条目数上限、`--windows`/demo 等参数限制。
3. 健康与就绪：区分 liveness/readiness；检查 SQLite、WAL 尾部/快照可读性、catalog 与 segment 对账状态（对接 NC-007）；暴露存储 warning。
4. 可观测性：结构化访问日志、基础运行指标（请求量/延迟/错误率、query 时长、job 执行、存储指标）；可选 `/metrics`（Prometheus 文本）。
5. 运维文档：备份/恢复、单写者约束、保留策略、磁盘满/损坏处理、升级步骤。
6. 测试：鉴权开关/拒绝、CORS、超时/限流、健康检查故障注入、日志/指标输出。

**验收标准**：

- 安全与资源限制可通过配置启用，默认值与文档一致；未启用时行为兼容。
- 健康检查能发现存储异常；运维文档覆盖备份/恢复与常见故障；新增测试通过。

---

### NC-022 — 文档一致性收尾与发布说明 `P2`

- **规模**：S ｜ **状态**：待办
- **依赖**：NC-012, NC-014, NC-017, NC-018, NC-019, NC-020, NC-021
- **主要文件**：`README.md`、`README.zh-CN.md`、`docs/api.md`、`docs/architecture.md`、`docs/performance.md`、发布说明（新增）

**问题**：分析中发现 README/docs 存在多处过度声明或与实现失配（双时态、84 tests、配置表、错误信封、PATH window、history 默认值、metrics 窗口、网站/示例未提及等）；各修复合并后需统一收口。

**工作项**：

1. 全量校对中英文 README、API、架构、研究文档与实现及测试：测试数、demo 输出、配置表、错误码、`tx`/window 语义、ACK 持久性语义、单写者、已知限制、website/examples 入口。
2. 编写发布说明/变更记录：列出行为变化、兼容性影响、尚未解决的问题与 Backlog；明确版本定位（如在 P0 全部修复前保持 internal preview，不宣称生产可用）。
3. 增加“运维/恢复”章节或独立文档，描述备份、目录布局、故障恢复、监控与 retention。
4. 执行文档链接检查与示例命令 smoke；确保 README 中英文一致（可加检查脚本/CI）。
5. 发布前检查清单：P0 全绿、P1 关闭、CI 通过、文档无冲突、性能基线可复现。

**验收标准**：

- README/README.zh/docs 与实现无已知冲突；所有示例可运行；链接检查通过。
- 发布说明明确支持边界与升级/恢复注意事项；发布 gate 有记录。

---

## 6. 完成定义（Definition of Done）

对每个任务：

- [ ] 代码实现完成，保持现有风格和 `#![forbid(unsafe_code)]` 约束。
- [ ] 新增/更新的自动化测试通过，且能覆盖对应问题的失败路径或边界。
- [ ] `cargo test --workspace` 全绿；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- [ ] 相关文档/示例/OpenAPI 已同步更新。
- [ ] 无新增 flaky 测试（禁止用长 sleep 掩盖竞态）；并发/崩溃测试可重复。
- [ ] 不引入未在 Backlog 说明的功能扩张。

阶段性 Gate：

- **Gate P0**：NC-001–NC-005 完成，P0 回归用例全绿，单机崩溃/并发/重启恢复测试通过，文档明确 ACK 与恢复语义 → 可考虑内部试点。
- **Gate P1**：NC-006–NC-015 完成，指标持久性/对账、单写者/worker、查询正确性、API 契约与性能基线就绪 → 可进入小规模试点。
- **Gate P2**：NC-016–NC-022 完成，性能优化、工程化、安全运维、文档与示例收口 → 可评估 v0.2 发布。

## 7. 验证命令（建议纳入本地与 CI）

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo run -- demo --data-dir "$(mktemp -d)/nc-demo"
```

崩溃/并发专项测试在 NC-001 中提供独立入口（例如 `cargo test --workspace --features test-failpoints` 或专用脚本）；benchmark 在 NC-015 中提供独立入口。

## 8. Backlog（本轮不做，需另行设计/排期）

| 项目 | 说明 |
|---|---|
| 指标事务时间（bitemporal metrics） | 为样本引入 commit 维度、存储与查询支持；NC-012 只明确边界，不实现 |
| Compaction / rollup | 5m/1h 降采样物化、历史压缩；当前保留策略为整段删除 |
| 近似分位数 | t-digest/直方图，替代长窗口 p99 全量解码 |
| 增量快照与分层存储 | 大图/大指标量下的非全量 snapshot、冷热分层 |
| 多写者/分布式 | 分区、复制、WAL 分段；本轮只强制单写者 |
| 完整控制台 | 将 website 扩展为真正调用 API 的可视化控制台；NC-020 仅处理定位与最小修复 |
| 企业级认证与多租户 | RBAC、SSO、审计；NC-021 只做基础可选鉴权与资源保护 |
| 在线 schema 迁移 | `MetaStore` 版本升级机制；当前仅 `CREATE TABLE IF NOT EXISTS` |

---

**维护方式**：任务完成时在标题或总览表更新状态（待办 → 进行中 → 已完成），并附提交/PR 链接；若实施中发现新 P0/P1 问题，新增任务并标注发现来源与依赖，回填本表顺序。
