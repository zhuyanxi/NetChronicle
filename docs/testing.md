# Testing Guide（测试与故障注入指南）

本文档说明 NetChronicle 的测试布局、崩溃/并发复现用例如何运行，以及 `test-failpoints` 故障注入机制的使用约定。任务清单见 [remediation-tasks.md](remediation-tasks.md)。

## 1. 测试分层

| 层 | 位置 | 运行方式 | 说明 |
|---|---|---|---|
| 默认单元/集成测试 | `crates/*/src` 内单测、`crates/*/tests/engine.rs`、`scheduler.rs`、`http.rs`、`regressions.rs`、`cli.rs` | `cargo test --workspace` | 当前默认 248 passed + 0 ignored；`--all-features` 321 passed + 0 ignored；必须始终通过（WAL/恢复/checkpoint/指标目录/调度租约/PATH/DURING/tx/changes/分页/错误信封/CLI 配置/统计/OpenAPI/NC-016 索引与缓存、NC-021 鉴权/CORS/限流/健康/指标回归已计入） |
| 前端控制台 | `frontend/`（独立 Cargo workspace） | `cd frontend && ./scripts/test.sh`；`./scripts/smoke.sh`；`./scripts/e2e.sh` | 当前 117 Rust tests（46 unit + 26 routes + 35 pages + 10 analysis）+ 258 smoke checks（auth 模式 265）+ 54 Playwright tests（默认 53 通过 + 1 auth-only skip；auth 模式 52）；详见 `frontend/docs/testing.md`，CI 门禁见 §7 |
| 性能基准 | `crates/nc-core/examples/bench.rs`、`scripts/bench.sh` | `./scripts/bench.sh --profile smoke`（CI 短门禁）；`--profile full`（手动基线） | NC-015：35 项测量、116 条断言、15 个校验和；smoke 约 0.2 s，full 从约 2.3 s 降至 NC-016 后约 1.1 s（10,050 实体/100,000 关系/218,050 版本）；基线 `docs/performance-baseline.json`、NC-016 结果 `docs/performance-nc016.json` 与 `docs/performance.md` |
| 查询/API 缺陷复现 | `crates/nc-server/tests/regressions.rs` | `cargo test -p nc-server --test regressions` | 原 9 个 P1 复现已全部修复并取消 `#[ignore]`（NC-006×2、NC-007×3、NC-009×1、NC-010×2、NC-011×1）；随默认套件运行 |
| 崩溃/恢复复现 | `crates/nc-core/tests/durability.rs`、`crates/nc-server/tests/crash_recovery.rs` | 需要 `test-failpoints` feature，见下 | 写 WAL、快照、提交、目录与子进程崩溃 |
| 并发/可见性复现 | `crates/nc-core/tests/concurrency.rs` | 需要 `test-failpoints` feature | checkpoint/flush/GC 并发与失败注入 |
| 测试辅助模块 | `crates/nc-core/tests/support/mod.rs`、`crates/nc-server/tests/support/mod.rs` | 由上述测试引用 | 临时目录、`AppHarness`、`ServerProcess`、最小 HTTP 客户端 |
| CI / 工具链 | `.github/workflows/{ci,e2e}.yml`、`CONTRIBUTING.md`、`scripts/check-links.py` | GitHub Actions push/PR（e2e 每周/手动）；本地见 §7 | 后端 1.88.0 MSRV + 1.99.1，前端 1.99.1；fmt/clippy/rustdoc/test/smoke/benchmark/link 门禁 |

`nc-core` 的 `durability` / `concurrency` 与 `nc-server` 的 `crash_recovery` 在 `Cargo.toml` 中配置了 `required-features = ["test-failpoints"]`，默认构建不会编译它们。`regressions.rs` 不需要故障注入，默认会编译并运行全部回归。

## 2. 运行命令

```bash
# 1) 默认套件（不编译故障注入代码；应始终全绿）
cargo test --workspace

# 2) 启用故障注入后的常规套件（跳过已知缺陷复现；应全绿）
cargo test --workspace --all-features

# 3) 运行剩余被忽略的缺陷复现（当前已无；脚本保留给未来新增 repro）
./scripts/run-repro-tests.sh
```

当前 `regressions.rs`、`durability` / `concurrency` / `crash_recovery` 均无 `#[ignore]` 用例；如需列出未来新增的忽略复现：

```bash
cargo test -p nc-server --test regressions -- --ignored --test-threads=1
```

> `./scripts/run-repro-tests.sh` 保留 `--no-fail-fast --test-threads=1`，在新增 `#[ignore]` 复现时用于非阻塞观察；当前应报告 0 个 ignored 用例。

## 3. 已知缺陷复现矩阵

截至 2026-12-19，NC-002–NC-022 已全部修复（修复清单无待办；发布候选门禁见 [docs/release-checklist.md](release-checklist.md)），原有 9 个 P1 复现全部取消 `#[ignore]` 并转为回归（NC-006×2、NC-007×3、NC-009×1、NC-010×2、NC-011×1）；NC-012 新增 DURING/DIFF `tx`、指标时间边界，NC-013/014 新增查询结果分页/确定性/存在性契约、统一 JSON 错误信封与校验，NC-015 建立性能基准，NC-016 完成索引/缓存/按页 overlay 优化，NC-017 修正 CLI/配置一致性，NC-018 修正 anchors 统计、OpenAPI schema、history 默认窗口与 capabilities，NC-019 建立 CI/工具链/fixture 门禁，NC-020 修复 website 定位与 examples smoke，NC-021 增加可选鉴权/CORS/限流/超时、liveness/readiness、结构化访问日志与 Prometheus `/metrics`，并同步 console BFF/错误/安全文案。当前 **0 个** `#[ignore]` 复现。已修复回归见 3.1，通过的基线用例见 3.2。当前 `cargo test --workspace --all-features` 为 **321 passed / 0 ignored / 0 failed**，默认套件为 **248 passed / 0 ignored / 0 failed**；前端见 `frontend/docs/testing.md`（103 Rust tests + 253 smoke checks / auth 260 + 49 Playwright：默认 48 通过 + 1 skip / auth 47）。

当前已知缺陷复现矩阵为空；后续任务新增复现时再按同样格式登记。

### 3.1 已修复回归（NC-002–NC-022）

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

NC-006 回归（指标 ACK/flush 可见性与失败恢复）：

- 取消 2 个 `#[ignore]`：`metrics_flush_write_failure_keeps_buffered_points`、`metrics_flush_inflight_points_remain_readable`（`crates/nc-core/tests/concurrency.rs`）。
- 新增 concurrency：`metrics_flush_inflight_reads_and_ingests_are_whole`（`METRICS_FLUSH_BEFORE_WRITE` 暂停期间读完整点集、期间新 ingest 保留且不会被本次 flush drain；发布后无空窗/重复）、`concurrent_metric_flushes_are_serialized`（两线程同时 flush 仅一个封存，另一返回 `None`）。
- 新增 durability：`metrics_flush_write_failure_retains_buffer_and_retries`、`metrics_metadata_write_failures_keep_buffers_and_retry`、`metrics_flush_after_hook_failure_keeps_durable_state`、`metrics_restart_after_flush_is_stable`。
- 当前语义：`POST /v1/metrics` 的 ACK 仅表示进入内存热缓冲；无指标 WAL，flush 前崩溃可丢点，`--no-workers` 或 `metrics.flush` 持续失败会扩大窗口（`--no-workers` 下手动触发 flush 会同步执行）。`flush_metrics` 在准备阶段克隆并保留 buffer，直到 sidecar、segment 文件、symbols/series 行、segment 行全部持久化后才提交内存并 drain 已封存前缀；失败时 buffer 保留、segment id 不复用，重试不产生重复点；并发 flush 由 maintenance/flush 锁串行化；读路径在 flush 全程均能看到完整点集。

NC-007 回归（segment/SQLite 目录一致性、启动对账与 GC 安全）：

