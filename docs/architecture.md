# Architecture

This document describes what the engine actually does internally and why. For the
research that produced these choices, see
[research/00-synthesis.md](research/00-synthesis.md).

## 1. Layers

```text
                 ┌──────────────────────────────────────────┐
   HTTP clients  │  nc-server: axum routes, DTOs, workers    │
                 └───────────────┬──────────────────────────┘
                                 │
                 ┌───────────────▼──────────────────────────┐
                 │  nc-core::db::Database (facade)           │
                 │   recovery · checkpoint · flush · gc      │
                 └───────┬───────────────────────┬──────────┘
                         │                       │
        ┌────────────────▼────────┐   ┌──────────▼─────────────────┐
        │ graph plane             │   │ metric plane               │
        │  VersionChain (anchor+  │   │  hot buffer                │
        │  delta, bitemporal)     │   │  Gorilla codec             │
        │  adjacency (append-only)│   │  immutable segments        │
        │  WAL + snapshot         │   │  (zstd)                    │
        └─────────────────────────┘   └────────────────────────────┘
                         │                       │
                 ┌───────▼───────────────────────▼──────────┐
                 │  nc-meta: SQLite                          │
                 │  id watermarks · identity registry ·      │
                 │  metric catalog · segment catalog ·       │
                 │  jobs · job_runs · leases                 │
                 └───────────────────────────────────────────┘
```

The split between the two planes is the single most consequential decision in the
codebase. Metrics are an append-only numeric stream; topology is a low-frequency
structural history. Forcing them through one version chain is precisely what makes
VMware's in-memory graph re-encode an entire property series on every write
(see research §3.3).

## 2. The graph plane

### 2.1 Version chain

```rust
struct Version {
    vt_from: Tick,                 // valid time the fact became true
    vt_to_explicit: Option<Tick>,  // caller supplied end, if any
    commit_seq: u64,               // transaction time the fact was recorded
    ingest_ts: Tick,               // wall clock of the recording
    anchor_idx: u32,               // anchor this version reconstructs from
    body: Anchor(Props) | Patch(Vec<PropOp>) | Absent,
}
```

Versions are sorted by `(vt_from, commit_seq)` and are **never modified**. The end of a
version is computed on read:

```text
effective_end(i, tx) = min( explicit_vt_to(i),
                            vt_from( first j > i with commit_seq(j) <= tx ) )
```

Why this matters:

* **No write-time back-patching.** Appending a version never touches earlier records, so a
  concurrent reader holding a reference cannot observe a half-updated interval.
* **Late data just works.** An event recorded at commit 40 for `vt_from = t` is inserted at
  its sorted position; readers at `tx >= 40` see the older version truncated at `t`, readers at
  `tx < 40` still see it open ended. Both are historically correct.
* **`DIFF` needs no tombstones.** Presence is a property of the interval, not of a flag.

A middle insertion invalidates the patch encoding of the versions after it, so
`rebuild_tail` re-materialises them from the nearest anchor. It is O(chain length) and only
happens on out-of-order writes.

### 2.2 Anchor + delta

Every `anchor_stride` versions (default 8) a full property snapshot is stored; the versions in
between store only the ops that changed. Reconstruction walks back to the nearest anchor and
applies at most `stride` patches. The stride is small because chains are per entity —
the cost is bounded by *how often this object changed*, not by write throughput.

A version whose properties are identical to its predecessor is still recorded, with an empty
patch. It is a valid-time marker for a structure-neutral observation, which is exactly the
"metric refresh" case: the graph should remember that we observed the edge at 10:30 even
though nothing about the edge changed.

### 2.3 Adjacency

```rust
out_adj: HashMap<(node, relation_type), Vec<RelationId>>
in_adj:  HashMap<(node, relation_type), Vec<RelationId>>
```

Adjacency is **append-only**: an edge that disappears stays addressable. Temporal filtering
happens on the chain, not in the index. This is what lets `TRAVERSE ... AS OF t` walk edges
that no longer exist today — the capability AletheiaDB's builder path loses by reading current
adjacency (research §2.2).

### 2.4 Write path

```text
commit(entities, relations)
  ├─ 0. validate the whole batch: intervals, endpoint policy, staged relations/cascades
  ├─ 1. commit_seq = current + 1                     ← the batch's transaction time
  ├─ 2. plan ops: resolve/allocate dense ids, intern symbols, stage same-batch relations
  ├─ 3. apply_op for each op, recording undo state   ← the ONLY mutation path
  ├─ 4. wal.append(ops + symbol table); rollback on failure
  └─ 5. publish change events and acknowledge
```

Step 3 and the replay path are the same function. A bug in `apply_op` cannot produce a live
graph that differs from a recovered one.

The batch is validated before any interner, id or graph mutation: invalid intervals and missing
endpoints with `auto_create_entities = false` reject the entire batch before it starts. Duplicate
identities and self-loops are valid and append versions to the same dense id; relation resolution
tracks relations created earlier in the same batch. Cascade planning happens after explicit
relation ops are staged, so a vertex deleted in the same batch closes edges created or updated
there too when they are live at the deletion's `vt_from`, and an edge shared by two deletions
is closed once.

