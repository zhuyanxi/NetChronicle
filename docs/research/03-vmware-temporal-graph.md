# VMware 内存时序属性图 领域模型深度研究

> 研究对象：VMware `in-memory-property-aware-temporal-graph`（BSD-2-Clause；2023-03-10 单次功能提交 `73f9701 Addding full source code to github repository`，仓库总共只有 1 个功能提交 + 1 个 merge）。
> 代码规模：40 个 `.java` 文件、约 3,150 行（`src/main` 25 个源文件、`src/test` 12 个、`src/jmh` 3 个 benchmark）。
> 标注约定：本文所有 `src/...` 路径均相对于 `in-memory-property-aware-temporal-graph/`。
> 方法学：本机无 JDK / Gradle 缓存，**未编译、未运行测试**；结论全部来自逐行静态阅读（read/grep），并用单元测试断言值反向印证语义。凡属推断均标注「推断」。

---

## 1. 项目布局：src/ 下每个 Java 类的职责

| Package | Class / Interface | 一行职责 | 关键位置 |
|---|---|---|---|
| (default) | `Driver` | 空 `main`，仅保留手写的 2×int↔long 位打包试验代码 | src/main/java/Driver.java:6 |
| `model` | `Graph` | 图数据库对外契约：建点/建边、按时刻取实体 id 与属性；只返回 id 不返回对象 | src/main/java/model/Graph.java:31 |
| `model` | `GraphEntity` | 所有图实体根契约：`int getId()` + `long getTime()`（创建时刻 ms） | src/main/java/model/GraphEntity.java:15 |
| `model` | `PropertyAwareEntity` | 「可带属性」实体契约：属性集合 + 按时刻取属性 | src/main/java/model/PropertyAwareEntity.java:23 |
| `model` | `Property` | **属性本身是一等图实体**（独立 id 与创建时间），支持 get/set/purge 时序值 | src/main/java/model/Property.java:23 |
| `model` | `TemporalProperty` | `Property` 唯一实现：`ArrayList<TimeStampWithValue>` + 手写二分 floor 查找 | src/main/java/model/TemporalProperty.java:25 |
| `model` | `TemporalProperty.TimeStampWithValue` | 单个数据点：`(int timeDifferential, Object object)` | src/main/java/model/TemporalProperty.java:129 |
| `model` | `Vertex` | 顶点契约：label + 按时刻取 in/out 边 + 加边；**树内无任何实现类** | src/main/java/model/Vertex.java:18 |
| `model` | `Edge` | 边契约：label + src/dst + direction；**树内无任何实现类** | src/main/java/model/Edge.java:18 |
| `model` | `Direction` | 边方向枚举，仅 `IN` / `OUT` | src/main/java/model/Direction.java:11 |
| `model` | `TimeSpace` | 设计意图是 `time → {entityId}` 反向索引；当前是 **dead code + 桩实现** | src/main/java/model/TimeSpace.java:13 |
| `model` | `TimestampedPropertyValue` | 查询结果投影：只有 `(name, value)`，**不含发生时刻** | src/main/java/model/TimestampedPropertyValue.java:13 |
| `core` | `TemporalGraph` | `Graph` 的唯一实现（生产路径）：时间分桶 id 索引 + 委托 PropertyStore | src/main/java/core/TemporalGraph.java:41 |
| `core` | `InMemoryGraphStorage` | **legacy 原型**：9 个巨型 Map 字段，方法体大多被注释或 `return null`，未被生产代码引用 | src/main/java/core/InMemoryGraphStorage.java:36 |
| `core` | `InMemoryGraphStorage.IdPair` | 边的 `(srcEntityId, dstEntityId)` 对 | src/main/java/core/InMemoryGraphStorage.java:497 |
| `core` | `GraphEntityLabelManager` | label↔id 的 `DualHashBidiMap`，包私有且**无任何引用** | src/main/java/core/GraphEntityLabelManager.java:13 |
| `core.utils` | `CommonUtils` | 单方法 `pack2IntsInLong`（无引用） | src/main/java/core/utils/CommonUtils.java:9 |
| `core.propertystore` | `PropertyStore` | 压缩属性库：`Int2ObjectOpenHashMap<CompressedProperty>`，写入时整条序列重编码 | src/main/java/core/propertystore/PropertyStore.java:23 |
| `core.propertystore` | `PropertyStore.CompressedProperty` | 物理表示：`int[] timeDiffs` + `Object valueSeries`（varint byte[] 或 Object[]） | src/main/java/core/propertystore/PropertyStore.java:139 |
| `exceptions` | `PropertyNotFoundException` | 写不存在的属性名时抛出的受检异常 | src/main/java/exceptions/PropertyNotFoundException.java:8 |
| `transformers` | `EncoderDecoder<T,U>` | 编解码器根契约：`encode/decode` 成对 | src/main/java/transformers/EncoderDecoder.java:17 |
| `transformers` | `VarIntEncoderDecoder` | 无符号 varint（**拒绝负数**），单 int↔byte[] | src/main/java/transformers/VarIntEncoderDecoder.java:15 |
| `transformers` | `VarLongEncoderDecoder` | 无符号 varlong（**拒绝负数**） | src/main/java/transformers/VarLongEncoderDecoder.java:13 |
| `transformers` | `VarIntArrayEncoderDecoder` | int[]↔byte[]，循环调用单值编码器 | src/main/java/transformers/VarIntArrayEncoderDecoder.java:16 |
| `transformers` | `VarLongArrayEncoderDecoder` | long[]↔byte[] | src/main/java/transformers/VarLongArrayEncoderDecoder.java:16 |
| `transformers` | `IntZigZagEncoderDecoder` | ZigZag 变体以支持负 int；**仅测试使用，未接入存储** | src/main/java/transformers/IntZigZagEncoderDecoder.java:19 |
| `transformers` | `DeltaEncoderDecoder` | 真正的 delta 增量编码；**仅测试与 JMH 使用，存储层未使用** | src/main/java/transformers/DeltaEncoderDecoder.java:25 |
| `transformers` | `MetricsDecoderEncoderHandler` | 指标序列门面：按 Long/Integer 分派到 varint 数组编码器 | src/main/java/transformers/MetricsDecoderEncoderHandler.java:15 |
| `transformers` | `MetricsDecoderEncoderHandler.Result` | 带 `METRIC_TYPE` 标记的自描述编码载荷 | src/main/java/transformers/MetricsDecoderEncoderHandler.java:72 |
| test | `TemporalGraphTests` | 唯一覆盖 `TemporalGraph` 的端到端测试（含 purge 场景） | src/test/java/core/TemporalGraphTests.java:28 |
| test | `TemporalPropertyTests` | floor 语义、乱序拒绝、purge 前缀裁剪 | src/test/java/model/TemporalPropertyTests.java:15 |
| test | `InMemoryGraphStoragePerfTest` | 容量压测：73,000 顶点 × 20,000,000 边（内存测试体被 `// @Test` 关闭） | src/test/java/core/InMemoryGraphStoragePerfTest.java:35 |
| test | `AbstractPropertyTimeSeriesGenerator`（+Integer/Long 两个子类） | 按 `resolutionMins` 生成 24h 合成时序 | src/test/java/core/AbstractPropertyTimeSeriesGenerator.java:13 |
| jmh | `DeltaEncoderDecoderBenchmark` / `VarIntArrayEncoderDecoderBenchmark` / `VarLongArrayEncoderDecoderBenchmark` | 编解码吞吐 benchmark（sampleSize 1k/10k/100k） | src/jmh/java/transformers/DeltaEncoderDecoderBenchmark.java:22 |

