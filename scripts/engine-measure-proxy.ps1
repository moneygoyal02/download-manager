<#
.SYNOPSIS
    Measures what a proxy between the engine and its source costs the engine: processor time,
    memory, threads, the time to a first answer, and the connections the proxy saw.

.DESCRIPTION
    The measurements of docs/phase-4d-plan.md, section 9. Every run starts the test server and,
    where the run goes through one, the test proxy, each in a process of its own, so that what they
    cost is not counted as the engine's; and downloads one generated file with the release build of
    `dlm-engine`. Everything stays on the loopback interface of this machine.

    The proxy is the proxy of the tests. It is not a fast one, and it was not built to be: its
    numbers say what the engine costs beside it, and not what a proxy costs. How fast a download
    through it is says how fast that proxy is.

    Each scenario runs in four ways: directly, through an HTTP proxy, through a SOCKS5 proxy, and
    through an HTTP proxy that is reached over TLS (`https`). The ways take turns, run by run, so
    that a change in what else the machine is doing meets all of them.

      tunnel-1   2 GiB over TLS, written nowhere, on one connection. An HTTP proxy is asked for a
                 tunnel; over an HTTPS proxy that is TLS inside TLS
      tunnel-8   the same on a fixed eight connections
      first      the time from the start of a download to the head of its first answer, by the
                 harness's own clock, for a small file from a source without TLS and from one
                 with it. The clock of the harness counts whole milliseconds
      memory     256 MiB over TLS on a fixed eight connections, with every write to the disk held
                 back by a few milliseconds: the disk is the slow side on purpose, so that the
                 buffer pool is in full use. The peak memory is set against the pool plus 8 MiB
                 (docs/roadmap.md, D22)

    For every run the script writes down the time and the throughput; the processor time of the
    harness, in user and in kernel mode, of the server and of the proxy; the peak private memory
    and the peak working set of the harness; the most threads it had while it was watched; the
    connections of the download by its own count, by the server's and by the proxy's, against the
    ceiling in force; what the proxy was asked for and how; and whether the file is the one the
    server generated. A run that writes nothing has no file to hash: there the engine's count of
    the bytes and the server's record that every part of the file was asked for exactly once
    stand in for it.

    The server and the proxy have one thread each, which makes their count of connections exact,
    except with eight connections at full speed: there they have eight, and the most connections
    at one moment can read one too many (tests/support/src/server.rs).

    A certificate authority to trust, a fixed number of connections, held writes and a download
    that writes nothing are options of the build for measurements; a plain build refuses them.

    Checked at the end: every hash; that neither a server nor a proxy saw more connections at once
    than the ceiling in force; that a run through a proxy opened no connection to anything else,
    by the engine's own record; that the proxy was asked for nothing but downloads; and the memory
    target.

    Nothing is installed and no elevation is needed. With the defaults the script writes about
    3 GiB below `target\tmp`, never has more than 256 MiB there at once, and took a little over
    four minutes on the development machine, without the build. The results go to
    `docs\reports\data\phase-4d`.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure-proxy.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure-proxy.ps1 -Scenarios first,memory -Runs 1 -Scale 0.1 -OutputFolder target\tmp\measure-proxy-trial
