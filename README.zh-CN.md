# NetChronicle

[English](README.md) | 简体中文

[![CI](https://github.com/zhuyanxi/NetChronicle/actions/workflows/ci.yml/badge.svg)](https://github.com/zhuyanxi/NetChronicle/actions/workflows/ci.yml)
[![E2E (weekly)](https://github.com/zhuyanxi/NetChronicle/actions/workflows/e2e.yml/badge.svg)](https://github.com/zhuyanxi/NetChronicle/actions/workflows/e2e.yml)

**面向基础设施可观测性的时态属性图数据库。**

NetChronicle 将通常分散存储的三类信息——实体何时存在、关系何时存在，以及关系每 30 秒测得的指标——统一存储在一个引擎中，并回答跨越这三类信息的问题：

```
AS OF    在 10:35:00 时，网络拓扑是什么样？
DURING   哪些关系曾在这个时间窗口内存在？
DIFF     这两个时刻之间发生了哪些变化？
TRAVERSE 按照某个时刻的图进行遍历，还可只沿着指标满足条件的边前进
PATH     在时间约束下，查找两个容器之间的路径
```

拓扑具备双时态语义：既可以询问“时间 T 时，世界中的事实是什么”（有效时间），也可以询问“截至提交序号 N，引擎当时记录的拓扑是什么”（事务时间）——AS OF、DURING、DIFF、history、TRAVERSE 与 PATH 都接受 `tx`，DIFF 用同一个信念提交读取前后两个快照。指标样本仅具备有效时间：不带提交序号，写入为 latest-wins；`tx` 只过滤拓扑，指标 overlay、谓词与权重始终聚合请求有效时间窗口内当前已存储的样本。

---

## 发布状态

**v0.2 发布候选 / 内部预览——尚非生产就绪。** 在发布 tag 之前 workspace 版本仍为 `0.1.0`。本轮 remediations
NC-001–NC-022 已为候选收口：P0/P1 正确性与持久性、P2 性能/CI/安全/运维，以及前端、网站与文档收口。行为变化、
升级说明与已知限制见 [CHANGELOG.md](CHANGELOG.md)；发布 gate 与证据见 [docs/release-checklist.md](docs/release-checklist.md)；
部署/备份/安全见 [docs/operations.md](docs/operations.md)；完整任务记录与 Backlog 见
[docs/remediation-tasks.md](docs/remediation-tasks.md)。

默认形态仍是回环地址、单写者的预览：bearer 鉴权与 CORS 为可选（`NC_API_TOKEN`/`NC_CORS_ORIGINS`），console
没有内置登录、暴露到回环之外必须放在带认证的反向代理/TLS 后面，metric ACK 在 flush 前只算缓冲，且没有
compaction 或 HA。请不要把该候选视为生产就绪版本。

---

## 为什么它不只是“图数据库 + 时序数据库”

| | 通用图数据库 | 时序数据库 | NetChronicle |
|---|---|---|---|
| 时态拓扑（边在 10:30–10:45 之间存在） | 应用层处理 | 未建模 | 原生版本链 |
| 每条边的指标历史 | 属性频繁变更 / 模拟实现 | 原生支持 | 原生列式数据段 |
| “谁调用了谁，且延迟始终低于 50ms” | 两次查询，再在代码中连接结果 | 单独无法实现 | 一次带指标谓词的 `TRAVERSE` |
| 在历史时刻遍历已删除的边 | 通常无法实现 | 不适用 | 原生支持（邻接关系只追加） |

这些设计选择背后的研究见
[docs/research/00-synthesis.md](docs/research/00-synthesis.md)，其中还包括对
[AeonG](docs/research/01-aeong.md)、
[AletheiaDB](docs/research/02-aletheiadb.md) 和
[VMware 内存时态图](docs/research/03-vmware-temporal-graph.md) 的源码研究。

---

## 快速开始

```bash
cargo build --release
./target/release/netchronicle serve --data-dir ./nc-data --bind 127.0.0.1:8080
```

服务启动后可访问 `http://127.0.0.1:8080/swagger` 打开交互式 API 文档并使用 **Try it out**。
OpenAPI 3.1 文档（`/api-doc/openapi.json`）包含核心请求/响应与共享 `ErrorEnvelope` 的 typed component schema；
`GET /v1/capabilities` 在 write/read/job 三组中列出全部 19 个 JSON 操作并另列 docs，`GET /v1/stats`
把真正的 anchors/full_snapshots 与 delta versions、absence markers 分开统计。

也可以用一条命令查看整个引擎的运行效果（无需服务器或客户端）：

```bash
cargo run --release -- demo
```

```text
AS OF +5min : 5 nodes, 5 edges
AS OF +12min: 4 nodes, 3 edges (api-1 gone, its edges closed)
AS OF +16min: 5 nodes, 3 edges (api-1 back, old edges stay dead)
DIFF +5 -> +16min: nodes +0/-0/~2  edges +0/-2/~0
PATH api-1 -> db-1 at +5min: found=true hops=1 nodes=[1, 3]
TRAVERSE api-1 at +8min where avg(rps) >= 180: 2 nodes
TRAVERSE api-1 at +8min without a metric filter: 3 nodes
storage: 33 versions (13 anchors = 39% full snapshots, 17 delta versions, 3 absent markers), 15 series, 1 segments, 300 points ingested
```

`demo` 只接受不存在或空的数据目录；由于 seed 非幂等，复用非空目录会被拒绝。请换用新的 `--data-dir`，
或显式传 `--force` 追加（会重复数据）；`--windows` 限定为 `1..=1000`。

---

## 写入数据

本项目有意不提供客户端库：以下三个 REST 端点就是完整的写入接口。它们支持批量请求，因此采集器每 30 秒扫描一次后即可发送一条请求。

### 1. 实体生命周期

```bash
curl -X POST localhost:8080/v1/entities -H 'content-type: application/json' -d '{
  "entities": [
    { "kind": "container", "key": "docker://api-7d9",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "pod": "api-7d9f", "namespace": "prod", "node": "k8s-03" } }
  ]
}'
```

实体通过 `(kind, key)` 定位，而不是使用客户端生成的 id；因此，重复发送同一条观测会追加一个版本，而不会创建重复顶点。

### 2. 关系生命周期

```bash
curl -X POST localhost:8080/v1/relations -H 'content-type: application/json' -d '{
  "relations": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "valid_from": "2024-01-15T10:30:00Z",
      "props": { "protocol": "TCP" } }
  ]
}'
```

### 3. 边指标：列式存储（高频写入路径）

```bash
curl -X POST localhost:8080/v1/metrics -H 'content-type: application/json' -d '{
  "series": [
    { "src": { "kind": "container", "key": "docker://api-7d9" },
      "dst": { "kind": "container", "key": "docker://db-1" },
      "type": "calls",
      "start": "2024-01-15T10:30:00Z",
      "step_us": 30000000,
      "metrics": {
        "rps":         [120.5, 118.2, 131.0, 144.7],
        "latency_p99": [8.2, 7.9, 9.4, 11.1],
        "error_count": [0, 0, 1, 3]
      } }
  ]
}'
```

也支持逐点形式（`{"samples":[{"ts":...,"metrics":{...}}]}`），并且同一请求中可以混用两种形式。对于关系未知的样本，系统会**统计并报告**数量，绝不会静默丢弃；详见响应中的 `skipped_unknown_relations`。

#### 指标持久性与 ACK 语义

`POST /v1/metrics` 返回成功表示数据点已进入内存热缓冲，**并不代表已落盘**：

* **flush 成功前**：已 ACK 的点仅在内存中；进程崩溃、强杀或存储故障可能丢失上一次成功 flush 之后的所有点。
* **使用 `--no-workers` 或 `metrics.flush` 任务持续失败时**：没有自动封存，丢失窗口会持续扩大，直到一次 flush 成功（可手动调用 `POST /v1/jobs/metrics.flush/run`，或通过优雅关机触发）。
* **flush 进行中**：缓冲区保持可读，直到 segment 文件、恢复 sidecar 和指标目录行全部持久化；并发读不会出现空窗；写失败可重试，不丢点也不重复；并发 flush 串行化。
* **崩溃重启后**：启动对账会扫描 `metrics/*.ncm` 与 SQLite：导入可恢复的孤儿段（必要时从 sidecar 重建缺失的 owner/指标映射），隔离损坏或无法映射的文件，并移除悬空目录行。结果写入启动日志与 `/v1/health`（`metrics_ok`、`metrics_reconciliation`、`warnings`）；任何问题都会使健康状态变为 `degraded`。
* 当前版本不提供指标 WAL 或同步写入；"ACK" 仅表示已进入缓冲，不代表持久化（详见 [docs/api.md](docs/api.md) 与 [docs/architecture.md](docs/architecture.md)）。

---

## 读取数据

```bash
# AS OF（查询某一时刻的图）
curl 'localhost:8080/v1/graph/as-of?t=2024-01-15T10:35:00Z'

# DURING（查询时间窗口内的图）
curl 'localhost:8080/v1/graph/during?from=2024-01-15T10:30:00Z&to=2024-01-15T10:45:00Z'

# DIFF（比较两个时刻）
curl 'localhost:8080/v1/graph/diff?t1=2024-01-15T10:30:00Z&t2=2024-01-15T11:00:00Z'

# TRAVERSE（只沿着窗口内平均 rps 超过 100 的边遍历）
curl -X POST localhost:8080/v1/query/traverse -H 'content-type: application/json' -d '{
  "start": [{ "kind": "container", "key": "docker://api-7d9" }],
  "at": "2024-01-15T10:35:00Z",
  "window": { "from": "2024-01-15T10:30:00Z", "to": "2024-01-15T10:40:00Z" },
  "max_depth": 3,
  "metric": { "name": "rps", "agg": "avg", "op": ">=", "value": 100 }
}'

# PATH（按测得的延迟加权，而不是按跳数加权；metric 权重需要窗口）
curl -X POST localhost:8080/v1/query/path -H 'content-type: application/json' -d '{
  "src": { "kind": "container", "key": "docker://api-7d9" },
  "dst": { "kind": "container", "key": "docker://db-1" },
  "at": "2024-01-15T10:35:00Z",
  "window": { "from": "2024-01-15T10:30:00Z", "to": "2024-01-15T10:40:00Z" },
  "max_depth": 8,
  "weight": "metric", "metric": "latency_p99", "agg": "avg"
}'

# 查询指标序列，并按 60 秒时间桶降采样
curl 'localhost:8080/v1/relations/7/metrics?name=rps&from=0&to=1800000000000000&step=60000000'
```

所有时间戳均为 **自 Unix 纪元以来的微秒数**；为方便使用，所有支持时间戳的地方也都接受 RFC 3339 字符串和 `now`。完整参考见 [docs/api.md](docs/api.md)。

`weight=metric` 的 `PATH` 与带 metric 谓词的 `TRAVERSE` 都要求非空 `window`（`from < to`）；
缺失或倒置窗口会返回 400，不会静默退化为按跳数加权。`PATH` 中无样本或无 series 的边按 1.0
计费，负聚合值钳制为 0.0；返回的 `cost`、`hops`、`nodes`、`edges` 始终描述同一条路径
（`hops == edges.length`、`nodes.length == hops + 1`），`max_depth` 是跳数上限。

`DURING` 返回每个元素与 `[from, to)` 重叠的最早正长度区间，不裁剪到查询窗口；关系区间会与两端实体的
存活区间求交，因此端点在整个窗口内均已死亡的晚写边不会出现。实体历史只列出正长度的已解析区间，
跳过同 `valid_from` 纠正留下的零长度版本；`AS OF`、`DURING` 与 history 对纠正后的版本保持一致。

`GET /v1/changes` 使用不透明游标分页（`<commit_seq>` 表示整个 commit 之后，`<commit_seq>.<event_index>`
表示 commit 内某个事件之后），并返回 `has_more`、`gap` 与 `oldest_cursor`。变更 feed 是只记录 live commit
的内存环形缓冲，不会从 WAL 重建：ring 溢出或进程重启后，早于保留事件的游标会得到 `gap: true`，客户端据此
从 AS OF / history 重新同步，而不是把空页误认为“没有变更”。

查询结果是确定性的、按 offset 游标分页：AS OF、DURING、DIFF 先按 id 返回节点（或节点 delta），再按 id 返回边（或边 delta）；TRAVERSE 按 BFS 顺序，HISTORY 按有效时间顺序。响应通过 `cursor`/`next_cursor`、`offset`、`limit`、`total`、`count` 与 `has_more` 遍历完整结果，不重复、不产生悬空边；`truncated` 只在确实还有下一行时为 true。TRAVERSE 的 start 与 PATH 的 src/dst 必须在请求的 `at`/`tx` 时存在，否则返回 `404 not_found`。所有非 2xx 的 JSON API 响应——包括 malformed JSON、查询/路径参数缺失或非法、content-type 错误、body 过大、方法不允许——都返回 `{error:{code,message}}` JSON 信封与对应的 4xx/5xx 状态码；唯一例外是 `GET /v1/health/ready` → 503（返回 `status:"not_ready"` 的完整 health payload），Swagger UI 的重定向/静态资源不属于 JSON 契约。

---

## 一页了解数据模型

```text
实体        (kind, key)  ──► 稠密 EntityId ──► 版本链 [valid_from, valid_to)
关系        (src, dst, type) ──► 稠密 RelationId ──► 版本链 + 指标序列
指标序列    (owner, metric name) ──► 只追加的数据点，封存为不可变数据段
```

* **有效时间（Valid time）** = 事实在现实世界中成立的时间。
* **事务时间（Transaction time）** = 引擎记录该事实时对应的提交时间。
  事务时间适用于实体与关系（拓扑）。指标样本只有有效时间（`ts`），没有提交序号，写入为 latest-wins。
* **区间采用左闭右开形式** `[from, to)`；`null` 表示“仍然有效”。
* **删除顶点时，会在同一次提交中关闭其边。** 边连接的是仍然存活的实体；容器已经失效，就不应继续接收流量。使用相同 key 重启的容器**不会**继承旧边。
* **迟到数据属于正常情况。** 记录过去事件时，系统会将其插入对应的有效时间位置；在较早事务时间读取时，仍会看到当时记录的旧认知。

---

## 存储布局

```text
nc-data/
  data.lock                 单写者独占锁（记录 PID 与角色；崩溃后由下一进程回收）
  engine/
    data.lock             引擎级单写者锁（role=engine；纵深防御）
    graph/
      snapshot.ncs          原子替换的图快照（受 crc32 校验保护）
      graph.wal             从快照之后开始追加的提交日志
    metrics/
      seg-0000000001.ncm    不可变列式数据段（delta-of-delta + XOR + zstd）
      seg-0000000001.ncm.sidecar
                            进行中 flush 的 owner/指标恢复元数据（临时文件）
  meta.db                   SQLite 元数据：id 水位、身份注册表、指标目录、
                            数据段目录、任务计划和租约
```

图数据和指标数据不会写入 SQLite；SQLite 只保存与它们**相关的元数据**。id 一经分配便永不复用；崩溃可能导致 id 被空耗，但绝不会回收后再次分配。
sidecar 只在 flush 进行中（或崩溃后来不及清理时）存在，segment 目录行持久化后即被移除。

---

## 后台任务

四个周期性任务分别以一条记录的形式存储在 SQLite 中，并带有租约和执行历史：

| 任务 | 默认周期 | 作用 |
|-----|---------|------|
| `metrics.flush` | 10 s | 将缓冲的数据点封存到不可变数据段 |
| `graph.checkpoint` | 60 s | 写入快照，然后截断 WAL |
| `catalog.persist` | 30 s | 持久化指标目录，并同步身份信息 |
| `retention.gc` | 300 s | 删除完全早于保留期限的数据段 |

通过 HTTP 查看或触发任务：

```bash
curl localhost:8080/v1/jobs
curl -X POST localhost:8080/v1/jobs/metrics.flush/run
```

**单写者**：`serve` 会对数据目录持有独占的 `data.lock`；第二个进程尝试打开同一目录时会明确失败并报告占用者的 PID。
进程内的调度器租约通过单条原子 SQLite UPSERT 获取；每个被 claim 的任务运行都带有 `(worker, attempt)` fencing
令牌和心跳续租的 lease，因此长 flush/checkpoint 不会被重复 claim，过期 worker 也不能覆盖更新的结果。
收到 SIGINT/SIGTERM 后，服务器会停止 claim 新任务、等待在途任务结束、完成最终 flush/checkpoint，最后才释放租约。

使用 `--no-workers` 时周期任务不会自动运行：`POST /v1/jobs/{name}/run` 会在请求内同步执行任务，并返回
`{"queued": false, "status": "succeeded"|"failed", "detail": ...}`；启用 workers 时同一端点只入队
（`queued: true`、`run_id`），由 worker 运行时执行并写入任务历史。

---

## 配置

命令行标志（全部为全局标志，可放在子命令前后）优先级高于环境变量，环境变量优先级高于默认值。
非法值以退出码 2 中止并指出出错的变量；空/纯空白环境变量视为未设置；数值越界直接拒绝而不是静默 clamp。
布尔值接受 `true/false`、`1/0`、`yes/no`、`on/off`（大小写不敏感）。

| 标志 | 环境变量 | 默认值 | 允许值 / 含义 |
|------|---------|--------|--------------|
| `--data-dir PATH` | `NC_DATA_DIR` | `./netchronicle-data` | 非空路径 |
| `--bind ADDR` | `NC_BIND` | `127.0.0.1:8080` | socket 地址（`IP:port`，IPv6 如 `[::1]:8080`） |
| `--anchor-stride N` | `NC_ANCHOR_STRIDE` | `8` | 整数 `1..=1024`；两个完整快照之间的版本数 |
| `--sync-wal` | `NC_WAL_SYNC` | `deferred` | `always` 或 `deferred`；标志强制 `always` |
| `--no-workers` | `NC_WORKERS` | `true` | 布尔；标志强制 `false`，手动任务同步执行 |
| | `NC_COMPRESS_METRICS` | `true` | 布尔；zstd 压缩指标 segment |
| | `NC_CHANGE_RING` | `65536` | 整数 `1..=1048576`；内存中的 change-feed 条目数 |
| | `NC_WORKER_CONCURRENCY` | `2` | 整数 `1..=1024`；最大并发任务数 |
| | `NC_MAX_BODY_BYTES` | `33554432` | 整数 `1..=1073741824`（1 B–1 GiB）；请求体上限 |
| | `NC_DEFAULT_LIMIT` | `1000` | 整数 `1..=100000`；列表默认页大小（与 API 上限一致） |
| | `NC_METRICS_FLUSH_SECS` | `10` | 整数 `1..=86400`；指标 flush 周期 |
| | `NC_CHECKPOINT_SECS` | `60` | 整数 `1..=86400`；图 checkpoint 周期 |
| | `NC_CATALOG_PERSIST_SECS` | `30` | 整数 `1..=86400`；catalog persist 周期 |
| | `NC_RETENTION_SECS` | `300` | 整数 `1..=86400`；retention 清扫周期 |
| | `NC_RETENTION_DAYS` | `7` | 整数 `0..=3650`；指标保留期限（`0` 关闭清扫） |
| | `NC_LEASE_MS` | `15000` | 整数 `50..=3600000`；worker lease 时长（下限与运行时一致） |
| | `NC_API_TOKEN` | 未设置 | 可选 bearer token；启用后除健康探针外的所有 `/v1/*`（以及 `/metrics`）要求认证；仅环境变量，`info`/日志不输出 |
| | `NC_CORS_ORIGINS` | 空 | `*` 或逗号分隔的允许浏览器 origin；启用 CORS 与 `OPTIONS` 预检，其他 origin 返回 403 |
| | `NC_REQUEST_TIMEOUT_MS` | `30000` | 整数 `0..=3600000`；服务端请求超时（0 关闭）；超时返回 408 `request_timeout` |
| | `NC_RATE_LIMIT_RPS` | `0` | 整数 `0..=100000`；按对端 IP 的令牌桶补充速率（0 关闭）；超限 429 + `Retry-After` |
| | `NC_RATE_LIMIT_BURST` | `0` → `max(rps,1)` | 整数 `0..=1000000`；限流开启时的突发容量 |
| | `NC_MAX_IN_FLIGHT` | `0` | 整数 `0..=100000`；非健康并发请求上限（0 关闭）；超限 503 `overloaded` + `Retry-After` |
| | `NC_LOG` | `info` | tracing 过滤器；非法值向 stderr 警告并回退 `info`（不致命） |

`netchronicle info` 默认**只读**：输出解析后的完整配置与 `data_dir: {path, exists, initialized}`、
`read_only: true`、`stats: null` 及说明，不创建目录、不打开 SQLite、不取锁、不写 job 行。显式传入
`netchronicle info --create` 才会打开/创建数据目录（写 `meta.db`/`engine/` 与 job 行）并输出数据库统计。

`netchronicle demo` 只接受不存在或空的数据目录；由于 demo seed 非幂等，它默认拒绝非空目录。
`--force` 显式追加（会重复 demo 数据），`--windows N` 限制为 `1..=1000`（默认 `20`）。

---

## 安全与运维

`serve` 默认只绑定回环地址且**默认关闭身份验证**。超出本地开发使用时：为 API 设置 bearer
token（`NC_API_TOKEN`，仅环境变量；启用后除三个健康探针外的所有 `/v1/*` 以及 `/metrics` 都需要
`Authorization: Bearer`），console BFF 模式保持 CORS 关闭，或为直接浏览器客户端显式配置
`NC_CORS_ORIGINS` 白名单；可按需启用按对端限流（`NC_RATE_LIMIT_RPS`/`NC_RATE_LIMIT_BURST`）、
并发闸门（`NC_MAX_IN_FLIGHT`）与请求超时（`NC_REQUEST_TIMEOUT_MS`）。console 从自身进程环境读取同一个
token，绝不发送给浏览器；console 没有内置登录——暴露到回环之外时必须放在带认证的反向代理/TLS 后面。
console 的写表单有 Origin/`Sec-Fetch-Site` CSRF 防护与 SameSite cookie。

探针：`GET /v1/health/live`（存活）、`GET /v1/health/ready`（200/503 就绪：SQLite quick check、
snapshot/WAL 可读性、指标 segment 对账）以及字段更丰富的 `GET /v1/health`。Prometheus 抓取
`GET /metrics`（配置 token 时同样需要 bearer），提供请求/路由延迟与状态计数、查询耗时、job 执行与实时
存储 gauge；每个响应都有 `x-request-id`，并写入结构化访问日志。

完整运维手册（token/CORS/限流设置、探针、Prometheus 指标名、备份/恢复、磁盘满与损坏处理、升级步骤、
console 部署）见 [docs/operations.md](docs/operations.md)。

---

## 项目结构

```text
crates/
  nc-core/     存储引擎：版本链、WAL、快照、指标数据段、查询引擎
  nc-meta/     SQLite 元数据与基于租约的任务调度器
  nc-server/   HTTP API（axum）、后台运行时、CLI
docs/
  api.md, architecture.md, operations.md
  research/    本引擎设计所依据的研究资料
frontend/      NetChronicle Console：Topcoat v0.12.1 SSR 控制台（见 frontend/README.md）
examples/      API-only 采样夹具与冒烟脚本（examples/README.md）
website/       纯静态文档/解释网站（website/README.md）
scripts/       基准、链接检查与复现脚本
.github/       CI workflows、PR 模板与 issue forms
```

```bash
# 后端需要 Rust 1.88+（MSRV；CI 同时跑 1.99.1）；前端需要 1.99.1 + Node 24
cargo test --locked                    # 248 个测试：单元、引擎集成、调度器、HTTP、CLI
cargo test --workspace --all-features --locked   # 321 个测试，含 durability/crash recovery/concurrency
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
./scripts/bench.sh --profile smoke     # NC-015 短时性能门禁（full 用 --profile full）
python3 scripts/check-links.py         # README/docs/website/examples 相对链接
```

工具链策略、CI 门禁、fixture 门禁与 PR 约定见 [CONTRIBUTING.md](CONTRIBUTING.md)。

---

## Web 控制台（`frontend/`）

服务端渲染的 **Topcoat v0.12.1** 控制台位于 [frontend/](frontend/README.md)，覆盖全部 API：AS OF /
DURING / DIFF 图探索、traverse、path、实体历史、关系指标、change feed、写入工作室（含一键 canonical
seed）、任务与 API 参考。每个页面都是可分享的 URL；浏览器只与 console 通信，由 console 在服务端代理后端。

```bash
cd frontend
./scripts/dev.sh        # 构建 + 种子 + 使用空闲端口启动；Ctrl+C 同时停止
# 或: ./scripts/stack.sh up | status | down
```

控制台的快捷入口针对确定性的 2024 canonical 场景（见历史审计文档 [docs/frontend-api-inventory.md](docs/frontend-api-inventory.md) §5；当前契约以 [docs/api.md](docs/api.md) 为准）。
在启用 workers 时服务该固定时间数据需设置 `NC_RETENTION_DAYS=0`，否则 `retention.gc` 会删除旧的指标
segment。旧 `netchronicle demo`（2023 数据）仍可运行、console 也能浏览，但只有 canonical 拓扑会触发
快捷入口。控制台设计与调研见 [docs/research/topcoat-core.md](docs/research/topcoat-core.md) 与
[docs/research/topcoat-runtime.md](docs/research/topcoat-runtime.md)。

## 网站、示例与冒烟测试分层

[website/](website/README.md) 是一个零依赖的**纯静态**文档/解释网站：读取仓库 Markdown 并绘制示意性
canvas/时间轴，**不调用 API**。必须从仓库根目录启动（相对路径的 `../README.md` 依赖该根）：

```bash
python3 -m http.server 8000
# 打开 http://127.0.0.1:8000/website/
```

完整可交互界面是上面的 Topcoat console，网站不另造第二套 UI；网站的 Console 指南（`#docs/console`）
链接到 [frontend/README.md](frontend/README.md)。

[examples/README.md](examples/README.md) 是独立于 console canonical 场景的 **API-only 示例**：

```bash
# 先启动全新 server；NC_RETENTION_DAYS=0 保留 2023 sweep 的指标
NC_RETENTION_DAYS=0 ./target/release/netchronicle serve --data-dir /tmp/nc-smoke-data \
  --bind 127.0.0.1:8080 --no-workers
BASE_URL=http://127.0.0.1:8080 examples/smoke.sh   # bash + Python 3；58 条断言
pwsh -File examples/smoke.ps1 -Base http://127.0.0.1:8080   # PowerShell 7 等价脚本
```

冒烟分层（从窄到宽）：`examples/smoke.*`（58 条 API-only 断言，含真正跨边的 metric TRAVERSE：
api-7d9 出发 `rps avg >= 130`）、console 的 `frontend/scripts/smoke.sh`（253 条 HTTP 检查，覆盖全部页面/
集成；配置 `NC_API_TOKEN` 时 260 条）与 `frontend/scripts/e2e.sh`（49 个 Playwright 测试：默认 48 通过 +
1 个 auth-only skip；带 token 的 47 个 auth specs 通过）。console 的 canonical
seed 是 `frontend/scripts/seed-canonical.py --verify`；分层对照见
[examples/README.md](examples/README.md#smoke-test-layers)。

## 开发与 CI

根后端 workspace（edition 2021，**MSRV 1.88**）与独立前端 workspace（Rust **1.99.1**，edition 2024，
Playwright 需要 Node 24）都由 GitHub Actions 覆盖：

* [.github/workflows/ci.yml](.github/workflows/ci.yml) 在 push 到 `main`、pull request 与
  `workflow_dispatch` 时运行：后端在 Rust **1.88.0** 与 **1.99.1** 上测试（默认 + `--all-features`，
  `--locked`）；**1.99.1** 另跑 fmt、clippy（`-D warnings`）与 rustdoc（`-D warnings`）；前端
  fmt/clippy/test + asset bundle + 253 项 smoke stack；116 项 benchmark smoke；以及仓库链接检查器。
  必需门禁汇总到 `CI summary` job。
* [.github/workflows/e2e.yml](.github/workflows/e2e.yml) 每周日 04:00 UTC 定时运行并按需手动触发 49 个
  Playwright 测试（默认 48 通过 + 1 个 auth-only skip）；由于需要 Node 24 与系统 Chrome，Playwright 不作为逐 PR 门禁。本地运行：
  `cd frontend && ./scripts/e2e.sh`。
* [CONTRIBUTING.md](CONTRIBUTING.md) 记录双工具链策略、本地命令、PR 模板、提交规范与 fixture 门禁；
  fixture 刷新流程见 [frontend/docs/fixture-refresh.md](frontend/docs/fixture-refresh.md)。

根目录刻意不设把版本钉死在 1.99 的 `rust-toolchain.toml`：后端 MSRV 用 `cargo +1.88.0 …`，前端使用
Rust 1.99.1。仓库历史使用小而聚焦的提交（建议 Conventional Commits 风格）并引用任务编号，见
[CONTRIBUTING.md](CONTRIBUTING.md)。

---

## 当前状态与限制

这是一个明确说明自身边界的 MVP：

* [docs/performance.md](docs/performance.md) 记录了实测基线与 NC-016 结果（release、Apple M4、10,050 实体 / 100,000 关系 / 218,050 版本，3 次运行中位数）：AS OF ~40 ms、DURING ~107 ms、DIFF ~45 ms、TRAVERSE 0.87 ms（无 metric）/0.06 ms（metric predicate）、PATH 4.84 ms（hops）/0.14 ms（metric）、200 条边引擎 overlay 11.8 ms（原 613 ms）、metric range 0.17 ms（原 98 ms）。node→type 邻接索引、O(1) 符号查找、decoded segment cache 与 HTTP 按页 overlay 把 10k 行 console overlay 页面从 9.3 s 降到 0.39 s（后端 9.06 s → 0.066 s）。剩余取舍（少量 borderline 指标、约 0.7 s 的 BFF 主导 traverse/path 页面、54 MB 的 `/metrics` picker）与复现命令见 docs/performance.md。
* 尚无压缩整理（compaction）；数据保留以数据段为粒度执行。
* p99 是精确计算的，因此需要从原始数据点解码；目前没有使用近似草图。
* **身份验证为可选且默认关闭**（`NC_API_TOKEN`）；CORS 需显式配置（`NC_CORS_ORIGINS`），限流/并发默认关闭（30 s 请求超时默认开启）。请绑定回环地址，或将 API/console 置于带认证的网关之后；console 没有内置登录，不可直接暴露。见 [docs/operations.md](docs/operations.md)。
* 安全/运维限制刻意保持精简：单一静态 bearer token（无 RBAC/轮换）、按 socket IP 限流且不信任 `X-Forwarded-For`、内存态限流器/指标、CORS 不支持 credentials、请求超时不能取消已进入 `spawn_blocking` 的写；readiness 每次探测都会读 snapshot/WAL。完整边界见 [CHANGELOG.md](CHANGELOG.md#known-limitations-and-remaining-backlog)。
* 单写者通过根目录 `data.lock` 与 engine 级锁强制执行：同一数据目录的第二个服务实例会启动失败；不支持多写者或分布式执行。
* 指标点在 flush 成功前只存在于内存缓冲中，崩溃可能丢失未 flush 的点；启动对账可能隔离损坏的 segment，并通过降级的健康状态暴露问题。

内部实现和设计理由见 [docs/architecture.md](docs/architecture.md)；设计决策及其与 AeonG、AletheiaDB 和 VMware 时态图的关联见 [docs/research/00-synthesis.md](docs/research/00-synthesis.md)。

## 许可证

Apache-2.0。见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。