**布局层面最重要的三个事实**：(1) 真正在跑的实现只有 `TemporalGraph` + `PropertyStore` + `TemporalProperty`；(2) 契约层 `Vertex` / `Edge` 在整个仓库中没有任何实现类（grep `implements Vertex` 与 `implements Edge` 零命中），存储层对外只暴露 `int` id；(3) `InMemoryGraphStorage`、`TimeSpace`、`GraphEntityLabelManager`、`CommonUtils`、`DeltaEncoderDecoder` 均为未接线代码。

---

## 2. 核心抽象：属性随时间变化的点与边

### 2.1 继承链与签名（原文引用）

```java
// src/main/java/model/GraphEntity.java:15
public interface GraphEntity { int getId(); long getTime(); }

// src/main/java/model/Property.java:23 — 属性不是「字段」，而是实体
public interface Property extends GraphEntity {
    String getName();
    Object getValueAtTime(long timestamp);
    void setValueAtTime(long timestamp, Object value);
    boolean purgeTimeSeriesUntilTime(final long timestamp);
}

// src/main/java/model/PropertyAwareEntity.java:23
public interface PropertyAwareEntity extends GraphEntity {
    Set<Property> getProperties();
    Collection<Property> getPropertiesAtTime(long timestamp);
    Property getPropertyAtTime(String name, long timestamp);
    void addProperties(Collection<Property> properties);
    void removeProperty(String propertyName);
}

// src/main/java/model/Vertex.java:18
public interface Vertex extends PropertyAwareEntity {
    String getLabel();
    Collection<Edge> getOutEdgesAtTime(long timestamp);
    Collection<Edge> getInEdgesAtTime(long timestamp);
    void addEdgeAtTime(Edge e, long timestamp);
}

// src/main/java/model/Edge.java:18
public interface Edge extends PropertyAwareEntity {
    String getLabel(); Vertex getSrcVertex(); Vertex getDestVertex(); Direction getDirection();
}

// src/main/java/core/TemporalGraph.java:41
public class TemporalGraph implements Graph { ... }

// src/main/java/model/TemporalProperty.java:25
public class TemporalProperty implements Property { ... }
```

**Domain model 的核心决策**：属性被提升为一等实体（"Properties themselves are graph entities and are stored as first class entities ... as opposed to attributes or tags on higher level entities"，src/main/java/model/Property.java:9-12）。因此「某实体在某时刻有哪些属性」不是对象快照，而是**实体→属性 id 集合**的一次解析：`vertexProperties: Map<Integer, IntOpenHashSet>`（src/main/java/core/TemporalGraph.java:68）、`edgeProperties`（:71）。属性值的历史留在属性自己的时间序列里。

好处：一条 metric 序列（例如 `edge#42.rps`）可被多个实体/版本共享引用，序列的 id、创建时刻、压缩表示彼此独立。代价：读一次「实体的全部属性」等于跨 N 条序列做 N 次解码（见 §4、§7）。

### 2.2 点 vs 边：对称的抽象、不对称的实现

接口层完全对称（都 `extends PropertyAwareEntity`），实现层不对称：

- 点的**邻接关系**有时间维度：`outgoingEdgesByTimeForVertex` / `incomingEdgesByTimeForVertex` 是 `Map<vertexId, TreeMap<timeDiff, IntSet>>`（src/main/java/core/TemporalGraph.java:60-62）——「顶点在 t 时刻的出/入边集合」被建模成时间序列。
- 边的**端点**没有时间维度：`addEdge` 只记录一次 `srcVertexId/destVertexId`（src/main/java/core/TemporalGraph.java:110-125），没有「边在 t 时刻连的是谁」的表达；`Edge.getSrcVertex()`（src/main/java/model/Edge.java:22）返回 `Vertex`，但实现层无法提供（无 Vertex 实现类）。
- 结论：**只有「关系的存在性与属性」是时序的，「端点拓扑」不可变**。对 endpoint / Pod IP 漂移场景，这是硬限制。

### 2.3 语义裂缝（关键）

