# AeonG 存储架构深度研究

> 研究对象：D:/GithubZhuyanxi/TemporalGraphDB/AeonG（Memgraph fork，分支 vldb，HEAD b780a0c33ae1c156bf4f1a2b2137dd8d16041d75，2024-05-24 "Update paper link"）
> 方法：逐文件阅读源码；所有结论均带 path:LINE 引用；凡未能证实之处在第 12 节单独列出，不做推测性断言。

## 0. 结论速览（TL;DR）

1. AeonG 的"时序存储"**不是一个新引擎**，而是在 Memgraph v2 存储之上外挂了一层：内存中的 undo-delta 版本链（Current Store）+ 一个**独立的 RocksDB 实例**（Historical Store，目录名 history_deltas）。
2. Current/Historical 之间的数据迁移**不是写入时触发**，而是由 **GC 线程**（Storage::CollectGarbage）在版本链变成"对任何活跃事务都不可见"之后，把 delta 序列化成 JSON 写入 RocksDB，然后照常从内存链上摘除。
3. 版本时间不是"提交时间戳"语义，而是 **每个 delta 携带两个时间域 transaction_st（版本开始）与 commit_timestamp（版本结束）**，在提交后由 Storage::Accessor::Commit 逐 delta 回填（src/storage/v2/storage.cpp:1647-1729）。
4. 磁盘上**没有版本链**，只有：(a) 以对象 gid + 时间区间为 key 的 **delta 记录**（JSON）；(b) 每隔 AnchorNum（默认 11）个版本写一次的 **anchor 全量快照记录**（JSON）。读取时把 anchor 作为"基底"，让较新的 delta 优先覆盖，从而在 O(anchor 间隔) 条记录内重建任意时点状态。
5. 时间戳在 key 里以 **取负 + 大端 8 字节** 编码，使 RocksDB 的字典序天然等于"时间倒序"，于是 Seek(prefix) 即可定位"不晚于 t 的最新版本"。
6. 查询语法是 MATCH 子句后缀的 **TT AS <t>** 与 **TT FROM <t1> TO <t2>**（src/query/frontend/opencypher/grammar/Cypher.g4:77-83）。
7. 历史库**不进入** Memgraph 的 snapshot/WAL 体系，靠 RocksDB 自身的 WAL/SST 保证持久化；但内存中的 time-table 索引在重启后丢失（初始化处被注释）。
8. GC 与历史清理是两套独立后台线程：gc_runner_（版本外迁）、reclaim_rocksdb_runner_（历史过期删除）；后者默认关闭，且其时间比较用的是 wall-clock 毫秒，与默认的逻辑时间戳不匹配。

## 1. 代码地图：时序存储到底在哪些文件里

先纠正一个常见误解：本仓库里 **include/ 只保留了 3 个 C 头文件**（mg_procedure.h 等），并不存在 include/mg-kvstore；Memgraph 新版把实现与头文件都放在 src/ 下同名目录。因此"时序存储"的入口是 src/storage/v2 与 src/kvstore。

核心文件（按重要性）：

