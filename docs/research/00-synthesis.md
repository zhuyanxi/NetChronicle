# NetChronicle 技术研究报告：从 AeonG / AletheiaDB / VMware 时序图到基础设施可观测性引擎

> 本报告是 NetChronicle 的设计依据与决策记录。研究方法是**源码级阅读**
> （三个代码库均已在本地检出，报告中每条结论都带 `path:LINE` 引用），
> 而不是阅读论文摘要。三份逐库深调报告见同目录
> [01-aeong.md](./01-aeong.md)、[02-aletheiadb.md](./02-aletheiadb.md)、
> [03-vmware-temporal-graph.md](./03-vmware-temporal-graph.md)。
>
> 报告分两部分：**第一部分**提炼三个系统的可迁移经验与失败模式；
> **第二部分**给出 NetChronicle MVP 的具体设计决策，并逐条标注它对应哪一份经验。
>
> **Historical design snapshot (2026-12-15):** this is the design record written before the
> NC-001–NC-022 remediation. Some “current implementation” statements in Part 2 are deliberately
> superseded: auth/CORS/request IDs/limits and live/ready health probes now exist (NC-021),
> single-writer `data.lock` + scheduler leases replaced advisory locking (NC-008), the change feed
> uses opaque `cursor`/`next_cursor` (legacy `since` accepted), and DURING/DIFF `tx` plus query
> pagination/uniform errors were added (NC-012–NC-014). For the current contract use
> [docs/api.md](../api.md), [docs/architecture.md](../architecture.md) and
> [docs/operations.md](../operations.md); this report remains the rationale record.

---

## 0. 问题定义

原始数据是每 30 秒一批的边指标：

| 字段 | 含义 |
|------|------|
| `timestamp` | 观测窗口起点 |
| `src_container_id` / `dst_container_id` | 调用两端 |
| `protocol` | 协议 |
| `request_count` / `rps` | 流量计数与速率 |
| `latency_p99` / `error_count` | 延迟与错误 |

三个数据特征决定了架构：

1. **写多读少、频率固定**。10 万个容器、每 30 秒一批 → 每天 2.88 亿个 (边, 指标) 点。
2. **绝大多数写入是"边的指标变化"，不是"图结构变化"**。容器拓扑一天变几十次，
   指标一秒变很多次。这两类数据如果放在同一条存储路径上，写入会被结构版本的开销拖死。
3. **查询首先是时间窗口聚合，然后才是图遍历**。"过去 5 分钟内 P99 > 200ms 的服务调用链"
   天然是"先时间过滤，再图遍历"，而不是相反。

由此推导出五个必须原生支持的查询：`AS OF`、`DURING`、`DIFF`、`TRAVERSE`、
`PATH`，以及两条通用图库 + 时序库组合做不到的能力：**图结构与指标联合查询**、
**历史图与实时图的增量同步**。

---

## 1. AeonG：把"历史"当成"迁移"，而不是"另一套写路径"

AeonG 是 Memgraph 的时态分支，核心主张是 *hybrid storage engine*：current store 负责
当前图，historical store 负责已迁移的历史版本，两者在同一个 MVCC 体系下。

### 1.1 值得抄的三件事

**(a) 写路径完全不碰历史存储。**
所有写操作只在内存 undo-delta 链上追加；历史数据由 `Storage::CollectGarbage()`
在 GC 时批量迁移到独立的 RocksDB（`<data-dir>/history_deltas`），
迁移在单个 `WriteBatch` 内完成，随后才把已落盘的 delta 从内存链上摘除
（`src/storage/v2/storage.cpp:2122-2436`）。这条设计的价值在于**把"要不要写盘"变成
"GC 什么时候触发"**，写路径的延迟与历史体量解耦。

**(b) 迁移的触发条件是 MVCC 水位，不是时间。**
只有当 `commit_ts < commit_log_->OldestActive()` 时才迁移
（`storage.cpp:2158,2199`）——即"所有活跃事务都不会再看到它"。这保证了迁移动作对
并发读永远不可见，不需要额外的一致性协议。

