# Testing Guide（测试与故障注入指南）

本文档说明 NetChronicle 的测试布局、崩溃/并发复现用例如何运行，以及 `test-failpoints` 故障注入机制的使用约定。任务清单见 [remediation-tasks.md](remediation-tasks.md)。

## 1. 测试分层

| 层 | 位置 | 运行方式 | 说明 |
|---|---|---|---|
| 默认单元/集成测试 | `crates/*/src` 内单测、`crates/*/tests/engine.rs`、`scheduler.rs`、`http.rs` | `cargo test --workspace` | 当前 99 passed + 4 ignored；必须始终通过（WAL/恢复/checkpoint 回归已计入） |
| 查询/API 缺陷复现 | `crates/nc-server/tests/regressions.rs` | `cargo test -p nc-server --test regressions -- --ignored` | 当前以 `#[ignore]` 标记，按 NC 编号等待修复 |
| 崩溃/恢复复现 | `crates/nc-core/tests/durability.rs`、`crates/nc-server/tests/crash_recovery.rs` | 需要 `test-failpoints` feature，见下 | 写 WAL、快照、提交、目录与子进程崩溃 |
| 并发/可见性复现 | `crates/nc-core/tests/concurrency.rs` | 需要 `test-failpoints` feature | checkpoint/flush/GC 并发与失败注入 |
| 测试辅助模块 | `crates/nc-core/tests/support/mod.rs`、`crates/nc-server/tests/support/mod.rs` | 由上述测试引用 | 临时目录、`AppHarness`、`ServerProcess`、最小 HTTP 客户端 |

`nc-core` 的 `durability` / `concurrency` 与 `nc-server` 的 `crash_recovery` 在 `Cargo.toml` 中配置了 `required-features = ["test-failpoints"]`，默认构建不会编译它们。`regressions.rs` 不需要故障注入，默认会编译（其中用例以 `#[ignore]` 跳过）。

## 2. 运行命令

```bash
# 1) 默认套件（不编译故障注入代码；应始终全绿）
cargo test --workspace

# 2) 启用故障注入后的常规套件（跳过已知缺陷复现；应全绿）
cargo test --workspace --all-features

# 3) 运行全部已知缺陷复现（当前预期失败，用来观察/确认缺陷）
./scripts/run-repro-tests.sh
```

单独运行某个复现 target：

```bash
cargo test -p nc-core --features test-failpoints --test durability -- --ignored --test-threads=1
cargo test -p nc-core --features test-failpoints --test concurrency -- --ignored --test-threads=1
cargo test -p nc-server --features test-failpoints --test crash_recovery -- --ignored --test-threads=1
cargo test -p nc-server --test regressions -- --ignored --test-threads=1
```

> 在对应 NC 任务完成前，上述带 `--ignored` 的命令会失败；失败信息即为缺陷证据。`./scripts/run-repro-tests.sh` 使用 `--no-fail-fast --test-threads=1` 跑完全部复现。

## 3. 已知缺陷复现矩阵

截至 2026-12-15，共 9 个 `#[ignore]` 复现用例，全部失败；已修复的 NC-002 / NC-003 / NC-004 / NC-005 回归用例见 3.1，通过的基线用例见 3.2。当前 `cargo test --workspace --all-features` 为 **137 passed / 9 ignored / 0 failed**。