- 取消 3 个 `#[ignore]`：`metrics_gc_remove_does_not_break_concurrent_reads`（`crates/nc-core/tests/concurrency.rs`）、`catalog_segment_failure_is_recoverable` 与 `catalog_series_failure_is_recoverable`（`crates/nc-server/tests/crash_recovery.rs`）。
- 写入顺序：sidecar（`seg-<id>.ncm.sidecar`，符号表 + owner/metric 映射）→ segment 文件（临时文件、fsync、rename、父目录 fsync）→ symbols/series → segment 行 → 发布内存 → 移除 sidecar。crash/失败点覆盖：`SEGMENT_WRITE_BEFORE`/`AFTER`、`META_SAVE_SYMBOLS_BEFORE`、`META_SAVE_SERIES_BEFORE`、`META_SAVE_SEGMENT_BEFORE`、`METRICS_FLUSH_AFTER`；无重试直接重开与同进程重试均有覆盖。
- 新增 durability：`segment_post_publish_failure_recovers_without_retry`、`segment_post_publish_failure_retry_is_idempotent`、`catalog_segment_failure_recovers_from_orphan_without_retry`、`metrics_metadata_failure_crash_recovers_from_sidecar`、`orphan_segment_with_series_mapping_is_imported`、`orphan_segment_without_series_mapping_is_quarantined`、`segment_row_without_series_or_symbols_is_quarantined`、`corrupt_segment_is_quarantined_and_reported`、`corrupt_foreign_ncm_is_quarantined_and_reported`、`missing_segment_is_removed_and_reported`、`orphan_sidecar_is_removed_and_reported`、`malformed_sidecar_is_reported_without_breaking_valid_segment`、`catalog_persist_preserves_incomplete_flush_for_startup`、`no_catalog_metric_segments_are_reported_not_silently_dropped`。
- 新增 GC durability：`gc_remove_before_failure_preserves_state_and_retries`、`gc_remove_after_failure_cleans_memory_and_catalog`、`gc_catalog_delete_failure_retry_cleans_row`、`gc_catalog_delete_failure_is_reconciled_on_restart`。
- 新增单测：`metrics::store::tests::restore_catalog_rejects_missing_corrupt_and_unmapped_segments`（缺失/损坏/未知 series/未知符号均报错，不静默忽略）；`MemCatalog` 增加 `meta.*.before` failpoint 镜像及 `forget_series`/`forget_symbols` 以在核心测试中模拟 `MetaStore` 故障。
- 新增 HTTP：`corrupt_metric_segment_degrades_health_but_keeps_queries_healthy`（损坏 segment 重启后 `/v1/health` 为 `degraded`、`metrics_ok=false`、`warnings` 非空、`quarantined_files`/`removed_corrupt_rows` 计数；`/v1/stats` 与指标查询正常返回）、`orphan_metric_segment_is_imported_and_reported_healthy`（MetaStore 下删除 segment 行模拟崩溃，重开导入孤儿段，health 为 `ok` 且 `imported_orphans=1`、查询返回数据）。
- 当前恢复策略：
  - 启动双向扫描 `metrics/*.ncm`、`*.ncm.sidecar` 与 catalog；`.tmp` 清理；孤儿 sidecar 移除并报 issue。
  - 校验文件 CRC/头部/逐 block 解码/点数/尾部；series 必须已在 catalog 中有 owner 且 metric 匹配，否则隔离为 `*.corrupt` 并删除对应 segment 行，绝不创建 `Relation(0)` 占位。
  - 有效孤儿段：优先用 catalog 的 series/symbols 映射导入；映射缺失时用 sidecar 重建 symbols/series（先 symbols 后 series）并持久化，再导入 segment 行。
  - 缺文件/损坏/映射失败：删除 catalog 行并记录 `removed_missing_rows`/`removed_corrupt_rows`、`quarantined_files` 与 issues；`next_segment` 推进到所有已见 id（含隔离/删除行）之后，后续 flush 不会复用被隔离段的 id。
  - GC 在写锁内 unlink 文件并移除内存引用，`range` 全程持读锁，因此并发读不会返回 IO 错误；Database 在 GC 成功或失败后都会清理“不在内存且文件已缺失”的目录行，重试与重启对账均覆盖。
  - 启动结果写入启动日志（每个 issue warn + 汇总）并通过 `/v1/health` 的 `metrics_ok`、`metrics_reconciliation`、`warnings` 暴露；`status` 在 `metadata_ok && metrics_ok` 时为 `ok`，否则 `degraded`。

NC-008 回归（单写者目录锁、worker 租约与任务生命周期保护）：

- **目录锁**：新增 `nc_core::dir_lock::DataDirLock`（`data.lock` 记录 `pid`/`role`/`created_at_ms`/`token`，`create_new` 原子创建；PID 存活检查 + `data.lock.reclaim` 串行回收陈旧锁；`Drop` 只删除自己的 token）。`AppState::open` 在数据目录根获取 `server` 锁，`Database::open` 在 engine 目录获取 `engine` 锁；第二实例启动失败并报告占用 PID。
- **重启接管**：持锁后 `AppState::open` 调用 `Scheduler::recover_after_restart` 清除已死前驱的 scheduler/run lease，并把残留 `running` 行置为可立即 reclaim（保持 `attempt` 计数，下次 claim 递增）。
- **调度器**：`acquire_lease` 改为单条条件 UPSERT（消除 SELECT→UPDATE TOCTOU）；`claim`/`claim_run` 记录 `(worker, attempt)` 与 `lease_until`；新增 `complete_owned`/`fail_owned`/`renew_run`，完成/失败必须同时匹配当前 owner、attempt、live lease；兼容 helper `complete`/`fail` 仅允许 attempt=1 且 live lease。worker 长任务由心跳续租，且调度器 lease 的 owner 才 claim；过期/被窃取的 worker 提交会被拒绝。
- **生命周期与 `--no-workers`**：worker 收到 `AppState::request_shutdown` 后停止 claim、drain 在途任务；main 在 worker drain 后才执行最终 flush/checkpoint 并释放 scheduler lease；未 claim 的队列保留给下次启动。`--no-workers` 下 `POST /v1/jobs/{name}/run` 同步执行、记录结果并返回 `queued:false,status,detail/error`（失败仍返回 200 + `status:"failed"`，不再静默 pending）。
- **测试**：
  - `nc-meta/tests/scheduler.rs` 新增 6 个测试：`scheduler_lease_acquisition_is_atomic_under_contention`、`claim_run_selects_the_requested_run`、`heartbeat_renewal_prevents_reclaiming_a_long_run`、`completion_requires_a_live_lease_and_current_attempt`、`stale_worker_cannot_complete_or_fail_a_reclaimed_run`、`legacy_completion_rejects_stale_attempt_or_expired_lease`。
  - `nc-core` 新增 3 个 `dir_lock` 单测（互斥/释放、陈旧锁回收、损坏锁回收）与 `database_directory_lock_rejects_a_second_engine`（engine 目录锁）。
  - `nc-server/tests/http.rs` 更新 jobs 同步语义并新增 `second_app_state_on_same_data_dir_fails_until_released`；`tests/crash_recovery.rs` 新增 6 个测试：`directory_lock_rejects_second_server_and_reclaims_after_sigkill`、`server_no_workers_manual_run_reports_terminal_result`、`no_workers_manual_flush_is_synchronous_and_records_failures`、`worker_heartbeat_prevents_reentrant_long_job`、`shutdown_drains_inflight_job_and_stops_claiming`、`restart_expires_orphaned_runs_and_fences_stale_worker`。
  - 前端：`/jobs` 消费 `queued:false` 同步响应并更新 workers-disabled 文案；`/api` 增加单写者/手动任务说明；新增 2 个 page 测试（同步成功不轮询、同步失败 error flash）；`stack.sh` 支持 `NC_NO_WORKERS=1`、锁错误提示与 20s 优雅退出等待；smoke **140/140**、Playwright **44/44**。

NC-009 回归（PATH 正确性与 metric 窗口语义）：

- **Dijkstra 修正**：`QueryEngine::path` 的搜索状态从 `node` 改为 `(node, hops)`，同节点/同跳数保留最低成本；弹出时跳过 stale heap 条目；前驱表按 `(node, hops)` 记录 `(前驱状态, 边)`，重建后保证 `cost` 为返回边权重之和、`hops == edges.len()`、`nodes.len() == hops + 1`，且 `max_depth` 只限制跳数不会丢失“更贵但更短”的可行路线。
- **窗口契约**：`weight=metric` 的 PATH 与带 metric 谓词的 TRAVERSE 要求非空 `window`（`from < to`）；缺失窗口或空/倒置窗口返回 `400 invalid_argument`（`weight=metric requires a non-empty window` / `metric predicate requires a non-empty window` / `window must be non-empty: from < to`），不再用空 `[at,at)` 静默退化。引擎层同样校验，直接调用 `QueryEngine` 也不会退化。
- **权重策略**：metric PATH 中 series 缺失、窗口内无样本或聚合非有限值按 `1.0` 计费，负聚合值钳制为 `0.0`；TRAVERSE 中无样本边不通过谓词。README/API 文档示例补齐 `window` 并说明 `max_depth` 与上述策略。
- **测试**：
  - 取消 `nc-server/tests/regressions.rs` 中 NC-009 `#[ignore]`：`path_metric_max_depth_returns_consistent_route`（max_depth=3 返回真实 `S→X→D`，hops=2/cost=11/nodes=3/edges=2）。
  - `nc-core/tests/engine.rs` 新增 3 个：`metric_path_respects_max_depth_with_consistent_fields`（限深 2 跳 vs 放宽后 4 跳链、字段自洽）、`metric_path_missing_samples_cost_one_and_negative_weights_clamp_to_zero`（无窗口样本/无 series 计 1.0、负值钳 0）、`metric_queries_require_a_non_empty_window`（PATH/TRAVERSE 缺失与空窗口报错、hop/non-metric 路径无窗口仍可用）；并强化 `path_finds_shortest_route` 的字段一致性断言。
  - `nc-server/tests/http.rs` 新增 2 个：`metric_queries_require_non_empty_windows`（4 类 400 + 无 metric 路径回归）、`metric_path_costs_missing_samples_as_one_and_traverse_skips_them`（HTTP 级 cost=6 与字段一致性、TRAVERSE 跳过无样本边）。
  - 前端：移除 `/path` 的 NC-009 检测/告警/旧规避文案；`/path` 缺失/倒置窗口本地校验与后端 400 回显测试；`/traverse` 更新 metric 窗口说明；`/api` 移除 NC-009 caveat，新增 “Metric windows” 说明并移除 badge 中的 NC-009；fixtures 增加 `hops == edges.length` 一致性断言；`03-query.spec.mjs` 验证 metric 无窗口本地拒绝且不再出现旧告警，`04-ops.spec.mjs`/smoke 更新 API 页断言与 metric 无窗口检查。