| 文件 | 关键类/函数 | 职责 |
| --- | --- | --- |
| src/storage/v2/history_delta.hpp | namespace history_delta, class History_delta, struct historyContext, struct historyContextOnce | 历史库的门面；持有 kvstore::KVStore storage_ |
| src/storage/v2/history_delta.cpp | SaveDelta / SaveDeltaAll / SaveAnchorAll / GetVertexInfo / GetEdgeInfo / GetDeleteEdgeInfo / RemoveOldHistory | 全部 KV 编码、解码、时间过滤逻辑（586 行，全部实现集中于此） |
| src/storage/v2/delta.hpp | struct Delta, class PreviousPtr | 内存 undo 记录；AeonG 在此加了 gid / from_gid / to_gid / transaction_st / commit_timestamp / add_info 六个字段 |
| src/storage/v2/mvcc.hpp | ApplyDeltasForRead, PrepareForWrite, CreateAndLinkDelta | MVCC 可见性判定与版本链插入 |
| src/storage/v2/storage.cpp | CollectGarbage<force>, Commit, CommitTimestamp, ReclaimHistoryRentention | 时间戳分配 + 历史外迁的唯一触发点 |
| src/storage/v2/vertex_accessor.cpp / edge_accessor.cpp | AddLabel/RemoveLabel/SetProperty/ClearProperties | 计算 delta 的 transaction_st、维护 num 计数、产生 anchor |
| src/storage/v2/history_vertex.hpp / history_edge.hpp | struct HistoryVertex / HistoryEdge | **只在查询期临时构造**的内存结构（不是持久化格式） |
| src/storage/v2/commit_log.hpp/.cpp | class CommitLog | 用位图维护"最老活跃事务"，GC 安全的水位线 |
| src/kvstore/kvstore.hpp/.cpp | class KVStore | 对 rocksdb::DB 的薄封装（Put/PutMultiple/DeleteMultiple/prefix iterator） |
| src/storage/v2/durability/* | snapshot.cpp / wal.cpp / durability.cpp | Memgraph 原生持久化，AeonG 仅小改以携带 transaction_st |

值得注意的"死代码/半成品"（第 12 节会再提）：src/storage/v2/storage.hpp:571-575 声明了 all_vertex / all_edge / all_vertex_flag / all_edge_flag 四张表，实际被当作"单条查询内的历史结果缓存"使用（storage.hpp:235-293），并非持久层。

## 2. Current Store / Historical Store 的分工与路由

### 2.1 两个 store 的物理形态

- **Current Store**：Memgraph 原生结构 —— utils::SkipList<Vertex> vertices_ / SkipList<Edge> edges_（src/storage/v2/storage.hpp:566-567），每个对象一条 **undo delta 链**（Vertex.delta 为链头，src/storage/v2/vertex.hpp:52；Edge.delta 见 src/storage/v2/edge.hpp:59）。
- **Historical Store**：一个**独立 RocksDB 实例**，路径为 <data-directory>/history_deltas，在 Storage 构造函数里 emplace（src/storage/v2/storage.cpp:434-435；History_delta 的构造函数仅做 storage_(storage_directory)，见 src/storage/v2/history_delta.cpp:210-214）。

两者之间没有"当前表 + 历史表"的双写：写入只进内存，历史库只在 GC 时被批量灌入。

### 2.2 什么触发"版本迁移到历史库"

唯一触发点是 **Storage::CollectGarbage**（src/storage/v2/storage.cpp:2122-2437），由调度器周期执行：gc_runner_.Run("Storage GC", config_.gc.interval, [this]{ this->CollectGarbage<false>(); })（storage.cpp:522-524）。默认间隔：Config::Gc::interval = 1000ms（src/storage/v2/config.hpp:28-29），CLI 侧 --storage-gc-cycle-sec 默认 30s（src/memgraph.cpp:187）。

迁移的判据是"**版本链已经不可能被任何活跃事务需要**"：

    uint64_t oldest_active_start_timestamp = commit_log_->OldestActive();   // storage.cpp:2158
    ...
    auto commit_timestamp = transaction->commit_timestamp->load(...);       // storage.cpp:2198
    if (commit_timestamp >= oldest_active_start_timestamp) break;           // storage.cpp:2199-2201

即：只有 commit_ts 严格小于"最老活跃事务 start_ts"的已提交事务才会被外迁；否则整个循环直接 break（committed_transactions_ 是按 commit 时间有序的 list，见 storage.cpp:1617-1620 的注释与实现）。CommitLog（src/storage/v2/commit_log.hpp:33-77）用一个 8192×64 位的分块位图 + __builtin_ffsl 求最小未完成 id（commit_log.cpp:63-85），这是 GC 水位的唯一来源。

### 2.3 迁移动作（GC 内）

    for (Delta &a : transaction->deltas) {                                  // storage.cpp:2205
      auto start = a.transaction_st; auto commit = a.commit_timestamp;      // 2206-2207
      if (a.transaction_st != a.commit_timestamp)                           // 2208
        saved_history_deltas_->SaveDelta(a.gid, a.to_gid, start, commit, a, name_id_mapper_);  // 2209
    }
    ... 把 transaction->gid_anchor_edge_ / gid_anchor_vertex_ 序列化成 VA:/EA: 记录 ...   // 2214-2252
    saved_history_deltas_->SaveDeltaAll();                                  // 2303  -> 一次 WriteBatch
    saved_history_deltas_->SaveAnchorAll(gid_anchor_all_);                  // 2304  -> 再一次 WriteBatch

随后才是原生 Memgraph 的"摘链"流程（storage.cpp:2320-2436，注释详细解释了为什么要持对象锁并二次校验），被摘下的 delta 列表被移入 garbage_undo_buffers_（storage.cpp:2433-2436）等待下一轮释放。

**注意顺序**：先写 RocksDB（SaveDeltaAll，WriteBatch，storage.cpp:2303），再摘内存链（2353 起）。因此崩溃发生在两者之间只会导致"重复外迁"，不会丢历史；而若 RocksDB 写入失败，仅打印 Couldn't save delta!（history_delta.cpp:440-442），**没有回滚也没有重试**，历史会静默丢失。

### 2.4 写路径（从 Cypher 到磁盘）

    1) CreateVertex / CreateEdge / SetProperty / AddLabel ...
       -> Storage::Accessor::CreateVertex(src/storage/v2/storage.cpp 内) 产生首个 DELETE_OBJECT delta（mvcc.hpp:96-104）
    2) VertexAccessor::SetProperty / AddLabel(vertex_accessor.cpp:101-175, 380-470)
       EdgeAccessor::SetProperty (edge_accessor.cpp:94-157)
         a. PrepareForWrite 做写-写冲突检测（mvcc.hpp:78-89）
         b. 沿链找"上一个非边 delta"取 ts，处理本事务内连写（ts==transaction_id 时复用 transaction_st）
         c. 维护 vertex->num 计数；num > config_.AnchorNum 时把**当前（写前）全量状态**塞进 transaction->gid_anchor_vertex_
         d. CreateAndLinkDelta 压入 undo delta（mvcc.hpp:109-177），并写 delta->transaction_st = ts
    3) Commit：WAL(可选) -> 设 commit_timestamp -> CommitLog::MarkFinished(start_ts)
       （storage.cpp:1613-1637）
    4) 提交后回填：每个 delta.commit_timestamp = 提交时间戳；transaction_st==0 者置为 commit+1
       （storage.cpp:1650-1687 逻辑时钟分支 / 1690-1729 wall-clock 分支）
    5) GC（数秒后）：把 delta 序列化成 JSON 写入 RocksDB（history_delta.cpp:459-557）

也就是说 **写路径完全不碰 RocksDB**：延迟 = GC 周期；RocksDB 只是"回收站式的物化视图"。

## 3. MVCC：时间戳、版本链与"在时刻 t 查找版本"

### 3.1 时间戳怎么分配

两个计数器都来自同一个单调量 timestamp_（初值 kTimestampInitialId=0，src/storage/v2/transaction.hpp:30；成员定义 storage.hpp:589）：

- **start_timestamp**：CreateTransaction 中 start_timestamp = timestamp_++（storage.cpp:2104-2117，主库分支；副本库固定为 timestamp_）。
- **commit_timestamp**：Storage::CommitTimestamp() 直接 return timestamp_++（storage.cpp:2813-2820），若调用方指定 desired_commit_timestamp（复制场景）则取指定值并把 timestamp_ 推到 max+1。
- **transaction_id**：transaction_id_++，初值 kTransactionInitialId = 1<<63（transaction.hpp:31，storage.hpp:590）。这个"高位为 1"的设计让"未提交 delta 的 timestamp"天然大于任何已提交时间戳，从而 mvcc.hpp:47-49 能用 ts < kTransactionInitialId 判断"已提交"。

由于 start 与 commit 共用一个计数器，相邻提交时间戳通常差 2，版本区间 [commit_ts, next_commit_ts) 中会夹杂一个"空"时间点，不影响正确性。

**real_time_flag（--real-time-flag，默认 false，src/memgraph.cpp:163、1148）** 会把上面的逻辑时钟换成 wall-clock 毫秒：storage.cpp:1690-1729 直接用 system_clock 毫秒赋给 transaction_st / commit_timestamp。这解释了为什么仓库里同时存在两种时间语义，也是第 9 节 retention 隐患的根源。

### 3.2 版本链布局（内存）

    Vertex/Edge  --delta-->  Delta_n(最新) --next--> Delta_{n-1} --> ... --> Delta_0(最老)
                                   |prev(带 tag 的指针)                 
                                   +--> Vertex / Edge / 上一条 Delta

- Delta 结构见 src/storage/v2/delta.hpp:123-248：action(9 种)、timestamp(指向事务的原子量)、command_id、prev(PreviousPtr)、next(atomic)、**gid / from_gid / to_gid / transaction_st / commit_timestamp / add_info**。
- PreviousPtr（delta.hpp:36-105）把类型塞进指针低 2 位（kDelta=01/kVertex=10/kEdge=11），以便 O(1) 找到链主对象加锁 —— 这是 Memgraph 原生设计，AeonG 未改。
- 新 delta 总在链头（mvcc.hpp:170-176），**undo 语义**：SET_PROPERTY 里存的是**旧值**（见 vertex_accessor.cpp 中 current_value 的取用与 edge_accessor.cpp:142-149），所以"往回应用 delta"= 回到过去。

### 3.3 内存中的"时刻 t 查找"

AeonG 没有复用 ApplyDeltasForRead 做时间旅行，而是另写了 **getDeadInfo2**（history_delta.cpp:347-398）：从 current_vertex_.getDeltas()（链头=最新）出发，对每条 delta 取 (transaction_st, commit_timestamp) 做 TemporalCheck，命中就通过 CreateHistoryVertexFromDelta（storage.cpp:646-668）生成一个 HistoryVertex。**它从"当前属性"开始，边走边覆盖旧值**（history_delta.cpp:368-376），因此遍历顺序必须由新到旧。

### 3.4 时间谓词（三个语义只实现两个）

    // history_delta.cpp:70-87
    bool TemporalCheck(obj_ts, obj_te, c_ts, c_te, type)
      type=="as of"       -> obj_ts <= c_ts && obj_te >  c_te   // c_ts==c_te==t
      type=="from to"     -> obj_ts <  c_te && obj_te >  c_ts   // 半开区间相交
      type=="between and" -> obj_ts <= c_te && obj_te >  c_ts

type 字符串由 operator.cpp 在运行期赋值：types = (ts==te ? "as of" : "from to")（src/query/plan/operator.cpp:495、841、1410）。**"between and" 分支永远不会被产生**，是死分支（这一点 README 未提）。

### 3.5 历史库中的"时刻 t 查找"（Seek 方向是关键）

以顶点为例（history_delta.cpp:292-344）：

    1) anchor_prefix = "VA:" + gid + ":" + enc(+c_te)
       iter_begin = storage_.starts(anchor_prefix)      // rocksdb Seek(prefix)
    2) 若找到且 gid 匹配：tmp_info = anchor 的 JSON（全量基底）
       va_ts = 解码出的 (+start)，随后 va_ts = -va_ts
       delta_prefix = "VD:" + gid + ":" + enc(-start_anchor)
       vd_iter_begin = storage_.starts(delta_prefix)
    3) 从该 delta 起**向前**遍历（= 时间由新到旧），逐条：
         object_ts = -ts, object_te = -te                // 解码回正数
         if (gid 不匹配) break; if (object_te < c_ts) break;
         if (need_combine) { combineVertex(tmp_info, current_info); tmp_info = current_info; }
         if (TemporalCheck(...)) { 收集; if (type=="as of") break; }

combineVertex（history_delta.cpp:152-180）只把"较新记录缺失的键"从较旧记录补进来（SP=属性、L=标签），因此**较新记录显式写过的属性优先**。这与 undo 语义吻合：某属性的旧值对区间 [object_ts, object_te) 有效，未被后续 delta 覆盖的键则继承自更新版本。

> 诚实说明：anchor 的选取方向与该重建逻辑并不自洽（详见第 12.2 节），我无法仅凭静态阅读断定其意图，也没有运行验证。

## 4. Anchor + Delta：确实存在，但"anchor"含义与直觉不同

### 4.1 何时产生 anchor

anchor **不在 GC 时计算**，而是在**写入路径**上顺手抓取"写前全量快照"：

    // vertex_accessor.cpp:137-148（AddLabel，RemoveLabel/SetProperty 同构）
    vertex_->num += 1;
    if (vertex_->num > config_.AnchorNum) {          // 默认 11，config.hpp:34 / memgraph.cpp:157
      vertex_->num = 1;
      auto maybe_labels     = vertex_->labels;
      auto maybe_properties = vertex_->properties.Properties();
      ts = before_delta->commit_timestamp;           // 上一版本的开始时刻
      transaction_->gid_anchor_vertex_[{gid, ts}] = {maybe_properties, maybe_labels};
    }

边的版本同构但更简单（edge_accessor.cpp:116-127 与 180-191）：只存 properties，无标签。之后在 GC 里由 storage.cpp:2214-2252 把这些 map 序列化，键由 History_delta::getPrefix 生成：

    // history_delta.cpp:559-564
    key = ("VA:" | "EA:") + gid + ":" + enc(+start) + ":" + enc(+start)

注意 **start 列与 commit 列相同**，也就是说 anchor 在键空间里被写成"零宽度区间"，与 delta 的 [start, commit) 形式刻意区分。

### 4.2 anchor 记录的内容（编码）

顶点 anchor（storage.cpp:2231-2252）：

    {"SP": {<属性名>: <JSON 值>, ...}, "L": [["AL","Label1"], ...]}
边 anchor（storage.cpp:2216-2229）：{"SP": {...}}（无 L、无 Fid/Tid）

属性名走 NameIdMapper::IdToName（storage.cpp:2222、2239、2247），即**落盘的是字符串而非 id**；值走 history_delta.cpp:21-66 的 SerializePropertyValue（类型 TimeData 单独打 {"type":1,"value":{"type":x,"microseconds":y}}）。**没有 schema 版本号、没有压缩、没有长度前缀**，整条记录是 nlohmann::json::dump() 的文本。

### 4.3 delta 记录的内容

见 SaveDelta 的 switch（history_delta.cpp:459-557）：

| Delta::Action | 记录形态 | 备注 |
| --- | --- | --- |
| RECREATE_OBJECT | data = delta.add_info（删除瞬间的全量快照）+ 顶点加 "R":"R" | add_info 在 storage.cpp:875-893（DeleteVertex）、1005-1022（DetachDeleteVertex）、1472-1481（DeleteEdge）填充 |
| SET_PROPERTY | {"SP": {name: value}}，value 是**旧值** | history_delta.cpp:470-477 |
| ADD_LABEL / REMOVE_LABEL | {"L": [["AL"|"RL", name]]} | 478-491 |
| ADD_OUT_EDGE / ADD_IN_EDGE | {<edgeId>: {"Type":"AOE"|"AIE","edgeType":...,"edgeId":...,"fromGid":...,"toGid":...}} | 492-504，落在 VE: 前缀 |
| DELETE_OBJECT / REMOVE_*_EDGE / 其它 | **直接 return，不落盘** | 505-506（default 分支） |

随后统一补：TT_TS = start，TT_TE = commit（history_delta.cpp:545-546）；若是边则再补 Fid/Tid（508-511）。

前缀选择逻辑只有一行（history_delta.cpp:512）：

    prefix = to_gid ? "ED:" : (edge_flag ? "VE:" : "VD:");

即：**边自身属性/存亡 -> ED:**；**顶点邻接表变化 -> VE:（挂在顶点 gid 下）**；**顶点属性/标签 -> VD:**；**anchor -> VA:/EA:**（history_delta.cpp:197-207）。

### 4.4 有没有"delta 合并/压实"？

**没有**。全仓库没有任何把多条 delta 合并成一条的代码。唯一的"约简"就是 anchor：每隔 AnchorNum 个版本插入一个全量点，使任意时刻的重建成本上界为 O(AnchorNum) 条记录。这实际是"分段全量 + 段内增量"，而非纯 anchor+delta 链，也**没有** delta 的物理删除（只有 12.1 描述的 retention 全量清理）。

## 5. 磁盘布局 / KV 引擎 / Key 编码

### 5.1 引擎

- rocksdb::DB，Options 只设了 create_if_missing = true 与 **write_buffer_size = 640 << 20（640 MiB）**（src/kvstore/kvstore.cpp:32-35）。其余全默认：无 prefix_extractor、无 Bloom、无 column family、无压缩策略调优、无 rate limiter。
- 批量写走 rocksdb::WriteBatch（kvstore.cpp:56-63、95-106），读走 db->Get（65-70），前缀扫描走迭代器（117-135），支持 SeekToLast（137-149）与 Prev（168-172）。
- **没有 KeyEncoder 类**（问题里的 grep KeyEncoder 在本仓库不存在）；AeonG 的 key 是手写字符串拼接，见下。

### 5.2 Key 编码（这是整个设计最值得抄的部分）

    类型前缀(3B)  gid(十进制 ASCII)  ":"  enc(t1)(8B)  ":"  enc(t2)(8B)

enc 的实现（history_delta.cpp:106-126）：

    int64_t swap64(int64_t v) { ...按字节反转，即大端化... }
    std::string uint_convert_to_string(int64_t t, bool) {
        auto test = swap64(t); memcpy(buffer, &test, 8); return std::string(buffer, 8);
    }

而调用方传入的是**取负后的时间**：delta 键用 enc(-start) 与 enc(-commit)（history_delta.cpp:541-543）；anchor 键用 enc(+start)（559-563）。

效果：同一 gid 下，**key 的字典序 = 时间的倒序**。于是：

- starts("VD:<gid>:enc(-c_te)") 直接落在"开始时间 ≤ c_te 的最新一条 delta"上（因为 -start 越大 ⇔ start 越小，Seek 找第一个 ≥ 目标 ⇒ 第一个 start ≤ c_te 的键）；
- 前缀迭代即"沿时间轴回溯"，无需二级索引、无需在值里存时间（尽管值里也存了 TT_TS/TT_TE 冗余）。

**代价与坑**：gid 用十进制 ASCII，导致键长可变、跨 gid 的字典序与数值序不一致；迭代器只校验前 3 字节前缀（kvstore.cpp:131-134 用 prefix.substr(0,3)），所以每种查询都必须自己再判 gid（history_delta.cpp:235、257、309、330、415）——漏判就会串对象。

### 5.3 前缀清单（history_delta.cpp:197-207）

| 前缀 | 含义 | 是否真的被写入 |
| --- | --- | --- |
| VD: | 顶点属性/标签 delta | 是 |
| VA: | 顶点 anchor | 是 |
| VE: | 顶点邻接（边增删）delta | 是 |
| ED: | 边 delta | 是 |
| EA: | 边 anchor | 是 |
| D: | kDeltaPrefix | **否**（仅 HasDeltas() 用它做存在性探测，history_delta.cpp:565，必然恒 false） |
| R: | kRecreatePrefix | **否**（定义了但从未使用） |
| VT: / ET: | 时间表索引 | **只读不写**（GetTimeTableAll 读 275-289，但全仓库没有写入点） |

### 5.4 值格式

全部是 nlohmann::json 的**文本**（dump()）。没有二进制编码、没有 varint、没有共享字典。属性名以明文字符串重复出现在每条记录里——这是后面"存储放大"的主因之一（第 10 节）。

## 6. 恢复与持久化

### 6.1 两条互不相干的持久化路径

1. **Current Store**：Memgraph 原生 durability —— snapshot（snapshot.cpp）+ WAL（wal.cpp），通过 durability::RecoverData 在启动时重放（storage.cpp:464-475 调用，durability.cpp:163-200 实现）。
2. **Historical Store**：RocksDB 自己的 WAL/SST，随进程退出自然持久；Storage 构造时直接 Open（storage.cpp:435），**不做任何 recovery 钩子**。

### 6.2 snapshot 里带了什么时间信息

AeonG 只加了两处 WriteUint：

- 边：snapshot.WriteUint(edge.transaction_st)（durability/snapshot.cpp:752），随后才是 from_gid / to_gid（753-754）；
- 顶点：snapshot.WriteUint(vertex.transaction_st)（snapshot.cpp:795）。

**没有**序列化 undo delta 链、没有每条 delta 的 transaction_st/commit_timestamp。因此从 snapshot 恢复后，对象只剩"当前版本 + 当前版本开始时刻"，内存里**没有任何历史版本**可查，只能依赖 RocksDB 里已外迁的部分。

### 6.3 WAL 里带了什么

WAL 沿用 Memgraph 的 redo-marker 格式（src/storage/v2/durability/wal.cpp:40 的格式注释、99-160 的 VertexActionToMarker/MarkerToWalDeltaDataType 映射），**没有 gid / transaction_st / commit_timestamp 字段**。也就是说：崩溃后通过 WAL 重放出来的 delta，其 transaction_st 与 commit_timestamp 都是 0，而 GC 的筛选条件是 transaction_st != commit_timestamp（storage.cpp:2208）——这些重放出来的版本**永远不会被外迁到历史库**，其历史在崩溃点附近存在缺口。这是我认为最值得在新实现里修掉的 durability 漏洞（静态推断，未做崩溃实验验证）。

### 6.4 快照/检查点

- 周期快照：snapshot_runner_.Run("Snapshot", snapshot_interval, ...)（storage.cpp:510-521），间隔默认 2 分钟（config.hpp:51），保留 3 份（config.hpp:52）。
- 手动快照：CREATE SNAPSHOT / SNAPSHOT 语法（MemgraphCypher.g4:301、368），最终走 Storage::CreateSnapshot（storage.cpp:2760-2782），它**只**快照 Current Store。
- 历史库没有 checkpoint 概念，也没有与 snapshot 的对齐点（LSN/时间戳水位），因此"快照 + 历史库"在时间上可能不一致。

## 7. 查询引擎的 time travel 支持

### 7.1 语法（实测于 AST/语法文件）

    // src/query/frontend/opencypher/grammar/Cypher.g4:77-83
    cypherMatch : OPTIONAL? MATCH pattern where? tt? vt? ;
    tt : TT AS as_literal=literal
       | TT FROM from_literal=literal TO to_literal=literal ;
    vt : VT AS as_vliteral=literal
       | VT From from_vliteral=literal TO to_vliteral=literal ;

MemgraphCypher.g4:20 通过 import Cypher; 把该规则引入实际编译的语法（CMake 生成的是 MemgraphCypher.g4，见 src/query/CMakeLists.txt:66、84-88）。TT 是词法记号 TT : T T（CypherLexer.g4:136），因此大小写不敏感。

实际写法是 **MATCH 子句的后缀**：

    MATCH (n: User {id: $id}) TT AS $t RETURN n
    MATCH (n: User)-[e]->(m)  TT FROM $t1 TO $t2 RETURN n,e,m
    MATCH (n:Person {id:1})-[:IS_LOCATED_IN]->(p) TT AS 1700000000000 RETURN n.firstName

（后者是真实生成的查询，见 tests/benchmarks/T-LDBC/create_temporal_query.py:86 与 tests/benchmarks/README.md:48-51。）

**注意差异**：README/tests 文档写的是 "TT AS OF $t"，而语法只接受 "TT AS"（"OF" 不在规则里）。文档与实现在此不一致，以语法为准。
- 另外 vt（VT AS ...）规则虽在语法中，但 cypher_main_visitor 只实现了 visitTt（src/query/frontend/ast/cypher_main_visitor.cpp:2166-2177），**没有 visitVt**，该分支实际上是死语法。

### 7.2 AST 到执行期的参数传递（有点"绕"）

    Tt 节点(tt_left_, tt_right_)                       ast.lcp:361-371
      -> Matching.history_infos_                       plan/preprocess.cpp:132-134
      -> Planner 里做 ParameterLookup 解出两个 token 位置  plan/planner.hpp:155-165
      -> CachedPlan.history_info_ (pair<int,int>)      cypher_query_interpreter.hpp:133-152
      -> interpreter：interpreter_context->addition / addition_right = AtTokenPosition(...).ValueInt()
                                                       src/query/interpreter.cpp:1123-1127
      -> ExecutionContext.addition / addition_right    src/query/context.hpp:79-80
      -> 各 Cursor 里读 *context.addition 组装 historyContext_（c_ts/c_te/types）
                                                       operator.cpp:487-497、835-845、1404-1412

即：**时间不是执行算子里的表达式求值，而是"参数 token 位置"的整数直取**。因此传入的必须是整型字面量或整型参数（ValueInt()），日期字符串不被支持。

### 7.3 算子层面的改动

- **ScanAllCursor::Pull**（operator.cpp:468-570）：若 context.addition 存在，则对每个顶点先调 addHistoryVertex，把"当前版本 + 内存历史版本 + KV 历史版本"依次压入 history_add_ 队列再吐给上层（499-523）。
- **addHistoryVertex**（operator.cpp:388-435）：先判断当前版本是否落在窗口内（399-410，含 obj_ts>=obj_te 的兜底），再 getDeadInfo2 取内存 delta 版本（415-421），再 GetHistoryDelta()->GetVertexInfo 取 KV 版本（423-433）。三路结果用同一个 list 串起来。
- **addHistoryEdge / addHistoryDeleteEdges**（operator.cpp:990-1100）：Expand 时同理；被删除的边通过 VE: 段（GetDeleteEdgeInfo，history_delta.cpp:400-430）找回。
- **结果缓存（注意：挂在 Storage 上，跨查询共享）**：all_edge / all_vertex + flag 集合，键为 (gid, c_ts, c_te)（storage.hpp:235-293）。ClearHistory 存在但调用点被注释（interpreter.cpp:1008），saveHistoryEdge 里 new 出来的对象也没有 delete —— 长期运行的实例会**持续泄漏**。

### 7.4 对外暴露的时间元数据

Bolt 序列化时给每个顶点/边**额外注入两个合成属性**（src/glue/communication.cpp:196-199、223-226）：

    transaction_ts = 对象当前版本的 transaction_st
    transaction_te = INT64_MAX（表示"仍有效"）

这解释了 vertex_accessor.hpp:84-85 里 tt_te() 恒返回 UINT64_MAX 的写法：**Current Store 里的对象一律被视作区间右端开放**。

## 8. GC / retention：两个后台线程

| 线程 | 注册位置 | 周期 | 作用 | 默认 |
| --- | --- | --- | --- | --- |
| Storage GC | gc_runner_.Run(...) storage.cpp:522-524 | Config::Gc::interval=1000ms（config.hpp:29）；CLI --storage-gc-cycle-sec 默认 30s（memgraph.cpp:187） | 把不可见版本外迁到 RocksDB 并摘链 | **开启** |
| Rocksdb GC | reclaim_rocksdb_runner_.Run("Rocksdb GC", ...) storage.cpp:505-508 | --retention-interval-sec 默认 60s（memgraph.cpp:165-168） | RemoveOldHistory：按保留期删除历史 key | **关闭**（--retention-on-startup 默认 false，memgraph.cpp:164） |

强制 GC：Storage::FreeMemory() 调 CollectGarbage<true>（storage.cpp:2803-2811），force 版本会尝试拿 main_lock_ 的写锁，失败则退化为 <false>（2124-2130）。

### 8.1 retention 的实现与三个疑点

    // history_delta.cpp:568-585
    now_ms  = system_clock now in ms;
    clean_timestamp = now_ms - retention_period.count();
    for (auto it = storage_.begin(); it != storage_.end(); ++it) {     // 全库扫描！
      auto [gid, ts, te] = string_convert_to_uint(it->first, ...);     // 解析所有前缀的键
      te = te > 0 ? te : -te;
      if (te <= clean_timestamp) delete_keys.push_back(it->first);
    }
    storage_.DeleteMultiple(delete_keys);                              // 单次 WriteBatch

疑点一：**逻辑时钟 vs wall-clock 混用**。默认 real_time_flag=false 时，键里的时间是小整数（逻辑计数），而 clean_timestamp 是 1.7e12 量级的毫秒，于是 te <= clean_timestamp **恒真**，一旦启用 retention 就会把整个历史库清空。只有当 --real-time-flag 打开时该比较才有意义。
疑点二：**全库 All 扫描**并解析前缀各异的键（含 VA:/VE:/ED:），string_convert_to_uint 用 std::stoi 解 gid（history_delta.cpp:128-150），对不合格式的键会抛异常或错解；没有按前缀分族处理。
疑点三：**没有任何索引/墓碑**，删除是按 key 逐个 Delete 进 batch，属于 O(N) 的破坏性清理，且与 GC 外迁线程无协调（可能删掉刚写入的记录？——由于 clean_timestamp 远小于新写入时间，实际不会，但代码层面没有互斥）。

## 9. README 与论文的设计主张

README.md:3-9 的核心表述（逐字要点）：

- "hybrid storage engine"：**current store** 保存当前图，**historical store** 保存"在 MVCC 管理下从 current storage 迁移出来的历史图"；
- "native temporal query engine" 处理带一致性保证的时序查询；
- 四条 Contributions（README.md:13-16）：past time point/range 上的快速查询、**小的历史存储开销**、原生支持 transaction time、ACID。

README.md:117-129 明确点名了实现改动（与我的阅读一致，但有两处名称漂移）：

- 时间戳进入 Vertex / Edge / Delta；
- 数据迁移写在 Storage::CollectGarbage()；
- historical_delta.cpp 负责"把 delta 转成 KV 格式写入 RocksDB"；
- 查询侧："在 ScanAllCursor.Pull() 中引入 AddHistoricalVertices()"、"在 ExpandCursor.Pull() 中引入 AddHistoricalEdges()"。
  **实际函数名是 addHistoryVertex / addHistoryEdge（operator.cpp:388、990），全仓库不存在 AddHistoricalVertices / AddHistoricalEdges**（grep 结果为 0）。

README.md:147-153 公开的三个 AeonG 专属 flag：--retention-period-sec（默认 0，README 说 0 表示关闭）、--retention-cycle-sec（默认 60）、--anchor-num（默认 0 表示"使用我们的多 anchor 策略"）。**代码实现与文档不一致**：memgraph.cpp:157-171 的默认值是 anchor_num=11、retention_period_sec=15、retention_interval_sec=60；且 MultipleAnchorFlag 被硬编码为 false（transaction.hpp:34），AnchorNumLists{10,100,1000}、HotNumLists{1000,10000,100000}（transaction.hpp:32-33）无人使用——所谓"多 anchor 策略"在本分支**未实现**。

论文：**docs/aeong-extended-version-vldb24.pdf**（"AeonG: An Efficient Temporal Graph Database"，VLDB 2024 扩展版）确实存在于仓库（本报告按要求未解析其内容）。README.md:117 另给出 arXiv 链接 https://arxiv.org/abs/2304.12212。凡是论文里的性能/开销数字，本报告一律不引用、不转述。

## 10. 基准与数字

**仓库内没有任何已发表的吞吐/延迟/存储放大数字**。我能确认的只有"测量方法"：

- 存储占用口径：tests/scripts/create_temporal_database.py:39-70 把 **snapshot 文件大小** 加上 **history_deltas 目录下 .log + .sst 文件大小** 作为总占用；对 clockg 变体则累加 history_deltas1..4 与 history_copy1（62-70）——说明作者自己也在对比多种历史库布局。
- 延迟口径：tests/scripts/evaluate_temporal_q.py 报告 temporal query 的平均延迟（README.md:95-103）。
- 工作负载规模（tests/benchmarks/README.md:7-19）：mgBench small 10,000 点 / 121,716 边；LDBC sf1 3,181,724 点 / 17,256,038 边（AeonG 选用）；gMark 每图 100K 节点 + 320K 更新操作。
- 查询集：T-mgBench 4 条（Q1/Q3 用 TT AS，Q2/Q4 用 TT FROM ... TO，README.md:46-51）、T-LDBC 7 条 IS 查询加 TT AS、T-gMark 注入 "FOR TT AS OF t"。

**可以指出的结构性放大源**（定性，非实测）：(a) 每条记录重复属性名字符串；(b) 同一次属性变更在 VD: 里一条、邻接变更在 VE: 里再一条；(c) 每次 anchor 存全量属性；(d) 每条记录冗余 TT_TS/TT_TE；(e) 键里 gid 用十进制 ASCII。粗算一条单属性更新的 VD 记录在 60-120 字节量级（键 20-30B + JSON 40-90B），而原生 Memgraph delta 在内存里是定长结构体 + 一次 PropertyValue。

## 11. 一次完整读路径的例子（把上面串起来）

    MATCH (n:User {id:42}) TT AS 1700000000000 RETURN n

1. 语法：cypherMatch 末尾的 tt 规则匹配，visitTt 建 Tt 节点，左右都指向同一 literal（cypher_main_visitor.cpp:2169-2172）。
2. 预处理：history_infos_ = (left, right)（preprocess.cpp:134）；planner 解析成两个参数 token 位置（planner.hpp:155-165）。
3. 执行：ScanAllCursor 读 context.addition -> c_ts = c_te = 1700000000000，types = "as of"（operator.cpp:493-495）。
4. addHistoryVertex：
   - 当前版本 [transaction_st, +inf) 是否包含 t？是则直接返回当前 VertexAccessor（operator.cpp:399-410）；
   - 否则 getDeadInfo2 走内存链，命中则 CreateHistoryVertexFromDelta（history_delta.cpp:347-398 + storage.cpp:646-668）；
   - 仍未命中则 GetVertexInfo 走 RocksDB：Seek VA: -> 取 anchor -> Seek VD: -> 逐条 combineVertex + TemporalCheck（history_delta.cpp:292-344）。
5. 输出：HistoryVertex 被包成 TypedValue，Bolt 序列化时附加 transaction_ts/transaction_te（communication.cpp:196-199）。

## 12. 未能确认 / 明显可疑之处（诚实清单）

### 12.1 高置信度的"半成品/死代码"

1. kDeltaPrefix="D:"、kRecreatePrefix="R:" 从未写盘（history_delta.cpp:197-198）；HasDeltas() 因此恒为 false（565）。
2. VT:/ET: 时间表**只读不写**（274-290 读，无写入点）；初始化处的 GetTimeTableAll() 被注释（storage.cpp:437），所以重启后 vertex_time_table_/edge_time_table_ 一定为空。
3. "between and" 时间谓词无产生者（见 3.4）。
4. vt 语法无 visitor（见 7.1）。
5. MultipleAnchorFlag=false 且多 anchor 策略未接线（见第 9 节）。
6. storage.hpp:571-575 的 all_vertex/all_edge 被当作查询缓存使用，与"持久历史"无关；且 new 出的对象无 delete、ClearHistory 调用被注释（interpreter.cpp:1008）。

### 12.2 anchor 选取方向不自洽（无法确认意图）

GetVertexInfo / GetEdgeInfo 用 **enc(+c_te)** 去 Seek anchor（history_delta.cpp:297、223），而 anchor 键里存的是 **enc(+start)**（559-563）——两者同向，Seek 命中的是"**start ≥ c_te 的第一个 anchor**"，而不是直觉上"start ≤ c_te 的最近 anchor"。代码里既没有 Prev 回退（kvstore 支持 operator--，但此处未用），也没有对命中 anchor 再校验；随后仅用 va_ts >= c_te 做一次判断（313-321）。
按 combineVertex 的"新值优先、旧值补缺"语义，正确的基底应当是"不晚于窗口的最全快照"。当前实现会拿到一个可能位于查询时刻**之后**的 anchor，从而让"自 anchor 以来从未被修改过的属性"取到未来的值。**这看起来是 bug，但我没有运行验证，也无法排除作者依赖某种调用序（例如 c_te 恒为区间右端）。请勿据此认为已确认缺陷。**

### 12.3 其它无法确认项

- **崩溃一致性**：无法确认 RocksDB 写入失败（SaveDeltaAll 返回 false 仅打印日志，history_delta.cpp:439-442）后的补偿路径——代码里没有。
- **WAL 重放后的历史缺口**（6.3）是静态推断；未做崩溃实验。
- **并发**：多个 Accessor 同时触发 GC？CollectGarbage 用 gc_lock_（storage.cpp:2153-2156）串行化；但 SaveDeltaAll / SaveAnchorAll 与查询期 GetVertexInfo 之间没有锁，依赖 RocksDB 的快照读语义（用的是默认 ReadOptions，无 snapshot）。是否会产生"读到半个事务的历史"，未验证。
- **内存序**：delta->transaction_st / commit_timestamp 是普通 uint64_t 而非 atomic，写于提交后、读于 GC 与查询线程；代码依赖 committed_transactions_ 的锁与 happens-before，但在我看来没有严格的同步论证。
- 硬编码调试路径：storage.cpp:2183-2186 与 snapshot.cpp:695-697 无条件打开 **/home/hjm/history_info/*.txt**（GC 每轮都 open，即使 prinfFlag=false）。这属于实验残留，在别的机器上会静默失败（ofstream 不抛异常）。

## 13. 对新 Rust 实现的启示（详见最终回复，此处仅列条目）

- 抄：key 里"取负 + 大端"的时间编码、前缀即索引、anchor 分段的读放大上界、GC 水位用最老活跃事务、事务外迁而非写入双写。
- 别抄：JSON 文本值格式、把历史库排除在 snapshot/WAL 之外、retention 与逻辑时钟混用、anchor 选取方向、挂在 Storage 上的查询缓存、无条件 open 调试文件、无 compaction 的"delta 只增不减"。

---

## 附录 A：一页速查表

| 问题 | 答案 | 证据 |
| --- | --- | --- |
| 历史库在哪 | <data-dir>/history_deltas（独立 RocksDB） | storage.cpp:434-435 |
| 何时迁移 | GC 周期内，commit_ts < oldest_active | storage.cpp:2198-2211 |
| 版本时间字段 | Delta.transaction_st / commit_timestamp | delta.hpp:230-232 |
| 时间戳来源 | 单一 timestamp_ 计数器，start 与 commit 共用 | storage.cpp:2104-2117, 2813-2820 |
| anchor 间隔 | Config::Items::AnchorNum = 11 | config.hpp:34; vertex_accessor.cpp:137-148 |
| key 编码 | 前缀 + gid + ":" + enc(-start) + ":" + enc(-commit)，enc=取负+大端 | history_delta.cpp:106-126, 541-543 |
| 值格式 | nlohmann::json 文本 | history_delta.cpp:21-66, 463-556 |
| 语法 | MATCH ... TT AS t / TT FROM t1 TO t2 | Cypher.g4:77-83 |
| 时间语义 | "as of" 与 "from to" 两种 | history_delta.cpp:70-87; operator.cpp:495 |
| 历史清理 | RemoveOldHistory，默认关闭 | history_delta.cpp:568-585; memgraph.cpp:164 |
| 持久化 | RocksDB 自身 WAL；不进 Memgraph snapshot | snapshot.cpp:750-755, 793-796 |
