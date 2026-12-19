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

A same-`vt_from` correction is appended after the version it supersedes (the sort key is
`(vt_from, commit_seq)`), so the predecessor's derived end equals its own start: `[t, t)`.
Such zero-length versions are not observable intervals. `intervals_in` / `present_intervals`
skip them, while `as_of` resolves the last committed version at `vt_from` — the corrected
version at latest belief, or the earlier version at a `tx` that hides the correction. History
and DURING at the same `tx` therefore show only the positive-length version resolved at that
belief and agree with AS OF.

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

The adjacency maps are indexed further by node: `out_adj_by_node` / `in_adj_by_node` map a dense
node id to the sorted relation-type ids whose bucket is non-empty. They are derived indexes, never
serialised; insert, commit-rollback and snapshot rebuild keep them exactly in sync with
`out_adj`/`in_adj`. `adjacency()` (TRAVERSE/PATH), `GraphStore::adjacency` and vertex-delete
`incident_relations()` therefore walk only the node's buckets instead of scanning the global map
per hop. `entity_lookup` is nested `kind id → key → EntityId` so identity lookup borrows the key
string instead of allocating one per call, and `Interner::id_of` resolves names through the
existing name→id map (with a bounded fast comparison for tiny symbol tables).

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

**Change feed.** Phase 5 publishes one change event per applied op into an in-memory ring
ordered by `(commit_seq, event_index)`, where `event_index` is the zero-based offset inside the
commit (entity events first, then cascade relations). The ring is bounded by `change_ring`
(default 65536) and drops the oldest events when full. Recovery replays WAL ops with change
publication disabled, so the feed starts empty after a restart; it is not rebuilt from the WAL.
`GET /v1/changes` therefore uses opaque cursors (`<commit_seq>` or
`<commit_seq>.<event_index>`), reports `has_more`, `gap` and `oldest_cursor`, and never treats a
ring reset or overflow as "no changes": a cursor older than the oldest servable position gets
`gap: true`, while a cursor at the latest commit boundary remains gap-free.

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
  share one mutex (cross-process exclusion is enforced by the data-directory lock; see §5). The snapshot is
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

`POST /v1/metrics` acknowledges points when they enter the hot buffer. Ingestion does not
fsync metric data and there is no metric WAL: points accepted since the last successful flush
are lost on process crash. With `--no-workers` or a repeatedly failing `metrics.flush` job,
nothing seals the buffer automatically and the loss window keeps growing until a manual job,
graceful shutdown, or a later successful flush. This is the ACK contract; the sections below
describe exactly what a successful flush guarantees.

**Metric time boundary.** Metric points carry valid time (`ts`) only: there is no commit
sequence, transaction-time dimension or per-sample provenance. Ingestion is latest-wins for the
same `(series, ts)`. `tx` is a topology concept — it selects graph versions, resolved intervals
and endpoint liveness — and never filters metric samples: AS OF metric overlays, TRAVERSE metric
predicates and PATH metric weights always aggregate the samples currently stored in the
requested valid-time window. `GET /v1/relations/{id}/metrics` has no `tx` parameter. True
bitemporal metrics would require a sample commit dimension plus storage/query changes and are a
Backlog design item, not an implicit promise of this release.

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

Flush also writes a short-lived sidecar `seg-<id>.ncm.sidecar` (JSON) next to the segment. It
carries the metric symbol table and the `(series_id, owner, metric_id, metric)` mapping for
the segment's series, written atomically (unique temp → fsync → rename → parent fsync) before
the segment file. The sidecar is removed once the SQLite segment row is durable. It exists so
a crash after the segment file but before the metadata transactions can still rebuild the
owner/symbol rows instead of guessing `Relation(0)` or silently dropping the file.

The durable write order for a flush is:

```text
prepare snapshot (buffers retained)
  → write sidecar
  → write segment file (temp → fsync → rename → parent fsync)
  → save metric symbols (one transaction)
  → save series rows (one transaction)
  → save segment row (one transaction; includes segment_series)
  → publish in memory (add blocks, drain sealed buffer prefix, advance next_segment)
  → remove sidecar
```