NC-010 回归（DURING 端点不变量、同 `vt_from` 纠正与零长度版本）：

- **零长度版本**：`VersionChain::intervals_in` 改为只返回正长度已解析区间（跳过 `start >= end`），并新增 `resolved_intervals`/`present_intervals` 供 DURING 使用；同 `vt_from` 纠正的前驱在最新 belief 下为 `[t,t)` 因而被 history/DURING 跳过，较早 `tx` 隐藏纠正时前驱仍为正长度；显式 `valid_to == valid_from` 同样不可观测。`as_of` 原本按最后提交版本解析，与该规则一致。
- **DURING 端点不变量**：节点返回与 `[from,to)` 重叠的最早正长度 present 版本；关系则将关系版本区间与**两端实体的正长度存活区间之并**（相邻版本合并）求交，取最早与窗口重叠的有效存在区间；返回的 `valid_from/valid_to` 不裁剪到窗口（节点为版本区间，关系为有效存在区间）。因此端点在整个窗口内死亡的晚写边不再出现，端点缺失造成的空档会切断/排除边；半开重叠为 `start < to && end > from`。规范种子场景输出保持不变。
- **契约文档**：`docs/api.md` 重写 DURING 与 history 语义（正长度、不裁剪、effective interval、零长度跳过、`tx` 历史 belief 与 AS OF/DURING/history 一致性）；`docs/architecture.md` 更新链推导/零长度说明、查询复杂度与不变量 #3/#13；`README.md`/`README.zh-CN.md` 补充说明。
- **测试**：
  - 取消 2 个 NC-010 `#[ignore]`：`during_hides_edge_after_endpoint_death`、`during_uses_corrected_props_for_same_valid_from`。
  - `nc-core/src/graph/chain.rs` 新增 3 个单测：`same_vt_from_correction_skips_zero_length_predecessor`、`explicit_zero_length_interval_is_not_observable`、`intervals_in_uses_half_open_window_boundaries`。
  - `nc-core/tests/engine.rs` 新增 2 个：`during_uses_effective_edge_intervals_and_half_open_boundaries`（A 两段存活+空档、晚写边、多窗口/半开边界/不裁剪）、`during_and_as_of_agree_on_same_vt_from_corrections`（节点与关系纠正、history 单正长度版本、旧 `tx` 前驱）。
  - `nc-server/tests/http.rs` 新增 `during_filters_edges_by_endpoint_liveness_and_window_boundaries`（HTTP 级节点/边有效区间与边界）。
  - 前端：`/graph` 更新 DURING 文案与表头（earliest positive-length/effective interval，移除“仅在 version start 检查端点”）；`/history` 移除零长度徽标/告警/NC-010b 说明，改为正长度区间与纠正语义；`/api` 移除 NC-010 caveat，新增 “DURING and history”；fixtures 增加 DURING/history 正长度断言；pages/e2e/smoke 更新（smoke **148/148**、Playwright **44/44**）。

NC-011 回归（变更 feed 游标、commit 内分页与 gap 语义）：

- **光标模型**：`ChangeCursor` 编码 `(commit_seq, event_index)`；token `<commit_seq>` 表示“该 commit 全部事件之后”（兼容旧 `since`），`<commit_seq>.<event_index>` 表示该事件之后。`ChangeEvent` 在发布时记录稳定的 commit 内 `event_index`（即使 ring 丢弃同 commit 较早事件也保持稳定）。
- **分页**：`GraphStore::change_page(cursor, limit)` 按 `(commit_seq,event_index)` 升序取事件；`next_cursor` 总是指向最后返回事件之后；若最后事件是该 commit 最后一个事件则归一化为边界 `<commit_seq>`，否则保留 commit 内位置；空页 `next_cursor == cursor`。`has_more` 独立于 `count == limit`。`changes_since(since, limit)` 保留为旧内部/兼容视图。
- **gap/重启/溢出**：ring 非空时 `oldest_cursor = before_event(oldest retained)`；请求 cursor 小于该值时 `gap=true`，传入 `oldest_cursor` 可无 gap 恢复。ring 为空且 `commit_seq > 0` 时，cursor 早于最新 commit 边界即 `gap=true`（`oldest_cursor=null`），已处于最新边界则无误报。为让“重启清空”契约与文档一致，WAL 恢复与 `apply_ops` 重放不再向 change ring 发布事件（`ring_cap=0`）；ring 只记录 live commits。
- **API**：`GET /v1/changes` 响应改为 `cursor/next_cursor/count/has_more/gap/oldest_cursor/changes`（`changes[]` 增加 `event_index`）；请求支持 `cursor` 与旧 `since` 别名，二者冲突或非法 token 返回 `400 invalid_argument`；移除 `since`/`next_since` 响应字段。`docs/api.md` 给出完整 cursor/gap 语义与推荐轮询/重同步流程；`docs/architecture.md` 说明 change ring、WAL 重放不复建 feed 与 cursor/gap。
- **测试**：
  - 取消最后一个 `#[ignore]`：`changes_feed_pagination_does_not_drop_commit_siblings` 改为跟随 `next_cursor` 验证同 commit 3 事件完整返回且末尾空页 `next_cursor` 稳定。
  - `nc-core/src/graph/store.rs` 新增 4 个单测：`change_cursor_parses_and_orders`、`change_page_splits_commit_events_without_loss`、`change_page_reports_ring_overflow_gap`、`change_page_reports_gap_after_ring_reset`。
  - `nc-server/tests/http.rs` 新增 `change_feed_paginates_within_commit_and_reports_ring_gap`（小 ring cap 2 的溢出 gap、`oldest_cursor`、边界归一化、legacy `since`、非法/冲突 cursor）与 `change_feed_reports_gap_after_restart`（真实 AppState 重开：ring 空、cursor 0 gap=true、最新边界 gap=false）；更新 `history_and_change_feed`。
  - 前端：`/changes` 改用 `cursor` 表单/链接/URL（兼容 `since` 入口）；展示 `cursor/next_cursor`、`has_more`、`gap` 与 `oldest_cursor`，新增 gap/resync 与 has_more 提示，移除 NC-011 告警与 100000-limit 重试；概览预览改用 `cursor=0&limit=6` 并显示 `next_cursor`/`has_more`/`gap`；`/api` 移除 NC-011 caveat，改为 “Change feed cursor and gaps”；fixtures/mock 支持 commit 内游标与 `has_more`；pages/e2e/smoke 更新（smoke **156/156**、Playwright **44/44**）。

NC-012 回归（DURING/DIFF `tx` 与指标时间边界）：

- **引擎**：`QueryEngine::during_with_tx` / `diff_with_tx` 接收可选信念提交 `tx`；DURING 的版本选择、`intervals_in`、端点存活区间（`entity_present_intervals(..., tx)`）与属性全部按 `tx` 解析，并移除会误用最新信念的 `intersects` 预过滤；DIFF 对 `t1`/`t2` 的 `as_of` 与 `endpoints_present` 使用同一 `tx`。原 `during`/`diff` 保留为 `tx=None` 包装。
- **API**：`DuringParams`/`DiffParams` 增加可选 `tx: u64`；`GET /v1/graph/during` 与 `/v1/graph/diff` 响应回显 `"tx"`（缺省 `null`）。`/v1/relations/{id}/metrics` 明确没有 `tx`；metric overlay/predicate/weight 始终聚合窗口内当前已存储样本（latest-wins，无提交维度）。
- **测试**：`nc-core/tests/engine.rs` 新增 `during_and_diff_follow_the_belief_tx`（提交 1 建图、提交 2 变更、提交 3 删除；验 tx=0/1/2/3 下 DURING 属性/区间/端点有效区间与 DIFF 增删改）；`nc-server/tests/http.rs` 新增 `during_and_diff_accept_tx_and_report_the_belief`（5 个提交、tx 0–5 与 latest、响应 tx 回显）与 `tx_filters_topology_but_metric_values_stay_latest_wins`（提交 2 后采样 10@1000，提交 3 更新拓扑后采样 100@1500；tx=2 的 AS OF overlay 仍为 avg 55；TRAVERSE/PATH 在 tx=2 下用旧拓扑 + 最新指标 55；tx=1 看不到边；指标端点无 tx 字段）。
- **前端**：`DuringQuery`/`DiffQuery` 与 `DuringResponse`/`DiffResponse` 增加 `tx`；`/graph` 的 AS OF/DURING/DIFF 表单均有 `Belief (tx)`，DIFF 同时把它传给 `/v1/graph/diff` 及前后两个 AS OF 快照；响应显示 `tx N`/`latest belief`，tab/reverse/AS OF window-end/表格 action 链接保留 tx。`/metrics`、`/api`（“Topology tx and metric time”）、`/graph` 提示明确指标仅有效时间/latest-wins、无事务时间；`/api` 移除旧 `tx` 缺口说明。fixtures 的 during/diff 增加 `"tx": null`，mock 回显 `tx`；routes/pages/e2e/smoke 更新（smoke **172/172**、Playwright **44/44**）。另为 graph 边增加 18px 透明命中区，修复 hint 变长后 Playwright 点击 SVG 边中心被 SVG 根元素截获的问题。
- **文档**：`docs/api.md` 增加 “Time semantics: topology tx vs metric valid time”，DURING/DIFF 表与响应示例加入 `tx`，metrics 端点与 TRAVERSE/PATH 说明 `tx` 仅拓扑；`docs/architecture.md` 增加 metric time boundary、DURING/DIFF tx 与不变式 14；`README.md`/`README.zh-CN.md` 将 “Every answer is bitemporal” 改为精确的“拓扑双时态、指标仅有效时间”表述。

