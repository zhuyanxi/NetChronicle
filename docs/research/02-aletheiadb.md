# AletheiaDB 双时态模型深度研究

> 目标：为"从零构建一个新的 Rust 时序图引擎"提供可复用素材与反模式清单。
> 方法：直接读源码（非 README 转述）。所有签名均为源码原文，引用格式 `AletheiaDB/src/...:LINE`。版本 `aletheiadb 0.2.0 / edition 2024 / rust 1.92`（`AletheiaDB/Cargo.toml:2-5`）。

## 0. 结论速览

| 维度 | 实现选择 | 评价 |
|---|---|---|
| 时间类型 | HLC `HybridTimestamp`（i64 物理 + u32 逻辑），`Timestamp` 为别名 | 好，但每版本付 48B（序列化）时间元数据 |
| 区间 | 全程半开 `[start,end)`，open end = `TIMESTAMP_MAX` | 正确；文档有 3 处与之矛盾 |
| 双时态 | `BiTemporalInterval{valid_time, transaction_time}`，可见性 = 两者 AND | 教科书式正确 |
| 当前态 | `DashMap<NodeId,Node>` + 增量 CSR 邻接 | 快，但快路径依赖全局空标记（坑） |
| 历史态 | 单链表版本链 + anchor/delta + TinyLFU | 好，重造应改 Vec+索引 |
| 快照 | 128-bit 原子 frontier（in-flight / reservation bit） | **最值得抄** |
| 遍历 | 两套实现（query BFS vs MCP DFS）语义不一致 | **最大架构债** |
| 历史 GC | **不存在**：hot 层永不裁剪，只拒写 | 生产会爆内存 |

## 1. 工作区与 crate 布局