What each crash point means:

| crash point | state on disk | startup behaviour |
|---|---|---|
| before sidecar is complete | nothing (temp removed) | pre-flush window; buffered points were not durable |
| sidecar complete, segment file absent | orphan sidecar | removed, reported as degraded (interrupted flush) |
| segment file written, metadata missing/partial | file + sidecar | symbols/series rebuilt from sidecar, file imported and segment row written; sidecar removed |
| metadata written, segment row absent | file + sidecar + symbols/series | file imported, segment row written, sidecar removed |
| segment row written, before memory publish/sidecar removal | complete catalog + file (+ possible sidecar) | loaded normally; leftover sidecar consumed/removed |

Within a live process, any failure before publication leaves the buffers intact and keeps the
same segment id, so a retry rewrites the same sidecar/file deterministically instead of
creating a duplicate. A crash never exposes a segment row pointing at a missing file: the
segment row is written last. A GC crash can leave the opposite (row without file), which
startup reconciliation removes explicitly.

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

`range` holds the metric store read lock for the whole operation, including reading segment
files. GC unlinks a file and removes its in-memory references while holding the write lock, so
an in-flight read either finishes before the unlink or starts after no block references the
file; it never sees a half-removed segment. During a flush the original buffer is retained
until publication, so concurrent readers always see either the buffered points or the sealed
segment (or both, deduplicated by timestamp with the buffer winning ties).

Two caches make reads cheap without changing semantics: `MetricInner.by_owner` gives
`series_of(owner)` in O(owner degree) and `MetricStore.decoded` caches `segment::read_all` per
segment (bounded to 32 segments / 1,000,000 decoded points, FIFO; a segment over budget is served
but not retained). `range` uses cached points and keeps the same window filter, `(ts, priority)`
sort and duplicate-timestamp latest-wins rule (buffer > newer segment > older). GC, flush
publication, `register_segment` and catalog restore invalidate or clear the cache under the
`inner` → `decoded` lock order; decode/IO errors are never cached. HTTP `as_of?metrics=true`
computes the overlay only for the page's edges after slicing (it still scans for exact totals), so
the metric work is proportional to the returned page rather than the whole graph.

### 3.5 Flush lifecycle, visibility and failure recovery

One flush is single-flight in-process: `Database::flush_metrics`, `persist_metric_catalog` and
`gc_metrics` share a maintenance mutex, and `MetricStore::prepare_flush`/`write_flush_file`/
`commit_flush` share the store's flush mutex with direct `MetricStore::flush` and `gc`. The
prepare step snapshots `(series, metric, normalized points)` from the live buffers without
clearing them and records how many buffered points belonged to each series. New ingests can
continue while the file is being written; they append after the sealed prefix.

Publication (`commit_flush`) takes the store write lock, adds a `BlockRef` per sealed series,
drains exactly the sealed prefix from each buffer, inserts the new segment and advances
`next_segment`. Because readers take the read lock, they observe the transition atomically:

* a failed write before publication leaves every acknowledged point in the buffer and leaves
  the segment id unburned, so a retry produces one segment and no duplicates;
* a failed catalog write after the segment file exists leaves buffers intact, the file and
  sidecar on disk, and returns an error; a retry rewrites the same id, while a crash is healed
  by startup reconciliation;
* a point ingested during an in-flight flush stays buffered, is not drained by that flush, and
  is sealed by the next one;
* concurrent flushes are serialised: the first seals the buffer, the second observes an empty
  buffer and returns `None`.

`METRICS_FLUSH_BEFORE`/`BEFORE_WRITE`/`AFTER` and `SEGMENT_WRITE_BEFORE`/`AFTER` failpoints
exercise these boundaries. `METRICS_FLUSH_BEFORE` and `METRICS_FLUSH_BEFORE_WRITE` fail before
publication and retain buffers; `SEGMENT_WRITE_AFTER` fires after the file rename, leaving
file + sidecar for a retry or startup import; `METRICS_FLUSH_AFTER` fires after publication
and sidecar cleanup, so data is already durable when it fails.

### 3.6 Startup reconciliation

