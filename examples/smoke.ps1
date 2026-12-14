# NetChronicle smoke test: seeds one sweep, then exercises all five queries.
# Usage:  pwsh -File examples/smoke.ps1 [-Base http://127.0.0.1:8080]
param([string]$Base = 'http://127.0.0.1:8080')

$ErrorActionPreference = 'Stop'
$sweep = Get-Content (Join-Path $PSScriptRoot 'sweep.json') -Raw | ConvertFrom-Json

Write-Host '== entities =='
@{ entities = $sweep.entities } | ConvertTo-Json -Depth 8 |
  Invoke-RestMethod -Method Post -Uri "$Base/v1/entities" -ContentType 'application/json' |
  ConvertTo-Json -Compress

Write-Host '== relations =='
@{ relations = $sweep.relations } | ConvertTo-Json -Depth 8 |
  Invoke-RestMethod -Method Post -Uri "$Base/v1/relations" -ContentType 'application/json' |
  ConvertTo-Json -Compress

Write-Host '== metrics (columnar) =='
@{ series = $sweep.series } | ConvertTo-Json -Depth 8 |
  Invoke-RestMethod -Method Post -Uri "$Base/v1/metrics" -ContentType 'application/json' |
  ConvertTo-Json -Compress

$t0 = 1700000000000000
$t1 = $t0 + 90000000

Write-Host '== AS OF =='
Invoke-RestMethod "$Base/v1/graph/as-of?t=$t1" | Select-Object node_count, edge_count | Format-Table | Out-String

Write-Host '== DURING =='
Invoke-RestMethod "$Base/v1/graph/during?from=$t0&to=$t1" | Select-Object node_count, edge_count | Format-Table | Out-String

Write-Host '== DIFF (nothing structural changed inside one sweep) =='
(Invoke-RestMethod "$Base/v1/graph/diff?t1=$t0&t2=$t1").summary | Format-Table | Out-String

Write-Host '== TRAVERSE with a metric predicate =='
$body = @{
  start = @(@{ kind = 'container'; key = 'docker://api-7d9' })
  at = $t1
  window = @{ from = $t0; to = $t1 }
  max_depth = 3
  metric = @{ name = 'rps'; agg = 'avg'; op = '>='; value = 200 }
} | ConvertTo-Json -Depth 8
Invoke-RestMethod -Method Post -Uri "$Base/v1/query/traverse" -ContentType 'application/json' -Body $body |
  Select-Object examined, truncated | Format-Table | Out-String

Write-Host '== PATH =='
$body = @{
  src = @{ kind = 'container'; key = 'docker://api-7d9' }
  dst = @{ kind = 'container'; key = 'docker://db-1' }
  at = $t1
} | ConvertTo-Json -Depth 8
Invoke-RestMethod -Method Post -Uri "$Base/v1/query/path" -ContentType 'application/json' -Body $body |
  Select-Object found, hops, cost | Format-Table | Out-String

Write-Host '== stats =='
Invoke-RestMethod "$Base/v1/stats" | ConvertTo-Json -Compress