混合布局："根包为主 + 少量外挂成员"，**不是** crates/* 全拆分（`AletheiaDB/Cargo.toml:55-56`）：

```toml
members = ["crates/autumn-spike", "crates/aletheia-server", "crates/aletheia-bench-ldbc", "crates/aletheia-eval"]
default-members = ["."]
```

`default-members=["."]` 让裸 `cargo build/test/clippy` 只构建根 crate；`Cargo.toml:41-51` 说明原因：autumn-web 0.5/0.6 的 proc-macro 硬编码 `::autumn_web` 路径，两个版本必须隔离在不同 crate。

| 层 | 位置 | 关键内容 |
|---|---|---|
| **存储引擎** | `AletheiaDB/src/storage/` | `current/`（当前态）、`historical/`（版本链）、`wal/`（11 文件）、`index_persistence/`（21 文件）、`checkpoint.rs`、`redb_cold_storage/`、`tiered_storage.rs` |
| **索引** | `AletheiaDB/src/index/` | `adjacency.rs`（冻结 CSR）、`incremental_adjacency.rs`（LSM 双层）、`current.rs`（DashMap）；`temporal/`（per-entity timeline）、`temporal_adjacency.rs`、`vector/`（HNSW） |
| **查询 API** | `AletheiaDB/src/query/` + `src/db/` | `QueryBuilder`、`QueryOp`、`TemporalContext`、`TraversalIterator`、`GraphView` |
| **查询语言** | `src/cypher/`、`src/sql/`、`src/query/parser.rs`（AQL） | 3 套前端 → 同一 `QueryOp` IR |
| **服务器** | **crate** `crates/aletheia-server`（HTTP+MCP+OpenAPI+daemon）；库内另有 `src/mcp/`（`mcp/server.rs` >1.3 万行）、`src/http/` | 双份实现，daemon 复用 `aletheia_server::all_routes` |
| 基准/评测 | `crates/aletheia-bench-ldbc`、`crates/aletheia-eval`、根 `benches/`（57 个） | 每 feature 一个 bench |
| Spike | `crates/autumn-spike` | 迁移实验，非产品代码 |

单 crate 承载全部引擎逻辑，靠 feature flag（`semantic-search`、`nova`、`cypher`、`sql`、`mcp-server`、`http-server`…）裁剪；"读一遍引擎"= 读 30 万行，可审计性差。

## 2. 双时态模型：精确类型

### 2.1 Timestamp = HybridTimestamp（12 字节）
```rust
// AletheiaDB/src/core/temporal.rs:86-98
pub type Timestamp = HybridTimestamp;
pub const TIMESTAMP_MAX: Timestamp = HybridTimestamp::new_unchecked(i64::MAX, 0);  // :104
pub const MAX_VALID_TIMESTAMP: i64 = i64::MAX - 1000;                             // :116
```

`HybridTimestamp` 在 `core/hlc.rs:23`：wallclock i64（微秒）+ logical u32，序列化 12B（`temporal.rs:331-332` 注释："2 HybridTimestamps × 12 bytes each"）。`MAX_VALID_TIMESTAMP` 与 `MAX_VALID_ID = u64::MAX - 1000` 同源：保留 1000 个槽位给内部哨兵，用户时间戳越界即拒（`TimeRange::new` :141/:151）。这是**廉价且值得照抄**的"哨兵空间预留"。

### 2.2 TimeRange：严格半开
```rust
// AletheiaDB/src/core/temporal.rs:122-126, 134, 169, 193, 221, 228, 235, 260
pub struct TimeRange { start: Timestamp, end: Timestamp }
pub fn new(start: Timestamp, end: Timestamp) -> Result<Self, TemporalError>  // start>end / 越界即 Err
pub fn from(start: Timestamp) -> Self      // end = TIMESTAMP_MAX（**会 panic**）
pub fn at(timestamp: Timestamp) -> Self    // start==end 空区间（**会 panic**）
pub fn contains(&self, timestamp: Timestamp) -> bool { timestamp >= self.start && timestamp < self.end }
pub fn is_current(&self) -> bool           // end == TIMESTAMP_MAX
pub fn is_closed(&self) -> bool            // end < TIMESTAMP_MAX
pub fn overlaps(&self, other: &TimeRange) -> bool  // 空区间不与任何区间重叠
```

`is_current()` 是**唯一**的"事实仍成立"判定入口，`is_currently_valid`/`temporal_extent` 全部从它派生——很干净。

### 2.3 BiTemporalInterval：一次 AND
```rust
// AletheiaDB/src/core/temporal.rs:415-420, 481, 540, 548, 559
pub struct BiTemporalInterval { valid_time: TimeRange, transaction_time: TimeRange }
pub fn with_valid_time(valid_from: Timestamp, tx_time: Timestamp) -> Self   // 双轴不同步
pub fn is_visible_at(&self, valid_time: Timestamp, tx_time: Timestamp) -> bool {
    self.valid_time.contains(valid_time) && self.transaction_time.contains(tx_time)
}
pub fn close_valid_time(self, end: Timestamp) -> Result<Self, TemporalError>
pub fn close_transaction_time(self, end: Timestamp) -> Result<Self, TemporalError>
```

语义矩阵（`temporal.rs:404-412` doc-test 即在断言）：`is_valid_at(v)` 问"现实世界 v 时刻是否为真"；`is_recorded_at(t)` 问"数据库 t 时刻是否已知"；`is_visible_at(v,t)` 问"在 t 时刻我们认为 v 时刻的事实是什么"。**关键不变量**：更新只闭合旧版本的 tx 区间，**绝不重写已记录的 valid 区间**（ADR-0061，见 `CLAUDE.md` "Append-only valid-time supersession"）——过去的观测不可被后来的修正篡改，这是双时态的真正价值。

### 2.4 版本记录
```rust
// AletheiaDB/src/core/version.rs:792-819
pub struct NodeVersion {
    pub id: VersionId, pub node_id: NodeId,
    pub temporal: BiTemporalInterval,
    pub label: InternedString,          // u32 句柄（core/interning.rs:63）
    pub data: VersionData,              // Anchor(全量) | Delta(增量)
    pub commit_timestamp: Timestamp,    // == temporal.transaction_time().start()
    pub next_version: Option<VersionId>, pub prev_version: Option<VersionId>,
    pub provenance: Option<Arc<Provenance>>,
}
```

`EdgeVersion`（:914-943）额外带 `source/target: NodeId`。两点值得注意：(a) `commit_timestamp` **冗余内嵌**（:803-807 自述 HyPer/TiDB 模式），让可见性判断退化为一次比较，绕开 `TxVisibilityManager::committed` 的 map 锁；代价是同一事实存两份，必须靠构造器（:830、:854）保证不漂移。(b) `AnchorConfig{anchor_interval:10, max_delta_chain:20}`（:340-351），每 10 版一个全量锚点。

## 3. Node / Edge 如何存储

### 3.1 CurrentStorage 与 CurrentIndexes
```rust
// AletheiaDB/src/storage/current/mod.rs:50-84
pub struct CurrentStorage {
    indexes: CurrentIndexes, node_id_gen: IdGenerator, edge_id_gen: IdGenerator, version_id_gen: IdGenerator,
    vector_indexes: DashMap<String, VectorIndexEntry>, temporal_vector_indexes: DashMap<String, TemporalVectorIndexEntry>,
    filter_stats: DashMap<String, Arc<FilterStats>>,
    pub(crate) snapshot_lock: RwLock<()>,   // 快照 vs 并发写
    apply_gate: ApplyGate,                  // 副本批量应用的原子发布门
}
// AletheiaDB/src/index/current.rs:82-108（节选）
pub struct CurrentIndexes {
    nodes: DashMap<NodeId, Node, IdHashBuilder>,               // 全量 PropertyMap
    node_headers: DashMap<NodeId, NodeHeader, IdHashBuilder>,  // 16B 热路径头，仅供 label 过滤
    edges: DashMap<EdgeId, Edge, IdHashBuilder>,
    outgoing: Arc<IncrementalAdjacencyIndex>, incoming: Arc<IncrementalAdjacencyIndex>,
    max_node_id: AtomicU64,
    ns_nodes: DashMap<NamespaceId, DashSet<NodeId, IdHashBuilder>, IdHashBuilder>,   // + ns_edges
}
```

`IdHashBuilder` 是关键 micro-opt：key 都是"已唯一的 u64 newtype"，用 identity hasher 绕开 SipHash（`index/current.rs:84-99` 逐字段解释）。`node_headers` 是**同一份数据的第二次存储**（label 扫描只碰 16B/节点）。

### 3.2 邻接：LSM 式"冻结 CSR + delta + tombstone"
```rust
// AletheiaDB/src/index/incremental_adjacency.rs:37-106（节选）
pub struct IncrementalAdjacencyIndex {
    frozen: ArcSwap<AdjacencyIndex>,                                       // L1 不可变 CSR
    delta: DashMap<NodeId, SmallVec<[AdjacencyEntry; 8]>, IdHashBuilder>,  // L0 新插入
    tombstones: DashMap<EdgeId, Tombstone, IdHashBuilder>,                 // 待删
    stats: AdjacencyStats, config: IncrementalConfig,
    publish_window: AtomicBool,   // 发布窗口：entry 可能同时在两层
    compaction_lock: Mutex<()>,   // 只被 compaction 持有，读写路径不碰
}
```

动机见 `index/current.rs:63-81`：插入 O(1)（旧实现每次重建 CSR，`~10ms+`），读取 `~20-30ns`。三个正确性细节（`incremental_adjacency.rs:61-94`）：①**先发布新 CSR 再 retire 被吸收的 delta**，反序会留下"边既不在 frozen 也不在 delta"的窗口，读者看到**缺失甚至空**的邻接表；新顺序下边短暂两层都有，需 `publish_window` 去重。②`compaction_lock` 串行化 compaction 自身，否则两个 compaction 各自快照同一 frozen、只有一个 drain 到某条 entry，后 store 覆盖前 store 会**丢边**。③`interrupted_publish` 记录 panic 后的不确定状态，否则重复边被 `AdjacencyIndex::build`（不去重）永久固化。

### 3.3 HistoricalStorage：版本链 + anchor/delta（append-only）
```rust
// AletheiaDB/src/storage/historical/mod.rs:141-298（节选）
pub struct HistoricalStorage {
    config: AnchorConfig, retention_policy: RetentionPolicy,
    max_reconstruction_depth: usize,                          // 默认 1000（:65）
    node_versions: FastHashMap<VersionId, NodeVersion>,       // edge_versions 同构
    node_version_heads: FastHashMap<NodeId, VersionId>,       // edge_version_heads 同构
    node_open_slices: FastHashMap<NodeId, Vec<VersionId>>,    // 仍被相信的 valid-time 分片
    node_versions_since_anchor: FastHashMap<NodeId, usize>,
    node_property_cache: Arc<Cache<VersionId, Arc<PropertyMap>>>,  // quick_cache TinyLFU
    node_anchor_cache: Arc<Cache<VersionId, Arc<PropertyMap>>>,    // 锚点专用，不被 delta 挤掉
    temporal_indexes: Option<Arc<TemporalIndexes>>,
    temporal_adjacency_index: Option<Arc<TemporalAdjacencyIndex>>,
}
```

答案：**既有版本链，也有 MVCC 快照，两者正交**。①**版本链**：`prev/next_version` 构成按事务时间排序的单链表，`*_version_heads` 指向链头；旧版本**永不删除**（:2032-2037 "hot storage never prunes versions"）；重建从链头回溯到最近 anchor 再正向应用 delta（`MAX_RECONSTRUCTION_DEPTH=1000` 防环）。②**MVCC**：`commit_timestamp` 内嵌 + `TransactionSnapshot` 决定可见性（§4）。③**per-entity timeline 索引**：`TemporalIndexes` 用 `DashMap<EntityId, Timeline>`，每 timeline 按 valid/tx 各维护排序数组，点查 O(log N+K)（`index/temporal/mod.rs:10-21` 有复杂度表），使"有索引 O(log N) / 无索引 O(N) 线性回溯"成为显式分支（`historical/mod.rs:2826-2868`）。

### 3.4 时间维邻接：让"已删除的边"仍可遍历
```rust
// AletheiaDB/src/index/temporal_adjacency.rs:47-83
pub struct TemporalAdjacencyEntry { pub edge_id: EdgeId, pub neighbor: NodeId, pub label: InternedString,
    pub valid_from: Timestamp, pub valid_to: Timestamp, pub tx_from: Timestamp, pub tx_to: Timestamp }
pub struct TemporalAdjacencyIndex {
    pub(crate) outgoing: DashMap<NodeId, Vec<TemporalAdjacencyEntry>>,   // incoming 同构
    config: TemporalAdjacencyConfig,   // max_entries_per_node: 1_000_000
}
```

这是**唯一能让 as-of 遍历穿过"已被删除的边"的结构**（`temporal_adjacency.rs:1-6` 开宗明义），但它是**可选注入**（`Option<Arc<...>>`），且查询引擎的遍历器并不使用它——见 §6.3 与 §10.2-1。

## 4. MVCC / 快照隔离

### 4.1 快照 = (时间戳, 活跃写事务集合)
```rust
// AletheiaDB/src/api/transaction/visibility.rs:27-40, 67-77
pub struct TransactionSnapshot {
    pub snapshot_timestamp: Timestamp,
    pub active_transactions: Option<Arc<HashSet<TxId>>>,   // None = 无写事务在飞（绝大多数情况）
}
pub fn is_visible(&self, created_by_tx: TxId, commit_timestamp: Option<Timestamp>) -> bool {
    match commit_timestamp { None => false,
        Some(ts) => ts < self.snapshot_timestamp && !self.is_active(created_by_tx) }
}
```

`Option<Arc<..>>` 而非空集合，是为了避免每条读事务在共享 cache line 上做一次 refcount 自增（:31-39）。**读事务不注册**到 active 集合——只有写事务创建版本，读事务 id 不可能是被测试的 `created_by_tx`（:93-104）。

### 4.2 CommitClock：一个 128-bit 原子单元
全仓库**最精巧**的一块，`core/commit_clock.rs:1-116` 的开头注释本身就是设计文档。bits 0..96 = 打包 HLC（已发出最高戳）；**bit 127 = in-flight**（从提交者分配到戳，到其写对存储可见）；**bit 126 = reservation**（读者预定的戳，后续读者可直接共享）。读协议（:60-72 原文）：

```text
loop {
    let state = frontier.load();
    if state.in_flight() { return state.timestamp(); }        // 停在提交戳上（严格 < 不可见）
    if state.reserved() && state.timestamp() >= now { return state.timestamp(); }  // 共享预定，无写
    let s = max(now, state.timestamp() + 1 logical);
    if frontier.compare_exchange(state, s | RESERVED).is_ok() { return s }
}
```

为什么必须是**一个** 128-bit 单元（:48-53）："是否有提交在飞"的判断与预定必须是一次原子步骤；拆成两个 cell 无论谁先写，都存在"读到旧 flag + 新 frontier"然后预定穿过未应用提交的窗口。用 `portable-atomic` 的 `fallback`（`Cargo.toml:75-77`，x86-64 `cmpxchg16b` / aarch64 `casp`）。另一要点：**reservation 是必需的，不是优化**——没有它，同一 wallclock tick 内的读会让后续提交算出相同戳 S，旧版本 tx 区间被闭成 `[C1,S)`，半开上界恰好排除 S，历史回退就找不到该版本（:103-108）。

### 4.3 冲突检测与"没有 GC"
```rust
// AletheiaDB/src/api/transaction/write/conflict.rs:24-41
/// Detect write-write conflicts for Snapshot Isolation.（First-Committer-Wins）
/// 1. 查 CurrentStorage；2. 存在则比 commit_timestamp；3. > snapshot_timestamp 即冲突
pub(crate) fn detect_conflicts(tx: &WriteTransaction) -> Result<()>
```

判据来自当前态的 `commit_timestamp` 而非 read-set/write-set 表——代价是粒度到实体，收益是 O(被写实体数)。写偏斜不在 SI 防护内，另有 `detect_delete_orphan_write_skew`（`write/apply.rs:841`）做定向补丁。

**反面教材**：`RetentionPolicy{max_versions_per_entity:1000, max_age_ms:365d}`（`historical/mod.rs:77-92`）中 `max_age_ms` 在写路径上**无任何消费者**；`max_versions_per_entity` 的唯一作用是**拒绝写入**（`StorageError::CapacityExceeded`，:858-873）；并显式声明"hot storage never prunes versions"（:2032-2037）。即**版本只增不减，内存上限靠"写失败"而非"驱逐"来守**。

## 5. 时间 + 遍历的公共 API（真实签名）

### 5.1 GraphView：查询引擎与存储的唯一契约
```rust
// AletheiaDB/src/query/traits.rs:13-83
pub trait GraphView {
    fn get_node(&self, id: NodeId) -> Result<Node>;
    fn get_edge(&self, id: EdgeId) -> Result<Edge>;
    fn get_outgoing_edges(&self, node_id: NodeId) -> Vec<EdgeId>;
    fn get_incoming_edges(&self, node_id: NodeId) -> Vec<EdgeId>;
    fn get_outgoing_edges_with_label(&self, node_id: NodeId, label: &str) -> Vec<EdgeId>;
    fn get_node_at_time(&self, node_id: NodeId, valid_time: Timestamp, transaction_time: Timestamp) -> Result<Node>;
    fn get_edge_at_time(&self, edge_id: EdgeId, valid_time: Timestamp, transaction_time: Timestamp) -> Result<Edge>;
    fn get_outgoing_edges_at_time(&self, source: NodeId, valid_time: Timestamp, tx_time: Timestamp) -> Vec<EdgeId>;
    fn get_incoming_edges_at_time(&self, target: NodeId, valid_time: Timestamp, tx_time: Timestamp) -> Vec<EdgeId>;
    fn find_similar_as_of(&self, embedding: &[f32], k: usize, timestamp: Timestamp) -> Result<Vec<(NodeId, f32)>>;
}
```

注意：**trait 里没有 `traverse`**。遍历是执行器算子而非视图能力——这正是它分裂出两套实现的原因（§10.2-1）。

### 5.2 点时间读（`AletheiaDB/src/db/temporal.rs`）
```rust
pub fn get_outgoing_edges_at_time(&self, source: NodeId, valid_time: Timestamp, tx_time: Timestamp) -> Vec<EdgeId>   // :59
pub fn get_incoming_edges_at_time(&self, target: NodeId, valid_time: Timestamp, tx_time: Timestamp) -> Vec<EdgeId>   // :97
pub fn get_node_at_time(&self, node_id: NodeId, valid_time: Timestamp, transaction_time: Timestamp) -> Result<Node>  // :113
pub fn get_edge_at_time(&self, edge_id: EdgeId, valid_time: Timestamp, transaction_time: Timestamp) -> Result<Edge>  // :139
pub fn get_nodes_at_time(&self, node_ids: &[NodeId], valid_time: Timestamp, transaction_time: Timestamp)
    -> Result<Vec<(NodeId, Option<Node>)>>                                                                          // :236（批量一次持锁）
pub fn get_node_at_valid_time(&self, node_id: NodeId, valid_time: Timestamp) -> Result<Node>                          // :362
pub fn get_node_at_transaction_time(&self, node_id: NodeId, transaction_time: Timestamp) -> Result<Node>              // :388
pub fn get_node_history(&self, node_id: NodeId) -> Result<EntityHistory>                                              // :415
pub fn get_node_at_version(&self, node_id: NodeId, version_number: u64) -> Result<Node>                               // :440
pub fn diff_node_versions(&self, node_id: NodeId, from_version: VersionId, to_version: VersionId) -> Result<VersionDiff> // :471
pub fn get_node_valid_time_slices(&self, node_id: NodeId) -> Result<Vec<crate::core::history::VersionInfo>>           // :540
```

### 5.3 时间 + 遍历 + 向量：QueryBuilder
```rust
// AletheiaDB/src/query/builder.rs
pub fn as_of(mut self, valid_time: Timestamp, transaction_time: Timestamp) -> Self      // :616
pub fn as_of_valid_time(mut self, valid_time: Timestamp) -> Self                        // :637
pub fn as_of_transaction_time(mut self, transaction_time: Timestamp) -> Self            // :659
pub fn valid_time_between(mut self, start: Timestamp, end: Timestamp) -> Self           // :687（DURING）
pub fn transaction_time_between(mut self, start: Timestamp, end: Timestamp) -> Self     // :714
pub fn traverse(self, label: &str) -> QueryBuilder<state::HasTraversalResults>          // :306
pub fn traverse_n(self, label: &str, depth: usize) -> QueryBuilder<state::HasTraversalResults>  // :324
pub fn traverse_in(self, label: &str) -> QueryBuilder<state::HasTraversalResults>       // :333
pub fn execute(self, db: &crate::AletheiaDB) -> crate::core::error::Result<super::executor::QueryResults>  // :881
```

最短组合（`db/query.rs:455-476` 的实现即此）：`db.query().as_of(v,t).start(alice).traverse("KNOWS").rank_by_similarity(&emb,10).execute(&db)?`。便捷封装：

```rust
// AletheiaDB/src/db/query.rs:343 / :455
pub fn traverse_and_rank(&self, source: NodeId, edge_label: &str, embedding: &[f32], k: usize) -> Result<QueryResults>
pub fn traverse_and_rank_at_time(&self, source: NodeId, edge_label: &str, embedding: &[f32], k: usize,
                                 valid_time: Timestamp, transaction_time: Timestamp) -> Result<QueryResults>
```

### 5.4 时间路径与命名快照
```rust
// AletheiaDB/src/query/semantic_pathfinding.rs:315   向量引导 A*，单时间维
pub fn find_path_at_time(&self, start: NodeId, end: NodeId, query_embedding: &[f32],
                         time: Timestamp, max_depth: usize, bidirectional: bool) -> Result<Option<Vec<NodeId>>>
// AletheiaDB/src/experimental/temporal/chronos.rs:130  双时态 BFS（feature = semantic-temporal）
pub fn find_path_at_time(&self, start: NodeId, end: NodeId,
                         valid_time: Timestamp, tx_time: Timestamp) -> Result<Option<Vec<NodeId>>>
// AletheiaDB/src/db/snapshot.rs:574-577, 630   把 (vt,tt) 钉成可复现句柄，所有读走 *_at_time
pub struct Snapshot<'a> { db: &'a AletheiaDB, snapshot: NamedSnapshot }
pub fn get_node(&self, node_id: NodeId) -> Result<Node>
```

Chronos 给出"时间正确遍历"的正确姿势（`chronos.rs:155-157`）：**每步都调 `get_outgoing_edges_at_time(current, valid_time, tx_time)`，而不是"先取当前邻接再过滤"**。

## 6. AS OF / DURING / DIFF 的表达

### 6.1 AQL：`AS OF` / `BETWEEN` 前缀子句
```cypher
-- docs/query-language-design.md:199-214
AS OF '2024-01-15T10:00:00Z'                          -- 仅 valid time
MATCH (n:Person {name: "Alice"}) RETURN n
AS OF '2024-01-15T10:00:00Z', '2024-01-20T00:00:00Z'  -- valid time + transaction time
MATCH (n:Person {name: "Alice"}) RETURN n
BETWEEN '2024-01-01T00:00:00Z' AND '2024-12-31T23:59:59Z'
MATCH (n:Person {name: "Alice"}) RETURN n
```

文法（`AletheiaDB/src/query/parser.rs:313-317` 原文）：`temporal_clause ::= "AS OF" timestamp ("," timestamp)? | "BETWEEN" timestamp "AND" timestamp`；同一查询只允许一个时间子句（`parser.rs:194-197`：`Duplicate temporal clause (only one AS OF / BETWEEN is allowed)`）。

### 6.2 Cypher（SQL:2011 风格混入）与 SQL
```rust
// AletheiaDB/src/cypher/ast.rs:534-556
pub enum CypherTemporal {
    AsOfTimestamp(String),     // AS OF TIMESTAMP '...'
    AsOfValidTime(String),     // FOR VALID_TIME AS OF '...'
    AsOfSystemTime(String),    // FOR SYSTEM_TIME AS OF '...'
    BiTemporal { valid_time: String, system_time: String },
    Between { start: String, end: String },
}
// AletheiaDB/src/sql/temporal.rs:16-40（sql feature）
pub enum TemporalClause { SystemTimeAsOf(Timestamp), SystemTimeBetween(TimeRange),
                          ValidTimeAsOf(Timestamp), ValidTimeBetween(TimeRange),
                          BiTemporal { system_time: Box<TemporalClause>, valid_time: Box<TemporalClause> } }
```

可执行语句（来自 `src/cypher/compat.rs:696-750` 的 conformance 用例，均被真实断言）：`AS OF TIMESTAMP '2024-01-15T10:00:00Z'`、`AS OF VALID_TIME '2024-01-15'`、`FOR SYSTEM_TIME AS OF '2024-01-15'`、`FOR VALID_TIME AS OF '2024-01-01' AS OF SYSTEM_TIME '2024-06-15'`、`AS OF TIMESTAMP '1705315200000000'`（微秒整数）。

**文档级 bug**：`cypher/ast.rs:551-554` 与 `builder.rs:673-674` 都写 "end of the valid time range (inclusive)"，但底层 `TimeRange` 半开（`temporal.rs:235`），执行器用 `overlaps`（`executor/iterators.rs:1405`）——文档与实现矛盾且无端点测试。

### 6.3 DURING 的真实语义：tx 包含 + valid 重叠
```rust
// AletheiaDB/src/query/executor/iterators.rs:1396-1407
if !version.temporal.transaction_time().contains(transaction_time) { continue; }
if !version.temporal.valid_time().overlaps(&range) { continue; }
```

**事务时间**用 `contains`（点包含）：只取"观察时刻仍被相信"的版本，因此 `BETWEEN` 自动是 as-of-TT 的快照扫描（注释 :1387-1395 明说）；**有效时间**用 `overlaps`（区间相交）：返回所有与窗口有交集的版本，**不是**在窗口起点采样。

### 6.4 DIFF 的三种形态

| 形态 | API | 语义 |
|---|---|---|
| 版本对版本 | `diff_node_versions(node_id, from_version, to_version)`（`db/temporal.rs:471`） | `VersionDiff{from_version,to_version,added,removed,modified}`（`core/history.rs:239-251`） |
| 全局变更流 | `list_changes(&ChangeFeedQuery)`（`db/temporal.rs:607`） | tx 窗口 `[tx_from,tx_to)` 内所有提交版本，`ChangeType::{Created,Modified,Deleted}` |
| 单实体时间线 | `get_node_history` → `EntityHistory{versions: Vec<VersionInfo>}` | 按 version_number 升序 |

`ChangeFeedQuery`（`core/changefeed.rs:577-596`）值得抄：tx 窗口必填 + 可选 valid 窗口 + label 过滤 + `limit` + 不透明 `cursor`，且**确定性排序** `(tx_time, kind, id, version)` 使分页可重放（`changefeed.rs:9-11`）。`VersionDiff::compute`（`core/history.rs:263-306`）用 `semantically_equal` 而非 `==`，故 `NaN→NaN` 不算变更（测试 :843-868）——浮点属性图必备细节。

## 7. WAL / 持久化 / 压缩

### 7.1 WAL：自定义零分配二进制 + 条纹环形缓冲
```text
[AletheiaDB/src/storage/wal/serialization.rs:27-32]
[LSN: 8 bytes] [Timestamp: 12 bytes] [Checksum: 4 bytes] [Payload: ...]
Payload := [op tag: 1 byte][字段...]
```

固定 24B 开销 + CRC32（覆盖 LSN、Timestamp 与 payload），部分写/损坏在恢复期即可发现（:20-23）；11 个 op tag（`OP_CREATE_NODE=1`…`OP_RETRACT_EDGE=11`，:45-55），v12 起加入 `OP_COMMIT_TX / OP_BEGIN_TX` 事务框架（:64-69）；**label 以 length-prefixed UTF-8 落盘而非 interner id**（:71-79，WAL v13/v14）——interner id 是"布局相对"的、重启后不可信，这是**真实踩过的坑，必须抄**；`MAX_WAL_ENTRY_SIZE = 64MB`（`wal/entry.rs:20`）防单个巨大 PropertyMap 撑爆 1024 槽环形缓冲。WAL 子系统本身是 `src/storage/wal/` 下的 11 个文件（`concurrent / concurrent_system / ring_buffer / stripe / lsn_allocator / flush_coordinator / group_commit / durability / segment_reader / serialization`）——**这就是"高吞吐 WAL"的真实成本**。

### 7.2 索引快照与 manifest watermark
```text
[AletheiaDB/src/storage/index_persistence/formats.rs:9-17]
IndexManifest -> manifest.idx (magic "GIDX") | StringInternerData -> strings/interner.idx
GraphIndexData -> graph/adjacency.idx      | GraphIndexDelta -> graph/delta.idx
TemporalIndexData -> temporal/versions.idx | VectorIndexMeta -> vector/{prop}/meta.idx
```

manifest 的 `lsn` 语义是**最容易实现错的地方**（`formats.rs:38-63`）：它是 **applied-frontier watermark** = `min(in-flight commit base LSN, wal.current_lsn())`，在快照**之前**捕获；故 `LSN<lsn` 一定已应用且持久化，`LSN>=lsn` 可能持久化也可能没有；**启动重放必须从 `lsn` 开始（inclusive），绝不能 `lsn+1`**（否则静默丢掉 persist 后第一个写），且重放必须**幂等**。

### 7.3 Checkpoint、冷层与后台任务
`CheckpointManager`（`storage/checkpoint.rs:293`）默认 `checkpoint_interval = 300s`（:198-215），判据纯时间驱动 `time_elapsed >= checkpoint_interval`（:423），无"WAL 增长超 N 字节"触发器。冷层用 redb（纯 Rust、无 FFI，ADR-0025）+ zstd，三档 hot 22-70ns / warm <1µs / cold <1ms，迁移线程在 `storage/migration.rs:704`；冷层还持久化 per-dimension extent bounds，重启后并入 `temporal_extent`（Issue #3389）。

| 后台任务 | 位置 | 触发 |
|---|---|---|
| WAL flush coordinator / group commit | `storage/wal/flush_coordinator.rs:1356` | 每提交 / 定时 |
| 邻接 compaction | `index/incremental_adjacency.rs:1325,1461` | 每 index 一个 scheduler |
| **进程级**邻接维护 worker | `index/adjacency_maintenance.rs:24-40` | 单线程服务所有 DB 的 `Weak`；写静默时压缩 |
| 索引持久化 | `storage/index_persistence/worker.rs:302` | 变更跟踪阈值 |
| 冷层迁移 / 副本 applier / changefeed 泵 | `storage/migration.rs:704`、`storage/replication/applier.rs:163`、`core/changefeed_subscription.rs:1520` | 阈值 / 副本模式 / 订阅者 |

`adjacency_maintenance.rs:12-20` 是一份诚实的事后复盘："ADR-0026 Phase 5 shipped a per-index CompactionScheduler, but nothing outside the tests ever started one… Compaction therefore never ran in a real database… and every `get_outgoing_edges` call permanently paid the merged (delta) path (Issue #3810 measured 100% of 129,000 adjacency reads on the slow path)." **这就是"性能特性依赖全局布尔状态"的代价**：`frozen_view` 的 8-14ns 快路径只在 delta 与 tombstone **全局为空**时可用，而没人跑 compaction ⇒ 该特性从未在生产生效。

## 8. 并发模型

**不是 actor，也不是 lock-free 教条，而是分层混合**：当前态节点/边/邻接 delta = `dashmap 6.2`（分片 RwLock）；冻结 CSR = `arc-swap 1.9`（读者零锁）；历史存储整体 = `parking_lot::RwLock<HistoricalStorage>`（`db/mod.rs:262`，**一把大读锁**）；提交时钟 = `portable-atomic` 128-bit CAS；快照捕获 = `ArcSwap<HashSet<TxId>>` + `AtomicUsize`；WAL = 条纹环形缓冲 + 每 stripe 锁；向量索引 = `rayon` + `usearch`（C++ FFI）；缓存 = `quick_cache`（TinyLFU）；通道 = `crossbeam-channel`。**异步只在 I/O 边界**（tokio 仅由 `http-server/mcp-server/otlp` 拉入，`Cargo.toml:145,392`），引擎全同步。依赖见 `Cargo.toml:71-91, 238-247`。

**锁顺序是显式契约**（`db/mod.rs:250-260`，与 `CLAUDE.md` Lock Acquisition Order 一致）：`current_timestamp → wal → historical → temporal_indexes → id generators → outgoing → incoming`；持有 adjacency 索引时**不得回调** `historical / wal / current_timestamp`；两者同时需要时先 outgoing 后 incoming。

**最需警惕**：读写路径对历史存储用**同一把 RwLock**。`get_neighbors` 为省锁一次性持读锁给整轮邻接检查（`executor/iterators.rs:1685-1687` 注释："Acquire historical lock ONCE for all edge checks in this call"）——**所有时间遍历与所有提交互斥**，这是吞吐天花板的真正来源，而不是 WAL。

## 9. 性能：宣称 vs 实测

README 表格（`AletheiaDB/README.md:196-208`，自述为 30-212 个 CI 数据点平均）：Node lookup 25.7ns、Edge lookup 25.4ns、Single-hop 185.8ns、**3-hop 24.0µs**、Time-travel 82.8ns、k-NN(1K) 55.3µs、Hybrid 22.5µs、WAL ~100K ops/sec。

而仓库自带的 `benchmarks/history.json`（commit `198c57d`，2026-02-21）给出另一组数：

| bench 名 | point_estimate |
|---|---|
| `target_single_hop/traverse_one_hop` | **42.6 ns** |
| `target_3_hop/traverse_three_hops` | **282.2 ns** |
| `target_time_travel/at_anchor` / `with_5_deltas` / `worst_case_9_deltas` | 282.6 / 275.1 / 286.2 ns |
| `target_batch_insertion/insert_1000_edges` | 781.4 µs ≈ **1.28M edges/sec** |

**3-hop：README 24µs vs history 282ns，差 85 倍。** 两者都不是假的（不同 bench/数据规模/cache 状态），但读者无法从仓库复现 README 的数字。**结论：不要引用 README 的性能行，只引用 `history.json` 的具体 bench 名。** `benchmarks/performance-targets.json:46-49` 也承认绝对值不可靠：真正的门禁是 **MCP round-trip p50 ≤ 2× committed baseline**（相对回归）与 `provenance_write_composed_ratio >= 0.80` 这类"开关特性后的吞吐保持率"。

**memory per edge**：仓库**未发布**该数字，`performance-targets.json` 只有定性的 "Storage overhead < 2X"。可估算下界：每版本固定 `BiTemporalInterval` = 4×HybridTimestamp = **48B 序列化时间元数据**，加 `VersionId(8)+EdgeId(8)+label(4)+source(8)+target(8)+commit_timestamp(12)+两个 Option<VersionId>(16)` ≈ **112B/版本**（不含 delta payload 与哈希表开销）；`anchor_interval=10` 下，一条边更新 9 次 ≈ 1 anchor + 9 delta ≈ 1.1KB+。

## 10. 该抄什么，该避什么

### 10.1 值得直接借用

1. **CommitClock 的 128-bit frontier（in-flight + reservation）**，`core/commit_clock.rs`。抄**推理**而非代码：读者必须能原子地回答"是否有提交在飞"并同时预定自己的戳；额外收益是稳态读快照**零写**（共享已有 reservation）。改造建议：96-bit 位域耦合了 HLC 位宽，可换成 `AtomicU64` epoch + 独立 `AtomicBool in_flight`（Acquire/Release 配对），只要保证"flag 与 epoch 的读取是一次 acquire 对"。
2. **半开区间 + `TIMESTAMP_MAX` 哨兵 + `MAX_VALID_*` 预留区**（`core/temporal.rs:104-126`）：单调、无 off-by-one、可用 `is_current()` 单点判定"是否开放"。但别让 `from()/at()` 这类构造器 panic（§10.2-8）。
3. **`BiTemporalInterval` 作为 `Copy` 的 48B 值类型内嵌版本**（`temporal.rs:414-420`）：省一次间接寻址，`is_visible_at` 编译成 4 次比较。配套的 `commit_timestamp` 冗余（`version.rs:803-807`）同样值得抄——把最热的字段从嵌套结构里提出来。
4. **`GraphView` trait 作为引擎/存储唯一缝**（`query/traits.rs:13-83`）：尤其它把"时间维邻接"与"当前维邻接"**并列**成两个方法，这是正确时间遍历的前提。但必须**在 trait 里就加入 `traverse`/`get_neighbors_at_time`**，否则一定分裂出第二套遍历（已发生）。
5. **`ChangeFeedQuery` 的确定性排序 + 不透明 cursor**（`core/changefeed.rs:577-596`）：排序键 `(tx_time, kind, id, version)` 让分页可重放、可断点续传，是"事件流"型 API 的最小正确设计。
6. **WAL 里 label 存字符串而非 interner id**（`wal/serialization.rs:71-79`）：一句话省掉一整类"重启后 interner 重排导致数据错乱"事故。
7. **manifest 的 applied-frontier watermark + inclusive replay + 幂等重放**（`index_persistence/formats.rs:38-63`）：三条必须同时成立，缺一就丢写或重复写。
8. **文档诚实记录"为什么不用 X"**：`commit_clock.rs:95-101`（拒绝用 `frontier != applied` 推断 in-flight 的理由）、`adjacency_maintenance.rs:12-20`。让后来者不必用血再验证一次。

### 10.2 必须避开（附证据）

1. **两套遍历引擎、语义不一致——最大架构债。** 查询引擎 `TraversalIterator` 枚举**当前**邻接再逐边过滤：`self.current.get_outgoing_edges_iter(node_id)`（`executor/iterators.rs:1708`）→ `edge_visible_at_time(...)`（:1696）；MCP 的 `run_traversal` 在时间模式下直接走时间维邻接 `self.db.get_outgoing_edges_at_time(current_id, vt, tt)`（`mcp/server.rs:4520-4527`）。后果：**`db.query().as_of(v,t).traverse("KNOWS")` 永远无法穿过"自那以后被删除的边"，而同一 DB 的 `traverse` MCP 工具可以。** 这解释了 `CLAUDE.md` 里那句隐晦提醒（"recalling a since-deleted edge requires anchoring *both* dimensions before the deletion"）——它把一个 bug 写成了文档。（唯一例外：`Snapshot::get_outgoing_edges`（`db/snapshot.rs:666`）、`Chronos`、`Hindsight`、`semantic_pathfinding` 走的是时间邻接——正是这种“部分正确”让问题更难被发现。）新引擎必须：**一个遍历算子 + 一个 `neighbors_at(coordinate)` 视图方法**，绝不允许两种邻接来源并存。
2. **历史层 GC 缺失，靠"写失败"兜底。** `max_age_ms` 无消费者，`max_versions_per_entity=1000` 只用来 `return Err(CapacityExceeded)`（`historical/mod.rs:858-873`）。新引擎必须有**基于 watermark 的可回收 MVCC**：`min(活跃读快照)` 以下、且被新 anchor 覆盖的 delta 可折叠/丢弃，否则要么内存爆，要么写入在第 1001 版突然失败。
3. **性能快路径挂在"全局为空"上。** `frozen_view` 的 8-14ns 要求 delta 与 tombstone **全局**为空（`adjacency_maintenance.rs:5-10`），于是策略被迫依赖"写静默检测 + duty-cycle 限速"，而它在 Issue #3810 前根本没启动过。新引擎：**要么永远走合并路径并把它做快**（分支可预测、`SmallVec<[_;8]>` 栈内联、inline tombstone bitmap），**要么把"空"做成 per-shard epoch 而非全局谓词**。绝不要"全局布尔 → 另一条代码路径"。
4. **单链表版本链 + 无索引退化。** `prev_version: Option<VersionId>`（`version.rs:809-811`）+ `MAX_RECONSTRUCTION_DEPTH=1000` + 无索引时 O(N) 线性回溯（`historical/mod.rs:2840-2868`）。新引擎：**per-entity `Vec<Version>`（append-only）+ 单调 `tx_from` 数组二分**；链表只在跨段迁移时有用，且应用 arena index（u32）而非 8B `VersionId+Option`（16B 浪费在 `None`）。
5. **点查内部强制分配 `Vec`。** `find_version_at_point_iter_impl` 实现是 `self.find_version_at_point_impl(...).into_iter()`（`index/temporal/mod.rs:1453-1458`），注释直说是 DashMap guard 逼的（:1436-1447）。一次 as-of 点查分配一个 `Vec`，在 BFS 里被放大 |E| 倍。新引擎：per-entity 索引应可**借用**返回 `&[VersionId]`（epoch/arena 或 `Arc<[T]>` 快照）。
6. **用 DashMap 承担"必须范围扫描/二分"的索引职责。** `TemporalIndexes` 是 `DashMap<EntityId, Timeline>`，只能按实体分片；"某时间窗口内所有变更"（changefeed）退化成 O(V) 全表扫（`historical/mod.rs:2073-2077` 自认："The candidate enumeration is still an O(V) walk of the hot maps"）。新引擎：时间维必须有**有序结构**（BTree / skiplist / 分片时间桶），否则时间范围查询永远全扫。
7. **`RwLock<HistoricalStorage>` 一把大锁贯穿读写。** `db/mod.rs:262` + 遍历时整轮持读锁（`executor/iterators.rs:1685-1687`）；提交必须拿写锁 ⇒ 时间查询与写入完全串行。新引擎：历史层应是**不可变段 + `ArcSwap` 发布**（读永不阻塞写），段内 arena、段间原子链；`parking_lot::RwLock` 只用于"段目录"这种微秒级临界区。
8. **公开 API 里会 panic 的构造器。** `TimeRange::from()` 在 `start > MAX_VALID_TIMESTAMP` 时 panic（`temporal.rs:169-175`），`at()` 同理（:193-199）；更糟的是 `QueryBuilder::valid_time_between` 内直接 `TimeRange::between(start,end).unwrap()`（`builder.rs:689`，`transaction_time_between` 在 :716 同款）。即**用户传一个反序区间就能让进程 panic**。新引擎：区间构造一律返回 `Result`，在 API 边界（parser/HTTP/MCP）统一转结构化错误。
9. **文档与实现的系统性漂移**（会同时误导使用者与下一个 AI agent）：① "BETWEEN ... end (inclusive)"（`cypher/ast.rs:551-554`、`builder.rs:673-674`）vs 半开实现（`temporal.rs:235`、`iterators.rs:1405`）；② `DurabilityMode::default() = Synchronous`（`wal/durability.rs:141-148`）vs `WalConfig` 默认 `group_commit_default()`（`config.rs:169`）——"默认"有两个答案；③ README 3-hop 24µs vs `history.json` 282ns。新引擎：端点语义用 property test 钉死（`contains(start)` 必真、`contains(end)` 必假、`overlaps` 与 `contains` 一致），文档从测试生成。
10. **单 crate 的 feature-flag 迷宫 + 巨大文件。** `src/` 21 个顶层模块；`mcp/server.rs` >1.3 万行、`query/executor/iterators.rs` 8 千行、`storage/historical/mod.rs` 4.5 千行；而 `crates/` 下的成员反而是边缘物（bench/eval/spike）。新引擎：**引擎 / 查询 / 服务必须是三个 crate**，引擎 crate 的依赖树里不应出现 `reqwest/axum/rmcp/usearch`；feature flag 只用于"可选索引/可选语言前端"，不用于"可选存储引擎语义"。
11. **同一份数据存两遍（`nodes` 与 `node_headers`）**（`index/current.rs:88-95`）：收益真实（label 扫描只碰 16B/节点），但维护义务永久——任何 `insert_node/remove_node` 路径漏一处就是"幽灵节点"。新引擎：把 header 做成 `nodes` 的**同一分配块前缀**（struct-of-arrays），或让 label 走单独的 `label -> RoaringBitmap` 倒排。
12. **对 LLM/agent 场景的过度拟合。** 仓库有 MCP token budget、cursor TTL、provenance 过滤、GDPR crypto-shred、RBAC、drift alarm、counterfactual replay…（`Cargo.toml:281-351` + `CLAUDE.md` 的 MCP 工具表）。这些是**产品**不是**引擎**：新引擎应把"双时态 + 版本链 + 快照 + 时间遍历"做到无懈可击，agent 语义放上层 crate，用 `GraphView` 隔离。**别让 token budget 的复杂度渗进 commit path。**

## 11. 如果只能记 5 条

1. 双时态的**正确性核心只有一句**：**tx 轴 append-only、valid 轴可闭合但不可重写、可见性 = 两轴 `contains` 的 AND**（`temporal.rs:540`）。ADR-0061 的"结构版本 carry-forward"（用额外版本把 valid 前缀补回）是该模型在 UPDATE 语义下唯一自洽的补丁，别自己发明。
2. **快照隔离的正确性核心是一个原子决定**："是否有提交在飞" + "我的戳是多少"（`commit_clock.rs:48-72`）。拆开就是 SI 违反。
3. **时间遍历必须建立在时间维邻接上**，而非"当前邻接 + 过滤"。AletheiaDB 同时有正确实现（`TemporalAdjacencyIndex`）与错误实现（`TraversalIterator`），并让错误那条成为公共 `QueryBuilder` 路径——最贵的教训。
4. **GC 不是可选项**。`max_versions_per_entity` 这种"拒绝写入"式背压会在一周后变成线上事故；用 `min(active_snapshot)` watermark 驱动 delta 折叠。
5. **性能数字只能来自 `benchmarks/history.json` 这种机器可读产物**；门禁用"相对 committed baseline 的 p50 回归"（`performance-targets.json:46-49`），不要用绝对微秒。

## 附：关键文件索引

| 主题 | 文件 |
|---|---|
| 时间原语 / 版本记录 | `src/core/temporal.rs`、`src/core/hlc.rs`、`src/core/version.rs`、`src/core/history.rs` |
| 当前态 / 邻接 | `src/storage/current/mod.rs`、`src/index/current.rs`、`src/index/adjacency.rs`、`incremental_adjacency.rs`、`adjacency_maintenance.rs` |
| 历史层 / 时间索引 | `src/storage/historical/mod.rs`（+`slices.rs`/`hooks.rs`）、`src/index/temporal/mod.rs`、`src/index/temporal_adjacency.rs` |
| MVCC | `src/core/commit_clock.rs`、`src/api/transaction/visibility.rs`、`src/api/transaction/write/conflict.rs` |
| 查询 / 门面 | `src/query/{ir,plan,builder,traits}.rs`、`src/query/executor/iterators.rs`、`src/db/{mod,temporal,query,snapshot}.rs` |
| WAL / 持久化 | `src/storage/wal/{serialization,entry}.rs`、`src/storage/index_persistence/formats.rs`、`src/storage/checkpoint.rs` |
| 语法前端 | `src/query/parser.rs`、`src/cypher/{ast,compat}.rs`、`src/sql/temporal.rs`、`docs/query-language-design.md` |
| 性能 | `AletheiaDB/README.md:191-208`、`AletheiaDB/benchmarks/{performance-targets,history}.json` |