| 任务 | 复现用例 | 文件 | 当前症状 |
|---|---|---|---|
| NC-006 | `metrics_flush_write_failure_keeps_buffered_points` | `crates/nc-core/tests/concurrency.rs` | 写 segment 失败后已 ACK 指标 buffer 被清空 |
| NC-006 | `metrics_flush_inflight_points_remain_readable` | `crates/nc-core/tests/concurrency.rs` | flush 写盘期间并发读既看不到 buffer 也看不到 segment |
| NC-007 | `metrics_gc_remove_does_not_break_concurrent_reads` | `crates/nc-core/tests/concurrency.rs` | GC 删文件后并发读返回 IO 错误 |
| NC-007 | `catalog_segment_failure_is_recoverable` | `crates/nc-server/tests/crash_recovery.rs` | catalog 写 segment 失败后重试/重启不恢复 |
| NC-007 | `catalog_series_failure_is_recoverable` | `crates/nc-server/tests/crash_recovery.rs` | segment 行成功、series 行失败后目录不一致 |
| NC-009 | `path_metric_max_depth_returns_consistent_route` | `crates/nc-server/tests/regressions.rs` | 返回 `hops=2` 但 `nodes`/`edges` 是 4 跳路径 |
| NC-010 | `during_hides_edge_after_endpoint_death` | `crates/nc-server/tests/regressions.rs` | 端点死亡后补写的边仍出现在 DURING |
| NC-010 | `during_uses_corrected_props_for_same_valid_from` | `crates/nc-server/tests/regressions.rs` | 同 `vt_from` 纠正后 DURING 返回旧 props，history 含零长度版本 |
| NC-011 | `changes_feed_pagination_does_not_drop_commit_siblings` | `crates/nc-server/tests/regressions.rs` | `limit` 截断 commit 中间时，下一页丢失同 commit 剩余事件 |

尚未预置复现用例的任务（NC-008、NC-012–NC-022）在实施时应按同样格式补充测试。

### 3.1 已修复回归（NC-002 / NC-003 / NC-004 / NC-005）

以下用例已取消 `#[ignore]` 并进入常规 feature-gated 套件，验证 WAL 重开追加、torn-tail 截断与损坏策略：

- `restart_then_write_recovers_without_corrupting_wal`（`crates/nc-core/tests/durability.rs`）：进程重开后追加写入不再覆盖 WAL 头，第三次打开恢复成功。
- `server_restart_then_write_recovers_without_corrupting_wal`（`crates/nc-server/tests/crash_recovery.rs`）：真实子进程两次 SIGKILL 后第三次启动成功并保留两条实体。
- `torn_wal_tail_is_truncated_before_next_append`、`short_wal_header_is_reinitialized_on_open`、`bad_magic_wal_aborts_startup`（`crates/nc-core/tests/durability.rs`）：torn tail/短残头/坏 magic 三种恢复策略。
- `graph::wal::tests::*` 新增单测（`crates/nc-core/src/graph/wal.rs`）：重开追加、truncate 后重开、torn tail 与 mid-file 损坏截断后再追加（含 `bytes()`/`batches()` 校验）、短头与坏 magic。

NC-003 回归：

- `wal_only_recovery_preserves_symbols_and_identity`、`wal_replay_after_snapshot_restores_new_symbols`（`crates/nc-core/tests/durability.rs`）：取消 `#[ignore]`；WAL-only 与 snapshot + WAL 两种路径恢复 kind/relation-type 名称、身份查询与重复写入去重。
- `wal_only_recovery_derives_next_ids_without_catalog`、`snapshot_plus_wal_ids_not_reused_with_behind_catalog`：无 catalog 与 catalog 落后时从 snapshot/WAL 实际最大 id 推导 next id，不重号。
- `reserve_failure_does_not_advance_ceiling`、`series_reserve_failure_does_not_advance_ceiling`：预留失败不推进 ceiling，重试仍会持久化高水位。
- `series_high_water_is_loaded_on_restart`：未持久化 series 行时也不复用已预留的 series id（首次预留 4096，重启后新 series 从 4096 起）。
- `unresolved_symbols_abort_startup`：无符号表且无法解析 kind 的 WAL 帧会中止启动，不再以空标签服务。
- 扩展现有 `wal_replay_without_snapshot_rebuilds_history`（`crates/nc-core/tests/engine.rs`）：同时断言节点 kind、边 type、身份查询与属性历史。
- 单测：`graph::store::tests::restore_symbol_validates_order_names_and_conflicts`、`reconcile_id_counters_uses_recovered_max_and_resets_ceilings`；`graph::wal::tests::symbol_table_roundtrips_per_frame`、`legacy_frames_without_symbol_table_still_decode`。

当前恢复策略：