**(c) 键编码把时间顺序压进字典序。**
历史记录键形如 `prefix + gid + ":" + be(negate(t1)) + ":" + be(negate(t2))`
（`src/storage/v2/history_delta.cpp:106-126,541-543`）。先取负再大端序，使**字典序 =
时间倒序**，于是"查找 <= t 的最新版本"退化成一次 `Seek`。这是个便宜且有效的技巧。

### 1.2 必须避开的失败模式

| 失败 | 证据 | 后果 |
|------|------|------|
| **历史存储被排除在持久化协议之外** | 快照只写 `transaction_st`（`src/storage/v2/snapshot.cpp:752,795`）；WAL 记录里没有任何时间字段（`src/storage/v2/wal.cpp:40,99-160`） | WAL 恢复出的 delta 时间戳为 0，被 GC 过滤条件排除 → **崩溃点附近的历史永久丢失** |
| **anchor 选择疑似方向反了** | 用 `enc(+c_te)` 去 seek 存的是 `enc(+start)` 的键，且没有 Prev 步（`history_delta.cpp:223,297,313-321`） | 可能以"未来"的 anchor 作为重建基准 |
| **JSON 当存储格式** | 属性名在每个记录里重复明文出现（`history_delta.cpp:21-66,463-556`） | 存储放大主要来源 |
| **两套时钟混用** | 保留策略把逻辑时间戳与 wall-clock 毫秒比较（`history_delta.cpp:568-585`） | 开启 retention 会清空全部历史 |
| **死代码面积过大** | `kDeltaPrefix "D:"/"R:"` 从未写入 → `HasDeltas()` 恒 false；`VT:/ET:` 索引只读不写；`"between and"` 不可达 | 维护者无法判断哪些路径真实有效 |
| **查询层缓存泄漏** | 每查询缓存挂在 Storage 上且从不释放（`src/storage/v2/storage.hpp:252-293`） | 长期运行内存单调增长 |

### 1.3 对 NetChronicle 的直接输入

- **anchor + delta 是对的，但要按对象做、并且可配置步长**（AeonG 固定 `AnchorNum=11`，
  且只有 destruct/retention，没有 compaction）。
- **时间必须内嵌进 WAL/KV 记录本身**，否则恢复语义会静默退化。
- **一个时钟域**。NetChronicle 全库只用微秒。

---

## 2. AletheiaDB：把双时态做成类型系统，而不是查询注解

AletheiaDB 是纯 Rust 的双时态图库，是三个项目里工程完成度最高的。

### 2.1 值得抄的三件事

**(a) 半开区间 + 哨兵。**
`TimeRange { start, end }` 严格半开，开区间末端用 `TIMESTAMP_MAX` 表示；
`BiTemporalInterval { valid_time, transaction_time }`，可见性 = 两个维度的 AND
（`src/core/temporal.rs:415,540`）。半开区间让"相邻两段拼起来"无需 +1/-1 修正，
这是所有时间 bug 的主要来源之一。

**(b) 版本链按实体组织，anchor 间隔 10。**
每个实体一条 `prev/next_version` 链，`anchor_interval = 10`，配合 anchor/delta
（`src/storage/historical.rs`）。与 AeonG 的"全局 delta 池 + GC 迁移"相比，
**按实体分链**的好处是重建代价与实体热度相关，而不是与全局写速率相关。

**(c) 把"当前邻接"和"时间邻接"并列成两个结构。**
`IncrementalAdjacencyIndex`（frozen CSR + delta + tombstone）服务当前态遍历；
`TemporalAdjacencyIndex` 服务历史态遍历（`src/index/incremental_adjacency.rs:37`）。

### 2.2 必须避开的失败模式

