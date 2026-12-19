# NetChronicle API smoke test: seed one sweep, then assert all five temporal queries.
#
# Usage:
#   pwsh -File examples/smoke.ps1 [-Base http://127.0.0.1:8080] [-TimeoutSeconds 30]
#
# The server must be running on a fresh data directory. Start one with e.g.:
#   NC_RETENTION_DAYS=0 ./target/release/netchronicle serve --data-dir /tmp/nc-smoke-data --bind 127.0.0.1:8080 --no-workers
#
# Requires PowerShell 7+. No browser or console is needed. examples/smoke.sh is the
# bash + Python 3 equivalent; both scripts assert the same query results.
[CmdletBinding()]
param(
    [string]$Base = 'http://127.0.0.1:8080',
    [int]$TimeoutSeconds = 30
)

$ErrorActionPreference = 'Stop'
$Base = $Base.TrimEnd('/')
if ($TimeoutSeconds -lt 1) {
    Write-Host 'FAIL: -TimeoutSeconds must be at least 1.' -ForegroundColor Red
    exit 1
}

$T0 = 1700000000000000
$T1 = $T0 + 90000000
$script:Checks = 0

function Write-Section {
    param([string]$Title)
    Write-Host ''
    Write-Host ("-- {0} --" -f $Title)
}

function Assert-True {
    param(
        [bool]$Condition,
        [string]$Label,
        [string]$Hint = ''
    )
    if (-not $Condition) {
        $message = $Label
        if ($Hint) { $message = "$Label - $Hint" }
        throw $message
    }
    $script:Checks += 1
    Write-Host ('PASS {0:D2} {1}' -f $script:Checks, $Label)
}

function Invoke-Api {
    param(
        [string]$Method = 'GET',
        [string]$Route,
        $Body = $null
    )
    $uri = $Base + $Route
    if ($null -eq $Body) {
        return Invoke-RestMethod -Method $Method -Uri $uri -TimeoutSec 15
    }
    $json = $Body | ConvertTo-Json -Depth 20 -Compress
    return Invoke-RestMethod -Method $Method -Uri $uri -ContentType 'application/json' -Body $json -TimeoutSec 15
}

function Get-NodeIds {
    param($Nodes)
    return ((@($Nodes) | ForEach-Object { [string]$_.id }) -join ',')
}

function Wait-Ready {
    Write-Host ("waiting for {0}/v1/health (up to {1}s) ..." -f $Base, $TimeoutSeconds)
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $last = 'no response yet'
    while ($watch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        try {
            $health = Invoke-RestMethod -Uri "$Base/v1/health" -TimeoutSec 2
            if ($health.status -eq 'ok') {
                Write-Host ("server is ready after {0:N1}s" -f $watch.Elapsed.TotalSeconds)
                return $health
            }
            $last = "status=$($health.status)"
        } catch {
            $last = $_.Exception.Message
        }
        Start-Sleep -Milliseconds 250
    }
    throw ("backend at {0} did not become ready at /v1/health within {1}s ({2}). Start it on a fresh data directory first, e.g.: NC_RETENTION_DAYS=0 ./target/release/netchronicle serve --data-dir /tmp/nc-smoke-data --bind 127.0.0.1:8080 --no-workers" -f $Base, $TimeoutSeconds, $last)
}

