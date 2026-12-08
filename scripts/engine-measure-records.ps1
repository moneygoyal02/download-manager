<#
.SYNOPSIS
    Measures what the records of Phase 4C cost a download: the checkpoint, a pause, a resume, the
    memory of a download with records, and three downloads at once.

.DESCRIPTION
    The measurements of docs/phase-4c-plan.md, section 9. Each run starts the test server in a
    process of its own and downloads one generated file with the release build of `dlm-engine`
    that is made for measurements. That build can be told to write down, at the end of a run, how
    long every sync of the partial file and every write to the records took (`--timings`); the
    test server tells when each connection was opened and closed and when each request arrived
    (`log`). Both say when they began by the clock of the system, so their times can be laid side
    by side.

    The scenarios:

      large, large-records
                    8 GiB at full speed with the defaults of the Balanced mode, without records
                    and with them, at the product's checkpoint interval of ten seconds. What a
                    checkpoint costs a download is the time its writer stands still for the sync.
                    Here the disk is the slow side, and that time is reported and not limited
                    (docs/roadmap.md, D40)
      line, line-records
                    1 GiB from a server that sends 32 MiB a second in all, without records and with
                    them at the product's interval: a checkpoint while the network is the slow
                    side, as it is on most lines, and the disk has little to catch up with. Here
                    the rule holds: the writer may stand still for its checkpoints for 5 % of a
                    run at most
      series, series-records
                    2 GiB at full speed, without records and with a checkpoint every second
      pause-1, pause-8
                    512 MiB from a server that sends 256 MiB a second in all, on one connection
                    and on a fixed eight, paused by the word `pause` when the server has sent
                    half: how long until every connection is closed and until the record says
                    `paused`. Then the next run takes the download up: how long until the first
                    new byte is in the file, and the requests that took. The server gives the
                    file a strong entity tag. At full speed such a download is over in half a
                    second, and a word from outside cannot find its middle
      pause-1-overlap, pause-8-overlap
                    the same with a weak entity tag, so that a download that is taken up compares
                    what it holds with what the server sends again before it goes on
      held-8, held-8-records
                    256 MiB on a fixed eight connections with every write held back by a few
                    milliseconds, which keeps the buffer pool in full use: the peak memory of a
                    download without records and with them, against the ceiling of the pool plus
                    8 MiB (docs/roadmap.md, D22)
      three         three downloads of 512 MiB each, put on record, paused at their start, and
                    taken up together with `resume --all`, with the pool in full use and a
                    checkpoint every second: peak memory against the target of 100 MB for the
                    engine, threads, and how many transactions the checkpoints of three downloads
                    are
      held-tls-8-4t, three-tls-4t
                    the memory ceiling as Phase 5A asks for it (docs/phase-5a-plan.md, section 9;
                    docs/roadmap.md, D76): 256 MiB over TLS on a fixed eight connections, with
                    records, every write held back so that the pool is in full use, and four
                    threads for the sockets, which is as many as the download service of the
                    desktop program has; and three such downloads at once, taken up together,
                    each write held back four times as long, since three writers empty the pool
                    three times as fast as one. The service itself cannot be told to trust the
                    authority of the test server, so this is the engine in the harness. These two
                    are not part of a run of all scenarios: they are run when they are named

    Scenarios that are compared run in turns, and the turn changes direction with every round:
    run 1 of each in the order above, run 2 of each in the opposite order, and so on. A drive that
    is slower after a large file than before it then meets both sides of a comparison.

    Every file is written below `target\tmp`, compared with the SHA-256 the server generated, and
    deleted before the next run. The results go to `docs\reports\data\phase-4c`. Other programs
    keep running while this measures; the system's processor load during each run is recorded.

    A run that fails does not take the others with it: their rows are written, the failure is
    named at the end, and the script ends with exit code 1.

    Nothing is installed and no elevation is needed. With the defaults the script writes about
    41 GiB in all and never has more than 8 GiB on the disk at once.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure-records.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure-records.ps1 -Scenarios pause-1,pause-8 -Runs 1 -Scale 0.1 -OutputFolder target\tmp\records-trial