- 0–7 字节残头：视为创建期 torn header，告警并重新初始化（不会丢任何完整帧）。
- 有效 header 之后的坏帧/截断帧（包括后面仍有字节的 mid-file 损坏）：仅重放其前的完整帧，随后截断 WAL 到 `valid_bytes` 再允许追加；告警包含有效字节数与文件大小。
- 至少 8 字节但 magic 错误：启动直接失败并保留原文件，不覆写、不当作空库启动。
- WAL 帧尾部携带完整 symbol table；回放先按精确数值 id 恢复符号，再重放 op；id 冲突/乱序或恢复后存在未解析 kind/type 时中止启动。
- 实体/关系 next id 取 snapshot 计数、回放 `max(id)+1`、SQLite 高水位三者的最大值，ceiling 同步为 next id；series 高水位在启动时加载并初始化 `next_series`/`series_ceiling`。

NC-004 回归：

- `invalid_batch_leaves_no_partial_state`、`failed_batch_does_not_poison_recovery`、`wal_append_failure_does_not_apply_batch`（`crates/nc-core/tests/durability.rs`）：取消 `#[ignore]`；非法区间、幽灵实体与 WAL append 失败均不再留下状态/毒化恢复。
- 新增 durability 回归：`missing_endpoint_batch_leaves_no_partial_state`（`auto_create_entities=false` 缺失端点整批拒绝）、`relation_validation_respects_earlier_auto_created_endpoints`（批内顺序解析）、`wal_append_after_failure_rolls_back_frame_and_state`（WAL 帧回滚）、`wal_append_failure_rolls_back_new_relation_and_cascade` 与 `wal_append_after_failure_restores_existing_relation_chain`（新关系/级联与已有关系链的完整回滚）、`reserve_failure_mid_batch_leaves_no_graph_state`（批中预留失败）、`same_batch_delete_cascades_new_relation`、`cascade_dedup_for_both_endpoint_deletes`、`duplicate_events_and_self_loops_commit_atomically`。
- 单测：`graph::store::tests::apply_op_rejects_invalid_interval_without_creating_entity`、`apply_op_rejects_bad_relation_without_lookup_or_adjacency`。
- API：`invalid_interval_batch_is_atomic_over_http`（`crates/nc-server/tests/http.rs`）验证 400/404 后 AS OF/统计/变更 feed 不变，且后续有效批次仍可写入。

当前提交原子性语义：

- 预校验在任何 interner/id/图变更之前完成：区间、`auto_create_entities` 端点策略（按批内顺序）、批内重复身份与自环、同批关系与级联规划。
- 重复身份在批内解析到同一 dense id；自环合法；删除顶点时会关闭同批创建/更新的边，两端同时删除时级联只写一次。
- 变更事件仅在 WAL append 成功后发布；apply 或 WAL 失败时按 undo 恢复被触碰记录，并恢复 interner、next id/ceiling、总版本数与 `commit_seq`。`WalWriter` 失败时回滚自身帧（含 after 阶段失败），因此失败请求不留下 WAL 帧。
- 失败时已持久化的 id 高水位可能保留为已烧毁（不回退），但失败批次未提交的 id 可在后续提交中重新使用；已提交历史 id 不复用，且不暴露任何图/版本/变更状态。

NC-005 回归：

- `wal_truncate_failure_reattaches_log`、`commit_during_checkpoint_snapshot_save_is_not_lost`、`commit_during_wal_truncate_is_not_lost`：取消 `#[ignore]`；truncate 失败后可继续写并恢复，snapshot 写盘与 WAL 截断窗口内 ACK 的提交不再丢失。
- `checkpoint_truncates_wal_and_reports_snapshot_seq`、`checkpoint_failures_keep_log_attached_and_are_retryable`（`crates/nc-core/tests/durability.rs`）：正常 checkpoint 报告实际快照序号并截断 WAL；在 `snapshot.save.*`、`wal.detach.*`、`wal.attach.*`、`wal.truncate.*` 共 8 个故障点失败后日志仍 attached、后续提交持久、重试可成功。
- `checkpoint_report_uses_snapshot_seq_and_retains_wal`、`concurrent_checkpoints_are_serialized`（`crates/nc-core/tests/concurrency.rs`）：提交与快照竞争时报告快照序号、保留 WAL 并在下一次 checkpoint 清理；并发 checkpoint 被单飞互斥串行化且不泄漏临时文件。
- `checkpoint_job_reports_actual_snapshot_commit_seq`（`crates/nc-server/tests/crash_recovery.rs`）：通过 worker 执行手动 `graph.checkpoint` 作业，断言 run detail 报告快照实际覆盖的 `commit_seq`；`server_graceful_shutdown_flushes_metrics_and_recovers` 扩展断言优雅关机会写出快照并截断 WAL。