- `getProperties()` 的 javadoc 声称返回 `TreeMap<time, Map<name,Property>>` 全历史（src/main/java/model/PropertyAwareEntity.java:25-32），**签名却是 `Set<Property>`**，且无实现——文档与契约已脱节。
- `removeProperty(String)`（:59）、`addProperties(Collection)`（:53）、`Vertex.addEdgeAtTime`（src/main/java/model/Vertex.java:45）均**无实现**；`TemporalGraph` 也没有删除实体/边的 API。
- `Direction` 只被 `Edge` 引用一次（src/main/java/model/Edge.java:26），存储层完全不用——有向性由 `outgoing/incoming` 两张表隐式表达。

---

## 3. 时间表示：long 毫秒 + int 差分 + floor 语义，没有区间类型

### 3.1 时间点

| 层次 | 表示 | 证据 |
|---|---|---|
| API 入参 | `long timestamp`（epoch **milliseconds**） | src/main/java/model/Property.java:36,43；src/main/java/model/Graph.java:40 |
| 图级索引键 | `int timeDifferential = (int)(timestamp - initTs)` | src/main/java/core/TemporalGraph.java:90,117,157,195,375 |
| 属性内部键 | `int timeDifferential = (int)(timestamp - this.time)`（相对属性创建时刻） | src/main/java/model/TemporalProperty.java:59-60 |
| 结果对象 | **不带时间戳**，只有 `(name, value)` | src/main/java/model/TimestampedPropertyValue.java:13-16 |

没有 `Instant`、没有自定义 `TimePoint`、没有时区/日历——`java.time` 只在一个测试里出现过（src/test/java/core/InMemoryGraphStoragePerfTest.java:13,180）。「时间」就是裸 `long`，对内压缩成 `int`。

**由此产生 24.8 天硬时间墙**：`MAX_GRAPH_STORAGE_DURATION = Integer.MAX_VALUE`（src/main/java/core/TemporalGraph.java:42），`validateTimestamp` 要求 `ts - initTs < Integer.MAX_VALUE`（:77-82），否则抛 `IllegalArgumentException`（模板见 :43）。2,147,483,647 ms ≈ **24.855 天**。进程启动 25 天后，**所有写与大部分读全部失败**；续命只能重启并重置 `initTs`，历史与新图从此不在同一时间轴上。

### 3.2 区间

**没有任何区间/时间段类型**。全库与「范围」有关的只有两处：(1) `purgeTimeSeriesUntilTime(long t)` 前缀删除（src/main/java/model/Property.java:50；实现 src/main/java/model/TemporalProperty.java:66-73）；(2) `purgeAtTime(long t)` 图级保留策略（src/main/java/core/TemporalGraph.java:391-397）。

`DURING [t0,t1]`、`DIFF(t1,t2)`、区间扫描**均无 API**，只能由调用方对 `getXAtTime()` 做循环（N 次独立解码）。这也是为什么没有「快照/版本」概念：没有区间就无法表达「版本的有效期」。

### 3.3 floor 语义与「B 在 t 时刻的属性」

`Property` 的 javadoc 把语义选择留给实现（src/main/java/model/Property.java:17-21）。`TemporalProperty` 选择 **floor（≤ t 的最后一个值）**：

```java
// src/main/java/model/TemporalProperty.java:42
public Object getValueAtTime(long timestamp) {
    if (this.time == 0L) throw new IllegalStateException("Property create time is required but not set.");
    return floorValue(timestamp);
}
```

`floorValue` → `floorIndex`（:75-100）对 `int timeDifferential` 数组做二分；t 早于首点时返回 `-1`（:83-85）→ `floorValue` 返回 `null`（:102-108）。注意它**不是 `TreeMap`**：类注释仍写着 "Maintains the property time series within a TreeMap"（src/main/java/model/TemporalProperty.java:19-20），实际字段是 `ArrayList`（:38）——注释过期。

一次 `getVertexPropertiesAtTime(B, t)` 的完整路径（src/main/java/core/TemporalGraph.java:222-237）：

1. `validateTimestamp(t)`（:223），否则 IAE；
2. `Preconditions.checkArgument(vertexId < vertexIndex.get())`（:225）——**只校验 id 是否被分配过，不校验 B 在 t 是否已存在**；
3. `getEntityProperties(vertexProperties, vertexId)`（:227 → :495-504）：取出 B 的 `IntOpenHashSet` 属性 id 集，逐个 `propertyStore.get(id)`；
4. `PropertyStore.get`（src/main/java/core/propertystore/PropertyStore.java:76-105）：**把整条序列解码重建**成 `TemporalProperty`（`MetricsDecoderEncoderHandler.decode` + 逐点 `new TimeStampWithValue`）；
5. 对每个属性 `p.getValueAtTime(t)`（:230），`null` 结果被**过滤**（:231-233），汇总为 `HashSet<TimestampedPropertyValue>`（顺序不定）。

对照边的单值 API `getEdgePropertyAtTime(edgeId, name, t)`（:278-292）：它**不过滤 null**，直接 `return new TimestampedPropertyValue(p.getName(), value)`（:288-289）；而边的集合版本会跳过 null（:269-271）。测试把这种不一致固化成断言：`assertNull(propertyMap.get(edgeId1).getValue())`（src/test/java/core/TemporalGraphTests.java:260）——**同一份数据，集合 API 说「没有这个属性」，单值 API 说「有，值为 null」**。另外，点/边的单值 API（:240-257、:278-292）都不校验属性的 `p.getTime()`，会回答「实体创建之前」的属性值。

---

## 4. 内存存储布局：时间桶 Map + 压缩序列，**没有任何内存上界**

### 4.1 索引结构（`TemporalGraph` 的字段）