| 失败 | 证据 | 后果 |
|------|------|------|
| **两套遍历引擎语义不一致** | `QueryBuilder` 的 `TraversalIterator` 走"当前邻接 + 逐边过滤"（`src/query/executor/iterators.rs:1688-1719`），而 MCP `traverse` 走时间邻接（`src/mcp/server.rs:4520`） | **as-of 查询穿不过已删除的边**，两条 API 路径对同一问题给出不同答案 |
| **历史层没有 GC** | `max_versions_per_entity` 只用于拒绝写入（`CapacityExceeded`） | 内存只增不减 |
| **性能快路径从未启用** | Δ/tombstone 全局为空才走 frozen CSR；ADR-0026 的 compaction 从未在生产启动（issue #3810） | 100% 的邻接读走慢路径 |
| **一把 `RwLock<HistoricalStorage>` 大锁** | 时间遍历与提交串行 | 写吞吐随历史查询抖动 |
| **公开 API 会 panic** | `src/query/builder.rs:689` 的 `TimeRange::between(..).unwrap()` | 用户输入可触发 panic |
| **文档漂移** | `BETWEEN` 文档写 inclusive，实际半开；`DurabilityMode` 有两个"默认" | 使用者按文档写出边界 bug |

### 2.3 对 NetChronicle 的直接输入

- **单一遍历原语**。`neighbors_at(coordinate)` 必须是唯一入口，绝不允许"当前邻接"和
  "时间邻接"两条路径。NetChronicle 只有一条：邻接表里保留所有曾经存在的边，
  时间过滤在链上做——因此 **as-of 遍历可以穿过已删除的边**（这正是 AletheiaDB 的
  `QueryBuilder` 做不到、而它的 MCP 路径能做到的事）。
- **区间半开、哨兵统一**。
- **提交时间戳内嵌进版本记录**，而不是查外部 commit log。

---

## 3. VMware in-memory-property-aware-temporal-graph：领域模型的教训比代码更多

这是一个"想法很好、实现几乎为空"的项目，价值在于**它明确写下了数据中心场景的领域模型**，
同时也是一个反面教材：高频指标写入绝不能按"属性版本"建模。

### 3.1 唯一活的实现

真正在跑的只有三个类：`core/TemporalGraph.java`（id/时间索引）、
`core/propertystore/PropertyStore.java`（压缩序列）、`model/TemporalProperty.java`
（floor 查找）。README 里承诺的 `Vertex`/`Edge` 在仓库中没有任何实现类，
Graph API 只返回 `int` id。

### 3.2 值得抄的一件事

**属性是一等实体**：`Property` 有自己的 id 与创建时间，实体→属性是
`Map&lt;entityId, IntOpenHashSet&gt;`（`TemporalGraph.java:68,71`），
属性值各自成时间序列，可被多个实体、多个版本共享引用。这实际上是"把列存语义放进图里"的
早期直觉，NetChronicle 的 **metric series 与 relation 解耦**就是它的正确形态。

### 3.3 必须避开的失败模式

| 失败 | 证据 | 后果 |
|------|------|------|
| **每次写 = 全序列 decode + 全量 re-encode** | `PropertyStore.java:35-105` | 30s×24h 单序列单日约 25MB 瞬时分配；10 万条边约 2.5TB/日 |
| **"压缩"名不副实** | `MetricsDecoderEncoderHandler` 只做 varint；真 delta 的 `DeltaEncoderDecoder` 从未接线 | 存储放大 |
| **结构查询是"累积并集"而非 as-of 快照** | `TemporalGraph.java:466-478,480-493` | 多跳遍历走的是"历史上所有边"的并图，与属性查询语义不一致 |
| **实体永不消亡** | 没有 `valid_to` | 无法回答"这个容器当时还在吗" |
| **硬 24.855 天时间墙** | 时间戳压成 `int` 差分，`MAX_GRAPH_STORAGE_DURATION = Integer.MAX_VALUE`（`TemporalGraph.java:42,77-82`） | 第 25 天起所有写入失败 |
| **写入非原子** | 先占 id / 写索引，后校验属性时间（`TemporalGraph.java:89-97,116-132`） | phantom entity |
| **拒绝乱序写** | `TemporalProperty.java:54-58` | 迟到数据无法入库 |
| **无任何并发控制** | `src/main` 零 `synchronized`/`Lock` | 并发即损坏 |

### 3.4 对 NetChronicle 的直接输入

- **拓扑平面与指标平面彻底分离**（本报告的 §4 决策 D1）。
- **relation 身份必须是 (src, dst, type)，与实例生命周期无关**。Pod 重建后 business key
  相同、dense id 相同，历史边不会因"新实例"而复位——消除 per-edge version churn。
