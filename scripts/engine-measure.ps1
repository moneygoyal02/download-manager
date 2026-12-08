<#
.SYNOPSIS
    Measures the download engine: throughput, processor time, memory, threads, bytes written and
    connections, for one connection and for several, on the loopback interface.

.DESCRIPTION
    Each run starts the test server in a process of its own, so that what the server costs is not
    counted as the engine's, and downloads one generated file with the release build of
    `dlm-engine`. For every run the script records:

      - the time the download took and the throughput;
      - the processor time of the harness, in user and in kernel mode, and of the server;
      - the peak private memory and the peak working set of the harness, read from Windows after
        the process has ended;
      - the most threads the harness had while it was watched;
      - the bytes the harness wrote, against the size of the file;
      - the connections the download opened and the most it had at once, by its own count and
        by the server's, against the ceiling in force;
      - whether the SHA-256 of the file equals that of the content the server generated. A run
        that writes nothing has no file to hash: there the engine's count of the bytes and the
        server's record that every part of the file was asked for exactly once stand in for it.

    The scenarios (docs/performance.md, section 4; docs/phase-4b-plan.md, section 9):

      ceiling       the server read by a client that throws everything away, over plain HTTP and
                    over TLS: how fast the server can send on one connection
      plain, tls    S2 with one connection (`--max-connections 1`): has anything become slower or
                    heavier since Phase 4A?
      plain-8       S2 with a fixed eight connections
      tls-8         the same over TLS, with one thread for the sockets
      tls-8-4t      the same with four threads for the sockets
      s3            the server limits each connection to 2 MiB/s; Performance mode, the controller
                    free up to its sixteen connections
      s3-one        the same limit on one connection, for a short file: what one connection gets
      s4            the server limits all connections together to 16 MiB/s; the controller free
      large         S6: one large file as it comes, in the Balanced mode
      small         a small file as it comes
      held, held-large
                    a small and a large file on one connection, with every write to the disk held
                    back by a few milliseconds. This makes the disk the slow side on purpose, so
                    that both transfers fill the buffer pool and their peak memory can be compared
                    like with like. Their throughput means nothing
      held-8, held-large-8
                    the same two with a fixed eight connections: the memory target with the pool
                    in full use and every connection the Balanced mode allows a download
      net, net-tls, net-8, net-tls-8
                    4 GiB at full speed with nothing written: on one connection and on a fixed
                    eight, plain and over TLS. What arrives is checked, moved through the buffer
                    pool and let go, so the numbers are those of the engine before the disk. On
                    this machine a download at full speed is as fast as the disk is at that
                    moment, and two versions of the engine cannot be told apart by it. These
                    four are not part of a run of all scenarios: they are run when they are named

    A fixed number of connections, a number of threads, a certificate authority to trust, held
    writes and a download that writes nothing are options of the build for measurements; a plain
    build refuses them. The scenarios
    that need none of them run with the plain build. For s3, s4 and large the harness prints its
    events, and the script writes down the connections of the download second by second and
    every decision of the controller with the numbers it was made from.

    The server has one thread, which makes its count of connections exact, except where several
    connections are to be fed at full speed: there it has eight, and the most connections at one
    moment can read one too many (tests/support/src/server.rs).

    Every file is written below `target\tmp`, checked, and deleted before the next run. The results
    go to `docs\reports\data\phase-4b`. Other programs keep running while this measures; the
    system's processor load during each run is recorded with it.

    Checked at the end, over every row the output folder holds: every hash; that no server saw
    more connections at once than the ceiling in force; and the memory target of
    docs/performance.md: no transfer may exceed the buffer pool of its mode by more than 8 MiB,
    and two transfers that both fill the pool may differ by less than 8 MiB.

    Nothing is installed and no elevation is needed. With the defaults the script writes about
    72 GiB in all, never has more than 8 GiB on the disk at once, and takes about half an hour.
    On a drive whose speed falls after some tens of GiB of writes, the scenarios are better run
    one at a time with a pause between them: their rows are kept from call to call.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure.ps1 -Scenarios s3,s4 -Runs 1 -Scale 0.05 -OutputFolder target\tmp\measure-trial

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure.ps1 -Scenarios plain -Runs 1 -Append -HarnessFolder target\tmp\one-version -OutputFolder target\tmp\one-version\results

    One run of one scenario with the two builds of the harness that were set aside in a folder,
    added to the runs that folder's results already hold. Two versions of the engine are compared
    by running this in turns, once for each, so that a change in what else the machine is doing
    meets both.