| 字段 | 类型 | 键 | 值 | 位置 |
|---|---|---|---|---|
| `initTs` | `long` | — | 图的时间原点，所有 int 差分的基准 | src/main/java/core/TemporalGraph.java:49 |
| `vertexIndex` / `edgeIndex` | `AtomicInteger` | — | 单调自增 id（从 0 开始） | :51,54 |
| `verticesByTime` | `TreeMap<Integer, IntSet>` | timeDiff | 该时刻新建的顶点 id | :57 |
| `outgoingEdgesByTimeForVertex` | `Int2ObjectOpenHashMap<Integer, TreeMap<Integer,IntSet>>` | vertexId → timeDiff | 该顶点的出边 id | :60 |
| `incomingEdgesByTimeForVertex` | 同上 | vertexId → timeDiff | 该顶点的入边 id | :62 |
| `edgesByTime` | `Int2ObjectAVLTreeMap<IntSet>` | timeDiff | 该时刻新建的边 id | :65 |
| `vertexProperties` / `edgeProperties` | `Map<Integer, IntOpenHashSet>` | entityId | 属性 id 集（**无时间维度**） | :68,71 |
| `propertyStore` | `PropertyStore` | propertyId | `CompressedProperty` | :73；src/main/java/core/propertystore/PropertyStore.java:25 |

**没有 trie、没有 segment tree、没有倒排、没有列存**。全部是 `TreeMap`（红黑树）+ fastutil 原始类型开放 hash map/set。数据结构选型是「时间桶 → id 集合」，不是「时间轴上的区间索引」。

### 4.2 结构索引是「只增不减的并集」，查询代价 O(全量)

`getVerticesAtTime` 的实现是：取 `floorEntry(t)`，然后把 `[firstKey .. floorKey]` 的**所有桶合并**（src/main/java/core/TemporalGraph.java:154-163 → `getIntIterator(firstKey, floorKey, map)` :466-478，内部 `subMap(...).entrySet()` 全量 `addAll` 到新 `HashSet`）。

推论（推断，直接由代码结构得出）：

- 返回值语义 = **「t 时刻及之前创建过的所有顶点」**，而非「t 时刻存活的顶点」——没有任何 end/expiry 字段；
- 单次调用时间与空间都是 **O(V + 不同时间戳数)**；`getAllEdgesAtTime`（:372-382 → :480-493，`headMap` + 单独补 floor 桶）是 **O(E)**；
- `getOutEdgesAtTime`（:186-201）对单个顶点的所有历史出边做并集——边数单调增长时，该顶点的邻接查询越来越慢；
- 因此 `purgeAtTime` 本身是 O(V+E) 的全量物化（:400-404、:415-419 用 `Lists.newArrayList(iterator)` 灌入内存），javadoc 也承认 "This would compute intensive method"（src/main/java/model/Graph.java:186）。

### 4.3 属性序列的物理表示与编码

`PropertyStore.put`（src/main/java/core/propertystore/PropertyStore.java:35-74）把 `TemporalProperty` 拆成列：`int[] timeDiffs`（:69-72）；`Object valueSeries`——`Long/Integer` 走 `new MetricsDecoderEncoderHandler().encode(toEncode)`（:60），其余类型直接存 `Object[]`（:63-67）；元数据 `id/name/time/latestTimestamp`（:39-42），其中 `new String(p.getName())` 是无意义拷贝（:40）。

**名为 delta、实为 varint**：`MetricsDecoderEncoderHandler.encode`（src/main/java/transformers/MetricsDecoderEncoderHandler.java:17-38）只按类型调用 `VarLongArrayEncoderDecoder` / `VarIntArrayEncoderDecoder`，**没有做差分**；真正的 `DeltaEncoderDecoder`（src/main/java/transformers/DeltaEncoderDecoder.java:25,78-87）在整个 `src/main` 中只被测试与 JMH 使用。PropertyStore 里 "perform delta encoding for integer and long values"（src/main/java/core/propertystore/PropertyStore.java:44）**与实现不符**。

**负值即崩**：`VarLongEncoderDecoder.encode` 在 `data < 0` 时抛 `IllegalArgumentException("VarInt encoding only supports non-negative/unsigned integers")`（src/main/java/transformers/VarLongEncoderDecoder.java:16-19）。任何负数指标（差分、温度、偏移、计数器回绕）都无法写入存储路径——尽管 `IntZigZagEncoderDecoder` 已写好，只是没接线。

### 4.4 内存是否有界？——没有窗口、没有淘汰、没有 TTL

- `PropertyStore.trim()` 存在（src/main/java/core/propertystore/PropertyStore.java:120-122），`TemporalGraph` 里也有三个 `trimInternalMapsFor*` 方法（src/main/java/core/TemporalGraph.java:428-452），**三者从未被任何代码调用**（grep `trimInternal` 只命中定义处）。
- 唯一收缩机制是 `purgeAtTime`（:391-397）：遍历全部点/边，对每个实体的属性 id 集调用 `purgePropertiesTillTime`（src/main/java/core/propertystore/PropertyStore.java:124-134），后者 `get` → `purgeTimeSeriesUntilTime` → `put`，即**整条序列解码 + 重建 + 全量重编码**。
- 即便被调用，它也**只删属性值、不删实体索引**：`verticesByTime` / `edgesByTime` / `vertexProperties` / `edgeProperties` 的条目永远保留（:399-426 无任何 `remove`）。长期运行下 id 索引内存与「历史实体总数」成正比，只增不减。
- `purgeTimeSeriesUntilTime` 实现是 `values.subList(0, floorIndex+1).clear()`（src/main/java/model/TemporalProperty.java:71），即 `ArrayList` 头部删除 + 整体前移，**O(n)**；`latestTimestamp` 不随 purge 回退（:35），purge 后仍无法回填历史。
- `InMemoryGraphStorage` 的构造容量暗示设计目标：`ObjectArrayList<Vertex>(500000)`、`Long2ObjectOpenHashMap(4000000)`（src/main/java/core/InMemoryGraphStorage.java:45-47），配合压测参数 20,000,000 边（src/test/java/core/InMemoryGraphStoragePerfTest.java:36）——**明确假设「全量常驻堆内」**，没有溢写/分层。

---

## 5. 「视图 / intent」模型：**不存在**