`Database::open` never trusts the catalog alone and never trusts the directory alone. After
loading SQLite rows it runs a bidirectional reconciliation, recording a `MetricRecovery`
report:

1. Scan `metrics/`: remove stale `*.tmp` files, classify every `*.ncm` (canonical or foreign)
   and every `*.ncm.sidecar`, load valid sidecars for existing segment files, and remove/report
   orphan or malformed sidecars.
2. Merge sidecar symbol/series metadata into the catalog view, then validate catalog series
   rows against the merged symbol table (dropping/flagging conflicting rows instead of
   inventing owners) and persist rebuilt symbols/series (symbols before series). On failure,
   keep the sidecars for the next startup and mark the report degraded.
3. For every segment file verify header magic/version, CRC, decompression and every block's
   Gorilla stream and declared point count, and check that every series id has a catalog
   owner/metric mapping with a matching metric id.
4. Valid file + missing row → import (orphan) and save the segment row. Valid file + stale
   row metadata → repair the row. Corrupt/unmappable/wrong-id/duplicate file → rename to
   `*.corrupt`, delete its catalog row, report a quarantine issue and do not load it.
   Catalog row whose file is missing → delete the row and report an issue.
5. Advance `next_segment` past every observed file, sidecar and catalog id (including
   quarantined, orphaned and removed ones) so a later flush cannot overwrite an orphan file or
   reuse a burned id.
6. Restore only validated segments/series; any unreadable block or unknown series is caught
   before the in-memory state is mutated.

The report is logged at startup (`tracing::warn` per issue plus a summary) and exposed by
`GET /v1/health` as `metrics_ok` plus `metrics_reconciliation` and `warnings`. A degraded
startup still serves healthy segments; queries no longer fail with an IO/503 error because a
row points at a missing or corrupt file. Without a catalog, segment files cannot be mapped to
owners and are left untouched with an explicit issue rather than guessed. Quarantined files
stay on disk as `*.corrupt` (or `*.corrupt.N`) for inspection and are ignored by later
startups, so the first restart reports the degradation while subsequent clean restarts report
only current state.

### 3.7 GC safety

`Database::gc_metrics` serialises on the maintenance mutex and the store flush mutex. GC
snapshots segments whose `end < cutoff`, then for each one:

```text
write lock:
  unlink segment file (and sidecar)
  remove segment metadata and every BlockRef to it
release write lock
after-hook (may fail; file and memory are already consistent)
```

An unlink failure leaves the in-memory segment intact and returns an error. A crash or after-
hook failure between unlink and catalog cleanup leaves a dangling catalog row; the Database
layer always runs a catalog sweep after `MetricStore::gc` (even when GC returned an error):
any row not live in memory whose file is absent is deleted. Rows for live segments, or rows
whose file still exists, are left alone (the latter is handled by startup reconciliation, not
by deleting durable data). There is no empty loop in the cleanup path, and a catalog delete
failure is returned while the in-process state remains consistent; a retry or the next startup
removes the row.

## 4. Queries

The query engine shares one temporal model. AS OF, TRAVERSE and PATH take
`TimeContext { at, window, tx }`; DURING and DIFF also accept an optional belief commit `tx`,
which resolves every topology decision (versions, resolved intervals, endpoint liveness and
properties); DIFF applies the same `tx` to both snapshots. There is no query language; the API
shape *is* the query model, which keeps the temporal semantics in one place instead of spread
across a parser, a planner and an executor.

| query | implementation | complexity |
|-------|----------------|------------|
| `as_of` | per-chain binary search on `vt_from`, then walk back for `commit_seq` | O(chains · log versions) |
| `during` | per-chain positive-length interval scan; relations intersect the relation interval with both endpoints' merged lifetimes | O(chains · versions + relations · endpoint versions) |
| `diff` | two `as_of` reads per chain, then a property diff | O(chains · log versions) |
| `traverse` | BFS over append-only adjacency, chain check + metric predicate per hop (metric predicate requires a non-empty window) | O(reached · degree) |
| `path` | Dijkstra over `(node, hops)` states; hop weight, or the edge's aggregated metric over a required non-empty window | O(E · max_depth · log(V · max_depth)) |

