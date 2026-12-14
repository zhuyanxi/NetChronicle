# Examples

| file | what it is |
|------|-----------|
| `sweep.json` | one realistic 30 second observation sweep: 4 containers, 4 call edges, 4 metric arrays per edge |
| `smoke.ps1` | seeds that sweep against a running server and exercises all five queries |

```bash
netchronicle serve --data-dir ./nc-data &
pwsh -File examples/smoke.ps1 -Base http://127.0.0.1:8080
```

`sweep.json` is also the reference shape for a collector: three sections, three POSTs, in that
order. Entities and relations must exist before metrics can attach to them; samples for unknown
relations are reported through `skipped_unknown_relations` rather than silently dropped.