对 `intent` / `desired` / `resolv` / `declarative` / `reconcil` / `snapshot` / `view` / `materializ` 的全树 grep，`src/main` 仅命中三处**注释或措辞**：src/main/java/core/InMemoryGraphStorage.java:54（"lookup maps -> entity based view by time"）、:64（"time based view by entity"）、src/main/java/model/Graph.java:24（"desired format"）。

| 概念 | 是否存在 | 说明 |
|---|---|---|
| Declarative desired state | 否 | 无 spec/status、无 apply/reconcile、无期望值字段 |
| Resolved / actual state | 否 | 所有写入即事实，没有「解析」阶段 |
| View / Snapshot 对象 | 否 | 没有 `View`、`Snapshot`、`GraphView` 类型；as-of 是**每次调用即时计算、无缓存、无物化** |
| Intent log / WAL | 否 | 纯内存，无持久化、无日志 |
| `TimeSpace`（唯一疑似视图索引） | 桩 | 三个查询方法全部 `return Collections.emptySet()`（src/main/java/model/TimeSpace.java:19-29）；`addToSet` 还有确定性 bug：`map.getOrDefault(timestamp, Collections.emptySet())` 取到**不可变空集**后 `entityIds.add(...)` 抛 `UnsupportedOperationException`（:49-52），首次写入必然失败 |
| `TimestampedPropertyValue` | 弱投影 | 只是 `(name,value)`，**不带时刻**，无法用于 diff/回放 |

唯一与「视图」沾边的是 `getXAtTime` 系列的**按需投影（on-demand projection）**：现场解码 + floor 查找 + 过滤，不缓存任何结果。对只读一次的历史排障够用，对「同一时刻被多个查询复用」的拓扑视图完全不够——N 次查询 = N 次全量解码。

对照 plan.md 中的 `AS OF / DURING / DIFF / TRAVERSE / PATH`：本库**只提供最弱的 `AS OF` 雏形**（且是「累积并集」而非「快照」，见 §6），其余四类均需自建。

---

## 6. 遍历 / 路径查询：只有 1-hop，时间不随跳推进

对 travers / path / bfs / dfs / hop / reachab 的 grep 在 `src/` 下**零命中**。存在的只有一跳邻接：

```java
// src/main/java/core/TemporalGraph.java
public int addEdge(int srcVertexId, int destVertexId, Collection<Property> properties, long timestamp)  // :110
public Iterator<Integer> getOutEdgesAtTime(final int vertexId, final long timestamp)                    // :186
public Iterator<Integer> getInEdgesAtTime(final int vertexId, final long timestamp)                     // :204
public Iterator<Integer> getEdgesAtTime(final int srcVertexId, final int destVertexId, final long timestamp) // :166 → out(src) ∩ in(dst)
```

- 求交集用 `Sets.newHashSet(...)` + `retainAll`（:173-182），每次都要把两侧**全历史邻接**物化成 `HashSet`；其中 `Sets.newHashSet(getInEdgesAtTime(...))`（:177）在目标顶点**没有入边**时会 NPE，因为 `getInEdgesAtTime` 在 `incomingEdgesByTimeForVertex.get(vertexId)` 为 null 时 `return null`（:210-212）；同一函数 `floorEntry(timeDifferential).getKey()`（:214）在 t 早于该顶点首条入边时同样 NPE。
- 返回 `Iterator<Integer>`（id 流），要拿属性必须再调 `getEdgePropertiesAtTime(edgeId, t)`（:260）→ 典型 **N+1 读**，且每次读解码整条序列。
- **时间不会随跳数推进**：没有一个 API 接受「起点时刻 + 每跳时间预算/窗口」。外层写 BFS 只能对每一跳复用同一个 `t`，等价于「在同一个 as-of 图上走」；time-respecting path（t0 < t1 < ... < tn）必须由调用方自己维护游标。
- 更严重的是 as-of 图的语义：由于 `getOutEdgesAtTime` 返回 `[firstKey..floorKey]` 的并集（§4.2），**多跳遍历实际走的是「曾经存在过的所有边」的并图，而不是 t 时刻的快照**。对「A 曾经连过 B、现在早已断开」的场景，遍历会给出今日拓扑中不存在的路径——本库最容易被误用的语义陷阱。
- `Direction`（src/main/java/model/Direction.java:11）在遍历路径上完全没参与：`getDirection()` 只存在于无实现的 `Edge` 契约里（src/main/java/model/Edge.java:26）。

---

## 7. 高频指标写入下的失效模式