#>
[CmdletBinding()]
param(
    # Which scenarios to run, separated by commas. Without this, all of them.
    [string[]]$Scenarios,
    # How often each way of a scenario runs. Zero for the numbers of the plan.
    [int]$Runs = 0,
    # A factor on the size of every file, for a trial of the script. One for the sizes of the plan.
    [double]$Scale = 1.0,
    # How long every write waits in the scenario `memory`.
    [int]$HoldMilliseconds = 5,
    [string]$OutputFolder,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

$mebibyte = 1024 * 1024
$gibibyte = 1024 * $mebibyte
$ways = @("direct", "http", "socks5", "https")

# What each scenario is. Ceiling is the most connections the download may have: what the server
# and the proxy are checked against.
$catalogue = [ordered]@{
    "tunnel-1" = @{ Mebibytes = 2048; Runs = 3; Ceiling = 1; MaxConnections = 1; Sources = @("tls"); NoDisk = $true }
    "tunnel-8" = @{ Mebibytes = 2048; Runs = 3; Ceiling = 8; Fixed = 8; Sources = @("tls"); NoDisk = $true; Threads = 8 }
    "first"    = @{ Mebibytes = 1; Runs = 10; Ceiling = 1; MaxConnections = 1; Sources = @("plain", "tls"); Told = $true }
    "memory"   = @{ Mebibytes = 256; Runs = 3; Ceiling = 8; Fixed = 8; Sources = @("tls"); Hold = $true; Threads = 8 }
}
$known = @($catalogue.Keys)
if (-not $Scenarios) {
    $Scenarios = $known
}
# Started with -File, a list arrives as one word with commas in it.
$Scenarios = @($Scenarios | ForEach-Object { $_ -split "," } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($scenario in $Scenarios) {
    if ($known -notcontains $scenario) {
        throw "'$scenario' is not a scenario. The scenarios are: $($known -join ', ')."
    }
}
if ($Scale -le 0) {
    throw "-Scale must be above zero."
}

function Get-Setting {
    param([Parameter(Mandatory)][hashtable]$Of, [Parameter(Mandatory)][string]$Name, $Default = $null)
    if ($Of.ContainsKey($Name)) {
        return $Of[$Name]
    }
    return $Default
}

function Get-ScenarioBytes {
    param([Parameter(Mandatory)][long]$Mebibytes)
    return [long]([Math]::Max(1, [Math]::Round($Mebibytes * $Scale))) * $mebibyte
}

function Get-ScenarioRuns {
    param([Parameter(Mandatory)][int]$Planned)
    if ($Runs -gt 0) {
        return $Runs
    }
    return $Planned
}

function Get-ProcessorReading {
    $total = Get-CimInstance -ClassName Win32_PerfRawData_PerfOS_Processor -Filter "Name='_Total'"
    return [pscustomobject]@{ Idle = [double]$total.PercentProcessorTime; Clock = [double]$total.Timestamp_Sys100NS }
}

function Get-ProcessorLoadPercent {
    param($Before, $After)
    $elapsed = $After.Clock - $Before.Clock
    if ($elapsed -le 0) {
        return $null
    }
    return [Math]::Round(100 * (1 - (($After.Idle - $Before.Idle) / $elapsed)), 1)
}

function Get-Median {
    param([double[]]$Values)
    $sorted = @($Values | Sort-Object)
    if ($sorted.Count -eq 0) {
        return $null
    }
    $middle = [int][Math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2 -eq 1) {
        return $sorted[$middle]
    }
    return ($sorted[$middle - 1] + $sorted[$middle]) / 2
}

function Get-Spread {
    param([double[]]$Values, [int]$Digits = 1)
    if ($Values.Count -eq 0) {
        return $null
    }
    $measured = $Values | Measure-Object -Minimum -Maximum
    return [pscustomobject]@{
        runs   = $Values.Count
        min    = [Math]::Round($measured.Minimum, $Digits)
        median = [Math]::Round((Get-Median $Values), $Digits)
        max    = [Math]::Round($measured.Maximum, $Digits)
    }
}

if (-not $OutputFolder) {
    $OutputFolder = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-4d"
}
$null = New-Item -ItemType Directory -Force -Path $OutputFolder
$OutputFolder = (Resolve-Path -LiteralPath $OutputFolder).Path
$scratch = New-ScratchFolder -Name "engine-measure-proxy"

# --- The programs ----------------------------------------------------------------------------------

$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild
# The harness with the options of a measurement, set aside beside the plain one: see
# scripts\engine-measure.ps1. `target\release\dlm-engine.exe` is always the plain build.
$measurementHarness = Join-Path (Get-ProfileFolder -Profile release) "dlm-engine-measurement.exe"
if (-not $SkipBuild) {
    Invoke-Cargo @("build", "--locked", "--release", "--package", "dlm-engine", "--features", "measurement")
    Copy-Item -LiteralPath $programs.Harness -Destination $measurementHarness -Force
    Invoke-Cargo @("build", "--locked", "--release", "--package", "dlm-engine")
} elseif (-not (Test-Path -LiteralPath $measurementHarness)) {
    throw "$measurementHarness has not been built. Run this script without -SkipBuild."
}
$kind = (Invoke-Harness -Path $measurementHarness -Arguments @("--version")).Output.Trim()
if ($kind -notmatch "measurement build") {
    throw "The copy that was set aside is not the build for measurements: $kind"
}

# --- One run ---------------------------------------------------------------------------------------

$measured = New-Object System.Collections.Generic.List[object]

function Invoke-MeasuredDownload {
    param(
        [Parameter(Mandatory)][string]$Scenario,
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$Way,
        [Parameter(Mandatory)][int]$Run
    )
    $settings = $catalogue[$Scenario]
    $bytes = Get-ScenarioBytes $settings.Mebibytes
    $tls = $Source -eq "tls"
    $hold = [bool](Get-Setting $settings "Hold" $false)
    $told = [bool](Get-Setting $settings "Told" $false)
    $noDisk = [bool](Get-Setting $settings "NoDisk" $false)
    $fixed = Get-Setting $settings "Fixed"
    $maxConnections = Get-Setting $settings "MaxConnections"
    $threads = [int](Get-Setting $settings "Threads" 1)
    $ceilingInForce = [int]$settings.Ceiling

    $serverArguments = @("--size", "$bytes", "--seed", "$(4000 + $Run)")
    if ($tls) {
        $serverArguments += "--tls"
    }
    if ($threads -gt 1) {
        $serverArguments += @("--threads", "$threads")
    }
    $server = Start-FaultServer -Path $programs.Server -Arguments $serverArguments
    $proxy = $null
    $folder = Join-Path $scratch "$Scenario-$Source-$Way-$Run"
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $events = "none"
        if ($told) {
            $events = "json"
        }
        $arguments = @("download", $server.Info.url, "--dir", $folder, "--events", $events, "--mode", "balanced")
        if ($null -ne $maxConnections) {
            $arguments += @("--max-connections", "$maxConnections")
        }
        if ($null -ne $fixed) {
            $arguments += @("--connections", "$fixed")
        }
        if ($tls) {
            $arguments += @("--trust-root", $server.Info.authority_der_hex)
        }
        if ($hold) {
            $arguments += @("--hold-writes", "$HoldMilliseconds")
        }
        if ($noDisk) {
            $arguments += @("--writes", "none")
        }
        if ($Way -eq "direct") {
            $arguments += @("--proxy", "none")
        } else {
            $proxyArguments = @("--kind", $Way)
            if ($threads -gt 1) {
                $proxyArguments += @("--threads", "$threads")
            }
            $proxy = Start-FaultProxy -Path $programs.Server -Arguments $proxyArguments
            $arguments += @("--proxy", $proxy.Info.url)
            if ($Way -eq "https") {
                $arguments += @("--trust-root", $proxy.Info.authority_der_hex)
            }
        }

        $serverBefore = $server.Process.TotalProcessorTime.TotalSeconds
        $loadBefore = Get-ProcessorReading
        $harness = Start-CapturedProgram -Path $measurementHarness -Arguments $arguments -CaptureErrors
        $output = $harness.StandardOutput.ReadToEndAsync()
        $errors = $harness.StandardError.ReadToEndAsync()
        $threadsMost = 0
        while (-not $harness.WaitForExit(200)) {
            try {
                $harness.Refresh()
                $threadsMost = [Math]::Max($threadsMost, $harness.Threads.Count)
            } catch {
                # The process ended between the wait and the reading.
            }
        }
        $harness.WaitForExit()
        $loadAfter = Get-ProcessorReading
        $server.Process.Refresh()
        $serverSeconds = $server.Process.TotalProcessorTime.TotalSeconds - $serverBefore
        $proxySeconds = $null
        if ($null -ne $proxy) {
            $proxy.Process.Refresh()
            $proxySeconds = $proxy.Process.TotalProcessorTime.TotalSeconds
        }
        $counters = Get-ProcessCounters -Process $harness
        $lines = @($output.Result -split "`r?`n" | Where-Object { $_ -ne "" })
        $last = $null
        if ($lines.Count -gt 0 -and $lines[-1].StartsWith("{")) {
            $last = $lines[-1] | ConvertFrom-Json
        }
        if ($harness.ExitCode -ne 0 -or $null -eq $last) {
            throw "Run $Run of $Scenario ($Source, $Way) failed with exit code $($harness.ExitCode): $($lines | Select-Object -Last 3) $($errors.Result)"
        }
        $summary = Stop-FaultServer $server
        if ($null -eq $summary) {
            throw "The server of run $Run of $Scenario ($Source, $Way) ended without saying what it had counted."
        }
        $account = $null
        if ($null -ne $proxy) {
            $account = Stop-FaultProxy $proxy
            if ($null -eq $account) {
                throw "The proxy of run $Run of $Scenario ($Source, $Way) ended without its account."
            }
        }

        $file = $last.path
        if ($noDisk) {
            $hashOk = $last.bytes -eq $bytes -and [bool]$summary.served_exactly_once
        } else {
            $hashOk = (Get-Item -LiteralPath $file).Length -eq $bytes -and (Get-Sha256 $file) -eq $server.Info.sha256
        }
        Remove-Item -LiteralPath $file -Force

        # The time to the head of the first answer, where the harness told its events: from the
        # line that says it is connecting to the line that says the download has started.
        $firstAnswer = $null
        if ($told) {
            $connecting = $null
            $started = $null
            foreach ($line in $lines) {
                if (-not $line.StartsWith("{")) {
                    continue
                }
                $entry = $line | ConvertFrom-Json
                if ($null -eq $connecting -and $entry.event -eq "state" -and $entry.state -eq "connecting") {
                    $connecting = [double]$entry.at_ms
                } elseif ($null -eq $started -and $entry.event -eq "started") {
                    $started = [double]$entry.at_ms
                }
            }
            if ($null -eq $connecting -or $null -eq $started) {
                throw "Run $Run of $Scenario ($Source, $Way) did not say when it connected and when it started."
            }
            $firstAnswer = $started - $connecting
        }

        # Where the sockets of the download went, by the engine's own record.
        $proxyAddress = $null
        if ($null -ne $proxy) {
            $proxyAddress = $proxy.Info.address
        }
        $opened = @($last.opened)
        $elsewhere = @($opened | Where-Object { $_ -ne $proxyAddress })
        if ($Way -eq "direct") {
            $elsewhere = @($opened | Where-Object { $_ -ne $server.Info.address })
        }

        $seconds = $last.elapsed_ms / 1000.0
        $row = [pscustomobject]@{
            scenario             = $Scenario
            source               = $Source
            way                  = $Way
            run                  = $Run
            bytes                = $bytes
            written              = -not $noDisk
            fixed_connections    = $last.fixed_connections
            max_connections      = $last.max_connections
            async_threads        = $last.async_threads
            server_threads       = $threads
            ceiling              = $ceilingInForce
            seconds              = [Math]::Round($seconds, 3)
            mebibytes_per_second = [Math]::Round(($bytes / $mebibyte) / [Math]::Max($seconds, 0.001), 1)
            cpu_user_seconds     = [Math]::Round($counters.UserSeconds, 3)
            cpu_kernel_seconds   = [Math]::Round($counters.KernelSeconds, 3)
            cpu_seconds_per_gib  = [Math]::Round(($counters.UserSeconds + $counters.KernelSeconds) / ($bytes / $gibibyte), 3)
            server_cpu_seconds   = [Math]::Round($serverSeconds, 3)
            proxy_cpu_seconds    = $(if ($null -ne $proxySeconds) { [Math]::Round($proxySeconds, 3) } else { $null })
            peak_private_mib     = [Math]::Round($counters.PeakPrivateBytes / $mebibyte, 2)
            peak_working_set_mib = [Math]::Round($counters.PeakWorkingSet / $mebibyte, 2)
            pool_mib             = [Math]::Round($last.pool.capacity * $last.pool.block_size / $mebibyte, 2)
            pool_blocks          = $last.pool.capacity
            pool_most_in_use     = $last.pool.most_in_use
            threads_most         = $threadsMost
            first_answer_ms      = $firstAnswer
            requests             = $last.requests
            retries              = $last.retries
            most_connections     = $last.most_connections
            connections_opened   = $last.connections_opened
            server_connections   = $summary.connections
            server_most_at_once  = $summary.peak_connections
            server_violations    = $summary.violations
            proxy_connections    = $(if ($null -ne $account) { $account.connections } else { $null })
            proxy_most_at_once   = $(if ($null -ne $account) { $account.peak_connections } else { $null })
            proxy_tunnels        = $(if ($null -ne $account) { $account.tunnels } else { $null })
            proxy_fetches        = $(if ($null -ne $account) { $account.forwards } else { $null })
            proxy_asked          = $(if ($null -ne $account) { $account.passages } else { $null })
            proxy_violations     = $(if ($null -ne $account) { $account.violations } else { $null })
            sockets_elsewhere    = $elsewhere.Count
            looked_up_here       = @($last.resolved).Count
            sha256_matches       = $hashOk
            system_load_percent  = Get-ProcessorLoadPercent $loadBefore $loadAfter
        }
        $measured.Add($row)
        $first = ""
        if ($null -ne $firstAnswer) {
            $first = ", first answer after $firstAnswer ms"
        }
        Write-Host ("{0,-9} {1,-5} {2,-6} run {3,2}: {4,8:N1} MiB/s, {5,6:N3} CPU s/GiB, peak private {6,6:N2} MiB, threads {7}, connections {8} at once (server {9}, proxy {10}){11}, hash {12}" -f `
            $Scenario, $Source, $Way, $Run, $row.mebibytes_per_second, $row.cpu_seconds_per_gib, $row.peak_private_mib, `
            $row.threads_most, $row.most_connections, $row.server_most_at_once, $row.proxy_most_at_once, $first, $row.sha256_matches)
    } finally {
        $null = Stop-FaultServer $server
        if ($null -ne $proxy) {
            $null = Stop-FaultProxy $proxy
        }
        Remove-ScratchFolder $folder
    }
}

# --- The runs --------------------------------------------------------------------------------------

$startedAt = Get-Date
$drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($scratch).Substring(0, 1))
try {
    foreach ($scenario in $known) {
        if ($Scenarios -notcontains $scenario) {
            continue
        }
        $settings = $catalogue[$scenario]
        $count = Get-ScenarioRuns $settings.Runs
        foreach ($source in $settings.Sources) {
            # The ways take turns: run 1 of each, then run 2 of each.
            foreach ($run in 1..$count) {
                foreach ($way in $ways) {
                    Invoke-MeasuredDownload -Scenario $scenario -Source $source -Way $way -Run $run
                }
            }
        }
    }
} finally {
    Remove-ScratchFolder $scratch
}