NC-013 回归（查询结果契约：存在性、limit/truncated、确定性排序与分页）：

- **引擎**：`as_of` / `during` 收集后按节点 id、边 id 升序排序，`limit` 改为对“节点后接边”的合并行流统一截断（节点优先；节点被截断时不返回任何边）；`diff` 节点/边 delta 按 id 排序；`traverse` 按 `(rel_id, rel_type)` 排序邻接，去重 starts 并保留请求顺序，多发现一行来判断精确 `truncated`（exact-fit 不再误报），唯一 starts 数超过 `max_nodes` 返回明确错误；`path` 邻接同样确定排序，源/终点不存在时不再返回 `found=true`（含 `src == dst`）。
- **API**：AS OF/DURING/DIFF/TRAVERSE/HISTORY 支持 offset 游标分页：请求 `cursor`（非负整数字符串，`offset` 为数值别名，冲突/非法 400），响应新增 `cursor/next_cursor/offset/next_offset/limit/total/count/has_more/truncated`；AS OF/DURING/DIFF 增加 `total_nodes/total_edges`，DIFF `summary` 始终为完整计数；TRAVERSE `limit` 为每页 visited nodes（初始 starts 计入且不得超过 limit，`start_count` 回显唯一 seed 数），`edges` 仅为当前页非 start 节点的 `via` 边；HISTORY `version_count` 为完整匹配数、versions 为分页；`limit` 保持 `state.limit()` 的 1..=100000 clamp 并在文档/测试写明（0→1，>100000→100000）；路径仍为单条确定路线不分页。
- **存在性**：TRAVERSE starts 与 PATH `src`/`dst` 必须存在于请求的 `at`/`tx`；未知或该时刻不在场的实体返回 `404 not_found`（`entity ... is not present at the requested time`）；selector 支持 `id` 或 `kind+key`，混用不一致/部分字段 400；如此修复 `at=-5` / K12 的幽灵 start、`src==dst` 不存在却 `found=true`、by-id 绕过存在性检查。`frontend/scripts/seed-canonical.py` 同步改为断言旧“dead start/dead path”场景返回 404，并新增 as-of 分页断言。
- **测试**：`nc-core/tests/engine.rs` 新增 `query_limits_are_sorted_combined_and_exact_fit`（合并 limit、exact-fit、遍历截断/start 超限、path 缺失端点）；`nc-server/tests/http.rs` 新增 `graph_queries_sort_deterministically_and_paginate_without_dangling_edges`（AS OF/DURING/DIFF 排序、合并 limit、跨三页无重、无悬空边、exact-fit、offset/cursor 别名/冲突、越界空页、limit clamp）、`traverse_enforces_existence_starts_limit_and_stable_pagination`（404/400 存在性、BFS 顺序、分页、starts 超限、重复 start 去重、path 确定性 tie-break）与 `history_paginates_versions_and_keeps_valid_time_order`（版本分页/alias/越界/exact-fit）。
- **前端**：models 新增共享 `PageMeta`（cursor/next_cursor/offset/limit/total/count/has_more）与各响应分页字段；`/graph` 三分支与 `/traverse`、`/history` 增加 pager（First/Previous/Next、`rows/versions/nodes X–Y of total`），分页 URL 保留 tx/window/filters/limit，表单提交重置游标；移除 “truncated 假阳性”告警/`raise limit` 规避；TRAVERSE 新增 nodes-per-page 与 starts 限制说明，HISTORY 新增 limit 字段；PATH 空态文案改为“端点在该时刻存在但无路线”，不存在端点展示统一 404 面板。mock 支持 cursor/offset/limit 分页，fixtures 按 id 排序并补齐分页元数据；`/api` 新增 “Query pagination and ordering”。routes 新增图分页/错误状态测试，pages 新增 traverse/history 分页测试，e2e 新增图/遍历/历史分页并移除旧假阳性断言（smoke **209/209**、Playwright **47/47**）。
- **文档**：`docs/api.md` 新增 “Pagination and ordering” 章节与各端点 cursor/limit/排序/存在性说明；`docs/architecture.md` 新增 §4.1 确定性分页/存在性契约与不变式 15/16；README 等同步（见 NC-014 文档项）。

NC-014 回归（HTTP 错误信封与请求校验统一）：

- **统一提取器**：新增 `crates/nc-server/src/api/extract.rs` 的 `ApiJson/ApiQuery/ApiPath`，将 Axum 拒绝映射为 `{error:{code,message}}`：JSON 语法错误 400 `invalid_argument`；查询/路径参数缺失或类型错误 400 `invalid_argument`；JSON 形状/类型错误 422 `invalid_body`；缺/错 `Content-Type` 415 `unsupported_media_type`；超过 `max_body_bytes` 413 `payload_too_large`。`ApiError` 增加对应构造；`router()` 使用 `method_not_allowed_fallback` 为错误方法返回 405 `method_not_allowed`（保留 `Allow` 头，OPTIONS 同样 JSON 405）。未知路由保持 404 `route_not_found` envelope。
- **校验补齐**：`as_of?metrics=true` 必须同时提供 `from`/`to` 且 `from<to`；`from`/`to` 必须成对提供，任何提供的窗口都校验非空；history `from<to`；metrics 负 `step` 与空 name 400；traverse/path 非法 direction/agg/op/weight、空 metric name、window 边界、start/dst 存在性均显式 4xx；改进枚举错误信息。未知查询参数与未知 JSON 字段按前向兼容策略**忽略**（文档/测试明确），已知字段类型错误按上述 422/400 规则处理。
- **测试**：`nc-server/tests/http.rs` 新增 `extractor_and_method_failures_use_json_envelopes`（malformed JSON 400、错类型/缺字段 422、缺/错 content-type 415、缺 query 400、非法 path 参数 400、POST/DELETE/OPTIONS 405 + Allow、未知路由 404、未知字段忽略、`application/json; charset=utf-8`、小 body cap 413）与 `request_validation_covers_windows_steps_and_enums`（as-of overlay 窗口、history 窗口、负 step、空 name、traverse/path 枚举/窗口/metric/limit/max_depth 类型与未知字段忽略）。
- **前端**：统一错误面板为 405/413/415/422 增加明确标题（方法不允许/body 过大/内容类型不支持/请求体被拒）并镜像状态与 `code`；新增 routes 测试覆盖四类状态面板与 Retry；`/api` 新增 “Errors and validation” 设计说明、更新 No CORS/OPTIONS 与 Metric windows 说明，移除旧双格式 caveat 表述；smoke/e2e 直接对真实 backend 断言 malformed JSON、错形状、缺 content-type、缺 query、非法 path、405、overlay 缺窗口、倒置 history 窗口的 JSON 信封。
- **文档**：`docs/api.md` Errors 节重写错误码表（400/404/405/413/415/422/500/503）、校验规则与未知字段策略；architecture 加 §4.1/不变式 16；README/zh、frontend README、frontend/docs/testing 与 `/api` 同步。

NC-015 回归（性能基准与规模测试基座，新增文件不改变现有测试语义）：

- **基准基座**：新增 `crates/nc-core/examples/bench.rs` 自定义 release benchmark（无新增依赖）：确定性夹具生成、35 项测量、116 条 sanity 断言、15 个 FNV-1a 校验和、RSS 采样与 JSON 报告；`scripts/bench.sh` 一键构建运行，`--profile smoke|full`、`--out`、`--keep-dir`（保留可供真实 server/console 打开的数据目录），自动记录 rustc/cargo/CPU/OS/git。覆盖图批量写入与版本 churn、WAL 回放（checkpoint 前 reopen）、snapshot capture/encode/decode/save/load、AS OF（普通/metrics overlay）、DURING、DIFF、TRAVERSE（普通/metric）、PATH（hops/metric）、metrics ingest/flush/range/aggregate/downsample、GC、checkpoint、identity/index 查找。
- **规模与基线**：`docs/performance-baseline.json` 为真实 full 运行（2026-12-18T14:43:34Z，Apple M4 release）：10,050 实体 / 100,000 关系 / 218,050 版本 / 31 commits / 9,000 series / 90,000 points；AS OF 106–134 ms、DURING 104 ms、DIFF 205 ms、TRAVERSE 3.4/12.4 ms（普通/metric）、PATH 18.5/23.4 ms（hops/metric）、200 边 engine overlay 611.6 ms、WAL replay 112.4 ms、checkpoint+reopen 81.4/36.8 ms、RSS 采样峰值 579.8 MiB。`docs/performance.md` 记录环境、命令、profile、最差路径（adjacency 全 key 扫描、interner 线性扫描、per-edge `series_of`/aggregate）、NC-016 量化阈值和风险。
- **console 规模验收**：用 `--keep-dir` 的 10k 实体数据目录 + release backend（`--no-workers`、`NC_RETENTION_DAYS=0`）+ debug console 实测 `/`、`/graph`、`/graph` overlay、diff、`/traverse`、`/path`、`/metrics` 均 HTTP 200 且无超时；最慢为全量 overlay 页面 9.3 s（HTTP handler 先以 `usize::MAX` 取完整结果再分页，导致对 100,000 边而非返回的 200 边做 overlay）——记录为 NC-016/NC-021 量化目标。`scripts/bench.sh --profile smoke` 通过 116/116（约 0.4 s），full 约 2.4 s；fmt/clippy 对 baseline 文件通过。