#>
[CmdletBinding()]
param(
    # Which scenarios to run, separated by commas. Without this, all of them.
    [string[]]$Scenarios,
    # How often each scenario runs. Zero for the numbers of the plan.
    [int]$Runs = 0,
    # A factor on the size of every file, for a trial of the script. One for the sizes of the plan.
    [double]$Scale = 1.0,
    # How long every write waits in the scenarios that keep the buffer pool in full use.
    [int]$HoldMilliseconds = 5,
    # Free space that must remain on the drive after the largest file has been written.
    [long]$ReserveGibibytes = 30,
    [string]$OutputFolder,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

# Numbers are written the same way whatever the language of the machine.
[System.Threading.Thread]::CurrentThread.CurrentCulture = [System.Globalization.CultureInfo]::InvariantCulture

$mebibyte = 1024 * 1024
$gibibyte = 1024 * $mebibyte

# What each scenario is. Kind says which of the three procedures below runs it.
$catalogue = [ordered]@{
    "large"           = @{ Kind = "whole"; Mebibytes = 8192; Runs = 1; ServerThreads = 8 }
    "large-records"   = @{ Kind = "whole"; Mebibytes = 8192; Runs = 1; ServerThreads = 8; Records = $true }
    "line"            = @{ Kind = "whole"; Mebibytes = 1024; Runs = 1; RateTotal = 32 * $mebibyte }
    "line-records"    = @{ Kind = "whole"; Mebibytes = 1024; Runs = 1; RateTotal = 32 * $mebibyte; Records = $true }
    "series"          = @{ Kind = "whole"; Mebibytes = 2048; Runs = 3; ServerThreads = 8 }
    "series-records"  = @{ Kind = "whole"; Mebibytes = 2048; Runs = 3; ServerThreads = 8; Records = $true; IntervalMilliseconds = 1000 }
    "pause-1"         = @{ Kind = "pause"; Mebibytes = 512; Runs = 3; MaxConnections = 1; RateTotal = 256 * $mebibyte }
    "pause-8"         = @{ Kind = "pause"; Mebibytes = 512; Runs = 3; Fixed = 8; ServerThreads = 8; RateTotal = 256 * $mebibyte }
    "pause-1-overlap" = @{ Kind = "pause"; Mebibytes = 512; Runs = 3; MaxConnections = 1; RateTotal = 256 * $mebibyte; Validators = "weak" }
    "pause-8-overlap" = @{ Kind = "pause"; Mebibytes = 512; Runs = 3; Fixed = 8; ServerThreads = 8; RateTotal = 256 * $mebibyte; Validators = "weak" }
    "held-8"          = @{ Kind = "whole"; Mebibytes = 256; Runs = 3; Fixed = 8; ServerThreads = 8; Hold = $true }
    "held-8-records"  = @{ Kind = "whole"; Mebibytes = 256; Runs = 3; Fixed = 8; ServerThreads = 8; Hold = $true; Records = $true }
    "three"           = @{ Kind = "three"; Mebibytes = 512; Runs = 2; ServerThreads = 8; Hold = $true; IntervalMilliseconds = 1000 }
    # The two below run only when they are named.
    "held-tls-8-4t"   = @{ Kind = "whole"; Mebibytes = 256; Runs = 3; Fixed = 8; ServerThreads = 8; Hold = $true; Records = $true; Tls = $true; Threads = 4 }
    # Three writers empty the pool three times as fast as one: each write waits four times as
    # long as -HoldMilliseconds says, so that the pool is in full use here as well.
    "three-tls-4t"    = @{ Kind = "three"; Mebibytes = 256; Runs = 2; Fixed = 8; ServerThreads = 8; Hold = $true; HoldFactor = 4; Tls = $true; Threads = 4 }
}
$known = @($catalogue.Keys)

if (-not $Scenarios) {
    $Scenarios = @($known | Where-Object { $_ -notlike "*-tls-*" })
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
    $OutputFolder = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-4c"
}
$null = New-Item -ItemType Directory -Force -Path $OutputFolder
$OutputFolder = (Resolve-Path -LiteralPath $OutputFolder).Path
$scratch = New-ScratchFolder -Name "engine-measure-records"

# --- Before anything is written --------------------------------------------------------------------

$largest = [long]0
foreach ($scenario in $Scenarios) {
    $settings = $catalogue[$scenario]
    $files = 1
    if ($settings.Kind -eq "three") {
        $files = 3
    }
    $largest = [Math]::Max($largest, $files * (Get-ScenarioBytes $settings.Mebibytes))
}
$drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($scratch).Substring(0, 1))
if ($drive.Free -lt $largest + $ReserveGibibytes * $gibibyte) {
    throw ("Not enough free space: {0:N1} GiB free, {1:N1} GiB needed for the largest scenario plus a reserve of {2} GiB." -f `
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
    if ($null -eq $Values -or $Values.Count -eq 0) {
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

# A moment of the system's clock in microseconds since 1970, as the harness and the test server
# write theirs.
function ConvertTo-UnixMicroseconds {
    param([Parameter(Mandatory)][DateTime]$Time)
    return [long][Math]::Floor(($Time.ToUniversalTime().Ticks - 621355968000000000) / 10)
}

function ConvertTo-Milliseconds {
    param($Microseconds)
    if ($null -eq $Microseconds) {
        return $null
    }
    return [Math]::Round([double]$Microseconds / 1000, 3)
}

# --- The programs ----------------------------------------------------------------------------------

$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild
# The build for measurements is made in the usual place, copied aside, and the plain build is put
# back, so that `target\release\dlm-engine.exe` is always the program without its options.
$harnessPath = Join-Path (Get-ProfileFolder -Profile release) "dlm-engine-measurement.exe"
if (-not $SkipBuild) {
    Invoke-Cargo @("build", "--locked", "--release", "--package", "dlm-engine", "--features", "measurement")
    Copy-Item -LiteralPath $programs.Harness -Destination $harnessPath -Force
    Invoke-Cargo @("build", "--locked", "--release", "--package", "dlm-engine")
} elseif (-not (Test-Path -LiteralPath $harnessPath)) {
    throw "$harnessPath has not been built. Run this script without -SkipBuild."
}
$kind = (Invoke-Harness -Path $harnessPath -Arguments @("--version")).Output.Trim()
if ($kind -notmatch "measurement build") {
    throw "The copy that was set aside is not the build for measurements: $kind"
}

# --- The test server -------------------------------------------------------------------------------

function Start-ScenarioServer {
    param([Parameter(Mandatory)][hashtable]$Settings, [Parameter(Mandatory)][long]$Bytes, [Parameter(Mandatory)][int]$Seed)
    $arguments = @("--size", "$Bytes", "--seed", "$Seed")
    if (Get-Setting $Settings "Tls" $false) {
        $arguments += "--tls"
    }
    $threads = [int](Get-Setting $Settings "ServerThreads" 1)
    if ($threads -gt 1) {
        $arguments += @("--threads", "$threads")
    }
    $validators = Get-Setting $Settings "Validators"
    if ($null -ne $validators) {
        $arguments += @("--validators", "$validators")
    }
    $rateTotal = Get-Setting $Settings "RateTotal"
    if ($null -ne $rateTotal) {
        $arguments += @("--rate-total", "$rateTotal")
    }
    return Start-FaultServer -Path $programs.Server -Arguments $arguments
}

# Every connection and every request the server has seen, with the time of each.
function Get-ServerLog {
    param([Parameter(Mandatory)]$Server)
    return (Send-ServerLine -Server $Server -Line "log") | ConvertFrom-Json
}

# --- One run of the harness ------------------------------------------------------------------------

# Runs the harness to its end and returns what it printed, what it wrote down about its times,
# and what Windows counted for it. With -PauseAt the run is told `pause` on its standard input as
# soon as the server has sent that many bytes of the file; with -PauseAtOnce, as soon as it runs.
function Invoke-TimedHarness {
    param(
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][string]$TimingsFile,
        $Server,
        [long]$PauseAt = -1,
        [switch]$PauseAtOnce
    )
    $told = ($PauseAt -ge 0) -or $PauseAtOnce
    $all = @($Arguments) + @("--timings", $TimingsFile)
    if ($told) {
        $all += @("--control", "stdin")
    }
    $loadBefore = Get-ProcessorReading
    $harness = Start-CapturedProgram -Path $harnessPath -Arguments $all -CaptureErrors -KeepInputOpen:$told
    $output = $harness.StandardOutput.ReadToEndAsync()
    $errors = $harness.StandardError.ReadToEndAsync()
    $servedAtPause = $null
    if ($PauseAtOnce) {
        Send-ProgramLine -Process $harness -Line "pause"
    } elseif ($PauseAt -ge 0) {
        while (-not $harness.HasExited) {
            $served = Get-ServedBytes -Server $Server
            if ($served -ge $PauseAt) {
                Send-ProgramLine -Process $harness -Line "pause"
                $servedAtPause = $served
                break
            }
            [System.Threading.Thread]::Sleep(1)
        }
    }
    $threadsMost = 0
    while (-not $harness.WaitForExit(100)) {
        try {
            $harness.Refresh()
            $threadsMost = [Math]::Max($threadsMost, $harness.Threads.Count)
        } catch {
            # The process ended between the wait and the reading.
        }
    }
    $harness.WaitForExit()
    $loadAfter = Get-ProcessorReading
    $counters = Get-ProcessCounters -Process $harness
    $lines = @($output.Result -split "`r?`n" | Where-Object { $_ -ne "" })
    $objects = @($lines | Where-Object { $_.StartsWith("{") } | ForEach-Object { $_ | ConvertFrom-Json })
    $timings = $null
    if (Test-Path -LiteralPath $TimingsFile) {
        $timings = Get-Content -LiteralPath $TimingsFile -Raw | ConvertFrom-Json
    }
    return [pscustomobject]@{
        ExitCode       = $harness.ExitCode
        Lines          = $lines
        Objects        = $objects
        Finished       = @($objects | Where-Object { $_.event -eq "finished" })
        Errors         = $errors.Result
        Timings        = $timings
        Counters       = $counters
        ThreadsMost    = $threadsMost
        StartedUnix    = ConvertTo-UnixMicroseconds $harness.StartTime
        ExitedUnix     = ConvertTo-UnixMicroseconds $harness.ExitTime
        ServedAtPause  = $servedAtPause
        LoadPercent    = Get-ProcessorLoadPercent $loadBefore $loadAfter
        Arguments      = $all
    }
}

# The first object with this name among what a run printed, or nothing.
function Get-Event {
    param([Parameter(Mandatory)]$Run, [Parameter(Mandatory)][string]$Name, [string]$State)
    foreach ($object in $Run.Objects) {
        if ($object.event -eq $Name -and (-not $State -or $object.state -eq $State)) {
            return $object
        }
    }
    return $null
}

$runRows = New-Object System.Collections.Generic.List[object]
$syncRows = New-Object System.Collections.Generic.List[object]
$pauseRows = New-Object System.Collections.Generic.List[object]
$progressRows = New-Object System.Collections.Generic.List[object]

# Writes down the numbers a run printed second by second: where its downloads stood, and how fast
# they were.
function Add-ProgressRows {
    param([Parameter(Mandatory)][string]$Scenario, [Parameter(Mandatory)][int]$Run, [Parameter(Mandatory)]$Measured)
    foreach ($object in $Measured.Objects) {
        if ($object.event -ne "progress") {
            continue
        }
        $download = $null
        if ($null -ne $object.PSObject.Properties["id"]) {
            $download = $object.id
        }
        $progressRows.Add([pscustomobject]@{
                scenario         = $Scenario
                run              = $Run
                download         = $download
                at_ms            = $object.at_ms
                connections      = $object.connections
                bytes            = $object.bytes
                bytes_per_second = $object.bytes_per_second
            })
    }
}

# The sum of one column of some rows.
function Get-Sum {
    param([object[]]$Rows, [Parameter(Mandatory)][string]$Name)
    $total = [long]0
    foreach ($row in $Rows) {
        $total += [long]$row.$Name
    }
    return $total
}

# Writes down every sync and every transaction of a run, and returns what they add up to. A sync
# is that of a checkpoint when a transaction of the timer follows it; the others are the syncs of
# a pause and of finishing the file, which a download without records makes too.
function Add-SyncRows {
    param([Parameter(Mandatory)][string]$Scenario, [Parameter(Mandatory)][int]$Run, [Parameter(Mandatory)]$Timings)
    $syncs = New-Object System.Collections.Generic.List[object]
    foreach ($file in @($Timings.files)) {
        foreach ($sync in @($file.syncs)) {
            $syncs.Add([pscustomobject]@{
                    download = $file.download
                    at_us = [long]$sync.at_us
                    took_us = [long]$sync.took_us
                    written = [long]$sync.written
                    writes = [long]$sync.writes
                    writing_us = [long]$sync.writing_us
                    checkpoint = $false
                })
        }
    }
    $transactions = @($Timings.checkpoints)
    foreach ($transaction in $transactions) {
        # The syncs that ended before this transaction began and belong to none before it: one for
        # each download the transaction is for.
        $before = @($syncs | Where-Object { -not $_.checkpoint -and ($_.at_us + $_.took_us) -le [long]$transaction.at_us } |
                Sort-Object at_us -Descending | Select-Object -First ([int]$transaction.downloads))
        foreach ($sync in $before) {
            $sync.checkpoint = $true
        }
    }
    foreach ($sync in $syncs) {
        $what = "sync"
        if ($sync.checkpoint) {
            $what = "sync of a checkpoint"
        }
        $syncRows.Add([pscustomobject]@{
                scenario      = $Scenario
                run           = $Run
                what          = $what
                download      = $sync.download
                at_ms         = ConvertTo-Milliseconds $sync.at_us
                took_ms       = ConvertTo-Milliseconds $sync.took_us
                written_mib   = [Math]::Round($sync.written / $mebibyte, 2)
                writes        = $sync.writes
                writing_ms    = ConvertTo-Milliseconds $sync.writing_us
                downloads     = $null
            })
    }
    foreach ($transaction in $transactions) {
        $syncRows.Add([pscustomobject]@{
                scenario      = $Scenario
                run           = $Run
                what          = "transaction of a checkpoint"
                download      = $null
                at_ms         = ConvertTo-Milliseconds $transaction.at_us
                took_ms       = ConvertTo-Milliseconds $transaction.took_us
                written_mib   = $null
                writes        = $null
                writing_ms    = $null
                downloads     = $transaction.downloads
            })
    }
    $every = $syncs.ToArray()
    $ofCheckpoints = @($every | Where-Object { $_.checkpoint })
    $longest = [long]0
    foreach ($sync in $ofCheckpoints) {
        $longest = [Math]::Max($longest, $sync.took_us)
    }
    $longestTransaction = [long]0
    foreach ($transaction in $transactions) {
        $longestTransaction = [Math]::Max($longestTransaction, [long]$transaction.took_us)
    }
    return [pscustomobject]@{
        Syncs                 = $every.Count
        SyncMs                = ConvertTo-Milliseconds (Get-Sum $every "took_us")
        WritingMs             = ConvertTo-Milliseconds (Get-Sum $every "writing_us")
        Checkpoints           = $transactions.Count
        CheckpointSyncMs      = ConvertTo-Milliseconds (Get-Sum $ofCheckpoints "took_us")
        LongestCheckpointSyncMs = ConvertTo-Milliseconds $longest
        TransactionMs         = ConvertTo-Milliseconds (Get-Sum $transactions "took_us")
        LongestTransactionMs  = ConvertTo-Milliseconds $longestTransaction
        MostDownloadsInOne    = [int](($transactions | ForEach-Object { [int]$_.downloads } | Measure-Object -Maximum).Maximum)
    }
}

# The row of one run that downloaded from its first byte to its last, or took downloads up and
# brought them to their end.
function Add-RunRow {
    param(
        [Parameter(Mandatory)][string]$Scenario,
        [Parameter(Mandatory)][int]$Run,
        [Parameter(Mandatory)][hashtable]$Settings,
        [Parameter(Mandatory)]$Measured,
        [Parameter(Mandatory)][long]$Bytes,
        [Parameter(Mandatory)][long]$Fetched,
        [Parameter(Mandatory)]$Summary,
        [Parameter(Mandatory)][bool]$HashOk,
        [Parameter(Mandatory)]$Sums,
        [long]$DatabaseBytes = -1
    )
    $last = $Measured.Finished | Select-Object -Last 1
    $seconds = ($Measured.Finished | ForEach-Object { [double]$_.elapsed_ms } | Measure-Object -Maximum).Maximum / 1000.0
    $gibibytes = $Fetched / $gibibyte
    $interval = Get-Setting $Settings "IntervalMilliseconds"
    $records = [bool](Get-Setting $Settings "Records" $false) -or $Settings.Kind -ne "whole"
    if ($records -and $null -eq $interval) {
        $interval = 10000
    }
    $database = $null
    if ($DatabaseBytes -ge 0) {
        $database = $DatabaseBytes
    }
    $row = [pscustomobject]@{
        scenario               = $Scenario
        run                    = $Run
        bytes                  = $Bytes
        fetched                = $Fetched
        downloads              = $Measured.Finished.Count
        records                = $records
        checkpoint_interval_ms = $interval
        mode                   = $last.resource_mode
        fixed_connections      = $last.fixed_connections
        max_connections        = $last.max_connections
        held_writes_ms         = $(if (Get-Setting $Settings "Hold" $false) { Get-HoldMilliseconds $Settings } else { $null })
        tls                    = [bool](Get-Setting $Settings "Tls" $false)
        socket_threads         = [int](Get-Setting $Settings "Threads" 1)
        seconds                = [Math]::Round($seconds, 3)
        mebibytes_per_second   = [Math]::Round(($Fetched / $mebibyte) / $seconds, 1)
        cpu_user_seconds       = [Math]::Round($Measured.Counters.UserSeconds, 3)
        cpu_kernel_seconds     = [Math]::Round($Measured.Counters.KernelSeconds, 3)
        cpu_seconds_per_gib    = [Math]::Round(($Measured.Counters.UserSeconds + $Measured.Counters.KernelSeconds) / $gibibytes, 3)
        peak_private_mib       = [Math]::Round($Measured.Counters.PeakPrivateBytes / $mebibyte, 2)
        peak_working_set_mib   = [Math]::Round($Measured.Counters.PeakWorkingSet / $mebibyte, 2)
        threads_most           = $Measured.ThreadsMost
        bytes_written          = $Measured.Counters.BytesWritten
        written_over_fetched   = [Math]::Round($Measured.Counters.BytesWritten / $Fetched, 5)
        write_operations       = $Measured.Counters.WriteOperations
        database_bytes         = $database
        pool_mib               = [Math]::Round($last.pool.capacity * $last.pool.block_size / $mebibyte, 2)
        pool_blocks            = $last.pool.capacity
        # A download says how many blocks it held itself at most, and how many buffers the pool
        # held memory for when it ended: with one download the two are the same thing, and with
        # several only the second says how much of the pool was in use.
        pool_most_in_use       = ($Measured.Finished | ForEach-Object { [int]$_.pool.most_in_use } | Measure-Object -Maximum).Maximum
        pool_allocated         = ($Measured.Finished | ForEach-Object { [int](Get-JsonField $_.pool "allocated") } | Measure-Object -Maximum).Maximum
        most_connections       = ($Measured.Finished | ForEach-Object { [int]$_.most_connections } | Measure-Object -Maximum).Maximum
        server_most_at_once    = $Summary.peak_connections
        server_violations      = $Summary.violations
        syncs                  = $Sums.Syncs
        sync_ms                = $Sums.SyncMs
        writing_ms             = $Sums.WritingMs
        checkpoints            = $Sums.Checkpoints
        checkpoint_sync_ms     = $Sums.CheckpointSyncMs
        longest_checkpoint_sync_ms = $Sums.LongestCheckpointSyncMs
        standstill_percent     = [Math]::Round(100 * $Sums.CheckpointSyncMs / ($seconds * 1000), 2)
        transaction_ms         = $Sums.TransactionMs
        longest_transaction_ms = $Sums.LongestTransactionMs
        most_downloads_in_one_transaction = $Sums.MostDownloadsInOne
        integrity              = $last.integrity
        sha256_matches         = $HashOk
        system_load_percent    = $Measured.LoadPercent
    }
    $runRows.Add($row)
    Write-Host ("{0,-16} run {1}: {2,7:N1} MiB/s in {3,6:N2} s, {4,6:N3} CPU s/GiB, peak private {5,6:N2} MiB, threads {6}, checkpoints {7} (their syncs {8:N0} ms, {9:N2} % of the run; transactions {10:N1} ms), hash {11}" -f `
        $Scenario, $Run, $row.mebibytes_per_second, $row.seconds, $row.cpu_seconds_per_gib, $row.peak_private_mib, $row.threads_most, `
        $row.checkpoints, $row.checkpoint_sync_ms, $row.standstill_percent, $row.transaction_ms, $row.sha256_matches)
}

# How long every write of a scenario waits, where the scenario holds its writes back.
function Get-HoldMilliseconds {
    param([Parameter(Mandatory)][hashtable]$Settings)
    return $HoldMilliseconds * [int](Get-Setting $Settings "HoldFactor" 1)
}

# The arguments every scenario shares: the mode is Balanced, the default, and is not named.
function Get-ConnectionArguments {
    param([Parameter(Mandatory)][hashtable]$Settings, [switch]$Resume)
    $arguments = @()
    $fixed = Get-Setting $Settings "Fixed"
    if ($null -ne $fixed) {
        # A fixed number is an option of the build for measurements and is not on record.
        $arguments += @("--connections", "$fixed")
    }
    $most = Get-Setting $Settings "MaxConnections"
    if ($null -ne $most -and -not $Resume) {
        # A ceiling is on the record of the download.
        $arguments += @("--max-connections", "$most")
    }
    if (Get-Setting $Settings "Hold" $false) {
        $arguments += @("--hold-writes", "$(Get-HoldMilliseconds $Settings)")
    }
    $threads = Get-Setting $Settings "Threads"
    if ($null -ne $threads) {
        # How many threads serve the sockets is said for the run.
        $arguments += @("--threads", "$threads")
    }
    return $arguments
}

# The authority of the test server, for a run that reaches it over TLS: said for the run, and
# not on record.
function Get-TrustArguments {
    param([Parameter(Mandatory)][hashtable]$Settings, [Parameter(Mandatory)]$Server)
    if (Get-Setting $Settings "Tls" $false) {
        return @("--trust-root", $Server.Info.authority_der_hex)
    }
    return @()
}

# --- A download from its first byte to its last ----------------------------------------------------

function Invoke-WholeRun {
    param([Parameter(Mandatory)][string]$Scenario, [Parameter(Mandatory)][int]$Run)
    $settings = $catalogue[$Scenario]
    $bytes = Get-ScenarioBytes $settings.Mebibytes
    $server = Start-ScenarioServer -Settings $settings -Bytes $bytes -Seed (4000 + $Run)
    $folder = Join-Path $scratch "$Scenario-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    try {
        $arguments = @("download", $server.Info.url, "--dir", $files, "--events", "json") + (Get-ConnectionArguments $settings) +
            (Get-TrustArguments $settings $server)
        $records = [bool](Get-Setting $settings "Records" $false)
        if ($records) {
            $arguments += @("--data-dir", $data)
            $interval = Get-Setting $settings "IntervalMilliseconds"
            if ($null -ne $interval) {
                $arguments += @("--checkpoint-interval", "$interval")
            }
        }
        $measured = Invoke-TimedHarness -Arguments $arguments -TimingsFile (Join-Path $folder "timings.json")
        if ($measured.ExitCode -ne 0 -or $measured.Finished.Count -ne 1 -or $null -eq $measured.Timings) {
            throw "Run $Run of $Scenario failed with exit code $($measured.ExitCode): $($measured.Lines | Select-Object -Last 3) $($measured.Errors)"
        }
        $summary = Stop-FaultServer $server
        $file = $measured.Finished[0].path
        $hashOk = (Get-Item -LiteralPath $file).Length -eq $bytes -and (Get-Sha256 $file) -eq $server.Info.sha256
        $databaseBytes = -1
        if ($records) {
            $databaseBytes = (Get-Item -LiteralPath (Join-Path $data "dlm.sqlite3")).Length
        }
        $sums = Add-SyncRows -Scenario $Scenario -Run $Run -Timings $measured.Timings
        Add-ProgressRows -Scenario $Scenario -Run $Run -Measured $measured
        Add-RunRow -Scenario $Scenario -Run $Run -Settings $settings -Measured $measured -Bytes $bytes -Fetched $bytes `
            -Summary $summary -HashOk $hashOk -Sums $sums -DatabaseBytes $databaseBytes
    } finally {
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- A download that is paused at half and taken up by the next run --------------------------------

function Invoke-PauseRun {
    param([Parameter(Mandatory)][string]$Scenario, [Parameter(Mandatory)][int]$Run)
    $settings = $catalogue[$Scenario]
    $bytes = Get-ScenarioBytes $settings.Mebibytes
    $server = Start-ScenarioServer -Settings $settings -Bytes $bytes -Seed (5000 + $Run)
    $folder = Join-Path $scratch "$Scenario-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    try {
        # The first run, told to pause when the server has sent half of the file.
        $arguments = @("download", $server.Info.url, "--dir", $files, "--data-dir", $data, "--events", "json") +
            (Get-ConnectionArguments $settings)
        $first = Invoke-TimedHarness -Arguments $arguments -TimingsFile (Join-Path $folder "timings-1.json") `
            -Server $server -PauseAt ([long]($bytes / 2))
        if ($first.ExitCode -ne 5 -or $first.Finished.Count -ne 1 -or $null -eq $first.Timings) {
            throw "Run $Run of $Scenario was not paused: exit code $($first.ExitCode): $($first.Lines | Select-Object -Last 3) $($first.Errors)"
        }
        $paused = $first.Finished[0]
        $held = [long]$paused.bytes
        $logAtPause = Get-ServerLog -Server $server
        $servedAtRest = Get-ServedBytes -Server $server

        # Everything on one clock: microseconds since the first run began.
        $began = [long]$first.Timings.began_unix_us
        $word = @($first.Timings.told)[0]
        $arrived = [long]$word.arrived_us
        $onRecord = @($first.Timings.records | Where-Object { $_.state -eq "paused" })[0]
        $offset = [long]$logAtPause.started_unix_us - $began
        $closed = @($logAtPause.connections | Where-Object { $null -ne $_.closed_us } | ForEach-Object { [long]$_.closed_us + $offset })
        $stillOpen = @($logAtPause.connections | Where-Object { $null -eq $_.closed_us }).Count
        $lastClosed = ($closed | Measure-Object -Maximum).Maximum
        $openAtWord = @($logAtPause.connections | Where-Object {
                ([long]$_.opened_us + $offset) -le $arrived -and ($null -eq $_.closed_us -or ([long]$_.closed_us + $offset) -gt $arrived)
            }).Count
        $syncsAfter = @($first.Timings.files | ForEach-Object { $_.syncs } | Where-Object { ([long]$_.at_us + [long]$_.took_us) -ge $arrived })
        $syncAfterUs = [long]0
        foreach ($sync in $syncsAfter) {
            $syncAfterUs += [long]$sync.took_us
        }
        $finishedPrinted = [long]$paused.elapsed_ms * 1000

        # The second run takes the download up and brings it to its end.
        $resumeArguments = @("resume", "--all", "--data-dir", $data, "--events", "json") + (Get-ConnectionArguments $settings -Resume)
        $second = Invoke-TimedHarness -Arguments $resumeArguments -TimingsFile (Join-Path $folder "timings-2.json")
        if ($second.ExitCode -ne 0 -or $second.Finished.Count -ne 1 -or $null -eq $second.Timings) {
            throw "Run $Run of $Scenario was not taken up: exit code $($second.ExitCode): $($second.Lines | Select-Object -Last 3) $($second.Errors)"
        }
        $logAtEnd = Get-ServerLog -Server $server
        $summary = Stop-FaultServer $server
        $completed = $second.Finished[0]
        $file = $completed.path
        $hashOk = (Get-Item -LiteralPath $file).Length -eq $bytes -and (Get-Sha256 $file) -eq $server.Info.sha256

        $began2 = [long]$second.Timings.began_unix_us
        $offset2 = [long]$logAtEnd.started_unix_us - $began2
        $resumedEvent = Get-Event -Run $second -Name "resumed"
        # The first call to the records of the second run: the database is open by then.
        $sorted = @($second.Timings.records | Where-Object { $_.call -eq "recover" })[0]
        $downloading = Get-Event -Run $second -Name "state" -State "downloading"
        $firstWrite = $null
        foreach ($opened in @($second.Timings.files)) {
            if ($null -ne $opened.first_write -and ($null -eq $firstWrite -or [long]$opened.first_write.at_us -lt $firstWrite)) {
                $firstWrite = [long]$opened.first_write.at_us
            }
        }
        $requestsBefore = @($logAtPause.requests).Count
        $newRequests = @($logAtEnd.requests | Select-Object -Skip $requestsBefore)
        $firstRequest = $null
        $beforeFirstWrite = 0
        foreach ($request in $newRequests) {
            $at = [long]$request.at_us + $offset2
            if ($null -eq $firstRequest) {
                $firstRequest = $at
            }
            if ($null -ne $firstWrite -and $at -le $firstWrite) {
                $beforeFirstWrite += 1
            }
        }
        $servedAgain = [long]$summary.bytes_served - $servedAtRest
        $pauseRows.Add([pscustomobject]@{
                scenario                    = $Scenario
                run                         = $Run
                bytes                       = $bytes
                identity                    = $paused.identity
                connections_at_the_word     = $openAtWord
                served_at_the_word          = $first.ServedAtPause
                served_when_at_rest         = $servedAtRest
                held_when_paused            = $held
                sent_and_not_kept           = $servedAtRest - $held
                # The pause, from the moment the word reached the program.
                heard_after_ms              = ConvertTo-Milliseconds ([long]$word.at_us - $arrived)
                connections_closed_after_ms = ConvertTo-Milliseconds ($lastClosed - $arrived)
                connections_left_open       = $stillOpen
                sync_after_the_word_ms      = ConvertTo-Milliseconds $syncAfterUs
                on_record_after_ms          = ConvertTo-Milliseconds ([long]$onRecord.at_us + [long]$onRecord.took_us - $arrived)
                record_write_ms             = ConvertTo-Milliseconds $onRecord.took_us
                end_printed_after_ms        = ConvertTo-Milliseconds ($finishedPrinted - $arrived)
                database_closed_ms          = ConvertTo-Milliseconds $first.Timings.closing.took_us
                program_ended_after_ms      = ConvertTo-Milliseconds ($first.ExitedUnix - $began - $arrived)
                # The next run, from the moment the program was started.
                program_start_ms            = ConvertTo-Milliseconds ($began2 - $second.StartedUnix)
                database_open_at_ms         = ConvertTo-Milliseconds $sorted.at_us
                taken_up_at_ms              = $resumedEvent.at_ms
                held_when_taken_up          = $resumedEvent.held
                first_request_at_ms         = ConvertTo-Milliseconds $firstRequest
                downloading_at_ms           = $downloading.at_ms
                first_write_at_ms           = ConvertTo-Milliseconds $firstWrite
                first_write_after_start_ms  = ConvertTo-Milliseconds ($firstWrite + $began2 - $second.StartedUnix)
                requests_before_first_write = $beforeFirstWrite
                requests_of_the_run         = $completed.requests
                fetched_again               = $servedAgain - ($bytes - $held)
                resume_seconds              = [Math]::Round([double]$completed.elapsed_ms / 1000, 3)
                peak_private_mib            = [Math]::Round([Math]::Max($first.Counters.PeakPrivateBytes, $second.Counters.PeakPrivateBytes) / $mebibyte, 2)
                threads_most                = [Math]::Max($first.ThreadsMost, $second.ThreadsMost)
                server_most_at_once         = $summary.peak_connections
                server_violations           = $summary.violations
                integrity                   = $completed.integrity
                sha256_matches              = $hashOk
                system_load_percent         = [Math]::Max([double]$first.LoadPercent, [double]$second.LoadPercent)
            })
        $row = $pauseRows[$pauseRows.Count - 1]
        Write-Host ("{0,-16} run {1}: paused with {2:N1} MiB on {3} connections: closed after {4:N1} ms, on record after {5:N1} ms (sync {6:N1} ms), program ended after {7:N1} ms; taken up: first request at {8:N1} ms, first write at {9:N1} ms after {10} request(s), {11:N0} bytes fetched again, hash {12}" -f `
            $Scenario, $Run, ($held / $mebibyte), $row.connections_at_the_word, $row.connections_closed_after_ms, $row.on_record_after_ms, `
            $row.sync_after_the_word_ms, $row.program_ended_after_ms, $row.first_request_at_ms, $row.first_write_at_ms, `
            $row.requests_before_first_write, $row.fetched_again, $row.sha256_matches)
    } finally {
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- Three downloads at once -----------------------------------------------------------------------

function Invoke-ThreeRun {
    param([Parameter(Mandatory)][string]$Scenario, [Parameter(Mandatory)][int]$Run)
    $settings = $catalogue[$Scenario]
    $bytes = Get-ScenarioBytes $settings.Mebibytes
    $server = Start-ScenarioServer -Settings $settings -Bytes $bytes -Seed (6000 + $Run)
    $folder = Join-Path $scratch "$Scenario-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    try {
        # Three downloads are put on record and paused before they have fetched much.
        $heldBefore = [long]0
        foreach ($number in 1..3) {
            $arguments = @("download", $server.Info.url, "--dir", $files, "--name", "file-$number.bin", "--data-dir", $data, "--events", "none") +
                (Get-TrustArguments $settings $server)
            $put = Invoke-TimedHarness -Arguments $arguments -TimingsFile (Join-Path $folder "timings-put-$number.json") -PauseAtOnce
            if ($put.ExitCode -ne 5 -or $put.Finished.Count -ne 1) {
                throw "Download $number of run $Run of $Scenario was not paused at its start: exit code $($put.ExitCode): $($put.Lines | Select-Object -Last 3) $($put.Errors)"
            }
            $heldBefore += [long]$put.Finished[0].bytes
        }
        # One run takes all three up.
        $resumeArguments = @("resume", "--all", "--data-dir", $data, "--events", "json") + (Get-ConnectionArguments $settings -Resume) +
            (Get-TrustArguments $settings $server)
        $interval = Get-Setting $settings "IntervalMilliseconds"
        if ($null -ne $interval) {
            $resumeArguments += @("--checkpoint-interval", "$interval")
        }
        $measured = Invoke-TimedHarness -Arguments $resumeArguments -TimingsFile (Join-Path $folder "timings.json")
        if ($measured.ExitCode -ne 0 -or $measured.Finished.Count -ne 3 -or $null -eq $measured.Timings) {
            throw "Run $Run of $Scenario failed with exit code $($measured.ExitCode): $($measured.Lines | Select-Object -Last 3) $($measured.Errors)"
        }
        $summary = Stop-FaultServer $server
        $hashOk = $true
        foreach ($finished in $measured.Finished) {
            $file = $finished.path
            if ((Get-Item -LiteralPath $file).Length -ne $bytes -or (Get-Sha256 $file) -ne $server.Info.sha256) {
                $hashOk = $false
            }
        }
        $databaseBytes = (Get-Item -LiteralPath (Join-Path $data "dlm.sqlite3")).Length
        $sums = Add-SyncRows -Scenario $Scenario -Run $Run -Timings $measured.Timings
        Add-ProgressRows -Scenario $Scenario -Run $Run -Measured $measured
        Add-RunRow -Scenario $Scenario -Run $Run -Settings $settings -Measured $measured -Bytes (3 * $bytes) -Fetched (3 * $bytes - $heldBefore) `
            -Summary $summary -HashOk $hashOk -Sums $sums -DatabaseBytes $databaseBytes
    } finally {
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- The runs --------------------------------------------------------------------------------------

$started = Get-Date
$mostRuns = 0
foreach ($scenario in $Scenarios) {
    $mostRuns = [Math]::Max($mostRuns, (Get-ScenarioRuns $catalogue[$scenario].Runs))
}
$failures = New-Object System.Collections.Generic.List[string]
try {
    # In turns: run 1 of every scenario, then run 2 of every scenario that has one, in the
    # opposite order.
    foreach ($run in 1..$mostRuns) {
        $order = @($catalogue.Keys)
        if ($run % 2 -eq 0) {
            [array]::Reverse($order)
        }
        foreach ($scenario in $order) {
            if ($Scenarios -notcontains $scenario -or $run -gt (Get-ScenarioRuns $catalogue[$scenario].Runs)) {
                continue
            }
            try {
                switch ($catalogue[$scenario].Kind) {
                    "whole" { Invoke-WholeRun -Scenario $scenario -Run $run }
                    "pause" { Invoke-PauseRun -Scenario $scenario -Run $run }
                    "three" { Invoke-ThreeRun -Scenario $scenario -Run $run }
                }
            } catch {
                # The runs that were made keep their rows.
                $failures.Add("run $run of ${scenario}: $_")
                Write-Host "FAILED run $run of ${scenario}: $_"
            }
        }
    }
} finally {
    Remove-ScratchFolder $scratch
}

# --- What is written down --------------------------------------------------------------------------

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
    harness            = $kind
    harness_bytes      = (Get-Item -LiteralPath $harnessPath).Length
    interface          = "loopback"
    size_factor        = $Scale
    hold_milliseconds  = $HoldMilliseconds
    note               = "Other programs were running. No antivirus exclusion was added."
}

$runsFile = Join-Path $OutputFolder "records-runs.csv"
$syncsFile = Join-Path $OutputFolder "records-syncs.csv"
$pausesFile = Join-Path $OutputFolder "records-pauses.csv"
$progressFile = Join-Path $OutputFolder "records-progress.csv"
$summaryFile = Join-Path $OutputFolder "records-summary.json"

# A scenario that was measured again replaces its earlier rows. The rows of the others stay, so
# that one scenario can be repeated without writing the files of all of them once more.
function Merge-Rows {
    param([Parameter(Mandatory)][string]$Path, [object[]]$New)
    $kept = @()
    if (Test-Path -LiteralPath $Path) {
        $kept = @(Import-Csv -LiteralPath $Path | Where-Object { $Scenarios -notcontains $_.scenario })
    }
    $all = @($kept) + @($New)
    if ($all.Count -gt 0) {
        $all | ConvertTo-Csv -NoTypeInformation | Hide-UserFolder | Set-Content -LiteralPath $Path -Encoding ASCII
        return @(Import-Csv -LiteralPath $Path)
    }
    return @()
}

$allRuns = @(Merge-Rows -Path $runsFile -New $runRows.ToArray())
$null = Merge-Rows -Path $syncsFile -New $syncRows.ToArray()
$null = Merge-Rows -Path $progressFile -New $progressRows.ToArray()
$allPauses = @(Merge-Rows -Path $pausesFile -New $pauseRows.ToArray())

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

function Get-Column {
    param($Rows, [Parameter(Mandatory)][string]$Name)
    return @($Rows | Where-Object { "$($_.$Name)" -ne "" } | ForEach-Object { [double]$_.$Name })
}

$summary = [ordered]@{}
foreach ($scenario in $catalogue.Keys) {
    $rows = @($allRuns | Where-Object { $_.scenario -eq $scenario })
    if ($rows.Count -gt 0) {
        $summary[$scenario] = [pscustomobject][ordered]@{
            bytes                    = [long]$rows[0].bytes
            records                  = $rows[0].records
            checkpoint_interval_ms   = $rows[0].checkpoint_interval_ms
            mebibytes_per_second     = Get-Spread (Get-Column $rows "mebibytes_per_second")
            seconds                  = Get-Spread (Get-Column $rows "seconds") 2
            cpu_seconds_per_gib      = Get-Spread (Get-Column $rows "cpu_seconds_per_gib") 3
            peak_private_mib         = Get-Spread (Get-Column $rows "peak_private_mib") 2
            peak_working_set_mib     = Get-Spread (Get-Column $rows "peak_working_set_mib") 2
            pool_mib                 = [double]$rows[0].pool_mib
            pool_most_in_use         = Get-Spread (Get-Column $rows "pool_most_in_use") 0
            pool_allocated           = Get-Spread (Get-Column $rows "pool_allocated") 0
            threads_most             = [int]((Get-Column $rows "threads_most" | Measure-Object -Maximum).Maximum)
            written_over_fetched     = Get-Spread (Get-Column $rows "written_over_fetched") 5
            database_bytes           = Get-Spread (Get-Column $rows "database_bytes") 0
            checkpoints              = Get-Spread (Get-Column $rows "checkpoints") 0
            checkpoint_sync_ms       = Get-Spread (Get-Column $rows "checkpoint_sync_ms") 1
            longest_checkpoint_sync_ms = Get-Spread (Get-Column $rows "longest_checkpoint_sync_ms") 1
            standstill_percent       = Get-Spread (Get-Column $rows "standstill_percent") 2
            transaction_ms           = Get-Spread (Get-Column $rows "transaction_ms") 2
            longest_transaction_ms   = Get-Spread (Get-Column $rows "longest_transaction_ms") 2
            sync_ms                  = Get-Spread (Get-Column $rows "sync_ms") 1
            every_hash_matches       = @($rows | Where-Object { "$($_.sha256_matches)" -ne "True" }).Count -eq 0
            system_load_percent      = Get-Spread (Get-Column $rows "system_load_percent")
        }
    }
    $rows = @($allPauses | Where-Object { $_.scenario -eq $scenario })
    if ($rows.Count -gt 0) {
        $summary[$scenario] = [pscustomobject][ordered]@{
            bytes                       = [long]$rows[0].bytes
            identity                    = $rows[0].identity
            connections_at_the_word     = Get-Spread (Get-Column $rows "connections_at_the_word") 0
            held_when_paused_mib        = Get-Spread (@(Get-Column $rows "held_when_paused" | ForEach-Object { $_ / $mebibyte })) 1
            sent_and_not_kept_mib       = Get-Spread (@(Get-Column $rows "sent_and_not_kept" | ForEach-Object { $_ / $mebibyte })) 2
            connections_closed_after_ms = Get-Spread (Get-Column $rows "connections_closed_after_ms") 1
            sync_after_the_word_ms      = Get-Spread (Get-Column $rows "sync_after_the_word_ms") 1
            on_record_after_ms          = Get-Spread (Get-Column $rows "on_record_after_ms") 1
            record_write_ms             = Get-Spread (Get-Column $rows "record_write_ms") 2
            program_ended_after_ms      = Get-Spread (Get-Column $rows "program_ended_after_ms") 1
            program_start_ms            = Get-Spread (Get-Column $rows "program_start_ms") 1
            database_open_at_ms         = Get-Spread (Get-Column $rows "database_open_at_ms") 1
            taken_up_at_ms              = Get-Spread (Get-Column $rows "taken_up_at_ms") 0
            first_request_at_ms         = Get-Spread (Get-Column $rows "first_request_at_ms") 1
            first_write_at_ms           = Get-Spread (Get-Column $rows "first_write_at_ms") 1
            first_write_after_start_ms  = Get-Spread (Get-Column $rows "first_write_after_start_ms") 1
            requests_before_first_write = Get-Spread (Get-Column $rows "requests_before_first_write") 0
            requests_of_the_run         = Get-Spread (Get-Column $rows "requests_of_the_run") 0
            fetched_again               = Get-Spread (Get-Column $rows "fetched_again") 0
            every_hash_matches          = @($rows | Where-Object { "$($_.sha256_matches)" -ne "True" }).Count -eq 0
            system_load_percent         = Get-Spread (Get-Column $rows "system_load_percent")
        }
    }
}

[pscustomobject]@{ conditions = @($earlier) + @($conditions); summary = [pscustomobject]$summary } |
    ConvertTo-Json -Depth 8 | Hide-UserFolder | Set-Content -LiteralPath $summaryFile -Encoding ASCII

# --- The checks ------------------------------------------------------------------------------------

Write-Host ""
Write-Host "Results: $OutputFolder"
$missed = $false
foreach ($failure in $failures) {
    Write-Host "FAIL  $failure"
    $missed = $true
}
$everyRow = @($runRows.ToArray()) + @($pauseRows.ToArray())
$wrong = @($everyRow | Where-Object { -not $_.sha256_matches -or $_.server_violations -ne 0 })
if ($wrong.Count -gt 0) {
    Write-Host "FAIL  $($wrong.Count) runs had a wrong hash or a request that was not a download"
    $missed = $true
} elseif ($everyRow.Count -gt 0) {
    Write-Host "ok    every file had the SHA-256 the server generated, and every request was a download"
}

# The rule for the checkpoint (docs/phase-4c-plan.md, section 9), as the owner reworded it after
# the first runs (docs/roadmap.md, D40): at the product's interval the writer may stand still for
# its checkpoints for 5 % of a run at most where the network is the slow side. Where the disk is
# the slow side the wait is the disk's: it is reported, and not limited.
foreach ($row in @($runRows | Where-Object { $_.scenario -eq "line-records" })) {
    $what = "with the network as the slow side the writer stood still for its checkpoints for $($row.standstill_percent) % of run $($row.run) of $($row.scenario) ($($row.checkpoints) checkpoints, $($row.checkpoint_sync_ms) ms of $($row.seconds) s)"
    if ($row.standstill_percent -le 5) {
        Write-Host "ok    $what"
    } else {
        Write-Host "FAIL  $what; the rule is 5 % at most"
        $missed = $true
    }
}
foreach ($row in @($runRows | Where-Object { $_.scenario -eq "large-records" })) {
    Write-Host "note  with the disk as the slow side the writer stood still for its checkpoints for $($row.standstill_percent) % of run $($row.run) of $($row.scenario) ($($row.checkpoints) checkpoints, $($row.checkpoint_sync_ms) ms of $($row.seconds) s): reported, not limited"
}

# The memory ceiling of D22: no transfer exceeds the buffer pool of its mode by more than 8 MiB.
$limit = 8
$oneDownload = @($runRows | Where-Object { $_.downloads -eq 1 })
if ($oneDownload.Count -gt 0) {
    $worst = $oneDownload | Sort-Object { [double]$_.peak_private_mib - [double]$_.pool_mib } -Descending | Select-Object -First 1
    $most = [Math]::Round([double]$worst.peak_private_mib - [double]$worst.pool_mib, 2)
    if ($most -le $limit) {
        Write-Host "ok    no download exceeded the buffer pool of its mode by more than $limit MiB (the most: $most MiB, in $($worst.scenario), run $($worst.run))"
    } else {
        Write-Host "FAIL  a download exceeded its buffer pool by $most MiB ($($worst.scenario), run $($worst.run)); the ceiling is $limit MiB"
        $missed = $true
    }
}
foreach ($scenario in @("held-8", "held-8-records", "held-tls-8-4t", "three-tls-4t")) {
    # With several downloads none holds the whole pool: there the buffers the pool held memory for say it.
    $unfilled = @($runRows | Where-Object {
            $_.scenario -eq $scenario -and [Math]::Max([int]$_.pool_most_in_use, [int]$_.pool_allocated) -lt [int]$_.pool_blocks })
    if ($unfilled.Count -gt 0) {
        Write-Host "FAIL  $($unfilled.Count) runs of $scenario did not have the whole buffer pool in use, so they say nothing about the ceiling"
        $missed = $true
    }
}

# Three downloads at once: the target of 100 MB for the engine, and one transaction for a tick.
foreach ($row in @($runRows | Where-Object { $_.scenario -eq "three" -or $_.scenario -eq "three-tls-4t" })) {
    $megabytes = [Math]::Round([double]$row.peak_private_mib * $mebibyte / 1000000, 1)
    $what = "three downloads at once had $megabytes MB of private memory at their peak, $($row.threads_most) threads, and $($row.checkpoints) checkpoint transactions in $($row.seconds) s, with up to $($row.most_downloads_in_one_transaction) downloads in one"
    if ($megabytes -lt 100 -and [int]$row.most_downloads_in_one_transaction -le 3) {
        Write-Host "ok    $what"
    } else {
        Write-Host "FAIL  $what; the target is below 100 MB"
        $missed = $true
    }
}

# Three downloads share one pool: what they had over it is said, beside the ceiling of one.
foreach ($row in @($runRows | Where-Object { $_.scenario -eq "three-tls-4t" })) {
    $over = [Math]::Round([double]$row.peak_private_mib - [double]$row.pool_mib, 2)
    Write-Host "note  three downloads over TLS on $($row.socket_threads) threads had $over MiB more than the buffer pool at their peak (run $($row.run); the pool held memory for $($row.pool_allocated) of its $($row.pool_blocks) blocks, and one download held $($row.pool_most_in_use) of them at most); the ceiling of one download is $limit MiB"
}

$open = @($pauseRows | Where-Object { $_.connections_left_open -ne 0 })
if ($open.Count -gt 0) {
    Write-Host "FAIL  after $($open.Count) pauses the server still had a connection open"
    $missed = $true
} elseif ($pauseRows.Count -gt 0) {
    Write-Host "ok    after every pause the server had no connection left open"
}
if ($missed) {
    exit 1
}
exit 0