# --- The results -----------------------------------------------------------------------------------

$system = Get-CimInstance -ClassName Win32_OperatingSystem
$processor = Get-CimInstance -ClassName Win32_Processor | Select-Object -First 1
$battery = Get-CimInstance -ClassName Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
$onMains = $null
if ($null -ne $battery) {
    # These states mean that the machine runs from the mains, charging or full.
    $onMains = @(2, 3, 6, 7, 8, 9) -contains [int]$battery.BatteryStatus
}
$conditions = [pscustomobject]@{
    scenarios          = ($Scenarios -join ", ")
    measured_at        = $startedAt.ToString("s")
    minutes            = [Math]::Round(((Get-Date) - $startedAt).TotalMinutes, 1)
    system             = "$($system.Caption) $($system.Version)"
    processor          = $processor.Name.Trim()
    logical_processors = [int]$processor.NumberOfLogicalProcessors
    memory_gib         = [Math]::Round($system.TotalVisibleMemorySize / (1024 * 1024), 1)
    on_mains_power     = $onMains
    drive              = "$($drive.Name):"
    harness            = $kind
    harness_bytes      = (Get-Item -LiteralPath $measurementHarness).Length
    interface          = "loopback"
    size_factor        = $Scale
    hold_milliseconds  = $HoldMilliseconds
    note               = "Other programs were running. No antivirus exclusion was added. The proxy is the proxy of the tests."
}