NC-017 回归（CLI/配置一致性）：

- **严格配置解析**：`ServerConfig::from_lookup` 纯函数解析、`from_env`/`try_from_env` 返回 `Result`；合法/越界/非数字/非布尔不再静默回落或 clamp，非法 `NC_*` 退出码 2 并指明变量与范围；`NC_WAL_SYNC` 仅 `always|deferred`；布尔统一 `true/false|1/0|yes/no|on/off`。补全所有 `ServerConfig` 字段 env（`NC_COMPRESS_METRICS`、`NC_CHANGE_RING`、`NC_WORKER_CONCURRENCY`、`NC_MAX_BODY_BYTES`、`NC_DEFAULT_LIMIT`、`NC_CATALOG_PERSIST_SECS`、`NC_RETENTION_SECS`、`NC_LEASE_MS` 等，范围见 README 表）；`NC_LOG` 非法时 stderr 警告并回退 `info`。
- **CLI**：`--data-dir`/`--bind`/`--anchor-stride`/`--sync-wal`/`--no-workers` 改为全局 option；`resolve_config` 实现 flag > env > default 并单元测试（`NC_ANCHOR_STRIDE=16 serve` 实测 `/v1/stats.config.anchor_stride=16`，`--anchor-stride 32` 覆盖 env）；`info` 默认只读（不创建目录/SQLite/job、不取锁，输出 config + data_dir 状态 + read_only），`info --create` 显式打开并输出 stats；`demo` 默认拒绝非空目录、`--force` 显式追加（非幂等）、`--windows` 1..=1000（默认 20）；日志改 stderr 以保持 `info` JSON/demo transcript stdout 干净。
- **测试**：config 12 个单测、main 13 个单测、`crates/nc-server/tests/cli.rs` 12 个二进制集成测试（info 无副作用/现有目录保持不变、env 生效/覆盖、非法 env、demo 非空拒绝与 --force、windows 0/1001 拒绝）；`cargo test -p nc-server` 78、workspace 默认 187、all-features 260。
- **文档**：README/README.zh 配置表补全（含范围）、全局 flag、`info`/`info --create`、`demo` fresh/`--force`/`--windows`、demo transcript 新统计；`frontend/README.md` 加 CLI 副作用说明；被审计的 frontend 脚本无需改动（`NC_RETENTION_DAYS=0`/`--no-workers`/`--data-dir`/`--bind` 仍有效）。

NC-018 回归（统计、OpenAPI schema 与 API 文档细节）：

- **anchors 修正**：`VersionBody::is_full_snapshot()`/`is_patch()`，`VersionChain::anchor_count()` 只计 Anchor（Absent 仍是重建边界）、`delta_count()` 只计 Patch、新增 `absent_count()`；`/v1/stats.graph` 新增 `full_snapshots`（=anchors）、`delta_versions`、`absent_markers`，`anchor_ratio = anchors/versions`，三者与 versions 守恒并在 snapshot/reopen 后保持。canonical 20 版本实测 `{anchors:14, full_snapshots:14, delta_versions:2, absent_markers:4, anchor_ratio:0.7}`；demo transcript 同步 `33 versions (13 anchors = 39% full snapshots, 17 delta versions, 3 absent markers)`。
- **OpenAPI**：新增 `crates/nc-server/src/api/schema.rs`，请求 DTO 在 `dto.rs` derive `ToSchema`/`Serialize`；17 个 operation 的 200 响应全部改为 typed `$ref`（AsOfResponse/DuringResponse/DiffResponse/TraverseResponse/PathResponse/HistoryResponse/RelationMetricsResponse/ChangesResponse/StatsResponse/CapabilitiesResponse/HealthResponse/JobsResponse/JobDetailResponse/JobRunResponse/EntitiesResponse/RelationsResponse/MetricsResponse 等），非 200 响应全部 `$ref` 共享 `ErrorEnvelope`（required/error.code/message）；补必填字段、分页字段、`TimeSpec` oneOf integer|string、枚举 Direction/Aggregation/CompareOp/PathWeight/EntityOp/Resolution/ChangeKind；请求体 `$ref` EntitiesRequest/RelationsRequest/MetricsRequest/TraverseRequest/PathRequest；`/v1/relations/{id}/metrics` 统一 `{id}`；Swagger Try it out 保留。测试断言 components/required/enum/$ref，而非仅 paths 存在。
- **history/capabilities**：history 默认 `to` 从 `now+1` 改为 `now`，默认窗口 `[now-1h, now)`；capabilities 的 `read_endpoints` 追加 jobs（共 12），新增 `job_endpoints`(3) 与 `docs_endpoints`(3) 并加覆盖全部 17 JSON 操作的 note（write+read+job 覆盖 16，capabilities 自身在 docs list）；测试断言列表与并集。
- **前端**：`GraphStats` 增加 full_snapshots/delta_versions/absent_markers，概览改为 `14 anchors · 70.0% full snapshots · 4 absent markers`；`Capabilities` 增加 job_endpoints/docs_endpoints，`/api` 渲染四组 endpoint 并删除 “read list omits jobs”“lacks component schemas” 旧 caveat，更新 OpenAPI/ErrorEnvelope 说明；fixtures（stats/capabilities）与 pages/routes 断言同步，smoke 214/214、e2e 47/47（31.3 s）；截图已重新生成并人工审阅（home、api 等）。
- **文档**：`docs/api.md` 增加 OpenAPI 文档节、改正 anchors/stats 示例与守恒说明、capabilities 完整示例/覆盖关系、history 默认窗口、relation metrics `{id}`；architecture 不变式 17–19；inventory 顶部 post-audit 注记与旧数字标注；README/zh、frontend README/testing 同步。

NC-016 回归（邻接/identity/series 索引、decoded cache 与按页 metric overlay）：

- **图索引**：`GraphInner` 保留 `out_adj`/`in_adj`，新增 `out_adj_by_node`/`in_adj_by_node: HashMap<u64, Vec<u32>>`（node→sorted rel_type）；`add_relation_adjacency`/`remove_relation_adjacency` 在关系插入、commit rollback 与 snapshot `into_inner` 重建时维护。engine `adjacency()`（TRAVERSE/PATH）、`GraphStore::adjacency`、`incident_relations` 只遍历该 node 的 bucket；公开 `adjacency` 现按 `(relation_id, rel_type)` 确定排序并保留 Both self-loop 重复；Out 不再触碰 in 索引。
- **identity**：`Interner::id_of` 用 name→id map（≤8 symbols 走有界线性快路径，其余 hash O(1)）替代 `iter().find`；`entity_id`/`relation_id`/`rel_type_ids`/`entity_exists`/`resolve_entities`/`resolve_relations` 及 as_of/traverse/path 的 kind/rel 过滤全部使用；`entity_lookup` 改为嵌套 `kind→key→id`，查询借用 `&str` 不再每次分配 key。未知名称不 intern、结果同旧逻辑。
- **liveness**：新增 `chain_exists_at`（与 `as_of(...).is_some()` 同版本/commit/effective-end/absence 语义，但不 clone/replay props；网格测试对比），TRAVERSE/PATH 与 `endpoints_present` 使用；`QueryEngine::metric_snapshot` 改为 pub 供 HTTP 分页后调用。
- **指标索引/缓存**：`MetricInner.by_owner` 使 `series_of` O(owner degree)；`find_series` 用 `Interner::id_of`。`MetricStore.decoded` 缓存 `segment::read_all`（`Arc<HashMap<series, Vec<Point>>>`），上限 32 segments / 1,000,000 decoded points，FIFO 淘汰，超大单 segment 不保留；`range` 走缓存并保持窗口/优先级/重复 ts latest-wins/错误行为；GC、`commit_flush`、`register_segment`、`restore_validated` 在 inner→decoded 锁序下失效/清缓存；decode/IO 错误不缓存。`SegmentMeta`/文件格式与 catalog 未变。
- **HTTP 按页 overlay**：`GET /v1/graph/as-of?metrics=true` 仍取完整排序结果以给出精确 `total/has_more`，但只在 `page_rows` 后对当前页 edges 调 `metric_snapshot`（不再对全图 100,000 边算 overlay）；响应字段/排序/分页不变。新增 HTTP 测试覆盖 limit=3 节点截断、limit=4 跨节点/边、cursor 页、exact-fit 与逐页 metrics 与全页一致。
- **实测（full，3-run 中位数；回报见 `docs/performance.md` §NC-016 与 `docs/performance-nc016.json`，116/116 校验、15 checksums 与基线一致）**：adjacency 4.19→0.13 ms（32×）；traverse_plain 3.23→0.87 ms、traverse_metric 12.23→0.06；path_hops 17.74→4.84、path_metric 23.52→0.14；engine overlay 613→11.8 ms、series_of 1.82→0.11、range 97.6→0.17、aggregate 97.2→0.07、downsample 9.7→0.01；as_of_plain 102→40 ms、diff198→45、during102.7→107.2（≤115）；HTTP as_of metrics limit10250 9.064→0.066 s；console overlay 9.31→0.394 s；RSS 采样峰值 582→535 MiB，server RSS 138.7 MiB。未达/边界：`reopen.after_checkpoint` 37.4→44.3 ms（目标≤44，差0.3ms，索引重建约+7ms，仍在1.2×内）；identity 微查（entity_id 0.92→1.03ms/10k，因计时循环构造 key；relation/find_series 略增几 ns）；`metrics.gc` 0.82→1.64ms（缓存失效，绝对值小）。
- **测试**：16 个新回归（graph store 3、snapshot 1、engine unit 2、engine integration 2、metrics store 7、HTTP 1）；默认 **203 passed / 0 ignored**，`--all-features` **276 passed / 0 ignored**；clippy/fmt 通过。前端无代码改动，回归 `cargo test` 80、smoke 214/214、e2e 47/47（30.6 s）；截图未变（e2e 生成后回退）。
- **文档**：`docs/performance.md` 新增 NC-016 结果/阈值对照/console 复验/边界记录；`docs/architecture.md` §2.3/§3.4/不变式 20–22；`docs/remediation-tasks.md` NC-016 完成记录；README/zh、frontend docs、inventory post-audit 同步；`docs/performance-baseline.json` 保留为 NC-015 对比基线。