当前 checkpoint 协议：

- 进程内单飞锁覆盖 worker、手动任务与关机路径；跨进程互斥由 NC-008 目录锁承担。
- 快照先写唯一临时文件、fsync、rename、fsync 父目录；随后重新获取 graph 写锁，仅当 `commit_seq` 仍等于快照序号时才在锁内 detach/truncate/attach WAL。若有新提交则保留 WAL，由下次 checkpoint 清理。
- WAL 截断使用“临时 header 文件 + fsync + rename + 父目录 fsync”替换，避免原地截断留下空/坏日志；任何错误路径都会重新 attach 日志，可重试。
- 快照持久化先于 WAL 截断：rename 前崩溃保留旧快照与 WAL；rename 后、截断前崩溃由恢复忽略已入快照的帧；截断后崩溃仅回放快照后的提交。`CheckpointReport` 返回 `{bytes, commit_seq, wal_truncated}`。

### 3.2 通过的基线用例

这些用例与故障注入/子进程 helper 一起验证测试基座本身：

- `failpoints::tests::*`：failpoint 一次性消费、pause/release、session 清理（`crates/nc-core/src/failpoints.rs`）。
- `snapshot_save_failure_keeps_wal_attached`：snapshot 写失败时 WAL 仍保持 attached（`crates/nc-core/tests/durability.rs`）。
- `server_graceful_shutdown_flushes_metrics_and_recovers`：真实子进程 SIGTERM 后，指标与图数据可恢复（`crates/nc-server/tests/crash_recovery.rs`）。

## 4. 故障注入机制

### 4.1 启用方式

故障注入代码只在 `test-failpoints` Cargo feature 下编译：

| crate | feature 定义 | 说明 |
|---|---|---|
| `nc-core` | `test-failpoints = []` | 编译 `nc_core::failpoints` 模块及 `wal/snapshot/segment/metrics/db` 中的 hook |
| `nc-meta` | `test-failpoints = ["nc-core/test-failpoints"]` | 编译 `MetaStore` 中的 catalog/SQLite hook |
| `nc-server` | `test-failpoints = ["nc-core/test-failpoints", "nc-meta/test-failpoints"]` | 启用所有 hook，供 `crash_recovery` 测试使用 |

默认 `cargo build` / `cargo test` 不包含 `failpoints` 模块，也不执行任何 hook 调用；不会影响生产行为。

### 4.2 使用约定

```rust
use nc_core::failpoints::{self, names, session};

#[test]
fn example() {
    let _session = session(); // 串行化同进程内的 failpoint 测试，并在进出时清空注册表
    failpoints::fail(names::WAL_APPEND_BEFORE); // 下一次命中返回错误
    // ... 触发被测路径并断言错误/状态 ...

    // 或者暂停：
    let pause = failpoints::pause(names::SNAPSHOT_SAVE_AFTER);
    // 在另一个线程触发 checkpoint，然后：
    assert!(pause.wait_reached(Duration::from_secs(5)));
    // 此时可并发做别的操作；完成后释放（PauseHandle drop 也会释放）：
    pause.release();
}
```

规则：

1. 同一测试二进制内，所有可能触发 hook 或操作共享状态的测试都应先获取 `failpoints::session()`；否则一个测试 armed 的 failpoint 可能被并行测试命中。
2. 不要在断言前用固定 `sleep` 等待；用 `PauseHandle::wait_reached` 等待到达，用 channel 传递结果，仅在检测“提交是否被 checkpoint 锁阻塞”时使用有界 `recv_timeout`。
3. `pause` 必须保证释放；测试 panic 时 `PauseHandle` 的 `Drop` 会释放，但正常路径应显式 release 并 join 线程。
4. 默认构建不得引用 `nc_core::failpoints`；hook 调用点本身必须包在 `#[cfg(feature = "test-failpoints")]` 内。
5. 修复任务完成后，删除对应 `#[ignore]` 并把该用例纳入 `cargo test --workspace --all-features` 的常规门禁；不再保留 ignore。