- **实体必须有 `valid_to`**，并且**其消失必须同时终结关联边**。
- **乱序/迟到写入是一等公民**。

---
## 4. 横向对比

| 维度 | AeonG | AletheiaDB | VMware TG | **NetChronicle（本项目）** |
|------|-------|-----------|-----------|---------------------------|
| 语言 | C++ | Rust | Java | **Rust** |
| 时间维度 | 事务时间（valid time 语法存在但无 visitor） | valid + transaction 双时态 | 只有"观测时间"，无区间 | **valid + transaction 双时态** |
| 区间语义 | open-end 隐式 | 严格半开 + 哨兵 | 无区间概念 | **严格半开 + Option 哨兵** |
| 版本组织 | 全局 delta 池 + 按对象键 | 每实体链 + anchor/10 | 每属性序列 | **每实体链 + anchor/8（可配）** |
| 历史落盘 | GC 迁移到独立 RocksDB | WAL + 冷层（Redb） | 无（纯内存） | **WAL + 快照 + 不可变 segment** |
| 图遍历历史 | 只支持 scan/expand 扩展 | 两条路径，语义不一致 | 累积并图 | **单一原语，可穿过已删边** |
| 指标 | 属性（JSON） | 属性（属性值） | 属性序列（全量重编码） | **独立列存序列 + Gorilla + zstd** |
| 乱序写 | 不支持 | 支持 | 拒绝 | **支持（区间端点派生）** |
| 并发 | 内存锁 + MVCC | DashMap + 大锁 | 无 | **parking_lot RwLock，批内原子** |
| 作业调度 | 内部 GC runner | 进程内线程 | 无 | **SQLite 租约式作业队列** |

---

## 5. NetChronicle 的十二条设计决策

以下每条都注明它由哪一项研究直接推导而来，以及在本仓库中的落点。

### D1 拓扑平面与指标平面分离
**来源**：VMware 的致命缺陷（§3.3 第一行）+ 计划书的现象描述。
**落点**：`crates/nc-core/src/graph/` 与 `crates/nc-core/src/metrics/` 是两个互不认识的
存储引擎，只在查询层按 `RelationId` 对齐。
**判断依据**：指标是 append-only 数值流，需要列存、压缩、按时间切片回收；拓扑是低频结构变更，
需要版本链、区间、anchor。把二者塞进同一版本链，会让"指标刷新"变成"产生结构版本"，
这正是 VMware 的 `PropertyStore` 每次写都全量重编码的根因。

### D2 区间端点是**派生**的，不是写入的
**来源**：AeonG 的双时间戳字段 + AletheiaDB 的半开区间；两者都需要"写新版本时回填旧版本 end"。
**落点**：`crates/nc-core/src/graph/chain.rs:effective_end`。

    end(i, tx) = min( explicit_vt_to(i),
                      vt_from( 下一个 commit_seq <= tx 的版本 j > i ) )

这一条换来三个性质：
1. 历史记录**永不重写**，写路径无需回抢旧版本；
2. 迟到数据只要插入到正确的时间位置，旧版本自动被截断；
3. 在旧的事务时间点读取时，由于新版本"尚不可见"，旧版本仍然是开区间——**历史信念天然正确**，
   不需要 undo log。

这是本引擎与三个参考系统最关键的分歧点：AeonG 需要回填 `commit_timestamp`
（`storage.cpp:1647-1729`），AletheiaDB 需要维护 `prev/next_version` 双向链。
NetChronicle 用一次读时求 `min` 代替这两者。

### D3 每实体 anchor + delta，步长可配（默认 8）
**来源**：AeonG 的 `AnchorNum=11`（`vertex_accessor.cpp:137-148`）+ AletheiaDB 的
`anchor_interval=10`。
**落点**：`crates/nc-core/src/graph/chain.rs:append_tail` / `rebuild_tail`。
差异在于**链内中间插入会重建尾部的编码**（`rebuild_tail`），这一点两个参考实现都没有——
它们要么禁止乱序写，要么让 delta 语义错位。