# A scenario that was measured again replaces its earlier rows; the rows of the others stay.
$runsFile = Join-Path $OutputFolder "proxy-runs.csv"
$summaryFile = Join-Path $OutputFolder "proxy-summary.json"
$kept = @()
if (Test-Path -LiteralPath $runsFile) {
    $kept = @(Import-Csv -LiteralPath $runsFile | Where-Object { $Scenarios -notcontains $_.scenario })
}
$all = @($kept) + @($measured.ToArray())
if ($all.Count -gt 0) {
    $all | ConvertTo-Csv -NoTypeInformation | Hide-UserFolder | Set-Content -LiteralPath $runsFile -Encoding ASCII
}
$allRuns = @()
if (Test-Path -LiteralPath $runsFile) {
    $allRuns = @(Import-Csv -LiteralPath $runsFile)
}

$earlier = @()
if (Test-Path -LiteralPath $summaryFile) {
    $previous = Get-Content -LiteralPath $summaryFile -Raw | ConvertFrom-Json
    if ($null -ne $previous.PSObject.Properties["conditions"]) {
        # Conditions of earlier sessions stay, except for scenarios that were measured again now.
        $earlier = @($previous.conditions | Where-Object {
                $covered = @($_.scenarios -split ",\s*")
                @($covered | Where-Object { $Scenarios -notcontains $_ }).Count -gt 0
            })
    }
}