### 4.3 已接入的 hook

名称常量定义在 `nc_core::failpoints::names`：

| 类别 | hook | 位置 |
|---|---|---|
| WAL | `wal.append.before` / `wal.append.after` | `crates/nc-core/src/graph/wal.rs` |
| WAL | `wal.truncate.before` / `wal.truncate.after` | `crates/nc-core/src/graph/wal.rs` |
| checkpoint | `wal.detach.before/after`、`wal.attach.before/after` | `crates/nc-core/src/db.rs` |
| snapshot | `snapshot.save.before` / `snapshot.save.after` | `crates/nc-core/src/graph/snapshot.rs` |
| segment | `segment.write.before` / `segment.write.after` | `crates/nc-core/src/metrics/segment.rs` |
| 指标 flush | `metrics.flush.before` / `metrics.flush.before_write` / `metrics.flush.after` | `crates/nc-core/src/metrics/store.rs` |
| GC | `metrics.gc.remove.before` / `metrics.gc.remove.after` | `crates/nc-core/src/metrics/store.rs` |
| SQLite 目录 | `meta.reserve_id.before`、`meta.save_segment.before`、`meta.save_series.before`、`meta.save_symbols.before`、`meta.save_entities.before`、`meta.save_relations.before`、`meta.delete_segment.before` | `crates/nc-meta/src/store.rs` |

checkpoint 期间的 `wal.detach.*`、`wal.truncate.*` 与 `wal.attach.*` 均在 graph 写锁内触发：
暂停这些 hook 时并发提交会阻塞等待，而不是绕过 WAL；这正用于验证 `commit_during_*` 与
故障重挂用例。

“SQLite 事务失败”通过对应 `meta.*.before` hook 返回错误模拟；需要真实事务回滚语义时，在 `MetaStore` 内相应事务前扩展 hook。

## 5. 子进程与并发测试 helper

- `crates/nc-server/tests/support/mod.rs`：
  - `AppHarness`：真实 `AppState` + axum router 的进程内测试。
  - `ServerProcess`：启动编译出的 `netchronicle` 二进制，分配空闲回环端口并轮询 `/v1/health`；支持 `kill_hard()`（SIGKILL/强杀）、`terminate_gracefully()`（SIGTERM 并等待退出）、日志捕获与 `Drop` 清理。
  - `http_get` / `http_post_json`：基于 `TcpStream` 的最小 HTTP/1.1 客户端（支持 chunked 响应），不引入额外 crate。
- `crates/nc-core/tests/support/mod.rs`：`MemCatalog`（可跨 reopen 持久化）、事件/指标构造器、`open_db`。

子进程日志写入临时目录（`netchronicle-<port>.log`），启动失败时 helper 会把日志附在错误信息中；测试结束由 `TempDir` 清理。

## 6. 修复任务的工作流

1. 从 [remediation-tasks.md](remediation-tasks.md) 选择任务（按编号/依赖顺序）。
2. 先运行其复现用例确认失败原因：`./scripts/run-repro-tests.sh` 或单 target 命令。
3. 实施修复；若接口/语义变更导致复现用例需要调整，保持“同一缺陷、同一验收”的语义。
4. 删除对应 `#[ignore]`，运行 `cargo test --workspace --all-features`，确保常规套件全绿。
5. 更新 `docs/remediation-tasks.md` 中任务状态，并同步 `docs/api.md` / `README.md` 等契约文档。
6. 若新增 hook，更新 4.3 表格与复现矩阵。

## 7. CI 建议

- 默认门禁：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace`。
- 故障注入/崩溃套件：在 P0 修复期间可单独为非阻塞 job 运行 `./scripts/run-repro-tests.sh`（预期失败）；P0 用例全部去掉 `#[ignore]` 后，将 `cargo test --workspace --all-features` 纳入必过门禁。
- 子进程测试仅依赖本机空闲端口与 `netchronicle` 二进制，不需要外部服务；在 Linux/macOS 上通过 `kill -TERM` 验证优雅退出，非 Unix 平台由 helper 回退为强杀。