### D4 时间戳内嵌进 WAL 与快照
**来源**：AeonG §1.2 第一条失败（历史存储不在持久化协议内）。
**落点**：`crates/nc-core/src/graph/wal.rs` 的 `GraphOp` 编码包含
`vt_from / vt_to / commit_seq / ingest_ts`。回放走的是与在线写入**同一个**
`apply_op`（`crates/nc-core/src/graph/store.rs`），因此恢复路径不可能与在线路径产生分歧。

### D5 一个时钟域：微秒
**来源**：AeonG 的时钟混用 bug（`history_delta.cpp:568-585`）+ VMware 的 24.8 天时间墙。
**落点**：`crates/nc-core/src/model.rs<Tick>`。`i64` 微秒 = ±292000 年。

### D6 顶点消失级联关闭关联边（写时 + 读时双保险）
**来源**：VMware 的"实体永不消亡"+ 领域常识（容器死了不会继续收流量）。
**落点**：
- 写时：`GraphStore::commit` 在同一个 commit 内为所有 incident relation 追加 Absent 版本；
- 读时：`query::engine::endpoints_present` 强制"边存在 ⇒ 两端存在"。

双保险的理由：写时级联保证**存储的区间是诚实的**（供 `DIFF` 与外部消费者直接读链），
读时校验保证**采集端乱序/重放不能复活通道**。两者覆盖的故障不同，不能互相替代。

### D7 单一遍历原语
**来源**：AletheiaDB §2.2 第一条（两套遍历语义不一致）。
**落点**：`crates/nc-core/src/query/engine.rs` 只有 `adjacency()` + 链上 `as_of`。
邻接表保留**所有曾经出现过的边**（只增不减），时间过滤全部在版本链上做。因此
`TRAVERSE ... AS OF t` 能穿过 t 时刻存在、现在已删除的边——这正是计划书里
"在指定历史图上进行多跳遍历"的字面要求。

### D8 relation 身份稳定
**来源**：VMware 的 per-edge version churn（§3.3 第一行）+ 计划书的数据模型。
**落点**：`relation_lookup: (src_id, dst_id, rel_type) -> RelationId`。
容器重启后 business key 不变 → dense id 不变 → 边身份不变 → 不会产生"新边"。
容量口径：边数 = 观测到的不同 (src,dst,type) 组合数，与采样频率完全无关。

### D9 指标列存：delta-of-delta 时间戳 + 字节粒度 XOR + zstd
**来源**：VMware 的全量重编码反例 + 计划书的 30 秒固定节奏。
**落点**：`crates/nc-core/src/metrics/gorilla.rs`、`segment.rs`。

固定节奏下二阶差分几乎恒为 0，一个点只需 1 字节时间戳；值用 XOR 后按字节裁掉高位零，
恒定序列每点 1 字节。**整段再 zstd**，因为一批边的曲线形状高度相似，跨序列冗余很大。
选字节粒度而非 Gorilla 的比特粒度，是拿几个点压缩比换"没有 bit reader 就不可能失步"。

### D10 不可变 segment + sqlite 目录
**来源**：AeonG 的"迁移 + 保留"困局（只有破坏性 retention，没有 compaction）。
**落点**：`crates/nc-core/src/metrics/segment.rs`（一次 flush 一个文件，绝不改写）+
`segments / segment_series` 两张 sqlite 表。
后果：**淘汰历史 = 删文件 + 删一行**，而不是重写数据集。这是把"保留策略"从数据库难题
降级成文件管理问题的最便宜做法。

### D11 sqlite 只放"关于数据的数据"
**来源**：用户需求（metadata / worker 调度用 sqlite3）+ AeonG 把索引与数据混在同一 KV 的复杂度。
**落点**：`crates/nc-meta`。id 高水位、identity registry、metric catalog、segment 目录、
作业表、租约表。**图数据与指标数据一行都不进 sqlite**。

id 高水位是这套切分里最不能省的：按 4096 一块预留并持久化，崩溃只会**浪费** id，
绝不会**复用** id。复用 id 会让已删除的拓扑以新身份复活，这是取证类系统最不能接受的错。