Apply is transactional: records touched by the batch are cloned first, change events are
suppressed until commit succeeds, and a failed apply or WAL append restores the records, id
counters, ceilings, interner, version count and commit sequence to the pre-commit baseline.
`WalWriter` also truncates a failed or partial frame before returning an error, so a failed
request leaves no frame in the WAL. ID reservations already persisted before a failure may
remain burned; no graph/version/change state is exposed.

Step 4 persists both the ops and the current graph symbol table (kind / relation-type names),
because numeric op ids alone cannot rebuild labels after a WAL-only recovery or for symbols
introduced after the last snapshot. It happens before the response and before change events are
published, so a crash loses only unacknowledged batches (or replays a fully written batch). The
alternative ordering (log then apply) would need a redo-only recovery mode; this engine
deliberately has one recovery mode.

### 2.5 Durability

* **WAL** (`graph/graph.wal`): `[u32 len][u32 crc32][payload]` frames, one per batch.
  The writer opens an existing log in append mode and positions at EOF after validating
  the header, so a reopen never starts writing at offset 0. Recovery scans from the start:
  intact frames before the first bad or partial frame are replayed, then the file is
  truncated to the end of that intact prefix (`valid_bytes`) before appending resumes.
  A 0–7 byte incomplete header is treated as a torn header and reinitialized with a warning;
  a file of at least 8 bytes with the wrong magic is rejected as corrupt rather than
  silently treated as empty or appended to. A torn tail is therefore a warning with explicit
  truncation, not a silent corruption.
  Each frame carries the graph symbol table after the op list. Recovery applies a frame's
  symbols (exact numeric id → name, rejecting conflicts or out-of-order ids) before its ops,
  and after replay validates that every entity kind and relation type resolves to a symbol;
  unresolved names abort startup instead of surfacing as empty labels. The table is appended
  rather than prepended so legacy frames without it still decode (with an empty symbol table).
* **Snapshot** (`graph/snapshot.ncs`): magic, length, payload, crc32. Written to a uniquely
  named sibling temp file, fsynced, renamed into place, and the parent directory fsynced, so a
  crash mid-write cannot leave a snapshot that looks current and a completed rename is durable.
* **Recovery**: load snapshot → scan and repair the WAL tail → replay frames with
  `seq > snapshot.commit_seq` (symbols first, then ops) → validate symbols → derive id counters
  → rebuild adjacency from the edges → serve. Next entity/relation ids are the max of the
  snapshot counters, recovered `max(id) + 1`, and SQLite high-water marks; reservation
  ceilings are reset to the resulting next ids. A snapshot checksum failure, a WAL bad magic
  header, or unresolved symbols abort startup: the process does not come up on an empty
  database in place of a corrupt one.