NC-019 回归（CI、双工具链、rustdoc、前端 clippy 与 fixture 门禁）：

- **CI**：新增 `.github/workflows/ci.yml`（push main/PR/workflow_dispatch，只读权限、concurrency、timeout）：
  `backend` matrix 1.88.0 MSRV 与 1.99.1（两者 `cargo test --workspace --locked` + `--all-features --locked`；1.99.1 另跑 fmt、`clippy --workspace --all-targets --all-features --locked -- -D warnings`、`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`）；`frontend`（Rust1.99.1/Node24/Python3.12：fmt、`cargo clippy --all-targets --locked -- -D warnings`、`cargo test --locked`、bundle、release backend、`smoke.sh` 214）；`benchmark-smoke`（bench smoke 116）；`links`（`python3 scripts/check-links.py`）；`summary` 汇总必需门禁。workflow 由 actionlint 1.7.12 + shellcheck 0.10.0 静态校验通过（无 GitHub runner 实跑）。`.github/workflows/e2e.yml`（每周日 04:00 UTC + workflow_dispatch）：Node24、Chrome guard、`npm ci`、release backend、bundle、47 Playwright、失败上传 test-results/stack logs；Playwright 非逐 PR 门禁（PR 由 Rust 测试 + frontend smoke 覆盖）。另新增 PR 模板、bug/feature issue forms、`CONTRIBUTING.md`（双工具链/命令/门禁/提交规范/fixture 流程）。
- **MSRV 决策**：实测 Rust 1.82.0 无法解析当前 `Cargo.lock`（`block-buffer 0.12.1` 的 edition2024；icu 2.4/sha2 0.11/zopfli 等要求最高 **1.88**）；1.82 声称不成立。已将根 `Cargo.toml` `rust-version` 上调为 **1.88**（并补 `authors=["NetChronicle contributors"]`、repository 修正为实际远端 `https://github.com/zhuyanxi/NetChronicle`，crates/frontend 继承/补齐）；Rust1.88.0 安装后 `cargo +1.88.0 test --workspace --locked`（203）与 `--all-features --locked`（276）通过；1.99.1 同样通过。不设根 `rust-toolchain.toml`（前端1.99.1/Node24 单独 job）。CI matrix 固定 1.88.0/1.99.1。
- **rustdoc/clippy**：`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` 清零 4 个警告（`GraphStore`/`MetricStore` 链接、`Self::claim`、`VersionBody::is_anchor`）；修复后通过。前端 `cargo clippy --all-targets --locked -- -D warnings` 从 27 lib + 4 test-target lint 清零（collapsible_if、needless_borrow、redundant_closure、large_enum_variant→Box、type 别名、too_many_arguments→参数结构体、sort_by_key 等；未加 `#[allow]`、未删测试），`cargo test --locked` 仍 **80 passed**。
- **License/metadata**：审计发现根 `LICENSE` 文本实际是 MIT（Copyright 2026 zhuyanxi），与全部 manifests/README/website 声明的 Apache-2.0 不一致；已统一：以标准 Apache-2.0 全文替换 LICENSE（Copyright 2026 zhuyanxi），新增 NOTICE，metadata/README/website 保持 Apache-2.0。**项目所有者已于 2026-12-19 确认采用 Apache-2.0。**
- **fixture 门禁**：新增 [frontend/docs/fixture-refresh.md](../frontend/docs/fixture-refresh.md)（何时刷新、从 canonical seed 捕获、端点→fixture 映射、必跑命令、diff 审阅、CI 覆盖与已知缺口）；PR 模板填 fixture/contract 勾选；CI frontend job 的 `cargo test`（含 `fixture_sanity_check_matches_the_canonical_scenario`）与 214 smoke 共同防漂移；`scripts/check-links.py` 扫描 README/docs/frontend docs/examples/website 的相对链接、HTML 资源、website JS 文档/示例路径与 hash id（当前 169 targets OK）。
- **验证**：后端 203/276（1.88.0 与 1.99.1），前端80、smoke214、e2e47（25.4 s）、benchmark smoke116/116 均通过；README/zh 计数与工具链更新；`RUSTDOCFLAGS=-D warnings` doc 通过；`cargo fmt --check`、clippy 通过。

NC-020 回归（website 定位、console 入口与 examples smoke）：

- **website**：新增 `website/README.md`（纯静态文档/解释站：不调用 API，canvas/时间轴是硬编码演示帧；完整交互 UI 是 frontend Topcoat console；从仓库根 `python3 -m http.server 8000` → `http://127.0.0.1:8000/website/`；hash 路由表/文件表/更新说明/限制）。`website/app.js` 中英文文案更新：hero/start 明确静态站和 console 的关系，新增 console CTA、`CONSOLE` 文档组与 `#docs/console`（→ `../frontend/README.md`）、console quick-start（`cd frontend && ./scripts/dev.sh`）、`#examples/smoke-sh`、footer Console guide、Markdown 图片渲染；`index.html` favicon + `favicon.svg` + CSS；修复浏览器 `/favicon.ico` 404 后，Playwright 实测 24 项（home、9 个 docs 路由、4 个 examples 路由、zh、CTA、图片、375px、无 console/page error/失败请求）全通过。
- **examples smoke**：重写 `examples/smoke.ps1`（`-Base`/`-TimeoutSeconds 30`、health 就绪等待、fresh 数据检查、整套 ingest/AS OF/DURING/DIFF/TRAVERSE（metric≥130 与非过滤对比）/PATH/stats 断言、失败 exit1）；新增等价 `examples/smoke.sh`（bash + Python3 stdlib，`BASE_URL`/`TIMEOUT_SECONDS`，同 58 assertions，可执行）。实测两脚本都 **58/58 PASS**（fresh release server、`NC_RETENTION_DAYS=0`、`--no-workers`；pwsh7.7.1 通过 portable 安装实跑）：`rps avg >=130` 从 api-7d9 只剩 edge2（133.0）→ nodes[1,4]/edges[2]/examined2；无过滤 nodes[1,3,4]/edges[1,2]；PATH found/hops1/nodes[1,3]/edges[1]；stats 4/4/8/commit2/series16（16 = 4×4 metrics，修正了任务描述中的 series=4）。也验证了非 fresh 目录与不可达 health 的 exit1/超时路径。
- **文档/链接**：`examples/README.md` 重写（用法、阈值计算、58 assertions 对照表、记录运行、smoke 层分工：examples 58 vs console smoke 214 vs e2e47 vs canonical seed）；README/zh 新增 Website/examples/smoke 分层与开发/CI 章节、项目布局/计数/工具链；frontend README 增 website/examples/fixture 链接与 CI 说明；docs/api 引到 examples smoke；`scripts/check-links.py` 169 targets OK。console 业务代码未因 NC-020 改动；frontend smoke/e2e 回归通过。
- **验证**：首页/文档/示例网站浏览器验证 24 项；`examples/smoke.sh`/`smoke.ps1` 58/58；`bash -n examples/smoke.sh`、`node --check website/app.js`、PS parser、`python3 scripts/check-links.py`、`git diff --check` 通过；前端 80/214/47（25.4 s，NC-019 重跑）。

NC-021 回归（可选鉴权/CORS/限流/超时、liveness/readiness、访问日志与 Prometheus、console 安全联动）：