Metric predicates are evaluated through a per-query cache keyed by relation id, because a
traversal typically tests the same edge once but a fan-in node can be reached from many paths.
`tx` filters topology only; metric predicates, overlays and weights aggregate every sample
currently stored in the valid-time window, because metric samples have no transaction time.

`path` keeps the hop count in its search state instead of collapsing states by node: within
`max_depth`, the cheapest way to reach a node may need more hops than a more expensive way, and
only the latter can still reach the destination inside the bound. Stale heap entries are skipped
and the predecessor map is keyed by `(node, hops)`, so reconstruction always produces the route
whose edge weights sum to `cost` (`hops == edges.length`, `nodes.length == hops + 1`). Metric
weights and metric predicates require a non-empty window; missing telemetry costs `1.0` per edge
in `path` and negative aggregates clamp to `0.0`, while `traverse` excludes edges without samples.

`during` scans positive-length resolved intervals (half-open window overlap, zero-length
versions skipped) and returns the earliest overlapping interval per element without clipping
bounds to the window. Nodes use the resolved version interval; relations intersect the relation
version with both endpoints' merged positive-length lifetimes, producing an effective existence
interval. That extends the endpoint invariant from a point read to intervals: a late-written
open-ended edge cannot appear after an endpoint died, and endpoint gaps split or remove edge
existence. History uses the same positive-length resolved intervals (including explicit absence
markers), so AS OF, DURING and history at the same `tx` agree on same-`vt_from` corrections.

### 4.1 Deterministic pages and the existence contract

Query results are lists of rows, so they share one deterministic page contract. Graph-shaped
results stream nodes (or node deltas) sorted by dense id and then edges (or edge deltas) sorted
by id; BFS orders adjacent edges by relation id and seeds starts in request order; Dijkstra
ties break on relation id. `limit` caps one page of that stream (combined nodes+edges for
AS OF/DURING, deltas for DIFF, visited nodes for TRAVERSE, versions for history); an offset
cursor (`cursor`/`next_cursor`, with numeric `offset` aliases) addresses the next page.
`has_more` is exact — a lookahead row past the limit is discovered, so an exact-fit page is
never marked `truncated`. Nodes precede edges, so a page cut inside the node section carries no
edges (no dangling references); every row appears once when following `next_cursor`. PATH is a
single deterministic route and is not paginated. The HTTP layer reads the complete ordered
result once (or a bounded lookahead for TRAVERSE), slices the requested page and reports exact
`total`/`count` metadata.

TRAVERSE starts and PATH endpoints must exist at the requested `at`/`tx`; an unknown identity
or one absent at that instant is `404 not_found`, checked before the engine runs. This closes
the ghost-vertex/`found: true` cases (for example an absent `src == dst`). At the HTTP boundary
every failure — including query/path/JSON extractor rejections, body limits, wrong content
types and wrong methods — is rendered as the same `{error:{code,message}}` envelope with a
JSON content type and a specific status/code (400 `invalid_argument`, 422 `invalid_body`,
415 `unsupported_media_type`, 413 `payload_too_large`, 405 `method_not_allowed`, plus the
handler-defined 404/500/503 codes). Unknown query parameters and unknown JSON fields are
ignored for forward compatibility; known invalid values and inconsistent windows are explicit
4xx errors. Validation details live in `docs/api.md`.

## 5. Concurrency

* The graph is behind one `parking_lot::RwLock`. A commit holds the write lock for the whole
  batch, which is what makes a concurrent `AS OF` see either all of a batch or none of it.
* The metric store has its own lock; it never acquires the graph lock, so the two planes cannot
  deadlock.
* Metric maintenance takes `Database::metric_maintenance` → `MetricStore::flush_lock` →
  `inner` read/write lock (or catalog writes inside the maintenance scope). `range` takes only
  `inner` read; ingest takes only `inner` write. No path takes those locks in reverse order.
  Flush retains buffers under the read lock, commits under the write lock, and reads files
  while holding the read lock so GC cannot unlink underneath a reader.