* **Checkpoint**: in-process single-flight — the worker, manual job runs and graceful shutdown
  share one mutex (cross-process exclusion belongs to NC-008's directory lock). The snapshot is
  captured under the graph read lock and written without blocking commits. After the snapshot
  is parent-directory fsynced, the graph write lock is reacquired: if `commit_seq` still equals
  the snapshot's sequence, the WAL is detached, atomically replaced with a header-only file
  (temp + fsync + rename + parent fsync) and reattached, all under that write lock; if any
  commit landed in the meantime, the WAL is retained for recovery and the next checkpoint.
  Every failure path reattaches the log and is retryable. A crash before the snapshot rename
  leaves the old snapshot and WAL untouched; a crash after the rename but before truncation
  replays the WAL and ignores frames already covered by the snapshot; a crash after truncation
  has a durable snapshot and only post-snapshot commits in the WAL. `checkpoint_graph_report`
  returns `{bytes, commit_seq, wal_truncated}`; the `graph.checkpoint` job reports the
  snapshot's actual `commit_seq`.

Id watermarks (entities, relations and metric series) are persisted to SQLite in blocks of
4096 *before* the ids are used. A failed reservation does not advance the in-memory ceiling,
so the next successful allocation reserves again. A restart starts after the persisted
high-water mark (and after `max(recovered id) + 1`), so a crash can burn ids but never recycle
them — including reserved blocks whose rows were never persisted.

## 3. The metric plane

### 3.1 Series

```rust
SeriesKey { owner: Entity(EntityId) | Relation(RelationId), metric: MetricId }
```

A series id is allocated once per (owner, metric) pair and never reused. Points live in a hot
buffer until the flush job seals them into a segment. The persisted `series` high-water mark
is loaded at startup and seeds the allocator's next id/ceiling, so reserved series ids are
burned across restarts just like graph ids.

### 3.2 Point encoding

```text
varint   count
zigzag   ts[0]
varint   delta[0]                = ts[1] - ts[0]
zigzag   delta-of-delta[i]       i >= 1     (0 for a fixed cadence → 1 byte)
8 bytes  value[0] (big endian)
u8+bytes XOR with previous, high zero bytes dropped
```

For a 30 second cadence with slowly moving values this is about 2 bytes per point against 16
for a naive `(i64, f64)` pair, before zstd. Byte granularity rather than Gorilla's bit
granularity is a deliberate trade: a few percent of ratio for a decoder that cannot lose bit
alignment.

### 3.3 Segments

One flush produces one file:

```text
magic "NCMSEG01" | version | segment_id | start | end | series_count | compressed | payload_len
payload = series_count × { series_id, metric_id, point_count, encoded_len, encoded }
crc32
```

Segments are immutable, which turns retention into "unlink a file and delete a catalog row".
Each segment is written to a unique temp file, fsynced, renamed into place, and the metrics
directory is fsynced before the flush reports success.

### 3.4 Read path

```text
range(series, from, to)
  ├─ catalog: blocks whose [start, end) overlaps the request
  ├─ decode each block, filter by series id, filter by timestamp
  ├─ merge with the hot buffer (buffer wins ties: newest observation is the truth)
  └─ sort by ts, dedupe, return
```

A backfilled point that arrives after its bucket was sealed lives in the buffer and shadows the
sealed value, which is what "latest observation wins" means for a re-scraped window.

## 4. Queries

All five queries take `TimeContext { at, window, tx }`. There is no query language; the API
shape *is* the query model, which keeps the temporal semantics in one place instead of spread
across a parser, a planner and an executor.

| query | implementation | complexity |
|-------|----------------|------------|
| `as_of` | per-chain binary search on `vt_from`, then walk back for `commit_seq` | O(chains · log versions) |
| `during` | per-chain interval scan for overlap with the window | O(chains · versions in window) |
| `diff` | two `as_of` reads per chain, then a property diff | O(chains · log versions) |
| `traverse` | BFS over append-only adjacency, chain check + metric predicate per hop | O(reached · degree) |
| `path` | Dijkstra; hop weight, or the edge's aggregated metric as weight | O(E log V) within the depth bound |

Metric predicates are evaluated through a per-query cache keyed by relation id, because a
traversal typically tests the same edge once but a fan-in node can be reached from many paths.

## 5. Concurrency

* The graph is behind one `parking_lot::RwLock`. A commit holds the write lock for the whole
  batch, which is what makes a concurrent `AS OF` see either all of a batch or none of it.
* The metric store has its own lock; it never acquires the graph lock, so the two planes cannot
  deadlock.
* HTTP handlers run engine calls on `spawn_blocking` so a slow scan cannot stall the reactor.
* Cross-process: the scheduler lease is advisory (one process drives the schedule), while job
  *claims* are enforced by SQLite's conditional UPDATE and are globally exclusive.

## 6. Workers

```text
jobs (definition)         job_runs (execution)          leases (ownership)
  name, kind,               id, job_name, trigger,        name, owner,
  interval_secs,            status, attempt, worker,      expires_at
  next_run_at,              lease_until, queued_at,
  last_status, last_error   started_at, finished_at, detail, error
```

Tick (1 s):

1. if this process holds the lease, enqueue runs for every due job and advance `next_run_at`;
2. fail runs whose lease expired and whose attempt budget is spent;
3. claim runs while concurrency permits and execute them on the blocking pool.

The claim is one statement:

```sql
UPDATE job_runs SET status='running', worker=?, lease_until=?, started_at=...,
       attempt = attempt + (CASE WHEN status='running' THEN 1 ELSE 0 END)
 WHERE id = (SELECT id FROM job_runs
              WHERE (status='pending' AND queued_at <= ?)
                 OR (status='running' AND lease_until < ?)
              ORDER BY id LIMIT 1)
RETURNING *;
```

A worker that is killed mid-run leaves an expired lease; the next tick reclaims the run with
`attempt + 1` and eventually fails it with a reason an operator can read.

## 7. Invariants worth not breaking

1. **A version is immutable.** Anything that needs to "fix" a version appends another one.
2. **Intervals are half-open.** `end(i, tx)` is derived, never stored as authority.
3. **An edge exists only while both endpoints exist.** Enforced at write (cascade) and at read
   (`endpoints_present`); the two cover different failure modes.
4. **Geometry changes and metric refreshes never share a code path.**
5. **Ids are burned, not recycled.** This includes reserved blocks for entities, relations and
   metric series, even when only some ids in the block reached durable catalog rows.
6. **SQLite holds metadata only.** If a query needs the graph, it does not touch SQLite.
7. **A WAL truncation happens only under the graph write lock after a durable snapshot of
   exactly the current `commit_seq`.** If a newer commit exists, the WAL is kept.

## 8. File formats at a glance

| file | magic | contents |
|------|-------|----------|
| `graph.wal` | `NCWAL001` | framed batches of `GraphOp` (both time axes) + trailing symbol table |
| `snapshot.ncs` | `NCSNAP01` | interner, id counters, every version chain |
| `seg-*.ncm` | `NCMSEG01` | per-series Gorilla blocks, zstd compressed |
| `meta.db` | SQLite | catalog, watermarks, schedule, leases |

Every container format is versioned and checksummed; the decoders are in
`nc-core/src/graph/snapshot.rs`, `nc-core/src/graph/wal.rs` and
`nc-core/src/metrics/segment.rs`, each with round-trip and corruption tests.
