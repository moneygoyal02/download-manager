<#
.SYNOPSIS
    Measures the download engine: throughput, processor time, memory, threads and bytes written,
    for one connection on the loopback interface.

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
      - the connections the server accepted, which must be one;
      - whether the SHA-256 of the file equals that of the content the server generated.

    The scenarios (docs/performance.md, section 4; docs/phase-4a-plan.md, section 9):

      ceiling  the server read by a client that throws everything away, over plain HTTP and over
               TLS: how fast the server can send
      plain    S2 with one connection: plain HTTP
      tls      S2 with one connection: HTTPS, with a build of the harness for measurements, which can
               be told to trust the certificate authority of the test server for one run
      large    S6: one large file
      small    a small file, to compare the peak memory with that of the large one
      held, held-large
               the small and the large file once more, with every write to the disk held back
               by a few milliseconds. This makes the disk the slow side on purpose, so that both
               transfers fill their buffer pool and their peak memory can be compared like with
               like. Their throughput means nothing. The build for measurements has the option;
               a plain build refuses it

    Every file is written below `target\tmp`, checked, and deleted before the next run. The results
    go to `docs\reports\data\phase-4a`. Other programs keep running while this measures; the
    system's processor load during each run is recorded with it.

    The memory target of docs/performance.md is checked at the end, over every row the output
    folder holds: no transfer may exceed its buffer pool by more than 8 MiB, and two transfers
    that both fill the pool may differ by less than 8 MiB.

    Nothing is installed and no elevation is needed. With the defaults the script writes about
    50 GiB in all and never has more than 8 GiB on the disk at once.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure.ps1 -Scenarios plain,small -PlainRuns 1 -SmallRuns 1 -PlainMebibytes 64 -SmallMebibytes 16 -OutputFolder target\tmp\measure-trial