- **配置**（`ServerConfig` 严格解析，env 新增）：`NC_API_TOKEN`（默认无；仅 env；长度≤4096、无空白/控制符；错误/日志/info 只显示 `<redacted>` 或 auth_enabled）、`NC_CORS_ORIGINS`（默认空；`*` 或规范化 origin 列表）、`NC_REQUEST_TIMEOUT_MS`（30000；0 关闭）、`NC_RATE_LIMIT_RPS`（0 关闭）、`NC_RATE_LIMIT_BURST`（0→按 rps）、`NC_MAX_IN_FLIGHT`（0 关闭）。`info` 配置 JSON 新增 `auth_enabled`（不输出 token）、`cors_origins` 与四个数值字段；CLI 测试 16→22 键并断言无 token 泄漏。
- **HTTP 中间件**（`guard.rs` + `observe.rs`，单层外层）：`x-request-id`（32 hex）→ CORS（允许 origin 加 ACAO/Vary；预检 204 在 auth/限流前；未列入 origin 403 `cors_origin_denied`；关闭时无 CORS 头/原有 OPTIONS 405）→ 每对端 IP 令牌桶 429（`Retry-After`、`X-RateLimit-*`；健康探针豁免）→ 并发 semaphore 503 `overloaded`（`Retry-After: 1`；健康探针豁免）→ Bearer 认证（缺 401 `unauthorized` / 错 401 `invalid_token` + `WWW-Authenticate`；保护所有 `/v1/*` 除了 3 个健康探针 + `/metrics`；常量时间比较；`/swagger*`、`/api-doc/openapi.json` 公开）→ 超时 408 `request_timeout`。所有响应（含错误）带 `x-request-id` + `x-content-type-options: nosniff`；结构化 `http request` 访问日志含 request_id/method/path/route/status/duration_ms/peer，不记录 header/token；`route` 用 MatchedPath 模板避免高基数。`serve` 用 `into_make_service_with_connect_info` 以取得真实 peer IP。
- **健康/就绪**：`GET /v1/health/live`（200，轻量、不读存储、shutting_down 可见）；`GET /v1/health/ready`（完整 health payload，`status=ready|not_ready`；就绪 200，否则 **503**——这是唯一非 ErrorEnvelope 的非 2xx）；`GET /v1/health` 保留旧字段并新增 `live/ready/storage_ok/shutting_down/storage/security/limits/checks`（始终 200，`status` 仅全绿且未关机时 `ok`）。健康探针 public 且免限流/并发（仍走请求超时）。`nc-core::Database::storage_check()` 实际读快照（magic/length/CRC+decode）、扫描 WAL（torn tail/坏帧）、核对每个 metric segment 文件存在；`nc-meta::MetaStore::integrity_ok()` 升级为 `PRAGMA quick_check(1)`+`SELECT 1`。测试覆盖：健康就绪、损坏 snapshot / 坏 WAL / 缺失 segment 使 ready=false 且 `/v1/health` degraded、shutdown 后 `/live` 200 + ready false、metric 启动对账 degraded 保持兼容。
- **可观测性**：`GET /metrics`（Prometheus text，非 JSON、不在 OpenAPI/19 JSON 操作内；有 token 时同样受保护、不豁免限流）输出 build_info/uptime/in_flight、`netchronicle_http_requests_total{method,route,status}`、`netchronicle_http_request_duration_seconds` summary、`netchronicle_query_duration_seconds`（8 条 query/read 路由预注册 0）、`netchronicle_job_runs_total{job,status}` + `netchronicle_job_duration_seconds`（worker 与 no-workers 同步路径均记录；四个 job 预注册 succeeded/failed）、graph/metric storage gauges 与 `netchronicle_metrics_recovery_healthy`；HELP/TYPE/label 转义/确定性排序通过基础 Prometheus 解析测试；请求在响应后计数（本次 scrape 不计入本次）。
- **OpenAPI/能力**：新增 `/v1/health/live`、`/v1/health/ready` 与 schemas（`LivenessResponse`、`StorageHealth`、`SecurityHealth`、`LimitsHealth`、`HealthChecks`）；JSON 操作 **17→19**，capabilities read_endpoints 12→14（加 live/ready）并新增健康/鉴权/CORS/metrics notes；OpenAPI 测试特殊处理 ready 的 503 HealthResponse；全仓库 "17 endpoints" 文案/fixture/e2e/smoke 更新为 19。
- **前端 BFF**：`ApiClient` 读 `NC_API_TOKEN` 并仅服务端附带 `Authorization: Bearer`（Debug 脱敏；HTML/日志/URL 无 token）；`NC_API_CONNECT_TIMEOUT_MS`(3000)/`NC_API_TIMEOUT_MS`(15000)/`NC_JOB_WAIT_MS`(5000)，非法值 stderr 警告并回退；`ApiError` 增 `retry_after`/`request_id`，解析秒数与 HTTP-date；`error_status`：传输超时→504、连接失败→502、后端 401/403/408/429/503 镜像；错误面板标题/提示覆盖 401/403/408/429/503 + `Retry-After` 秒数 + `x-request-id`，`load_health` 不再把 401/429/503 显示成 unreachable；新增 `NC_CONSOLE_ALLOWED_ORIGINS` + 同 Host 校验的 **CSRF 守卫**（POST/PUT/PATCH/DELETE：Origin authority 必须等于 Host 或 allow-list；`Sec-Fetch-Site: cross-site` 一律 403 HTML，不改状态/不 302；无 Origin 的 curl/测试保持可用）、主题 cookie HttpOnly+SameSite=Lax、非回环 HOST 启动告警。概览增加 Liveness/Readiness/Storage check/Shutting down/存储摘要；`/api` 由 live health 动态渲染认证/CORS/limits（默认与 auth/CORS 模式均测，token 不出现在 HTML），19 行 endpoint + `/metrics`/新错误码/重试说明；fixtures 的 health/capabilities/stats 按 NC-021 seeded backend 刷新（stats 改为 fresh-seed 的 segments 0/buffered 372/WAL 1890）。
- **脚本/测试**：`stack.sh` 传递 token/timeouts（**不写 token 到 env.sh**，仅 `NC_AUTH_ENABLED` 标志；就绪轮询改 `/v1/health/ready`）；`seed-canonical.py` 有 token 时附带 Bearer；`smoke_check.py` 注入 token 并新增 auth 模式检查（匿名后端 401/`WWW-Authenticate`、`/metrics` 401/200、健康探针公开）；Playwright config 在 token 模式下加 extraHTTPHeaders。后端新增 **+45** 测试（config 4、guard 9、observe 6、main 3、CLI 1、HTTP 15、nc-core db 6、nc-meta 1）→ 默认 **248** / all-features **321**；前端 80→**103**（42 unit + 26 routes + 35 pages）。smoke 默认 **253/253**，`NC_API_TOKEN` **260/260**；e2e 默认 **48 passed / 1 auth-only skipped（49 tests，25.7 s）**，auth 模式 01–04 specs **47/47（16.3 s）**；14 张截图按默认模式重生成并审阅（api/home 等 NC-021 区域；00-screenshots 未在 auth 模式重跑）。
- **验证**：`cargo +1.99.1 test --workspace --locked` 248 / `--all-features --locked` 321，1.88.0 同（248/321）；fmt/clippy（all-targets all-features `-D warnings`）/rustdoc `-D warnings` 通过；frontend fmt/clippy/test（103）通过；default + auth smoke、default + auth e2e、`scripts/check-links.py`（179 targets）、`git diff --check` 通过。一次 1.88 all-features 全量运行遇到 `server_no_workers_manual_run_reports_terminal_result` connection reset（重跑与 5 次 crash_recovery-target 均通过；疑为既有的 free-port 竞态，非 NC-021 handler 引入）。GitHub Actions 仍未真实 runner 执行。
- **设计边界/已知限制**：单静态 token（无 RBAC/轮换/多租户）；限流按 socket peer IP（不读取 X-Forwarded-For；经代理时所有客户端共享 peer）；限流/指标为进程内，重启清零；408 不取消已进入 `spawn_blocking` 的写（可能写成功）；readiness 每次读快照/WAL 并检查 segment 文件（大库应按 10s 级周期探测）；CORS 无 credentials；console 无登录，暴露非回环需反向代理认证/TLS；无 CORS-enabled real-stack smoke（由 backend 测试 + frontend mock 覆盖）。运维/安全/备份恢复/升级细节见 `docs/operations.md`。

NC-022 回归（文档一致性、发布说明与最终 gate；含 Prometheus 路由标签、capabilities note 与 test-harness 小修）：

- **契约/代码小修**：`/v1/relations/{rel_id}/metrics` 路由模板改为 `/v1/relations/{id}/metrics`（与 OpenAPI/docs/`QUERY_ROUTES` 一致；HTTP metrics 测试新增断言，验证 `netchronicle_query_duration_seconds_count{route="/v1/relations/{id}/metrics"}` 递增）；capabilities note 改为“枚举除本端点自身外的全部 JSON 操作”；`frontend/e2e/package.json` 的失效脚本路径修正（`tests/00-screenshots.spec.mjs`、`tests/01-shell.spec.mjs`）。另将 5 个启动真实子进程的 `crash_recovery` 测试用 `serialize_server_processes()` 串行化，消除既有 free-port check-then-use 竞态；3 次连续 `crash_recovery` target 与后续 1.99.1/1.88.0 all-features 全量均通过。
- **审计与文档修复**：两路只读审计覆盖 README/zh、api/architecture/operations/performance/testing/remediation、research、CI、website/examples、frontend docs/`/api`/截图/inventory。修复：OpenAPI 文档不再声称 path-level 含 401/403/408/429（说明 middleware 拒绝为跨切面 ErrorEnvelope；Swagger 无 bearer scheme）；`/v1/health/ready` 503 是唯一非 ErrorEnvelope 的 JSON API 响应；readiness 只实时查 snapshot/WAL 与 segment 文件存在（损坏内容在访问时 503/500 或下次启动对账）；30 s 默认超时不再写成“行为不变”；`internal`/`unavailable` 错误映射、`engine/data.lock` 布局、`meta.db` schema version 仅信息性、CORS 无 credentials、health 超时仍生效、auth-only 时匿名 OPTIONS 401、CORS preflight 204/403、429/503 overloaded 才带 Retry-After 等；`docs/research/{00-synthesis,topcoat-core,topcoat-runtime}.md` 加历史设计快照 banner；`docs/frontend-api-inventory.md` 标题/顶部 WARNING/§0/§3.1/§4.2/§7.1 明确标注 2026-12-15 历史审计快照，旧 “defects still live/17 endpoints/no CORS/no data.lock” 均为历史。
- **前端文案/测试**：`/api` 按 auth/CORS 实时模式准确说明 OPTIONS（auth-only 401、无 auth 405、CORS 204/403）；错误说明加入 readiness 503 例外与精准 Retry-After；端点说明为 19 行/17 个 console 消费 + 2 个探针/operator link；`Startup warnings` → `Health warnings`；新增 auth-only 与 CORS-without-auth 断言（同一测试内，不增计数）；README 修正 17/19 端点、CORS 默认行为、错误信封例外、15 张截图（14 changed）、`NC_BACKEND_BIN`、Swagger/`/api` 帮助链接的运营限制；测试仍 **103**。
- **发布文档**：新增 [CHANGELOG.md](../CHANGELOG.md)（v0.2 release candidate：highlights、兼容/升级、env、API 变化、已知限制/Backlog、验证/文档地图）与 [docs/release-checklist.md](release-checklist.md)（P0/P1/P2、后端/前端/性能/文档 gate、截图 15 tracked/14 changed、hosted CI 未观测 caveat、sign-off）；README/zh 顶部 Release status（v0.2 RC / internal preview / 非生产就绪）；`docs/operations.md` 升级步骤链 CHANGELOG；inventory 交叉引用标历史。
- **验证**：demo 输出字节匹配 README/zh（33/13/17/3、15 series、1 segment、300 points）；链接检查通过（250 个相对目标）；`git diff --check` 通过；后端 248/321（1.88.0+1.99.1）、fmt/clippy/rustdoc `-D warnings`；前端 fmt/clippy/103 tests、默认 e2e 重跑（48 passed + 1 auth-only skip，49，约 30 s）并重生成 14 张截图审阅、smoke 253/260、auth 47/47（复跑，约 20 s）；benchmark smoke 116/116。hosted GitHub Actions 未在本环境实跑；tag/版本号 bump 仍待 maintainer。
- **发布定位**：v0.2 release candidate / internal preview（workspace 0.1.0 保持到 tag）；非生产就绪；Backlog 与安全/规模边界见 CHANGELOG。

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