* HTTP handlers run engine calls on `spawn_blocking` so a slow scan cannot stall the reactor.
* **Single writer across processes**: `DataDirLock` is a `data.lock` file created atomically
  with `create_new`, recording PID, role, creation time and a unique token. `AppState::open`
  takes it on the data-directory root; `Database::open` also takes one in the engine directory so
  embedders that bypass the server are protected. A second live owner makes startup fail with a
  message naming the owning PID. A graceful drop removes the file; after a crash the recorded PID
  is dead, and the next opener reclaims the lock through a short-lived `data.lock.reclaim` guard
  so two simultaneous restarts cannot both win. Because the lock proves no predecessor is alive,
  `AppState::open` clears orphaned scheduler leases and makes previously running job rows
  immediately reclaimable; the reclaim still increments `attempt`.
* Within the single writer, the scheduler ownership lease is acquired/renewed by one conditional
  SQLite UPSERT (no SELECT→UPDATE window). Job *claims* remain atomic conditional UPDATEs, and
  every claim carries `(worker, attempt)` plus a lease; completions are fenced on all three.
  There is no cross-process advisory mode: a second server on the same data directory is refused.
* HTTP admission is a single outer middleware around the router: request id → CORS → per-peer
  token bucket → in-flight semaphore → bearer auth → request deadline → handler. CORS preflight
  and health probes have explicit bypasses; everything else is refused with the standard JSON
  error envelope (401/403/408/429/503 as applicable). The auth secret is env-only and is never
  logged, returned in JSON/health or included in error messages; comparison is constant-time.
  Rate buckets/semaphores live in `AppState`, so every handler and test router shares the same
  policy. Request counters use the matched route template (never raw ids) to bound labels.
* `GET /v1/health` is a compatibility view (always 200; `ready` flag and `degraded`). Readiness is
  a fresh probe of SQLite `quick_check`, snapshot CRC/decode, WAL header/frames, catalogued
  segment-file presence and the startup metric-reconciliation verdict; `/v1/health/ready` maps
  it to 200/503 and `/v1/health/live` is a cheap process/event-loop probe. Nothing in the probe
  mutates state.
* `GET /metrics` is a separate non-JSON Prometheus surface built from live store gauges and
  in-process request/job counters. It is protected by the same bearer token when configured and
  is not one of the 19 JSON operations in capabilities/OpenAPI.

## 6. Workers

```text
jobs (definition)         job_runs (execution)          leases (ownership)
  name, kind,               id, job_name, trigger,        name, owner,
  interval_secs,            status, attempt, worker,      expires_at
  next_run_at,              lease_until, queued_at,
  last_status, last_error   started_at, finished_at, detail, error
```

Tick (1 s):

1. acquire/renew the scheduler lease; if this process is the owner, enqueue runs for every due
   job and advance `next_run_at`;
2. fail runs whose lease expired and whose attempt budget is spent;
3. if the scheduler lease is owned, claim runs while concurrency permits and execute them on the
   blocking pool.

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

A claimed run has a heartbeat task that renews `lease_until` every `lease/3` while the job
executes, so a long `metrics.flush`, `graph.checkpoint` or `catalog.persist` is not reclaimed by
the same or another worker. If the heartbeat loses its claim, it stops; if the worker crashes,
the lease eventually expires and the next tick reclaims the run with `attempt + 1` (or startup
recovery expires it immediately after taking the data-directory lock).

Completion and failure are fenced:

```sql
UPDATE job_runs SET status='succeeded', finished_at=?, lease_until=NULL, detail=?
 WHERE id=? AND status='running' AND worker=? AND attempt=?
   AND lease_until IS NOT NULL AND lease_until >= ?;
```

`complete_owned`/`fail_owned` return `false` when the claim was stolen or its lease expired, so a
stalled worker that wakes after a reclaim cannot overwrite the newer result. The legacy
`complete`/`fail` helpers remain only for one-claim compatibility and still require a live lease
and `attempt = 1`.