#>
[CmdletBinding()]
param(
    # Which scenarios to run: any of ceiling, small, plain, tls, large, held, held-large, separated
    # by commas.
    [string[]]$Scenarios = @("ceiling", "small", "plain", "tls", "large", "held", "held-large"),
    [int]$CeilingRuns = 3,
    [int]$PlainRuns = 5,
    [int]$TlsRuns = 3,
    [int]$LargeRuns = 3,
    [int]$SmallRuns = 3,
    [int]$HeldRuns = 3,
    [int]$HeldLargeRuns = 1,
    # How long every write waits in the held scenarios.
    [int]$HoldMilliseconds = 5,
    [long]$PlainMebibytes = 2048,
    [long]$LargeMebibytes = 8192,
    [long]$SmallMebibytes = 256,
    # Free space that must remain on the drive after the largest file has been written.
    [long]$ReserveGibibytes = 30,
    [string]$OutputFolder,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

# Started with -File, a list arrives as one word with commas in it.
$Scenarios = @($Scenarios | ForEach-Object { $_ -split "," } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($scenario in $Scenarios) {
    if (@("ceiling", "small", "plain", "tls", "large", "held", "held-large") -notcontains $scenario) {
        throw "'$scenario' is not a scenario. The scenarios are: ceiling, small, plain, tls, large, held, held-large."
    }
}

$mebibyte = 1024 * 1024
$gibibyte = 1024 * $mebibyte
if (-not $OutputFolder) {
    $OutputFolder = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-4a"
}
$null = New-Item -ItemType Directory -Force -Path $OutputFolder
$OutputFolder = (Resolve-Path -LiteralPath $OutputFolder).Path
$scratch = New-ScratchFolder -Name "engine-measure"

# --- Before anything is written --------------------------------------------------------------------

$largest = $mebibyte * [Math]::Max([Math]::Max($PlainMebibytes, $LargeMebibytes), $SmallMebibytes)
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

$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild
$measurementHarness = $null
$measurementBytes = $null
$needsMeasurementBuild = @($Scenarios | Where-Object { @("tls", "held", "held-large") -contains $_ }).Count -gt 0
if ($needsMeasurementBuild) {
    # The same program with two more options: `--trust-root` and `--hold-writes`. It is built into
    # the usual place, copied aside, and the plain build is put back, so that
    # `target\release\dlm-engine.exe` is always the program without those options.
    $measurementHarness = Join-Path $scratch "dlm-engine-measurement.exe"
    if (-not $SkipBuild) {
        Invoke-Cargo @("build", "--locked", "--release", "--package", "dlm-engine", "--features", "measurement")
        Copy-Item -LiteralPath $programs.Harness -Destination $measurementHarness
        Invoke-Cargo @("build", "--locked", "--release", "--package", "dlm-engine")
    } else {
        throw "The scenarios tls, held and held-large need the build for measurements, which -SkipBuild does not make. Leave them out, or run without -SkipBuild."
    }
    $kind = (Invoke-Harness -Path $measurementHarness -Arguments @("--version")).Output.Trim()
    if ($kind -notmatch "measurement build") {
        throw "The copy that was set aside is not the build for measurements: $kind"
    }
    $measurementBytes = (Get-Item -LiteralPath $measurementHarness).Length
}
$plainKind = (Invoke-Harness -Path $programs.Harness -Arguments @("--version")).Output.Trim()
if ($plainKind -match "measurement") {
    throw "target\release\dlm-engine.exe is a build for measurements: $plainKind"
}

# --- One run ---------------------------------------------------------------------------------------

$runs = New-Object System.Collections.Generic.List[object]

function Invoke-MeasuredDownload {
    param(
        [Parameter(Mandatory)][string]$Scenario,
        [Parameter(Mandatory)][int]$Run,
        [Parameter(Mandatory)][long]$Bytes,
        [switch]$Tls,
        # Makes every write to the file wait this long first. Zero for a download as it is.
        [int]$HoldWrites = 0
    )
    $serverArguments = @("--size", "$Bytes", "--seed", "$(1000 + $Run)")
    $harnessPath = $programs.Harness
    if ($Tls) {
        $serverArguments += "--tls"
        $harnessPath = $measurementHarness
    }
    if ($HoldWrites -gt 0) {
        $harnessPath = $measurementHarness
    }
    $server = Start-FaultServer -Path $programs.Server -Arguments $serverArguments
    $folder = Join-Path $scratch "$Scenario-$Run"
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $url = $server.Info.url
        $arguments = @("download", $url, "--dir", $folder, "--events", "none")
        if ($Tls) {
            $arguments += @("--trust-root", $server.Info.authority_der_hex)
        }
        if ($HoldWrites -gt 0) {
            $arguments += @("--hold-writes", "$HoldWrites")
        }
        $serverBefore = $server.Process.TotalProcessorTime.TotalSeconds
        $loadBefore = Get-ProcessorReading
        $harness = Start-CapturedProgram -Path $harnessPath -Arguments $arguments -CaptureErrors
        $output = $harness.StandardOutput.ReadToEndAsync()
        $errors = $harness.StandardError.ReadToEndAsync()
        $threads = 0
        while (-not $harness.WaitForExit(200)) {
            try {
                $harness.Refresh()
                $threads = [Math]::Max($threads, $harness.Threads.Count)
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
            throw "The download of run $Run of $Scenario failed with exit code $($harness.ExitCode): $($output.Result) $($errors.Result)"
        }
        $summary = Stop-FaultServer $server
        if ($last.pool.block_size -ne $mebibyte) {
            # The check of the memory target below counts a buffer as one mebibyte.
            throw "The buffers of the pool are $($last.pool.block_size) bytes; this script expects one mebibyte."
        }

        $file = $last.path
        $hashOk = (Get-Item -LiteralPath $file).Length -eq $Bytes -and (Get-Sha256 $file) -eq $server.Info.sha256
        Remove-Item -LiteralPath $file -Force

        $seconds = $last.elapsed_ms / 1000.0
        $gibibytes = $Bytes / $gibibyte
        $row = [pscustomobject]@{
            scenario             = $Scenario
            run                  = $Run
            bytes                = $Bytes
            seconds              = [Math]::Round($seconds, 3)
            mebibytes_per_second = [Math]::Round(($Bytes / $mebibyte) / $seconds, 1)
            cpu_user_seconds     = [Math]::Round($counters.UserSeconds, 3)
            cpu_kernel_seconds   = [Math]::Round($counters.KernelSeconds, 3)
            cpu_seconds_per_gib  = [Math]::Round(($counters.UserSeconds + $counters.KernelSeconds) / $gibibytes, 3)
            server_cpu_seconds   = [Math]::Round($serverSeconds, 3)
            peak_private_mib     = [Math]::Round($counters.PeakPrivateBytes / $mebibyte, 2)
            peak_working_set_mib = [Math]::Round($counters.PeakWorkingSet / $mebibyte, 2)
            threads_most         = $threads
            bytes_written        = $counters.BytesWritten
            written_over_size    = [Math]::Round($counters.BytesWritten / $Bytes, 5)
            write_operations     = $counters.WriteOperations
            requests             = $last.requests
            retries              = $last.retries
            connections          = $summary.connections
            server_violations    = $summary.violations
            pool_most_in_use     = $last.pool.most_in_use
            pool_blocks          = $last.pool.capacity
            integrity            = $last.integrity
            sha256_matches       = $hashOk
            system_load_percent  = Get-ProcessorLoadPercent $loadBefore $loadAfter
        }
        $runs.Add($row)
        Write-Host ("{0,-8} run {1}: {2,8:N1} MiB/s, {3,6:N3} CPU s/GiB, peak private {4,6:N2} MiB, threads {5}, connections {6}, hash {7}" -f `
            $Scenario, $Run, $row.mebibytes_per_second, $row.cpu_seconds_per_gib, $row.peak_private_mib, $row.threads_most, $row.connections, $row.sha256_matches)
    } finally {
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

$ceiling = New-Object System.Collections.Generic.List[object]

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
        $ceiling.Add($row)
        Write-Host ("ceiling  {0,-5} run {1}: {2,8:N1} MiB/s" -f $kind, $Run, $row.mebibytes_per_second)
    } finally {
        $null = Stop-FaultServer $server
    }
}

# --- The runs --------------------------------------------------------------------------------------

$started = Get-Date
try {
    if ($Scenarios -contains "ceiling") {
        foreach ($run in 1..$CeilingRuns) {
            Invoke-CeilingRun -Run $run -Bytes ($PlainMebibytes * $mebibyte)
        }
        foreach ($run in 1..$CeilingRuns) {
            Invoke-CeilingRun -Run $run -Bytes ($PlainMebibytes * $mebibyte) -Tls
        }
    }
    if ($Scenarios -contains "small") {
        foreach ($run in 1..$SmallRuns) {
            Invoke-MeasuredDownload -Scenario "small" -Run $run -Bytes ($SmallMebibytes * $mebibyte)
        }
    }
    if ($Scenarios -contains "plain") {
        foreach ($run in 1..$PlainRuns) {
            Invoke-MeasuredDownload -Scenario "plain" -Run $run -Bytes ($PlainMebibytes * $mebibyte)
        }
    }
    if ($Scenarios -contains "tls") {
        foreach ($run in 1..$TlsRuns) {
            Invoke-MeasuredDownload -Scenario "tls" -Run $run -Bytes ($PlainMebibytes * $mebibyte) -Tls
        }
    }
    if ($Scenarios -contains "large") {
        foreach ($run in 1..$LargeRuns) {
            Invoke-MeasuredDownload -Scenario "large" -Run $run -Bytes ($LargeMebibytes * $mebibyte)
        }
    }
    if ($Scenarios -contains "held") {
        foreach ($run in 1..$HeldRuns) {
            Invoke-MeasuredDownload -Scenario "held" -Run $run -Bytes ($SmallMebibytes * $mebibyte) -HoldWrites $HoldMilliseconds
        }
    }
    if ($Scenarios -contains "held-large") {
        foreach ($run in 1..$HeldLargeRuns) {
            Invoke-MeasuredDownload -Scenario "held-large" -Run $run -Bytes ($LargeMebibytes * $mebibyte) -HoldWrites $HoldMilliseconds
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
    harness_bytes      = (Get-Item -LiteralPath $programs.Harness).Length
    measurement_harness_bytes = $measurementBytes
    interface          = "loopback"
    hold_milliseconds  = $(if ($needsMeasurementBuild -and @($Scenarios | Where-Object { $_ -like "held*" }).Count -gt 0) { $HoldMilliseconds } else { $null })
    note               = "Other programs were running. No antivirus exclusion was added."
}

# A scenario that was measured again replaces its earlier rows. The rows of the others stay, so
# that one scenario can be repeated without writing the files of all of them once more.
$runsFile = Join-Path $OutputFolder "engine-runs.csv"
$ceilingFile = Join-Path $OutputFolder "engine-server-ceiling.csv"
$summaryFile = Join-Path $OutputFolder "engine-summary.json"

function Merge-Rows {
    param([Parameter(Mandatory)][string]$Path, [object[]]$New, [Parameter(Mandatory)][scriptblock]$Replaced)
    $kept = @()
    if (Test-Path -LiteralPath $Path) {
        $kept = @(Import-Csv -LiteralPath $Path | Where-Object { -not (& $Replaced $_) })
    }
    $all = @($kept) + @($New)
    if ($all.Count -gt 0) {
        $all | Export-Csv -LiteralPath $Path -NoTypeInformation -Encoding ASCII
    }
    if (Test-Path -LiteralPath $Path) {
        return @(Import-Csv -LiteralPath $Path)
    }
    return @()
}

$allRuns = @(Merge-Rows -Path $runsFile -New $runs.ToArray() -Replaced { param($row) $Scenarios -contains $row.scenario })
$allCeiling = @(Merge-Rows -Path $ceilingFile -New $ceiling.ToArray() -Replaced { param($row) $Scenarios -contains "ceiling" })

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

$summary = [ordered]@{}
foreach ($scenario in @("small", "plain", "tls", "large", "held", "held-large")) {
    $rows = @($allRuns | Where-Object { $_.scenario -eq $scenario })
    if ($rows.Count -eq 0) {
        continue
    }
    $summary[$scenario] = [pscustomobject]@{
        bytes                 = [long]$rows[0].bytes
        mebibytes_per_second  = Get-Spread @($rows | ForEach-Object { [double]$_.mebibytes_per_second })
        cpu_seconds_per_gib   = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_seconds_per_gib }) 3
        cpu_user_seconds      = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_user_seconds }) 3
        cpu_kernel_seconds    = Get-Spread @($rows | ForEach-Object { [double]$_.cpu_kernel_seconds }) 3
        server_cpu_seconds    = Get-Spread @($rows | ForEach-Object { [double]$_.server_cpu_seconds }) 2
        peak_private_mib      = Get-Spread @($rows | ForEach-Object { [double]$_.peak_private_mib }) 2
        peak_working_set_mib  = Get-Spread @($rows | ForEach-Object { [double]$_.peak_working_set_mib }) 2
        threads_most          = [int](($rows | ForEach-Object { [int]$_.threads_most } | Measure-Object -Maximum).Maximum)
        written_over_size     = Get-Spread @($rows | ForEach-Object { [double]$_.written_over_size }) 5
        pool_most_in_use      = Get-Spread @($rows | ForEach-Object { [double]$_.pool_most_in_use }) 0
        requests              = Get-Spread @($rows | ForEach-Object { [double]$_.requests }) 0
        connections           = @($rows | ForEach-Object { [int]$_.connections } | Sort-Object -Unique)
        every_hash_matches    = @($rows | Where-Object { "$($_.sha256_matches)" -ne "True" }).Count -eq 0
        system_load_percent   = Get-Spread @($rows | ForEach-Object { [double]$_.system_load_percent })
    }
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
# (docs/roadmap.md):
#
#   1. the peak memory of one transfer never exceeds its buffer pool by more than 8 MiB, whatever
#      the size of the file;
#   2. two transfers that both fill the pool differ by less than 8 MiB.
#
# It is judged over every row the output folder holds, not only over the rows of this session.
$limit = 8
$memory = [ordered]@{ limit_mib = $limit }
if ($allRuns.Count -gt 0) {
    # A buffer is one mebibyte, so the number of buffers is the size of the pool in mebibytes.
    $over = @($allRuns | ForEach-Object { [double]$_.peak_private_mib - [double]$_.pool_blocks })
    $most = ($over | Measure-Object -Maximum).Maximum
    $memory["most_over_the_pool_mib"] = [Math]::Round($most, 2)
    $memory["ceiling_met"] = $most -le $limit
}
# The second part compares scenarios in which every run had the whole pool in use: the two held
# ones if both are there, which differ in nothing but the size of the file.
$full = @($summary.Keys | Where-Object { $_ -notlike "ceiling_*" } | Where-Object {
        $name = $_
        $rows = @($allRuns | Where-Object { $_.scenario -eq $name })
        $rows.Count -gt 0 -and @($rows | Where-Object { [int]$_.pool_most_in_use -lt [int]$_.pool_blocks }).Count -eq 0
    })
$pair = $null
if (($full -contains "held") -and ($full -contains "held-large")) {
    $pair = @("held", "held-large")
} elseif ($full.Count -ge 2) {
    $bySize = @($full | Sort-Object { $summary[$_].bytes })
    $pair = @($bySize[0], $bySize[-1])
}
if ($null -ne $pair -and $summary[$pair[0]].bytes -lt $summary[$pair[1]].bytes) {
    $difference = [Math]::Abs($summary[$pair[1]].peak_private_mib.median - $summary[$pair[0]].peak_private_mib.median)
    $memory["with_the_pool_in_full_use"] = [pscustomobject]@{
        smaller_scenario = $pair[0]
        smaller_file_mib = $summary[$pair[0]].bytes / $mebibyte
        larger_scenario  = $pair[1]
        larger_file_mib  = $summary[$pair[1]].bytes / $mebibyte
        difference_mib   = [Math]::Round($difference, 2)
        met              = $difference -lt $limit
    }
}
# For the record, the comparison the target named before it was reworded. It is not judged: a small
# file that the disk keeps up with ends before it needs its whole pool.
if ($summary.Contains("small") -and $summary.Contains("large")) {
    $difference = [Math]::Abs($summary["large"].peak_private_mib.median - $summary["small"].peak_private_mib.median)
    $memory["as_they_ran"] = [pscustomobject]@{
        small_file_mib         = $summary["small"].bytes / $mebibyte
        small_buffers_at_most  = $summary["small"].pool_most_in_use.max
        large_file_mib         = $summary["large"].bytes / $mebibyte
        large_buffers_at_most  = $summary["large"].pool_most_in_use.max
        difference_mib         = [Math]::Round($difference, 2)
    }
}
$summary["memory_target"] = [pscustomobject]$memory

[pscustomobject]@{ conditions = @($earlier) + @($conditions); summary = [pscustomobject]$summary } |
    ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $summaryFile -Encoding ASCII

Write-Host ""
Write-Host "Results: $OutputFolder"
$failed = @($runs | Where-Object { -not $_.sha256_matches -or $_.connections -ne 1 -or $_.server_violations -ne 0 })
if ($failed.Count -gt 0) {
    Write-Host "FAIL  $($failed.Count) runs had a wrong hash, more than one connection, or a request that was not a download"
    exit 1
}
if ($runs.Count -gt 0) {
    Write-Host "ok    every file had the SHA-256 the server generated, over one connection each"
}
$target = $summary["memory_target"]
$targetMissed = $false
if ($null -ne $target.PSObject.Properties["ceiling_met"]) {
    if ($target.ceiling_met) {
        Write-Host "ok    no transfer exceeded its buffer pool by more than $limit MiB (the most: $($target.most_over_the_pool_mib) MiB)"
    } else {
        Write-Host "FAIL  a transfer exceeded its buffer pool by $($target.most_over_the_pool_mib) MiB; the target is at most $limit MiB"
        $targetMissed = $true
    }
}
if ($null -ne $target.PSObject.Properties["with_the_pool_in_full_use"]) {
    $compared = $target.with_the_pool_in_full_use
    $what = "with the pool in full use, $($compared.smaller_file_mib) MiB and $($compared.larger_file_mib) MiB differ by $($compared.difference_mib) MiB of peak private memory"
    if ($compared.met) {
        Write-Host "ok    $what"
    } else {
        Write-Host "FAIL  $what; the target is less than $limit MiB"
        $targetMissed = $true
    }
} else {
    Write-Host "note  the second part of the memory target was not judged: it needs two sizes that both fill the pool (the scenarios held and held-large)"
}
if ($targetMissed) {
    exit 1
}
exit 0