| # | 失效模式 | 机制与证据 | 影响 |
|---|---|---|---|
| 1 | **写放大 O(n)**：追加一个点要重写整条序列 | `addVertexProperty` / `addEdgeProperty`（src/main/java/core/TemporalGraph.java:334-350,353-369）→ 取属性（`getEntityProperties` :495-504 → `PropertyStore.get` 全解码）→ `setValueAtTime` → `propertyStore.put`（全量 `int[]` + 新 `byte[]`，src/main/java/core/propertystore/PropertyStore.java:35-74） | 单序列 n 次写入累计拷贝 ≈ 3n²·每点字节。30s 粒度 24h → n=2880、约 6B/点 → 单序列单日约 **25 MB** 瞬时分配；10 万条边序列约 **2.5 TB/日**（推断，按 6B/点估算） |
| 2 | **实体级放大 k×**：写一个 metric 要解码该实体**全部**属性 | `addVertexProperty` 先 `getEntityProperties(vertexProperties, vertexId)`（:342），内部对每个属性 id 调 `propertyStore::get`（:500-501） | 一条边挂 4 个指标（rps/latency/error/request）→ 每次写 4 条序列全解码，实际写放大 4× |
| 3 | **读放大**：任何一次属性读都重建整条序列 | `PropertyStore.get` 先 `decode` 出 `List<Number>`（`Arrays.stream(...).boxed()`，src/main/java/transformers/MetricsDecoderEncoderHandler.java:59,63 → **装箱**），再逐点 `new TimeStampWithValue`（src/main/java/core/propertystore/PropertyStore.java:92-95） | n=2880 时单属性一次读约 2880×(Long 16~24B + TimeStampWithValue 24B) ≈ **0.13 MB**；一个顶点 4 属性一次 as-of 读 ≈ 0.5 MB 垃圾 |
| 4 | **per-edge version churn**：每条边每次指标变化都独立成序列 | 属性 id 集（:68,71）无时间维度；序列与实体是多对一 id 引用；拓扑「版本」不存在，只能靠新 id 表达 | 边重建（Pod 重启 / IP 变更）→ 新 edgeId → 新序列 → 历史被切碎，跨版本聚合需外部拼接 |
| 5 | **非原子写入 → phantom entity** | `addVertex` 先 `vertexIndex.getAndIncrement()`、写入 `verticesByTime`（:89-91），**之后**才校验属性时间（:93-97）；`addEdge` 同样先写 `edgesByTime` 与邻接（:116-125）再校验（:128-132） | 校验失败 → id 已被消耗、时间索引里留下无属性幽灵实体。测试断言正好编码此行为：一次抛异常的 `addVertex` 之后 `assertEquals(2, Iterators.size(vertices))`（src/test/java/core/TemporalGraphTests.java:83,103）；幽灵边落在入参时刻 nowTs+11min，使后续 `assertEquals(4, properties.size())`（:244）与 `assertEquals(4, edgeList.size())`（:276）成立 |
| 6 | **24.8 天时间墙 + int 截断** | src/main/java/core/TemporalGraph.java:42,77-82；差分 `(int)(timestamp - initTs)`（:90,117,157） | 运行 25 天后写入全部失败；跨重启历史不连续 |
| 7 | **拒绝乱序/迟到写入** | `if (timestamp < latestTimestamp) throw IllegalArgumentException`（src/main/java/model/TemporalProperty.java:54-58） | 采集端乱序、批量补写、时钟回拨直接失败（K8s 观测中这是常态） |
| 8 | **负值不可写** | `VarLongEncoderDecoder.encode` / `VarIntEncoderDecoder.encode` 拒绝负数（src/main/java/transformers/VarLongEncoderDecoder.java:17-19） | 差值/回绕类指标需外部转正；ZigZag 实现未接线（src/main/java/transformers/IntZigZagEncoderDecoder.java:19） |
| 9 | **空序列崩溃 / 强转** | `valuesWithTime.get(0)`（src/main/java/core/propertystore/PropertyStore.java:45）对零值属性抛 `IndexOutOfBoundsException`；`(TemporalProperty)p`（:36）对自定义 `Property` 实现抛 CCE | 建点时就带一个「尚未有值」的属性 → 直接崩 |
| 10 | **单写者、无并发控制** | `synchronized` / `Concurrent*` / `Lock` / `volatile` 在 `src/main` **零命中**；`TreeMap` 与 `Int2ObjectOpenHashMap` 均非线程安全，只有 id 计数器是 `AtomicInteger`（:51,54） | 高频写入必须外部串行化；多采集器并发写不可行 |
| 11 | **O(V)/O(E) 元数据查询** | §4.2，src/main/java/core/TemporalGraph.java:466-493 | 「列出当前所有点/边」随历史累积线性退化，最终不可用 |
| 12 | **无淘汰、无降采样、无冷热分层** | §4.4；`trim` 全为死代码 | 堆常驻，只能靠 `maxHeapSize = "4096m"`（build.gradle:39）与手工 purge 续命 |

补充一条**正确性**观察：`TemporalProperty.floorIndex`（src/main/java/model/TemporalProperty.java:75-100）在 `values` 为空时会在 `values.get(left)`（:83）抛 `IndexOutOfBoundsException`，所以「新属性（无任何值）按时刻读」不是返回 null 而是抛异常（推断：`getVertexPropertiesAtTime` 会在此中断，而非按 :231-233 的设计过滤掉）。

---

## 8. 对 Kubernetes 网络拓扑可观测产品的领域模型迁移

### 8.1 应该照抄的三件事

1. **「属性即实体」的间接层**（src/main/java/model/Property.java:9-12；`vertexProperties: Map<entityId, IntSet>`，src/main/java/core/TemporalGraph.java:68）：把 metric 序列从 Entity/Relation 行里剥出来，用 id 引用。这直接解决「一条边 4 个指标、每个指标一条序列」的扇出，也让同一序列可被别名/重命名复用。
2. **一切以 `long` 时间戳为准**（src/main/java/model/GraphEntity.java:27）：K8s 侧统一 `int64` epoch ms，避免 `Instant/String` 混用。
3. **floor 语义作为默认 as-of 语义**（src/main/java/model/TemporalProperty.java:42-47）：读 t 返回 ≤ t 的最后一个采样，比「必须精确命中」健壮（采集抖动、丢点）。

### 8.2 必须反着做的五件事

| VMware 做法 | 问题 | NetChronicle 应采取 |
|---|---|---|
| 属性值用 int 差分 + `Integer.MAX_VALUE` 上限（src/main/java/core/TemporalGraph.java:42） | 24.8 天时间墙 | 时间统一 `int64`，**任何地方不做 int 截断**；按小时分段 |
| 写入 = 读全序列 + 重编码全序列（src/main/java/core/propertystore/PropertyStore.java:35-105） | O(n) 写放大、生命周期 O(n²) 拷贝 | **append-only 不可变分段**：head segment 追加 O(1)，满则 seal 成只读块；写路径绝不重写历史块 |
| 结构索引只增不减（src/main/java/core/TemporalGraph.java:57-65,466-493） | 实体永不消亡，as-of 变并集 | 实体与关系一律带 `[valid_from, valid_to)`；`valid_to = INF` 表示存活；查询用区间索引而非累积并集 |
| 无 view/快照（§5） | 每次读现算、无复用 | 显式 `TopologySnapshot(t)`：物化「t 时刻存活的实体 + 关系」id 集合（可缓存、可并发读） |
| 无遍历 API（§6） | 上层自拼 BFS，语义易错 | 提供 `TraversalContext{asOf, window, stepBudget}` 与 `PATH(src, dst, timeConstraint)` |