$limit = 8
$summary = [ordered]@{}
foreach ($scenario in $known) {
    foreach ($source in @("plain", "tls")) {
        $entry = [ordered]@{}
        foreach ($way in $ways) {
            $rows = @($allRuns | Where-Object { $_.scenario -eq $scenario -and $_.source -eq $source -and $_.way -eq $way })
            if ($rows.Count -eq 0) {
                continue
            }
            $of = [ordered]@{
                bytes                = [long]$rows[0].bytes
                ceiling              = [int]$rows[0].ceiling
                mebibytes_per_second = Get-Spread @($rows | ForEach-Object { [double]$_.mebibytes_per_second })
                cpu_seconds_per_gib  = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_seconds_per_gib }) 3
                cpu_user_seconds     = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_user_seconds }) 3
                cpu_kernel_seconds   = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_kernel_seconds }) 3
                server_cpu_seconds   = Get-Spread @($rows | ForEach-Object { [double]$_.server_cpu_seconds }) 2
                peak_private_mib     = Get-Spread @($rows | ForEach-Object { [double]$_.peak_private_mib }) 2
                peak_working_set_mib = Get-Spread @($rows | ForEach-Object { [double]$_.peak_working_set_mib }) 2
                over_the_pool_mib    = Get-Spread @($rows | ForEach-Object { [double]$_.peak_private_mib - [double]$_.pool_mib }) 2
                pool_mib             = [double]$rows[0].pool_mib
                pool_most_in_use     = Get-Spread @($rows | ForEach-Object { [double]$_.pool_most_in_use }) 0
                threads_most         = [int](($rows | ForEach-Object { [int]$_.threads_most } | Measure-Object -Maximum).Maximum)
                most_connections     = Get-Spread @($rows | ForEach-Object { [double]$_.most_connections }) 0
                server_most_at_once  = Get-Spread @($rows | ForEach-Object { [double]$_.server_most_at_once }) 0
                every_hash_matches   = @($rows | Where-Object { "$($_.sha256_matches)" -ne "True" }).Count -eq 0
                system_load_percent  = Get-Spread @($rows | ForEach-Object { [double]$_.system_load_percent })
            }
            if ($way -ne "direct") {
                $of["proxy_cpu_seconds"] = Get-Spread @($rows | ForEach-Object { [double]$_.proxy_cpu_seconds }) 2
                $of["proxy_most_at_once"] = Get-Spread @($rows | ForEach-Object { [double]$_.proxy_most_at_once }) 0
                $of["proxy_connections"] = Get-Spread @($rows | ForEach-Object { [double]$_.proxy_connections }) 0
            }
            if ("$($rows[0].first_answer_ms)" -ne "") {
                $of["first_answer_ms"] = Get-Spread @($rows | ForEach-Object { [double]$_.first_answer_ms }) 0
            }
            $entry[$way] = [pscustomobject]$of
        }
        if ($entry.Count -gt 0) {
            $name = $scenario
            if (@($catalogue[$scenario].Sources).Count -gt 1) {
                $name = "$scenario-$source"
            }
            $summary[$name] = [pscustomobject]$entry
        }
    }
}