指标 flush / GC 的 hook 语义（与 NC-006/NC-007 协议对应）：

- `metrics.flush.before` 在准备快照前触发；`metrics.flush.before_write` 在 sidecar 写入后、segment 文件写入前触发；`metrics.flush.after` 在 segment 行与内存发布完成、sidecar 清理后触发。前两者失败保留 buffer；`after` 失败时数据已完整持久化。
- `segment.write.before` 在临时文件写入前触发；`segment.write.after` 在 rename + 父目录 fsync 之后触发（此时文件已存在、sidecar 已存在，但 catalog 行尚未写入）；两者失败都保留 buffer 供重试/启动恢复。
- `metrics.gc.remove.before`（unlink 前）与 `metrics.gc.remove.after`（unlink + 内存移除后）都在 GC 串行锁内；`after` 失败时文件/内存已一致，Database 仍会清理目录行。`range` 持读锁读取文件，因此 GC 不会在其读取期间 unlink。
- NC-008 的 worker 心跳/关机测试复用 `metrics.flush.before_write` pause：任务停在 pause 超过短 lease（并通过 worker tick）以验证心跳续租与不重入，另在 pause 期间发送 shutdown 验证“停止 claim → drain 在途 → 不 claim 下一条”；没有新增 failpoint hook。
- `crates/nc-core/tests/support/mod.rs` 的 `MemCatalog` 在 `test-failpoints` 下额外镜像 `meta.save_segment.before`、`meta.save_series.before`、`meta.save_symbols.before`、`meta.delete_segment.before`，供核心 durability 测试模拟 SQLite 故障；`MetaStore` 仍是生产实现。

## 5. 子进程与并发测试 helper

- `crates/nc-server/tests/support/mod.rs`：
  - `AppHarness`：真实 `AppState` + axum router 的进程内测试。
  - `ServerProcess`：启动编译出的 `netchronicle` 二进制，分配空闲回环端口并轮询 `/v1/health`；支持 `kill_hard()`（SIGKILL/强杀）、`terminate_gracefully()`（SIGTERM 并等待退出）、日志捕获与 `Drop` 清理。
  - `http_get` / `http_post_json`：基于 `TcpStream` 的最小 HTTP/1.1 客户端（支持 chunked 响应），不引入额外 crate。
- `crates/nc-core/tests/support/mod.rs`：`MemCatalog`（可跨 reopen 持久化，镜像 meta failpoint，并提供 `forget_series`/`forget_symbols` 以构造目录缺失场景）、事件/指标构造器、`open_db`/`try_open_db`/`open_db_without_catalog`。

子进程日志写入临时目录（`netchronicle-<port>.log`），启动失败时 helper 会把日志附在错误信息中；测试结束由 `TempDir` 清理。

## 6. 修复任务的工作流

1. 从 [remediation-tasks.md](remediation-tasks.md) 选择任务（按编号/依赖顺序）。
2. 先运行其复现用例确认失败原因：`./scripts/run-repro-tests.sh` 或单 target 命令。
3. 实施修复；若接口/语义变更导致复现用例需要调整，保持“同一缺陷、同一验收”的语义。
4. 删除对应 `#[ignore]`，运行 `cargo test --workspace --all-features`，确保常规套件全绿。
5. 更新 `docs/remediation-tasks.md` 中任务状态，并同步 `docs/api.md` / `README.md` 等契约文档。
6. 若新增 hook，更新 4.3 表格与复现矩阵。

## 7. CI、工具链与 fixture 门禁

CI 已由 NC-019 落地（`.github/workflows/ci.yml`、`e2e.yml`；约定见 [CONTRIBUTING.md](../CONTRIBUTING.md)）：

| 触发 / job | 工具链 | 执行内容 |
|---|---|---|
| `ci.yml` push main / PR / workflow_dispatch | — | 只读权限、concurrency cancel、40m timeout；`CI summary` 汇总必需门禁 |
| backend (MSRV, Rust 1.88.0) | 1.88.0 | `cargo test --workspace --locked`；`cargo test --workspace --all-features --locked` |
| backend (current, Rust 1.99.1) | 1.99.1 | 同上两套测试 + `cargo fmt --all -- --check` + `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` + `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` |
| frontend (Rust 1.99.1, Node 24) | 1.99.1 / Node24 / Python3.12 | `cargo fmt --all -- --check`；`cargo clippy --all-targets --locked -- -D warnings`；`cargo test --locked`（103）；locked release backend；`scripts/bundle.sh`；`scripts/smoke.sh`（253） |
| benchmark-smoke | 1.99.1 | locked release example build；`./scripts/bench.sh --profile smoke`（116/116）并上传报告 |
| links | Python3.12 | `python3 scripts/check-links.py`（README/docs/frontend docs/examples/website 相对链接、HTML 资源、website JS 路由/路径） |
| e2e.yml schedule（周日 04:00 UTC）/ workflow_dispatch | 1.99.1 / Node24 / Chrome | `npm ci`；locked metadata；release backend；bundle；54 Playwright（默认 53 通过 + 1 auth-only skip）；失败上传 `frontend/e2e/test-results` 与 stack logs。**不逐 PR 阻塞**（PR 由 Rust 测试 + 253 smoke 覆盖）；本地 `cd frontend && ./scripts/e2e.sh`。 |

工具链结论（与早先“后端 1.82”不同，已记录证据）：

- 实测 Rust **1.82.0** 无法解析当前 `Cargo.lock`（`block-buffer 0.12.1` 需 edition2024；`icu_* 2.4`/`sha2 0.11`/`zopfli 0.8.4` 等要求最高 **1.88**）。根 `Cargo.toml` 的 `rust-version` 已改为 **1.88**；`cargo +1.88.0 test --workspace --locked`（248）与 `--all-features --locked`（321）通过，1.99.1 同时作为当前工具链在 CI 再跑一遍。
- 前端是独立 workspace：`rust-version = "1.99"`（edition 2024；CI 用 1.99.1），e2e 需 Node24 + 系统 Chrome。根目录**不设** `rust-toolchain.toml`，避免把前端 1.99 强加给后端 MSRV。
- `cargo fmt`/clippy/rustdoc 只在 1.99.1 执行一次；测试在两条工具链都跑。直接 cargo 命令全部 `--locked`；`scripts/bench.sh`/`bundle.sh` 内部 cargo 未带 `--locked`，CI 用前置 locked build/metadata 补偿。
- GitHub Actions 仅做 actionlint 1.7.12 + shellcheck 0.10.0 静态校验与本地等价命令验证，未在真实 runner 上执行。1.88.0/1.99.1 下载、Ubuntu runner 自带 Google Chrome 为环境假设；e2e workflow 有 Chrome 缺失时 fail-fast 提示。

Fixture 门禁：见 [frontend/docs/fixture-refresh.md](../frontend/docs/fixture-refresh.md)。契约变化 PR 必须同步 fixtures；CI frontend job 的 `cargo test`（含 `fixture_sanity_check_matches_the_canonical_scenario`）与 253 smoke 防漂移；PR 模板要求填写契约/fixture/截图勾选。`scripts/check-links.py` 由 `links` job 执行。故障注入/崩溃套件在 `--all-features` 中；当前 0 个 `#[ignore]`，`./scripts/run-repro-tests.sh` 保留给未来新增复现。子进程测试只用本机空闲端口与 `netchronicle` 二进制，无需外部服务。