**Shutdown and `--no-workers`**: SIGINT/SIGTERM stops new claims, waits for in-flight runs to
finish (their heartbeats keep the leases alive), then performs the final metric flush and graph
checkpoint, and releases the scheduler lease last. Queued-but-unclaimed runs remain pending for
the next worker start. With `--no-workers`, no periodic runtime starts and no scheduler lease is
held; `POST /v1/jobs/{name}/run` claims the enqueued row directly, executes the job on the
blocking pool, records `complete_owned`/`fail_owned`, and returns `queued: false` plus the
terminal status/detail/error (HTTP 200 records a `failed` run instead of hiding it).

## 7. Invariants worth not breaking

1. **A version is immutable.** Anything that needs to "fix" a version appends another one.
2. **Intervals are half-open.** `end(i, tx)` is derived, never stored as authority.
3. **An edge exists only while both endpoints exist.** Enforced at write (cascade), point reads
   (`endpoints_present`) and interval reads (`during` intersects relation intervals with both
   endpoints' present lifetimes); the three cover different failure modes.
4. **Geometry changes and metric refreshes never share a code path.**
5. **Ids are burned, not recycled.** This includes reserved blocks for entities, relations and
   metric series, even when only some ids in the block reached durable catalog rows.
6. **SQLite holds metadata only.** If a query needs the graph, it does not touch SQLite.
7. **A WAL truncation happens only under the graph write lock after a durable snapshot of
   exactly the current `commit_seq`.** If a newer commit exists, the WAL is kept.
8. **Metric ACK means buffered, not durable.** Until a flush publishes a segment, points live
   only in memory. A failed flush retains buffers, and a successful flush publishes only after
   the sidecar/segment/catalog rows are durable.
9. **A metric segment row is written after its file, never before (except a GC crash residue
   that is explicitly reconciled).** A valid orphan file is imported or quarantined at
   startup, never silently dropped or mapped to a guessed `Relation(0)` owner.
10. **GC removes a segment file and its in-memory references atomically with respect to
    readers, and catalog cleanup follows.** Startup removes any row/file mismatch and reports
    it in `/v1/health`.
11. **One writer per data directory.** The `data.lock` owner is the only process that may open
    SQLite, WAL, snapshots or metric segments; a second live owner is refused before those
    files are touched.
12. **A job's terminal state is written only by its current fenced claim.** `worker`,
    `attempt`, `status='running'` and a live `lease_until` must all still match; stale workers
    cannot complete or fail a reclaimed run.
13. **Zero-length intervals are not observable.** A same-`vt_from` correction's superseded
    predecessor (and an explicit empty interval) is skipped by history and DURING;
    AS OF, DURING and history resolve to the last committed version at that instant.
14. **Transaction time is a topology concept; metrics are valid-time only.** `tx` selects graph
    versions, resolved intervals, endpoint liveness and properties (DURING and DIFF included,
    with one `tx` for both DIFF snapshots). Metric samples have no commit dimension and are
    latest-wins; metric overlays, predicates and weights always aggregate the samples currently
    stored in the requested window, and `/v1/relations/{id}/metrics` has no `tx` parameter.
15. **Query pages are deterministic and exact.** Nodes/deltas are sorted by id before edges,
    adjacency by relation id, and `limit` caps one combined/primary row stream. `has_more` (and
    its legacy alias `truncated`) is true only when a real lookahead row exists; every page is
    addressed by an offset cursor and the whole result can be walked once without duplicates or
    dangling edges.
16. **All API failures share one JSON envelope.** Extractor rejections (query/path/JSON/body
    limit), wrong methods and handler errors use `{error:{code,message}}` with an explicit
    status/code; the server never falls back to plain-text or empty error bodies.
17. **Anchor statistics separate full snapshots from absence markers.** A `VersionBody::Absent`
    marker is an anchor boundary for reconstruction but not a property snapshot: `anchors` /
    `full_snapshots` count only `Anchor` bodies, `delta_versions` counts `Patch`, and
    `absent_markers` counts disappearance rows, so `anchors + delta_versions + absent_markers ==
    versions`. All counters survive snapshot/reopen.
18. **CLI configuration is validated and precedence-ordered.** Every flag (`--data-dir`,
    `--bind`, `--anchor-stride`, `--sync-wal`, `--no-workers`) is global and beats its `NC_*`
    environment variable, which beats the default. Invalid or out-of-range `NC_*` values exit
    non-zero naming the variable and are never clamped or silently read as `false`; `info` is
    read-only unless `--create`, and `demo` accepts only missing/empty directories unless
    `--force`.
19. **The OpenAPI document describes the real wire contract.** Core request/response DTOs are
    `ToSchema` components (required fields, enums, pagination and diff/history shapes), all
    non-2xx responses reference the shared `ErrorEnvelope`, and `GET /v1/capabilities` lists
    the complete write/read/job/docs endpoint groups covering all 19 JSON operations.
20. **Derived indexes are never authoritative.** Adjacency type lists, the nested entity lookup and
    metric owner indexes can always be rebuilt from `out_adj`/`in_adj`, entity/relation records and
    `series`; snapshot/WAL formats stay unchanged. Insert, rollback and snapshot restore keep them
    consistent, and no query semantics depend on their iteration order.
21. **The decoded metric cache is bounded and consistent.** Segment ids are immutable; cache entries
    are populated only for a segment visible under the same read lock, are FIFO-bounded, and are
    invalidated before/with GC, flush publication and restore. A cached range result is exactly the
    old per-series decode path's result (window, priority and latest-wins dedupe).
22. **HTTP metric overlays are page-local.** `as_of?metrics=true` computes aggregates only for the
    edges on the returned page (after the deterministic slice); totals and pagination still
    describe the complete run.
23. **The HTTP guard is authoritative for auth, CORS and admission.** With `NC_API_TOKEN` set,
    every `/v1/*` route except the three health probes requires a valid bearer token, and so
    does `/metrics`; health probes are public and exempt from rate/concurrency limits (the request
    timeout still applies). CORS only
    echoes allow-listed origins and refuses others; preflight runs before auth. Refusals use the
    shared JSON error envelope and their `Retry-After`/`WWW-Authenticate` headers. The token is
    never logged, rendered, serialized or stored in the browser; `info` and `/v1/health` expose
    only whether authentication is enabled.
24. **Readiness is a live probe, not a startup flag.** `/v1/health/ready` re-checks metadata,
    graph snapshot/WAL readability, catalogued segment files and the metric-reconciliation
    verdict; `/health` remains 200 with `ready`/`degraded`. A corrupt snapshot/WAL, missing
    segment file, metadata failure or shutdown makes readiness false; `/v1/health/live` stays
    cheap. Health checks never repair or mutate storage.
25. **Observability is bounded and correlated.** Every response carries a fresh `x-request-id`
    that matches one structured access-log line. Metric labels are route templates, methods,
    defined jobs and statuses (never entity keys/ids); `/metrics` is bearer-protected when auth is
    enabled and gauges describe the live store without taking a write lock.

## 8. File formats at a glance

| file | magic | contents |
|------|-------|----------|
| `graph.wal` | `NCWAL001` | framed batches of `GraphOp` (both time axes) + trailing symbol table |
| `snapshot.ncs` | `NCSNAP01` | interner, id counters, every version chain |
| `seg-*.ncm` | `NCMSEG01` | per-series Gorilla blocks, zstd compressed |
| `seg-*.ncm.sidecar` | (JSON) | transient symbol/owner/metric mapping for an in-flight flush; removed after segment row commit |
| `data.lock` (root + `engine/data.lock`) | (JSON) | single-writer owner (`pid`, `role`, `created_at_ms`, `token`); role=`server` at the data-dir root and `engine` inside the engine; removed on graceful exit, reclaimed after crash |
| `meta.db` | SQLite | catalog, watermarks, schedule, leases |

The binary containers (`snapshot.ncs`, `graph.wal`, `seg-*.ncm`) carry format versions and
checksums; their decoders are in `nc-core/src/graph/snapshot.rs`, `nc-core/src/graph/wal.rs` and
`nc-core/src/metrics/segment.rs`, each with round-trip and corruption tests. JSON sidecars and
`data.lock` are runtime state without a container checksum, and SQLite `meta.db`'s
`schema_meta.version` is informational only — downgrade protection relies on backup/restore, not
an automatic schema migration check.