#>
[CmdletBinding()]
param(
    # Which scenarios to run, separated by commas. Without this, all of them.
    [string[]]$Scenarios,
    # How often each scenario runs. Zero for the numbers of the plan.
    [int]$Runs = 0,
    # A factor on the size of every file, for a trial of the script. One for the sizes of the plan.
    [double]$Scale = 1.0,
    # How long every write waits in the held scenarios.
    [int]$HoldMilliseconds = 5,
    # Free space that must remain on the drive after the largest file has been written.
    [long]$ReserveGibibytes = 30,
    [string]$OutputFolder,
    # Take the two builds of the harness from this folder, where they were set aside as
    # `dlm-engine.exe` and `dlm-engine-measurement.exe`, and build nothing.
    [string]$HarnessFolder,
    # Keep the rows of earlier runs of the same scenarios, and number the new runs after them.
    [switch]$Append,
    # The logical processors the harness and the test server may run on, as a list of numbers and
    # ranges such as `0-7`. Without this, the system decides. For comparing two versions on a
    # machine that is busy with other things: both then run on the same processors.
    [string]$Processors,
    # The priority of the harness and of the test server among the programs of the machine.
    [ValidateSet("Normal", "AboveNormal", "High")][string]$Priority = "Normal",
    # The harness in -HarnessFolder is the one of Phase 4A: it has one connection and knows
    # neither modes nor a ceiling on connections. For measuring it again beside the present one,
    # in the scenarios that are held to one connection.
    [switch]$Phase4AHarness,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

$mebibyte = 1024 * 1024
$gibibyte = 1024 * $mebibyte

# What each scenario is. Ceiling is the most connections the download may have: what the server
# is checked against.
$catalogue = [ordered]@{
    "small"        = @{ Mebibytes = 256; Runs = 3; Ceiling = 8; ServerThreads = 8 }
    "plain"        = @{ Mebibytes = 2048; Runs = 3; Ceiling = 1; MaxConnections = 1 }
    "tls"          = @{ Mebibytes = 2048; Runs = 2; Ceiling = 1; MaxConnections = 1; Tls = $true }
    "plain-8"      = @{ Mebibytes = 2048; Runs = 3; Ceiling = 8; Fixed = 8; ServerThreads = 8 }
    "tls-8"        = @{ Mebibytes = 2048; Runs = 3; Ceiling = 8; Fixed = 8; Tls = $true; Threads = 1; ServerThreads = 8 }
    "tls-8-4t"     = @{ Mebibytes = 2048; Runs = 3; Ceiling = 8; Fixed = 8; Tls = $true; Threads = 4; ServerThreads = 8 }
    "s3"           = @{ Mebibytes = 2048; Runs = 3; Ceiling = 16; Mode = "performance"; RatePerConnection = 2 * $mebibyte; Told = $true }
    "s3-one"       = @{ Mebibytes = 64; Runs = 1; Ceiling = 1; Mode = "performance"; MaxConnections = 1; RatePerConnection = 2 * $mebibyte }
    "s4"           = @{ Mebibytes = 1024; Runs = 3; Ceiling = 8; RateTotal = 16 * $mebibyte; Told = $true }
    "large"        = @{ Mebibytes = 8192; Runs = 2; Ceiling = 8; ServerThreads = 8; Told = $true }
    "held"         = @{ Mebibytes = 256; Runs = 3; Ceiling = 1; MaxConnections = 1; Hold = $true }
    "held-large"   = @{ Mebibytes = 8192; Runs = 1; Ceiling = 1; MaxConnections = 1; Hold = $true }
    "held-8"       = @{ Mebibytes = 256; Runs = 3; Ceiling = 8; Fixed = 8; Hold = $true; ServerThreads = 8 }
    "held-large-8" = @{ Mebibytes = 8192; Runs = 1; Ceiling = 8; Fixed = 8; Hold = $true; ServerThreads = 8 }
    # The four below write nothing, and run only when they are named.
    "net"          = @{ Mebibytes = 4096; Runs = 3; Ceiling = 1; MaxConnections = 1; NoDisk = $true }
    "net-tls"      = @{ Mebibytes = 4096; Runs = 3; Ceiling = 1; MaxConnections = 1; Tls = $true; NoDisk = $true }
    "net-8"        = @{ Mebibytes = 4096; Runs = 3; Ceiling = 8; Fixed = 8; ServerThreads = 8; NoDisk = $true }
    "net-tls-8"    = @{ Mebibytes = 4096; Runs = 3; Ceiling = 8; Fixed = 8; Tls = $true; Threads = 1; ServerThreads = 8; NoDisk = $true }
}
$known = @("ceiling") + @($catalogue.Keys)

if (-not $Scenarios) {
    $Scenarios = @($known | Where-Object { $_ -notlike "net*" })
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

# The processors of -Processors as the mask Windows takes, or nothing.
$affinity = $null
if ($Processors) {
    $mask = [long]0
    foreach ($part in ($Processors -split ",")) {
        $ends = @($part.Trim() -split "-")
        $first = [int]$ends[0]
        $last = [int]$ends[-1]
        foreach ($number in $first..$last) {
            $mask = $mask -bor ([long]1 -shl $number)
        }
    }
    $affinity = [IntPtr]$mask
}

# Puts a program that was just started on the processors and at the priority that were asked for.
function Set-Place {
    param([Parameter(Mandatory)][System.Diagnostics.Process]$Process)
    if ($null -ne $affinity) {
        $Process.ProcessorAffinity = $affinity
    }
    if ($Priority -ne "Normal") {
        $Process.PriorityClass = $Priority
    }
}

# One field of the object the harness prints at the end, or nothing where an older harness does
# not print it.
function Get-Reported {
    param($Object, [Parameter(Mandatory)][string]$Name)
    if ($null -eq $Object -or $null -eq $Object.PSObject.Properties[$Name]) {
        return $null
    }
    return $Object.$Name
}

# The value of one setting of a scenario, or a default where the scenario does not have it.
function Get-Setting {
    param([Parameter(Mandatory)][hashtable]$Of, [Parameter(Mandatory)][string]$Name, $Default = $null)
    if ($Of.ContainsKey($Name)) {
        return $Of[$Name]
    }
    return $Default
}

# The size of a scenario's file in bytes, with the factor of a trial applied.
function Get-ScenarioBytes {
    param([Parameter(Mandatory)][long]$Mebibytes)
    return [long]([Math]::Max(16, [Math]::Round($Mebibytes * $Scale))) * $mebibyte
}

# How often a scenario runs.
function Get-ScenarioRuns {
    param([Parameter(Mandatory)][int]$Planned)
    if ($Runs -gt 0) {
        return $Runs
    }
    return $Planned
}

if (-not $OutputFolder) {
    $OutputFolder = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-4b"
}
$null = New-Item -ItemType Directory -Force -Path $OutputFolder
$OutputFolder = (Resolve-Path -LiteralPath $OutputFolder).Path
$scratch = New-ScratchFolder -Name "engine-measure"

# --- Before anything is written --------------------------------------------------------------------

$ceilingMebibytes = 2048
$largest = Get-ScenarioBytes $ceilingMebibytes
foreach ($scenario in $Scenarios) {
    if ($catalogue.Contains($scenario)) {
        $largest = [Math]::Max($largest, (Get-ScenarioBytes $catalogue[$scenario].Mebibytes))
    }
}
$drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($scratch).Substring(0, 1))
if ($drive.Free -lt $largest + $ReserveGibibytes * $gibibyte) {
    throw ("Not enough free space: {0:N1} GiB free, {1:N1} GiB needed for the largest file plus a reserve of {2} GiB." -f `
        ($drive.Free / $gibibyte), ($largest / $gibibyte), $ReserveGibibytes)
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

# --- The programs ----------------------------------------------------------------------------------

if ($HarnessFolder) {
    $SkipBuild = $true
}
$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild
# The same program with five more options: `--trust-root`, `--hold-writes`, `--writes none`,
# `--connections` and `--threads`. It is built into the usual place, copied aside, and the plain
# build is put back, so that `target\release\dlm-engine.exe` is always the program without those
# options.
$measurementHarness = Join-Path (Get-ProfileFolder -Profile release) "dlm-engine-measurement.exe"
if ($HarnessFolder) {
    # Two builds that were set aside: the test server is the one of this build either way.
    $HarnessFolder = (Resolve-Path -LiteralPath $HarnessFolder).Path
    $programs.Harness = Join-Path $HarnessFolder "dlm-engine.exe"
    $measurementHarness = Join-Path $HarnessFolder "dlm-engine-measurement.exe"
    foreach ($path in @($programs.Harness, $measurementHarness)) {
        if (-not (Test-Path -LiteralPath $path)) {
            throw "$path is not there."
        }
    }
} elseif (-not $SkipBuild) {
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
$measurementBytes = (Get-Item -LiteralPath $measurementHarness).Length
$plainKind = (Invoke-Harness -Path $programs.Harness -Arguments @("--version")).Output.Trim()
if ($plainKind -match "measurement") {
    throw "target\release\dlm-engine.exe is a build for measurements: $plainKind"
}

# --- One run ---------------------------------------------------------------------------------------

$measured = New-Object System.Collections.Generic.List[object]
$progressRows = New-Object System.Collections.Generic.List[object]
$decisionRows = New-Object System.Collections.Generic.List[object]

function Invoke-MeasuredDownload {
    param(
        [Parameter(Mandatory)][string]$Scenario,
        [Parameter(Mandatory)][int]$Run
    )
    $settings = $catalogue[$Scenario]
    $bytes = Get-ScenarioBytes $settings.Mebibytes
    $tls = [bool](Get-Setting $settings "Tls" $false)
    $hold = [bool](Get-Setting $settings "Hold" $false)
    $told = [bool](Get-Setting $settings "Told" $false)
    $noDisk = [bool](Get-Setting $settings "NoDisk" $false)
    $fixed = Get-Setting $settings "Fixed"
    $threads = Get-Setting $settings "Threads"
    $maxConnections = Get-Setting $settings "MaxConnections"
    $mode = Get-Setting $settings "Mode" "balanced"
    $serverThreads = [int](Get-Setting $settings "ServerThreads" 1)
    $ceilingInForce = [int]$settings.Ceiling

    $serverArguments = @("--size", "$bytes", "--seed", "$(1000 + $Run)")
    if ($tls) {
        $serverArguments += "--tls"
    }
    if ($serverThreads -gt 1) {
        $serverArguments += @("--threads", "$serverThreads")
    }
    $ratePerConnection = Get-Setting $settings "RatePerConnection"
    if ($null -ne $ratePerConnection) {
        $serverArguments += @("--rate-per-connection", "$ratePerConnection")
    }
    $rateTotal = Get-Setting $settings "RateTotal"
    if ($null -ne $rateTotal) {
        $serverArguments += @("--rate-total", "$rateTotal")
    }
    # The options that only the build for measurements has decide which program runs.
    $needsMeasurementBuild = $tls -or $hold -or $told -or $noDisk -or ($null -ne $fixed) -or ($null -ne $threads)
    $harnessPath = $programs.Harness
    $harnessKind = "plain"
    if ($needsMeasurementBuild) {
        $harnessPath = $measurementHarness
        $harnessKind = "measurement"
    }

    $server = Start-FaultServer -Path $programs.Server -Arguments $serverArguments
    Set-Place $server.Process
    $folder = Join-Path $scratch "$Scenario-$Run"
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $events = "none"
        if ($told) {
            $events = "json"
        }
        $arguments = @("download", $server.Info.url, "--dir", $folder, "--events", $events)
        if ($Phase4AHarness) {
            # That harness has one connection, whatever it is told, and is told nothing.
            if ($ceilingInForce -ne 1 -or $mode -ne "balanced" -or $told) {
                throw "The harness of Phase 4A can only run the scenarios that are held to one connection in the Balanced mode; $Scenario is not one."
            }
        } else {
            $arguments += @("--mode", $mode)
            if ($null -ne $maxConnections) {
                $arguments += @("--max-connections", "$maxConnections")
            }
        }
        if ($null -ne $fixed) {
            $arguments += @("--connections", "$fixed")
        }
        if ($null -ne $threads) {
            $arguments += @("--threads", "$threads")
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
        $serverBefore = $server.Process.TotalProcessorTime.TotalSeconds
        $loadBefore = Get-ProcessorReading
        $harness = Start-CapturedProgram -Path $harnessPath -Arguments $arguments -CaptureErrors
        Set-Place $harness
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
        $counters = Get-ProcessCounters -Process $harness
        $lines = @($output.Result -split "`r?`n" | Where-Object { $_ -ne "" })
        $last = $null
        if ($lines.Count -gt 0 -and $lines[-1].StartsWith("{")) {
            $last = $lines[-1] | ConvertFrom-Json
        }
        if ($harness.ExitCode -ne 0 -or $null -eq $last) {
            throw "The download of run $Run of $Scenario failed with exit code $($harness.ExitCode): $($lines | Select-Object -Last 3) $($errors.Result)"
        }
        $summary = Stop-FaultServer $server
        if ($null -eq $summary) {
            throw "The server of run $Run of $Scenario ended without saying what it had counted."
        }

        $file = $last.path
        if ($noDisk) {
            # Nothing was written, so there is no file to compare. What stands in for it: the
            # engine counted every byte, and the server's record shows that each part of the
            # file was asked for once.
            $hashOk = $last.bytes -eq $bytes -and [bool]$summary.served_exactly_once
        } else {
            $hashOk = (Get-Item -LiteralPath $file).Length -eq $bytes -and (Get-Sha256 $file) -eq $server.Info.sha256
        }
        Remove-Item -LiteralPath $file -Force

        if ($told) {
            # The lines the harness printed on the way: the numbers of the download second by
            # second, and every decision of the controller with what it was made from.
            foreach ($line in $lines) {
                if (-not $line.StartsWith("{")) {
                    continue
                }
                $entry = $line | ConvertFrom-Json
                if ($entry.event -eq "progress") {
                    $progressRows.Add([pscustomobject]@{
                            scenario         = $Scenario
                            run              = $Run
                            at_ms            = $entry.at_ms
                            connections      = $entry.connections
                            bytes            = $entry.bytes
                            bytes_per_second = $entry.bytes_per_second
                        })
                } elseif ($entry.event -eq "note" -and "$($entry.text)".StartsWith("controller {")) {
                    $decision = "$($entry.text)".Substring("controller ".Length) | ConvertFrom-Json
                    $decisionRows.Add([pscustomobject]@{
                            scenario           = $Scenario
                            run                = $Run
                            at_ms              = $entry.at_ms
                            active             = $decision.active
                            target             = $decision.target
                            reason             = $decision.reason
                            mebibytes_per_second = [Math]::Round($decision.rate / $mebibyte, 2)
                            ceiling            = $decision.ceiling
                            turned_away        = $decision.turned_away
                            failures           = $decision.failures
                            disk_wait          = $decision.disk_wait
                            processor          = $decision.processor
                            memory_available   = $decision.memory_available
                            remaining          = $decision.remaining
                            unrequested        = $decision.unrequested
                        })
                }
            }
        }

        $seconds = $last.elapsed_ms / 1000.0
        $gibibytes = $bytes / $gibibyte
        $row = [pscustomobject]@{
            scenario             = $Scenario
            run                  = $Run
            bytes                = $bytes
            written              = -not $noDisk
            harness              = $harnessKind
            mode                 = Get-Reported $last "resource_mode"
            max_connections      = Get-Reported $last "max_connections"
            fixed_connections    = Get-Reported $last "fixed_connections"
            async_threads        = Get-Reported $last "async_threads"
            server_threads       = $serverThreads
            ceiling              = $ceilingInForce
            seconds              = [Math]::Round($seconds, 3)
            mebibytes_per_second = [Math]::Round(($bytes / $mebibyte) / $seconds, 1)
            cpu_user_seconds     = [Math]::Round($counters.UserSeconds, 3)
            cpu_kernel_seconds   = [Math]::Round($counters.KernelSeconds, 3)
            cpu_seconds_per_gib  = [Math]::Round(($counters.UserSeconds + $counters.KernelSeconds) / $gibibytes, 3)
            server_cpu_seconds   = [Math]::Round($serverSeconds, 3)
            peak_private_mib     = [Math]::Round($counters.PeakPrivateBytes / $mebibyte, 2)
            peak_working_set_mib = [Math]::Round($counters.PeakWorkingSet / $mebibyte, 2)
            threads_most         = $threadsMost
            bytes_written        = $counters.BytesWritten
            written_over_size    = [Math]::Round($counters.BytesWritten / $bytes, 5)
            write_operations     = $counters.WriteOperations
            requests             = $last.requests
            retries              = $last.retries
            most_connections     = Get-Reported $last "most_connections"
            connections_opened   = Get-Reported $last "connections_opened"
            one_connection       = Get-Reported $last "one_connection"
            server_connections   = $summary.connections
            server_most_at_once  = $summary.peak_connections
            server_turned_away   = $summary.turned_away
            server_violations    = $summary.violations
            served_exactly_once  = $summary.served_exactly_once
            pool_mib             = [Math]::Round($last.pool.capacity * $last.pool.block_size / $mebibyte, 2)
            pool_blocks          = $last.pool.capacity
            pool_most_in_use     = $last.pool.most_in_use
            integrity            = $last.integrity
            sha256_matches       = $hashOk
            system_load_percent  = Get-ProcessorLoadPercent $loadBefore $loadAfter
        }
        $measured.Add($row)
        Write-Host ("{0,-12} run {1}: {2,8:N1} MiB/s, {3,6:N3} CPU s/GiB, peak private {4,6:N2} MiB, threads {5}, connections {6} at once ({7} in all; server {8} at once), hash {9}" -f `
            $Scenario, $Run, $row.mebibytes_per_second, $row.cpu_seconds_per_gib, $row.peak_private_mib, $row.threads_most, `
            $row.most_connections, $row.connections_opened, $row.server_most_at_once, $row.sha256_matches)
    } finally {
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

$drained = New-Object System.Collections.Generic.List[object]

function Invoke-CeilingRun {
    param([Parameter(Mandatory)][int]$Run, [Parameter(Mandatory)][long]$Bytes, [switch]$Tls)
    $serverArguments = @("--size", "$Bytes", "--seed", "$(2000 + $Run)")
    if ($Tls) {
        $serverArguments += "--tls"
    }
    $server = Start-FaultServer -Path $programs.Server -Arguments $serverArguments
    try {
        $drainArguments = @("drain", "--address", $server.Info.address)
        if ($Tls) {
            $drainArguments += @("--authority-der-hex", $server.Info.authority_der_hex)
        }
        $serverBefore = $server.Process.TotalProcessorTime.TotalSeconds
        $drain = Invoke-Harness -Path $programs.Server -Arguments $drainArguments
        $server.Process.Refresh()
        $serverSeconds = $server.Process.TotalProcessorTime.TotalSeconds - $serverBefore
        if ($drain.ExitCode -ne 0 -or $null -eq $drain.Last -or $drain.Last.bytes -ne $Bytes) {
            throw "The server could not be read to its end: $($drain.Output) $($drain.Errors)"
        }
        $kind = "plain"
        if ($Tls) {
            $kind = "tls"
        }
        $row = [pscustomobject]@{
            connection           = $kind
            run                  = $Run
            bytes                = $Bytes
            seconds              = $drain.Last.seconds
            client_cpu_seconds   = [Math]::Round($drain.Process.TotalProcessorTime.TotalSeconds, 3)
            mebibytes_per_second = [Math]::Round(($Bytes / $mebibyte) / $drain.Last.seconds, 1)
            server_cpu_seconds   = [Math]::Round($serverSeconds, 3)
        }
        $drained.Add($row)
        Write-Host ("ceiling      {0,-5} run {1}: {2,8:N1} MiB/s" -f $kind, $Run, $row.mebibytes_per_second)
    } finally {
        $null = Stop-FaultServer $server
    }
}

# --- The runs --------------------------------------------------------------------------------------

# With -Append the runs of a scenario are numbered after those the output folder already holds.
function Get-RunsBefore {
    param([Parameter(Mandatory)][string]$File, [Parameter(Mandatory)][scriptblock]$Same)
    $path = Join-Path $OutputFolder $File
    if (-not $Append -or -not (Test-Path -LiteralPath $path)) {
        return 0
    }
    $numbers = @(Import-Csv -LiteralPath $path | Where-Object { & $Same $_ } | ForEach-Object { [int]$_.run })
    if ($numbers.Count -eq 0) {
        return 0
    }
    return [int]($numbers | Measure-Object -Maximum).Maximum
}

$started = Get-Date
try {
    foreach ($scenario in $known) {
        if ($Scenarios -notcontains $scenario) {
            continue
        }
        if ($scenario -eq "ceiling") {
            $count = Get-ScenarioRuns 3
            $before = Get-RunsBefore -File "engine-server-ceiling.csv" -Same { param($row) $true }
            foreach ($index in 1..$count) {
                Invoke-CeilingRun -Run ($before + $index) -Bytes (Get-ScenarioBytes $ceilingMebibytes)
            }
            foreach ($index in 1..$count) {
                Invoke-CeilingRun -Run ($before + $index) -Bytes (Get-ScenarioBytes $ceilingMebibytes) -Tls
            }
            continue
        }
        $count = Get-ScenarioRuns $catalogue[$scenario].Runs
        $before = Get-RunsBefore -File "engine-runs.csv" -Same { param($row) $row.scenario -eq $scenario }
        foreach ($index in 1..$count) {
            Invoke-MeasuredDownload -Scenario $scenario -Run ($before + $index)
        }
    }
} finally {
    Remove-ScratchFolder $scratch
}

# --- What was measured, and under which conditions -------------------------------------------------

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
    measured_at        = $started.ToString("s")
    minutes            = [Math]::Round(((Get-Date) - $started).TotalMinutes, 1)
    system             = "$($system.Caption) $($system.Version)"
    processor          = $processor.Name.Trim()
    logical_processors = [int]$processor.NumberOfLogicalProcessors
    memory_gib         = [Math]::Round($system.TotalVisibleMemorySize / (1024 * 1024), 1)
    on_mains_power     = $onMains
    drive              = "$($drive.Name):"
    free_gib_before    = [Math]::Round($drive.Free / $gibibyte, 1)
    harness            = $plainKind
    harness_folder     = (Split-Path -Parent $programs.Harness)
    harness_bytes      = (Get-Item -LiteralPath $programs.Harness).Length
    measurement_harness_bytes = $measurementBytes
    interface          = "loopback"
    processors         = $(if ($Processors) { $Processors } else { "as the system decides" })
    priority           = $Priority
    size_factor        = $Scale
    hold_milliseconds  = $HoldMilliseconds
    note               = "Other programs were running. No antivirus exclusion was added."
}

# A scenario that was measured again replaces its earlier rows. The rows of the others stay, so
# that one scenario can be repeated without writing the files of all of them once more.
$runsFile = Join-Path $OutputFolder "engine-runs.csv"
$ceilingFile = Join-Path $OutputFolder "engine-server-ceiling.csv"
$progressFile = Join-Path $OutputFolder "engine-progress.csv"
$decisionsFile = Join-Path $OutputFolder "engine-decisions.csv"
$summaryFile = Join-Path $OutputFolder "engine-summary.json"

function Merge-Rows {
    param([Parameter(Mandatory)][string]$Path, [object[]]$New, [Parameter(Mandatory)][scriptblock]$Replaced)
    $kept = @()
    if (Test-Path -LiteralPath $Path) {
        $kept = @(Import-Csv -LiteralPath $Path | Where-Object { -not (& $Replaced $_) })
    }
    $all = @($kept) + @($New)
    if ($all.Count -gt 0) {
        $all | ConvertTo-Csv -NoTypeInformation | Hide-UserFolder | Set-Content -LiteralPath $Path -Encoding ASCII
    }
    if (Test-Path -LiteralPath $Path) {
        return @(Import-Csv -LiteralPath $Path)
    }
    return @()
}

$measuredAgain = { param($row) (-not $Append) -and ($Scenarios -contains $row.scenario) }
$allRuns = @(Merge-Rows -Path $runsFile -New $measured.ToArray() -Replaced $measuredAgain)
$allCeiling = @(Merge-Rows -Path $ceilingFile -New $drained.ToArray() -Replaced { param($row) (-not $Append) -and ($Scenarios -contains "ceiling") })
$null = Merge-Rows -Path $progressFile -New $progressRows.ToArray() -Replaced $measuredAgain
$allDecisions = @(Merge-Rows -Path $decisionsFile -New $decisionRows.ToArray() -Replaced $measuredAgain)

$earlier = @()
if (Test-Path -LiteralPath $summaryFile) {
    $previous = Get-Content -LiteralPath $summaryFile -Raw | ConvertFrom-Json
    if ($null -ne $previous.PSObject.Properties["conditions"]) {
        # Conditions of earlier sessions stay, except for scenarios that were measured again now.
        $earlier = @($previous.conditions | Where-Object {
                $covered = @($_.scenarios -split ",\s*")
                $Append -or @($covered | Where-Object { $Scenarios -notcontains $_ }).Count -gt 0
            })
    }
}

$summary = [ordered]@{}
foreach ($scenario in $catalogue.Keys) {
    $rows = @($allRuns | Where-Object { $_.scenario -eq $scenario })
    if ($rows.Count -eq 0) {
        continue
    }
    $entry = [ordered]@{
        bytes                 = [long]$rows[0].bytes
        mode                  = $rows[0].mode
        ceiling               = [int]$rows[0].ceiling
        fixed_connections     = $rows[0].fixed_connections
        async_threads         = [int]$rows[0].async_threads
        server_threads        = [int]$rows[0].server_threads
        mebibytes_per_second  = Get-Spread @($rows | ForEach-Object { [double]$_.mebibytes_per_second })
        seconds               = Get-Spread @($rows | ForEach-Object { [double]$_.seconds }) 2
        cpu_seconds_per_gib   = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_seconds_per_gib }) 3
        cpu_user_seconds      = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_user_seconds }) 3
        cpu_kernel_seconds    = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_kernel_seconds }) 3
        server_cpu_seconds    = Get-Spread @($rows | ForEach-Object { [double]$_.server_cpu_seconds }) 2
        peak_private_mib      = Get-Spread @($rows | ForEach-Object { [double]$_.peak_private_mib }) 2
        peak_working_set_mib  = Get-Spread @($rows | ForEach-Object { [double]$_.peak_working_set_mib }) 2
        over_the_pool_mib     = Get-Spread @($rows | ForEach-Object { [double]$_.peak_private_mib - [double]$_.pool_mib }) 2
        threads_most          = [int](($rows | ForEach-Object { [int]$_.threads_most } | Measure-Object -Maximum).Maximum)
        written_over_size     = Get-Spread @($rows | ForEach-Object { [double]$_.written_over_size }) 5
        pool_mib              = [double]$rows[0].pool_mib
        pool_most_in_use      = Get-Spread @($rows | ForEach-Object { [double]$_.pool_most_in_use }) 0
        requests              = Get-Spread @($rows | ForEach-Object { [double]$_.requests }) 0
        retries               = Get-Spread @($rows | ForEach-Object { [double]$_.retries }) 0
        most_connections      = Get-Spread @($rows | ForEach-Object { [double]$_.most_connections }) 0
        connections_opened    = Get-Spread @($rows | ForEach-Object { [double]$_.connections_opened }) 0
        server_most_at_once   = Get-Spread @($rows | ForEach-Object { [double]$_.server_most_at_once }) 0
        server_connections    = Get-Spread @($rows | ForEach-Object { [double]$_.server_connections }) 0
        every_hash_matches    = @($rows | Where-Object { "$($_.sha256_matches)" -ne "True" }).Count -eq 0
        system_load_percent   = Get-Spread @($rows | ForEach-Object { [double]$_.system_load_percent })
    }
    # What the controller decided, where it was told: how often each reason was given.
    $told = @($allDecisions | Where-Object { $_.scenario -eq $scenario })
    if ($told.Count -gt 0) {
        $reasons = [ordered]@{}
        foreach ($group in ($told | Group-Object { ($_.reason -replace "\{.*$", "").Trim() } | Sort-Object Count -Descending)) {
            $reasons[$group.Name] = $group.Count
        }
        $entry["decisions"] = [pscustomobject]$reasons
    }
    $summary[$scenario] = [pscustomobject]$entry
}
foreach ($kind in @("plain", "tls")) {
    $rows = @($allCeiling | Where-Object { $_.connection -eq $kind })
    if ($rows.Count -eq 0) {
        continue
    }
    $summary["ceiling_$kind"] = [pscustomobject]@{
        bytes                = [long]$rows[0].bytes
        mebibytes_per_second = Get-Spread @($rows | ForEach-Object { [double]$_.mebibytes_per_second })
        server_cpu_seconds   = Get-Spread @($rows | ForEach-Object { [double]$_.server_cpu_seconds }) 2
        client_cpu_seconds   = Get-Spread @($rows | ForEach-Object { [double]$_.client_cpu_seconds }) 2
    }
}

# The memory target of docs/performance.md, as the owner reworded it with decision D22
# (docs/roadmap.md), and as Phase 4B measures it again with eight connections (D29):
#
#   1. the peak memory of one transfer never exceeds the buffer pool of its mode by more than
#      8 MiB, whatever the size of the file and however many connections it has;
#   2. two transfers that both fill the pool differ by less than 8 MiB.
#
# It is judged over every row the output folder holds, not only over the rows of this session.
$limit = 8
$memory = [ordered]@{ limit_mib = $limit }
if ($allRuns.Count -gt 0) {
    $worst = $allRuns | Sort-Object { [double]$_.peak_private_mib - [double]$_.pool_mib } -Descending | Select-Object -First 1
    $most = [double]$worst.peak_private_mib - [double]$worst.pool_mib
    $memory["most_over_the_pool_mib"] = [Math]::Round($most, 2)
    $memory["most_over_the_pool_in"] = "$($worst.scenario), run $($worst.run)"
    $memory["ceiling_met"] = $most -le $limit
}
# The second part compares scenarios that differ in nothing but the size of the file and in which
# every run had the whole pool in use.
$pairs = New-Object System.Collections.Generic.List[object]
foreach ($pair in @(@("held", "held-large"), @("held-8", "held-large-8"))) {
    if (-not ($summary.Contains($pair[0]) -and $summary.Contains($pair[1]))) {
        continue
    }
    $filled = @($allRuns | Where-Object { $pair -contains $_.scenario } |
            Where-Object { [int]$_.pool_most_in_use -lt [int]$_.pool_blocks }).Count -eq 0
    $difference = [Math]::Abs($summary[$pair[1]].peak_private_mib.median - $summary[$pair[0]].peak_private_mib.median)
    $pairs.Add([pscustomobject]@{
            smaller_scenario     = $pair[0]
            smaller_file_mib     = $summary[$pair[0]].bytes / $mebibyte
            larger_scenario      = $pair[1]
            larger_file_mib      = $summary[$pair[1]].bytes / $mebibyte
            connections          = $summary[$pair[0]].ceiling
            pool_in_full_use     = $filled
            difference_mib       = [Math]::Round($difference, 2)
            met                  = $filled -and $difference -lt $limit
        })
}
if ($pairs.Count -gt 0) {
    $memory["with_the_pool_in_full_use"] = $pairs.ToArray()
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
        Write-Host "ok    every file had the SHA-256 the server generated, and every request was a download"
    }
    if ($unwritten -gt 0) {
        Write-Host "ok    in the $unwritten runs that wrote nothing, every byte was counted and every part of the file was asked for exactly once"
    }
}
# A server with several threads may count one connection too many at a moment (see above).
$above = @($measured | Where-Object {
        $allowance = 0
        if ($_.server_threads -gt 1) {
            $allowance = 1
        }
        $_.server_most_at_once -gt ($_.ceiling + $allowance) -or $_.most_connections -gt $_.ceiling
    })
if ($above.Count -gt 0) {
    $named = @($above | ForEach-Object { "$($_.scenario) run $($_.run): $($_.server_most_at_once) at the server, $($_.most_connections) by the engine, ceiling $($_.ceiling)" }) -join "; "
    Write-Host "FAIL  more connections at once than the ceiling in force: $named"
    $missed = $true
} elseif ($measured.Count -gt 0) {
    Write-Host "ok    in no run did a server see more connections at once than the ceiling in force"
}
$alone = @($measured | Where-Object { $_.ceiling -eq 1 -and $_.server_connections -ne 1 })
if ($alone.Count -gt 0) {
    Write-Host "FAIL  $($alone.Count) runs that were held to one connection opened more than one"
    $missed = $true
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
if ($null -ne $target.PSObject.Properties["with_the_pool_in_full_use"]) {
    foreach ($compared in @($target.with_the_pool_in_full_use)) {
        $what = "with the pool in full use and $($compared.connections) connections at most, $($compared.smaller_file_mib) MiB and $($compared.larger_file_mib) MiB differ by $($compared.difference_mib) MiB of peak private memory"
        if ($compared.met) {
            Write-Host "ok    $what"
        } elseif (-not $compared.pool_in_full_use) {
            Write-Host "FAIL  $($compared.smaller_scenario) and $($compared.larger_scenario) did not both fill the pool, so they cannot be compared"
            $missed = $true
        } else {
            Write-Host "FAIL  $what; the target is less than $limit MiB"
            $missed = $true
        }
    }
} else {
    Write-Host "note  the second part of the memory target was not judged: it needs two sizes that both fill the pool (held and held-large, or held-8 and held-large-8)"
}
if ($missed) {
    exit 1
}
exit 0