### 8.3 推荐 schema（K8s 网络拓扑 + 边指标）

分层原则：把「拓扑（低频、版本化）」与「指标（高频、只追加）」彻底分开——VMware 的失败正是把两者压进同一种 Property 结构。

```text
-- L1 Entity plane（低频，版本链，双时态）
Entity(
  entity_id     : u64      -- 内部稳定 id，单调分配，永不复用
  label         : enum     -- Cluster | Namespace | Node | Pod | Container | Service | Endpoint | IP
  natural_key   : string   -- 去重键：Pod→"ns/name@uid"，Container→"podUID/containerName"，
                           --        Service→"ns/name"，Endpoint→"ip:port"，IP→"addr"
  attrs         : map<str,str>  -- 低频且不随时间高频变化的属性（image, nodeName, labels, ownerRef）
  valid_from    : i64      -- epoch ms，实体存在的起点
  valid_to      : i64      -- epoch ms，INF = 仍存活（K8s 删除/重建必须写这一列）
  ingest_ts     : i64      -- 双时态：我们何时知道这件事（纠偏/迟到数据用）
  PRIMARY KEY(entity_id), UNIQUE(label, natural_key, valid_from)

-- L2 Relation plane（低频，版本链，带区间）
Relation(
  rel_id        : u64
  rel_type      : enum     -- CALLS | RESOLVES_TO | SCHEDULED_ON | MEMBER_OF | OWNS | EXPOSES | ROUTES_TO
  src_id, dst_id: u64
  discriminator : string   -- 关系细分：CALLS 的 protocol/port，RESOLVES_TO 的 dnsName
  attrs         : map<str,str>
  valid_from, valid_to, ingest_ts : i64
  PRIMARY KEY(rel_id), UNIQUE(rel_type, src_id, dst_id, discriminator, valid_from)

-- L3 Metric plane（高频，只追加，列式分段）
Series(
  series_id     : u64      -- = hash(rel_id, metric, label_set)，稳定、可预计算
  owner_kind    : enum     -- RELATION | ENTITY（容器 CPU 等可挂 Entity）
  owner_id      : u64
  metric        : enum     -- rps | latency_p99 | error_count | request_count | bytes
  unit          : string   -- "req/s" | "ms" | "count"
  label_set     : map<str,str>  -- protocol, direction, status_class
  PRIMARY KEY(series_id)

Sample(                    -- 物理上按 hour 分块，块内列存 + 压缩，块不可变
  series_id : u64
  bucket_ts : i64          -- 30s 对齐的 epoch ms（floor）
  value     : i64|f64      -- 计数器存 raw counter，查询时 increase()
  PRIMARY KEY(series_id, bucket_ts)
)
Rollup(series_id, resolution, bucket_ts, v_sum, v_min, v_max, v_cnt, v_p99)  -- 30s|5m|1h
```

关系类型实例化（对应现有 `src_container_id, dst_container_id, protocol` 数据）：

| rel_type | src → dst | discriminator | 生命周期来源 | 边指标 |
|---|---|---|---|---|
| `CALLS` | Container → Container | `protocol`（tcp/udp/http/grpc） | 由 30s 聚合批次「首次出现/最后出现」推导，而非每次采样都建边 | rps, latency_p99, error_count, request_count |
| `RESOLVES_TO` | Service → Endpoint / Endpoint → Pod | `dnsName` | CoreDNS / Endpoints watch | 无（结构关系） |
| `SCHEDULED_ON` | Pod → Node | — | Pod spec.nodeName + 重建事件 | 可选（Node 维度聚合） |
| `MEMBER_OF` | Pod → Namespace / Container → Pod | — | ownerReferences / labels | 无 |
| `EXPOSES` | Service → Endpoint | `port` | Endpoints watch | 可选 |
| `OWNS` | Deployment/ReplicaSet → Pod | — | ownerReferences | 无 |

四条关键建模规则（直接从 VMware 的坑反推）：

1. **逻辑边稳定、物理版本可变**：`rel_id` 由 `(rel_type, src_natural_key, dst_natural_key, discriminator)` 决定，Pod 重建后**延续同一 rel_id**（用 `valid_from/valid_to` 切版本，或用 `continuity_id` 别名）。这样指标序列不会因 pod churn 被切碎——正是 §7#4 的「per-edge version churn」解药。
2. **metric 是 Series，不是 Relation 的属性**：写路径必须是 `append(series_id, bucket_ts, value)`，O(1)，永不读旧值。VMware 的 `addEdgeProperty`（src/main/java/core/TemporalGraph.java:353-369）恰好是反例。
3. **计数与速率分离**：`request_count / error_count` 存**单调计数器**（查询时 `increase()` 处理回绕，天然容忍负数 delta），`rps / latency_p99` 存**瞬时 gauge / 分位**。不要把 counter 预转成 rate 再落库（会丢失窗口可组合性）。
4. **保留期按分辨率分层**：30s 保留 7d、5m 保留 30d、1h 保留 1y。淘汰 = **丢整块（O(1)）**，而不是 VMware 的 `ArrayList.subList(0,k).clear()`（O(n)，src/main/java/model/TemporalProperty.java:71）。这与「分段不可变」是同一个设计决定。

### 8.4 查询 API 形状（对应 plan.md 的五类查询）

```text
ctx = TimeContext{ asOf: i64?, window: [i64,i64)?, step: i64?, resolution: 30s|5m|1h }

AS OF  t     : 存活的 (Entity, Relation) 集合 = 区间命中 valid_from <= t < valid_to   ← 不是 VMware 的累积并集
DURING [a,b) : 窗口内任意时刻存在过的关系 = 区间相交 valid_from < b AND valid_to > a
DIFF(a,b)    : 对称差 + 属性变更（需要 ingest_ts 双时态，才能区分「当时不知道」与「确实变了」）
TRAVERSE     : BFS(src, rel_types, ctx, maxHops, stepBudget) —— 每跳可在窗口内推进时间
PATH         : ctx 约束下的最短/最早到达路径，返回 (path, 每跳时刻)
```