# The memory target (docs/roadmap.md, D22): no transfer exceeds the buffer pool of its mode by
# more than 8 MiB. It is judged over every row the output folder holds.
$memory = [ordered]@{ limit_mib = $limit }
if ($allRuns.Count -gt 0) {
    $worst = $allRuns | Sort-Object { [double]$_.peak_private_mib - [double]$_.pool_mib } -Descending | Select-Object -First 1
    $most = [double]$worst.peak_private_mib - [double]$worst.pool_mib
    $memory["most_over_the_pool_mib"] = [Math]::Round($most, 2)
    $memory["most_over_the_pool_in"] = "$($worst.scenario), $($worst.way), run $($worst.run)"
    $memory["ceiling_met"] = $most -le $limit
    $held = @($allRuns | Where-Object { $_.scenario -eq "memory" })
    if ($held.Count -gt 0) {
        $memory["pool_in_full_use_in_every_run_of_memory"] = @($held | Where-Object { [int]$_.pool_most_in_use -lt [int]$_.pool_blocks }).Count -eq 0
    }
}
$summary["memory_target"] = [pscustomobject]$memory

[pscustomobject]@{ conditions = @($earlier) + @($conditions); summary = [pscustomobject]$summary } |
    ConvertTo-Json -Depth 8 | Hide-UserFolder | Set-Content -LiteralPath $summaryFile -Encoding ASCII