try {
    Write-Host "NetChronicle API smoke test against $Base"

    Write-Section 'sweep.json fixture'
    $sweep = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'sweep.json') -Raw | ConvertFrom-Json
    $pointCount = 0
    foreach ($series in @($sweep.series)) {
        foreach ($metric in $series.metrics.PSObject.Properties) {
            $pointCount += @($metric.Value).Count
        }
    }
    $fixtureOk = (@($sweep.entities).Count -eq 4) -and (@($sweep.relations).Count -eq 4) -and (@($sweep.series).Count -eq 4)
    Assert-True $fixtureOk 'sweep.json -> 4 entities, 4 relations, 4 metric series blocks'
    Assert-True ($pointCount -eq 64) 'sweep.json -> 64 metric points (4 relations x 4 metrics x 4 samples)'

    Write-Section 'readiness'
    $health = Wait-Ready
    Assert-True ($health.status -eq 'ok') 'GET /v1/health -> status == "ok"'

    Write-Section 'fresh data directory'
    $before = Invoke-Api -Route '/v1/stats'
    $freshHint = "data directory is not fresh: start the server on a new empty --data-dir for each run (recommended: NC_RETENTION_DAYS=0); got entities=$($before.graph.entities) relations=$($before.graph.relations) versions=$($before.graph.versions) series=$($before.metrics.series)"
    Assert-True ($before.graph.entities -eq 0) 'GET /v1/stats (before ingest) -> graph.entities == 0' $freshHint
    Assert-True ($before.graph.relations -eq 0) 'GET /v1/stats (before ingest) -> graph.relations == 0' $freshHint
    Assert-True ($before.graph.versions -eq 0) 'GET /v1/stats (before ingest) -> graph.versions == 0' $freshHint
    Assert-True ($before.metrics.series -eq 0) 'GET /v1/stats (before ingest) -> metrics.series == 0' $freshHint

    Write-Section 'ingest sweep.json (entities -> relations -> metrics)'

    $entities = Invoke-Api -Method POST -Route '/v1/entities' -Body @{ entities = $sweep.entities }
    Assert-True ($entities.accepted -eq 4) 'POST /v1/entities -> accepted == 4'
    Assert-True ($entities.commit_seq -eq 1) 'POST /v1/entities -> commit_seq == 1'
    Assert-True ($entities.new_entities -eq 4) 'POST /v1/entities -> new_entities == 4'
    Assert-True ((@($entities.entity_ids) -join ',') -eq '1,2,3,4') 'POST /v1/entities -> entity_ids == [1,2,3,4]'

    $relations = Invoke-Api -Method POST -Route '/v1/relations' -Body @{ relations = $sweep.relations }
    Assert-True ($relations.accepted -eq 4) 'POST /v1/relations -> accepted == 4'
    Assert-True ($relations.commit_seq -eq 2) 'POST /v1/relations -> commit_seq == 2'
    Assert-True ($relations.new_relations -eq 4) 'POST /v1/relations -> new_relations == 4'
    Assert-True ((@($relations.relation_ids) -join ',') -eq '1,2,3,4') 'POST /v1/relations -> relation_ids == [1,2,3,4]'

    $metrics = Invoke-Api -Method POST -Route '/v1/metrics' -Body @{ series = $sweep.series }
    Assert-True ($metrics.accepted -eq 64) 'POST /v1/metrics -> accepted == 64'
    Assert-True ($metrics.series_created -eq 16) 'POST /v1/metrics -> series_created == 16'
    Assert-True ($metrics.series_touched -eq 16) 'POST /v1/metrics -> series_touched == 16'
    Assert-True ($metrics.skipped_unknown_relations -eq 0) 'POST /v1/metrics -> skipped_unknown_relations == 0'

    Write-Section 'stats after ingest'
    $stats = Invoke-Api -Route '/v1/stats'
    Assert-True ($stats.graph.entities -eq 4) 'GET /v1/stats -> graph.entities == 4'
    Assert-True ($stats.graph.relations -eq 4) 'GET /v1/stats -> graph.relations == 4'
    Assert-True ($stats.graph.versions -eq 8) 'GET /v1/stats -> graph.versions == 8'
    Assert-True ($stats.graph.commit_seq -eq 2) 'GET /v1/stats -> graph.commit_seq == 2 (metrics do not bump it)'
    Assert-True ($stats.metrics.series -eq 16) 'GET /v1/stats -> metrics.series == 16'

    Write-Section 'metric window [t0,t1) -> avg(rps) per relation'
    # relation ids: 1 api-7d9->db-1, 2 api-7d9->cache-1, 3 api-8c1->db-1, 4 api-8c1->cache-1
    # The window is half-open, so the sample at t1 is excluded: each avg covers 3 points.
    $expectedAvg = @(
        [pscustomobject]@{ Id = 1; Avg = 123.0; Text = '123.0' },
        [pscustomobject]@{ Id = 2; Avg = 133.0; Text = '133.0' },
        [pscustomobject]@{ Id = 3; Avg = 143.0; Text = '143.0' },
        [pscustomobject]@{ Id = 4; Avg = 153.0; Text = '153.0' }
    )
    $sampleCounts = @()
    foreach ($row in $expectedAvg) {
        $metricPath = "/v1/relations/$($row.Id)/metrics?name=rps&from=$T0&to=$T1"
        $payload = Invoke-Api -Route $metricPath
        $actual = [double]$payload.summary.avg
        $sampleCounts += [int]$payload.summary.count
        Assert-True ($actual -eq $row.Avg) ("GET /v1/relations/{0}/metrics rps -> avg == {1}" -f $row.Id, $row.Text) ("window [t0,t1) is half-open; got avg=$actual")
    }
    Assert-True (($sampleCounts -join ',') -eq '3,3,3,3') 'relation rps window [t0,t1) -> 3 samples per relation (t1 excluded)'

    Write-Section 'AS OF t1'
    $asOf = Invoke-Api -Route "/v1/graph/as-of?t=$T1"
    Assert-True ($asOf.node_count -eq 4) 'AS OF t1 -> node_count == 4'
    Assert-True ($asOf.edge_count -eq 4) 'AS OF t1 -> edge_count == 4'
    Assert-True ((Get-NodeIds $asOf.nodes) -eq '1,2,3,4') 'AS OF t1 -> node ids == [1,2,3,4]'
    Assert-True ((Get-NodeIds $asOf.edges) -eq '1,2,3,4') 'AS OF t1 -> edge ids == [1,2,3,4]'

    Write-Section 'DURING [t0,t1)'
    $during = Invoke-Api -Route "/v1/graph/during?from=$T0&to=$T1"
    Assert-True ($during.node_count -eq 4) 'DURING [t0,t1) -> node_count == 4'
    Assert-True ($during.edge_count -eq 4) 'DURING [t0,t1) -> edge_count == 4'
    Assert-True ((Get-NodeIds $during.nodes) -eq '1,2,3,4') 'DURING [t0,t1) -> node ids == [1,2,3,4]'
    Assert-True ((Get-NodeIds $during.edges) -eq '1,2,3,4') 'DURING [t0,t1) -> edge ids == [1,2,3,4]'

    Write-Section 'DIFF t0 -> t1'
    $diff = Invoke-Api -Route "/v1/graph/diff?t1=$T0&t2=$T1"
    $summary = $diff.summary
    $zeroFields = @('nodes_added', 'nodes_removed', 'nodes_changed', 'edges_added', 'edges_removed', 'edges_changed')
    $nonzero = @($zeroFields | Where-Object { $summary.$_ -ne 0 })
    Assert-True ($nonzero.Count -eq 0) 'DIFF t0 -> t1 -> summary is all zero'
    $diffEmpty = ($diff.total -eq 0) -and ((Get-NodeIds $diff.nodes) -eq '') -and ((Get-NodeIds $diff.edges) -eq '')
    Assert-True $diffEmpty 'DIFF t0 -> t1 -> no node or edge deltas'

    Write-Section 'TRAVERSE from api-7d9 with rps avg >= 130, window [t0,t1)'
    $traverseBody = @{
        start = @(@{ kind = 'container'; key = 'docker://api-7d9' })
        at = $T1
        window = @{ from = $T0; to = $T1 }
        max_depth = 3
        metric = @{ name = 'rps'; agg = 'avg'; op = '>='; value = 130 }
    }
    $filtered = Invoke-Api -Method POST -Route '/v1/query/traverse' -Body $traverseBody
    Assert-True ($filtered.count -eq 2) 'TRAVERSE metric -> count == 2'
    Assert-True ($filtered.total -eq 2) 'TRAVERSE metric -> total == 2'
    Assert-True ((Get-NodeIds $filtered.nodes) -eq '1,4') 'TRAVERSE metric -> node ids == [1,4]'
    Assert-True ((@($filtered.edges) -join ',') -eq '2') 'TRAVERSE metric -> edges == [2] (api-7d9 -> cache-1 only)'
    Assert-True ($filtered.examined -eq 2) 'TRAVERSE metric -> examined == 2'
    Assert-True ($filtered.truncated -eq $false) 'TRAVERSE metric -> truncated == false'
    $traverseNodes = @($filtered.nodes)
    $reached = $traverseNodes[1]
    $reachedOk = ($reached.id -eq 4) -and ($reached.depth -eq 1) -and ($reached.via -eq 2) -and ((@($reached.path) -join ',') -eq '1,4')
    Assert-True $reachedOk 'TRAVERSE metric -> cache-1 (id 4) reached via edge 2 at depth 1, path [1,4]'

    Write-Section 'TRAVERSE from api-7d9 without a metric filter'
    $unfilteredBody = $traverseBody.Clone()
    $unfilteredBody.Remove('metric')
    $unfiltered = Invoke-Api -Method POST -Route '/v1/query/traverse' -Body $unfilteredBody
    Assert-True ($unfiltered.count -eq 3) 'TRAVERSE unfiltered -> count == 3'
    Assert-True ($unfiltered.total -eq 3) 'TRAVERSE unfiltered -> total == 3'
    Assert-True ((Get-NodeIds $unfiltered.nodes) -eq '1,3,4') 'TRAVERSE unfiltered -> node ids == [1,3,4]'
    Assert-True ((@($unfiltered.edges) -join ',') -eq '1,2') 'TRAVERSE unfiltered -> edges == [1,2]'
    Assert-True ($unfiltered.examined -eq 2) 'TRAVERSE unfiltered -> examined == 2'
    Assert-True ($unfiltered.truncated -eq $false) 'TRAVERSE unfiltered -> truncated == false'

    Write-Section 'PATH api-7d9 -> db-1 at t1'
    $pathBody = @{
        src = @{ kind = 'container'; key = 'docker://api-7d9' }
        dst = @{ kind = 'container'; key = 'docker://db-1' }
        at = $T1
    }
    $path = Invoke-Api -Method POST -Route '/v1/query/path' -Body $pathBody
    Assert-True ($path.found -eq $true) 'PATH api-7d9 -> db-1 -> found == true'
    Assert-True ($path.hops -eq 1) 'PATH api-7d9 -> db-1 -> hops == 1'
    Assert-True ($path.cost -eq 1.0) 'PATH api-7d9 -> db-1 -> cost == 1.0'
    Assert-True ((@($path.nodes) -join ',') -eq '1,3') 'PATH api-7d9 -> db-1 -> nodes == [1,3]'
    Assert-True ((@($path.edges) -join ',') -eq '1') 'PATH api-7d9 -> db-1 -> edges == [1]'

    Write-Section 'stats after queries'
    $finalStats = Invoke-Api -Route '/v1/stats'
    $finalOk = ($finalStats.graph.entities -eq 4) -and ($finalStats.graph.relations -eq 4) -and ($finalStats.graph.versions -eq 8) -and ($finalStats.graph.commit_seq -eq 2) -and ($finalStats.metrics.series -eq 16)
    Assert-True $finalOk 'GET /v1/stats -> counts unchanged (entities 4, relations 4, versions 8, commit_seq 2, series 16)'

    Write-Host ''
    Write-Host ("PASS {0}/{0} checks - sweep verified: 4 entities, 4 relations, 16 series, 64 metric points" -f $script:Checks) -ForegroundColor Green
    exit 0
} catch {
    Write-Host ''
    Write-Host ("FAIL after {0} passed check(s): {1}" -f $script:Checks, $_.Exception.Message) -ForegroundColor Red
    exit 1
}