**返回结构必须携带时刻**（对比 src/main/java/model/TimestampedPropertyValue.java:13-16 的 `(name,value)`）：`Sample{bucket_ts, value}`、`RelationView{rel_id, valid_from, valid_to, metrics: Map<metric, Sample|SeriesHandle>}`。这是让 `DIFF` 与 UI 时间轴可行的前提。

### 8.5 规模与成本对照（以 VMware 结构为反面基线，推断）

| 维度 | VMware 结构 | 建议结构 |
|---|---|---|
| 写一条边指标（30s） | 解码 n 点 + 重编码 n 点（O(n)） | 追加 1 个 `(i64,i64)`（O(1)） |
| 30s×24h 单序列累计分配 | ≈ 3n² 字节 ≈ 25 MB（n=2880） | ≈ 2880×16B ≈ 46 KB（仅新增） |
| 10 万条边序列/日 | ≈ 2.5 TB 瞬时分配 | ≈ 4.6 GB（含 rollup 约 ×1.3） |
| 「列出 t 时刻所有边」 | O(E_历史) 全量物化 | O(E_t) 区间命中 |
| 实体删除 | 不支持 | `valid_to = t`，O(1) |
| 负值指标 | 抛异常 | 支持（counter 回绕 / ZigZag） |

---

## 9. 结论：可迁移的领域模型要点

1. **属性必须是一等实体（id + 创建时刻）**，通过 `entityId → IntSet<propertyId>` 引用；这是本仓库唯一真正先进、且可 1:1 迁移到指标平面的抽象（src/main/java/model/Property.java:9-12，src/main/java/core/TemporalGraph.java:68）。
2. **把「结构」与「值」的时间语义分开设计**：VMware 的结构是「累积并集」（永不消亡），值是「floor as-of」，混在一次查询里就是语义陷阱（src/main/java/core/TemporalGraph.java:466-478 vs :102-108）。
3. **必须有显式区间 `[valid_from, valid_to)`**：没有它，`AS OF` 退化成「曾经存在过的一切」，`DIFF` 无从谈起。这是本库最大的模型缺口，也是 K8s 场景（Pod 反复重建）最不能接受的。
4. **时间点用 `int64` 毫秒，绝不用 int 差分**：24.8 天时间墙（src/main/java/core/TemporalGraph.java:42）是致命的工程教训。
5. **写入必须 append-only，绝不能「读全序列→改→写回」**：`PropertyStore.put/get` 的往返（src/main/java/core/propertystore/PropertyStore.java:35-105）是 O(n²) 放大，在 30s×数十万边下不可用。
6. **压缩要对症**：`MetricsDecoderEncoderHandler` 名为 delta 实为 varint（src/main/java/transformers/MetricsDecoderEncoderHandler.java:17-46），真正做增量的 `DeltaEncoderDecoder` 却未接线——压缩算法必须匹配「指标多为单调计数器」这一业务事实（delta-of-delta / XOR-Gorilla）。
7. **写入路径必须原子**：先占 id/写索引再校验（src/main/java/core/TemporalGraph.java:89-97）会留下 phantom entity，且会被测试「固化」成预期行为（src/test/java/core/TemporalGraphTests.java:103）。
8. **并发模型要在领域层显式声明**：`src/main` 零 `synchronized`/`Lock`（仅 `AtomicInteger` 计数器，src/main/java/core/TemporalGraph.java:51,54），只能单写者。
9. **实体必须有生命周期（delete/expire）**：`removeProperty` 只有契约没有实现（src/main/java/model/PropertyAwareEntity.java:59），`purgeAtTime` 只清值不删索引。
10. **保留策略要 O(1)**：整块丢弃（sealed segment drop）优于 `ArrayList` 头部前移（src/main/java/model/TemporalProperty.java:71）。
11. **查询结果必须自带时刻**，否则无法做 diff/回放（src/main/java/model/TimestampedPropertyValue.java:13）。
12. **`AS OF` 要可物化、可复用**：VMware 的按需投影每次全量解码，没有 `Snapshot` 概念。
13. **遍历与时间必须一起设计**：`TraversalContext` 应包含 `asOf/window/stepBudget`，而不是给每次 `getOutEdgesAtTime` 传一个裸 `long`（src/main/java/model/Graph.java:82,93）。
14. **不要复用「实体 id 即边 id」的隐式约定**：VMware 用 `getEdgesAtTime` 求交（src/main/java/core/TemporalGraph.java:173-182）替代显式边身份，导致 O(E) 物化与 NPE（:211-214）；K8s 场景应显式 `rel_id = hash(type, src, dst, discriminator)`。
15. **最重要的一条**：本库证明了「内存时序属性图」的**领域模型是对的、存储引擎是错的**——它的价值在于给出干净的契约词汇（Entity / Property-as-entity / as-of / purge），而工程实现（累积并集、全量重编码、int 时间墙、无生命周期）正是 NetChronicle 需要逐条反向设计的清单。

---

### 附：未验证事项

- 未能编译/运行测试（环境无 JDK、无 Gradle 缓存、无依赖下载）；`PropertyStore.put` 在空序列上的 IOOBE、`TimeSpace.addToSet` 的 `UnsupportedOperationException`、`getInEdgesAtTime` 的 NPE 均为**静态推断**，未实机复现。
- 测试断言中的「+1 实体」（2 个顶点 / 4 条边）被本文用于**反推**非原子写入行为（§7#5）；若上游代码与测试不同步，该推断需以实机运行复核。
- 性能量级（25 MB/序列/日、2.5 TB/日）基于「6 字节/点」假设（4B int diff + 约 2B varint），非实测。