# --- The checks ------------------------------------------------------------------------------------

Write-Host ""
Write-Host "Results: $OutputFolder"
$missed = $false
$wrong = @($measured | Where-Object { -not $_.sha256_matches -or $_.server_violations -ne 0 })
if ($wrong.Count -gt 0) {
    Write-Host "FAIL  $($wrong.Count) runs had a wrong hash or a request that was not a download"
    $missed = $true
} elseif ($measured.Count -gt 0) {
    $unwritten = @($measured | Where-Object { -not $_.written }).Count
    if ($unwritten -lt $measured.Count) {
        Write-Host "ok    every file that was written had the SHA-256 the server generated, and every request was a download"
    }
    if ($unwritten -gt 0) {
        Write-Host "ok    in the $unwritten runs that wrote nothing, every byte was counted and every part of the file was asked for exactly once"
    }
}
# A server or a proxy with several threads may count one connection too many at a moment.
$above = @($measured | Where-Object {
        $allowance = 0
        if ($_.server_threads -gt 1) {
            $allowance = 1
        }
        $_.server_most_at_once -gt ($_.ceiling + $allowance) -or $_.most_connections -gt $_.ceiling -or
        ($null -ne $_.proxy_most_at_once -and $_.proxy_most_at_once -gt ($_.ceiling + $allowance))
    })
if ($above.Count -gt 0) {
    $named = @($above | ForEach-Object { "$($_.scenario) $($_.way) run $($_.run): $($_.server_most_at_once) at the server, $($_.proxy_most_at_once) at the proxy, $($_.most_connections) by the engine, ceiling $($_.ceiling)" }) -join "; "
    Write-Host "FAIL  more connections at once than the ceiling in force: $named"
    $missed = $true
} elseif ($measured.Count -gt 0) {
    Write-Host "ok    in no run did a server or a proxy see more connections at once than the ceiling in force"
}
$through = @($measured | Where-Object { $_.way -ne "direct" })
if ($through.Count -gt 0) {
    $beside = @($through | Where-Object { $_.sockets_elsewhere -ne 0 -or $_.looked_up_here -ne 0 -or $_.proxy_violations -ne 0 -or $_.proxy_connections -lt 1 })
    if ($beside.Count -gt 0) {
        $named = @($beside | ForEach-Object { "$($_.scenario) $($_.way) run $($_.run)" }) -join "; "
        Write-Host "FAIL  a run through a proxy opened a socket to something else, looked a name up here, or asked the proxy for more than a download: $named"
        $missed = $true
    } else {
        Write-Host "ok    in the $($through.Count) runs through a proxy every socket of the download went to the proxy, nothing was looked up here, and the proxy was asked for nothing but downloads"
    }
}
$target = $summary["memory_target"]
if ($null -ne $target.PSObject.Properties["ceiling_met"]) {
    if ($target.ceiling_met) {
        Write-Host "ok    no transfer exceeded the buffer pool of its mode by more than $limit MiB (the most: $($target.most_over_the_pool_mib) MiB, in $($target.most_over_the_pool_in))"
    } else {
        Write-Host "FAIL  a transfer exceeded its buffer pool by $($target.most_over_the_pool_mib) MiB ($($target.most_over_the_pool_in)); the target is at most $limit MiB"
        $missed = $true
    }
}
if ($null -ne $target.PSObject.Properties["pool_in_full_use_in_every_run_of_memory"]) {
    if ($target.pool_in_full_use_in_every_run_of_memory) {
        Write-Host "ok    in every run of the scenario memory the buffer pool was in full use"
    } else {
        Write-Host "FAIL  a run of the scenario memory did not fill the buffer pool, so its peak memory says nothing about the target"
        $missed = $true
    }
}
if ($missed) {
    exit 1
}
exit 0