### D12 作业调度 = sqlite 表 + 租约，而不是进程内定时器
**来源**：AeonG 的 `gc_runner_` 只存在于进程内；AletheiaDB 的"worker 从未启动"（issue #3810）。
**落点**：`crates/nc-meta/src/jobs.rs` + `crates/nc-server/src/workers/mod.rs`。

- `jobs`：定义（周期、下次触发、上次结果）；
- `job_runs`：执行记录（trigger / status / attempt / lease_until / detail / error）；
- `leases`：单所有者选举，一个进程驱动 schedule，但**任何进程**都能 claim 一次 run。

claim 是一条带子查询的条件 `UPDATE ... RETURNING`，这**就是**互斥本身。
租约过期 → 下次 tick 自动被重新 claim（attempt+1），超过预算则落 `failed` 并记录原因。
好处是可观测（`GET /v1/jobs` 能看到每一次执行）与可重启（重启不丢调度）。

---

## 6. 与计划书七项能力的对照

| 计划书要求 | NetChronicle 落点 | 说明 |
|-----------|------------------|------|
| 高吞吐时序边属性写入 | `POST /v1/metrics`（点式 + 列式两种）→ 内存 buffer → segment | 列式批量把 30s 一批的 4 个指标压缩成一次调用 |
| 节点与关系生命周期 | `POST /v1/entities` / /v1/relations` 的 upsert/delete | delete 关闭区间并级联关闭边 |
| 时间窗口内的图快照 | `GET /v1/graph/as-of`、`DURING` | 半开区间；可叠加 tx 维度 |
| 历史拓扑差异分析 | `GET /v1/graph/diff` | 结构增删 + 属性级 before/after |
| Temporal Path Query | `POST /v1/query/path`（hops 或指标加权） | Dijkstra + 时间有效性过滤 |
| 图结构与时序指标联合查询 | `POST /v1/query/traverse` 的 `metric` 谓词 | 一跳是否可走，取决于该边在窗口内的聚合值 |
| 历史图与实时图增量同步 | `GET /v1/changes?since=<commit_seq>` | 有界环形缓冲；配合 id 水位可做幂等重放 |

---

## 7. 已知限制（MVP 范围）

1. **全图扫描**。`AS OF`/`DURING` 遍历所有版本链，O(实体数)。当前用
   `first_ts < t` 做粗剪枝。下一步是每实体一条"存在区间索引"（interval tree）。
2. **advisory 锁**。单写者假设靠 `RwLock`，跨进程的并发写没有强互斥（sqlite 的
   `leases` 只在作业层面）。真正的多写者需要 WAL 分段租约。
3. **没有 compaction**。anchor+delta 只解决重建代价，不解决历史体量；segment 只在
   flush 边界合并。`metrics.rollup`（5m/1h 降采样）尚未实现——接口
   （`step` 参数）已经在了，物化层没做。
4. **p99 需要解码原始点**。没有 t-digest / 直方图草图，长窗口的分位数代价与点数成正比。
5. **快照是全量**。没有增量快照；图大到内存放不下时需要分块导出。
6. **没有鉴权**。绑定 `127.0.0.1` 默认安全，暴露到网络前必须加认证。

---

## 8. 结论

三个参考系统给出了三种互补的教训：

- **AeonG** 证明了"写路径不碰历史存储 + MVCC 水位驱动迁移"是可行的，但它把历史存储
  排除在持久化协议之外，导致崩溃点附近的历史静默丢失；
- **AletheiaDB** 证明了双时态可以做成类型系统，但它保留了两条语义不一致的遍历路径，
  使 `as-of` 查询穿不过已删除的边；
- **VMware TG** 提供了正确的领域直觉（属性是一等实体、关系有生命周期），
  却在实现上把高频指标写成了全量重编码的属性序列。

NetChronicle 的组合选择是：**AeonG 的 anchor/delta + AletheiaDB 的半开区间双时态 +
VMware 的领域划分 + 一条这三者都没有采用的关键简化——区间端点只派生、从不回写。**

这条简化同时解决了乱序写、历史信念正确性和写路径无回读三个问题，也是本引擎相对三个
参考实现最本质的差异。
