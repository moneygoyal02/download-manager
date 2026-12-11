<#
.SYNOPSIS
    Measures the built program: how long it takes to start, and what it uses while it does nothing.

.DESCRIPTION
    Start-up: the program is started several times (after one start that is not counted). Each time
    the script notes when the window appeared, and the program writes its own timings: engine ready,
    window created, page loaded, interface ready.

    Idle: the program is started once and left alone in three states, one after the other: window
    open, window minimised, window closed with the program still in the tray. For each state the
    script records the processor time used by the shell and by the system WebView's processes, their
    memory, threads and handles, and any socket that `netstat` shows for them.

    Network log: the program is started once more with the WebView's own network log switched on and
    left alone with its window open. The log lists every request the WebView itself tried to make.

    Other programs keep running while this measures. Processor time is counted per process, so it
    is not inflated by them, but the system's total load during each state is recorded as well.

    With -CompareWith, the start-up alone is measured, of two builds of the program in turns: the
    one in `target\release` and the one that is named. Numbers of two days cannot be laid side by
    side on a machine that is in use; two builds that take turns within a few minutes can. The
    order of the two changes with every round.

    The raw numbers are written as CSV and JSON files. The window opens and closes several times.
    No elevation is needed. With the defaults the whole run takes about 40 minutes.

    Every run of the program keeps to a folder of this script's own, below
    target\tmp\desktop-runs (see scripts\smoke-test.ps1): the settings are the defaults of a new
    data folder, whatever the user has set, and the application's folder of the user is not used.
    The first start, which is not counted, is the one that makes the profile of the WebView; the
    starts that are measured find it there, as every start after the first does on a user's
    machine. With -CompareWith each build has a folder of its own, since two builds cannot be
    expected to read each other's database; a build from before the argument that keeps a run to
    its folder cannot be compared this way, and is not started.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\measure.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -Starts 3 -IdleMinutes 1 -NetworkLogMinutes 1 -OutputFolder target\tmp\measure-trial

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -CompareWith target\tmp\keep\dlm-desktop-without-the-engine.exe -OutputFolder target\tmp\measure-compared
#>
[CmdletBinding()]
param(
    [int]$Starts = 10,
    [double]$IdleMinutes = 10,
    [double]$NetworkLogMinutes = 5,
    # How long the program is left alone after it has started, before the idle states are measured.
    [int]$SettleSeconds = 60,
    # Where the raw numbers are written. Defaults to the Phase 3 report's data folder.
    [string]$OutputFolder,
    # Another build of the program. With it only the start-up is measured, of both builds in turns.
    [string]$CompareWith
)

. (Join-Path $PSScriptRoot "common.ps1")

if (-not $OutputFolder) {
    $OutputFolder = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-3"
}
$null = New-Item -ItemType Directory -Force -Path $OutputFolder
$OutputFolder = (Resolve-Path -LiteralPath $OutputFolder).Path
$scratch = Join-Path (Get-RepositoryRoot) "target\tmp\measure"
$null = New-Item -ItemType Directory -Force -Path $scratch

$argumentsVariable = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"
if ([Environment]::GetEnvironmentVariable($argumentsVariable)) {
    throw "$argumentsVariable is set. The WebView would not be the one the program starts on its own. Clear it first."
}
Assert-ProgramNotRunning
# What the application's folder of the user looks like before anything is started.
$ownBefore = Get-OwnFolderState
$folders = New-RunFolders -Name "measure"

$megabyte = 1024 * 1024
$sampleEverySeconds = 30

function Write-Table {
    param([Parameter(Mandatory)][object[]]$Rows, [Parameter(Mandatory)][string]$Path)
    # What is written here is kept with a report: the folder of the user is not written out.
    $Rows | ConvertTo-Csv -NoTypeInformation | Hide-UserFolder | Set-Content -LiteralPath $Path -Encoding ASCII
}

function Write-Json {
    param([Parameter(Mandatory)]$Value, [Parameter(Mandatory)][string]$Path)
    $Value | ConvertTo-Json -Depth 8 | Hide-UserFolder | Set-Content -LiteralPath $Path -Encoding ASCII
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

# The sum of one column over some rows. No rows give zero.
function Get-Total {
    param([object[]]$Rows, [Parameter(Mandatory)][string]$Column)
    $total = 0.0
    foreach ($row in $Rows) {
        if ($null -ne $row.$Column) {
            $total += [double]$row.$Column
        }
    }
    return $total
}

function Get-Summary {
    param([double[]]$Values)
    $measured = $Values | Measure-Object -Minimum -Maximum -Average
    return [pscustomobject]@{
        count  = $measured.Count
        min    = [Math]::Round($measured.Minimum, 1)
        median = [Math]::Round((Get-Median $Values), 1)
        mean   = [Math]::Round($measured.Average, 1)
        max    = [Math]::Round($measured.Maximum, 1)
    }
}

# The system's processor counters. Two readings give the load in between.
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

# One reading of every process of the program: the shell and the WebView's processes below it.
function Get-TreeReading {
    param([Parameter(Mandatory)][int]$RootId)
    $tree = @(Get-ProcessTree -RootId $RootId)
    if ($tree.Count -eq 0) {
        return @()
    }
    $filter = (@($tree | ForEach-Object { "IDProcess=$($_.ProcessId)" })) -join " OR "
    $privateWorkingSet = @{}
    foreach ($row in @(Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter $filter)) {
        $privateWorkingSet[[int]$row.IDProcess] = [double]$row.WorkingSetPrivate
    }
    return @($tree | ForEach-Object {
            $id = [int]$_.ProcessId
            $private = $null
            if ($privateWorkingSet.ContainsKey($id)) {
                $private = [Math]::Round($privateWorkingSet[$id] / $megabyte, 2)
            }
            [pscustomobject]@{
                Key               = "$id@$($_.CreationDate.Ticks)"
                ProcessId         = $id
                Kind              = Get-ProcessKind -Process $_
                # Kernel and user time are counted in units of 100 nanoseconds.
                CpuSeconds        = [Math]::Round(([double]$_.KernelModeTime + [double]$_.UserModeTime) / 1e7, 4)
                PrivateWorkingSet = $private
                PrivateBytes      = [Math]::Round([double]$_.PrivatePageCount / $megabyte, 2)
                WorkingSet        = [Math]::Round([double]$_.WorkingSetSize / $megabyte, 2)
                Threads           = [int]$_.ThreadCount
                Handles           = [int]$_.HandleCount
            }
        })
}

# The program's processes by id, each with what it is. Found more cheaply than a full reading.
function Get-ProgramProcessKinds {
    param([Parameter(Mandatory)][int]$RootId)
    $kinds = @{ $RootId = "shell" }
    foreach ($process in @(Get-WebViewProcesses)) {
        $kinds[[int]$process.ProcessId] = Get-ProcessKind -Process $process
    }
    return $kinds
}

# Leaves the program alone for a while and records what it used.
function Measure-Idle {
    param(
        [Parameter(Mandatory)][string]$State,
        [Parameter(Mandatory)][int]$RootId,
        [Parameter(Mandatory)][double]$Minutes,
        [Parameter(Mandatory)]$Samples
    )
    Write-Host "measuring '$State' for $Minutes min ..."
    $duration = [TimeSpan]::FromMinutes($Minutes)
    $first = @{}
    $last = @{}
    $present = @{}
    $sockets = @{}
    $netstatCalls = 0
    $readings = 0
    $processorBefore = Get-ProcessorReading
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $nextReading = 0.0
    $nextKinds = 0.0
    $kinds = Get-ProgramProcessKinds -RootId $RootId
    $finished = $false
    while (-not $finished) {
        $elapsed = $watch.Elapsed.TotalSeconds
        $finished = $watch.Elapsed -ge $duration
        if ($elapsed -ge $nextReading -or $finished) {
            foreach ($process in @(Get-TreeReading -RootId $RootId)) {
                if (-not $first.ContainsKey($process.Key)) {
                    $first[$process.Key] = $process
                    # A process that was not there at the start did all its work during this state.
                    $present[$process.Key] = ($readings -eq 0)
                }
                $last[$process.Key] = $process
                $Samples.Add([pscustomobject]@{
                        state                 = $State
                        seconds               = [Math]::Round($elapsed, 1)
                        process_id            = $process.ProcessId
                        kind                  = $process.Kind
                        cpu_seconds           = $process.CpuSeconds
                        private_working_set_mb = $process.PrivateWorkingSet
                        private_bytes_mb      = $process.PrivateBytes
                        working_set_mb        = $process.WorkingSet
                        threads               = $process.Threads
                        handles               = $process.Handles
                    })
            }
            $readings += 1
            $nextReading += $sampleEverySeconds
        }
        if ($finished) {
            break
        }
        if ($elapsed -ge $nextKinds) {
            $kinds = Get-ProgramProcessKinds -RootId $RootId
            $nextKinds += 5
        }
        $listed = @{}
        foreach ($line in @(netstat -ano)) {
            if ($line -match '^\s*(TCP|UDP)\s+(\S+)\s+(\S+)\s+(?:([A-Z_]+)\s+)?(\d+)\s*$' -and $kinds.ContainsKey([int]$Matches[5])) {
                # The local address is left out: it says nothing about where the connection goes.
                $socket = "$($kinds[[int]$Matches[5]]): $($Matches[1]) to $($Matches[3]) $($Matches[4])".Trim()
                $listed[$socket] = 1 + [int]$listed[$socket]
            }
        }
        # Several connections can go to the same place, so readings and connections are counted apart.
        foreach ($socket in $listed.Keys) {
            if (-not $sockets.ContainsKey($socket)) {
                $sockets[$socket] = [pscustomobject]@{ Readings = 0; MostAtOnce = 0 }
            }
            $sockets[$socket].Readings += 1
            $sockets[$socket].MostAtOnce = [Math]::Max($sockets[$socket].MostAtOnce, $listed[$socket])
        }
        $netstatCalls += 1
        Start-Sleep -Milliseconds 400
    }
    $seconds = $watch.Elapsed.TotalSeconds
    $processorAfter = Get-ProcessorReading

    $shellCpu = 0.0
    $webviewCpu = 0.0
    foreach ($key in $last.Keys) {
        $used = $last[$key].CpuSeconds
        if ($present[$key]) {
            $used -= $first[$key].CpuSeconds
        }
        if ($last[$key].Kind -eq "shell") {
            $shellCpu += $used
        } else {
            $webviewCpu += $used
        }
    }

    # Memory, threads and handles: the middle value of the readings, per group.
    $byReading = @($Samples | Where-Object { $_.state -eq $State } | Group-Object seconds)
    $shellMemory = @()
    $webviewMemory = @()
    $shellPrivateBytes = @()
    $webviewPrivateBytes = @()
    $processCounts = @()
    $threads = @()
    $handles = @()
    foreach ($reading in $byReading) {
        $shell = @($reading.Group | Where-Object { $_.kind -eq "shell" })
        $webview = @($reading.Group | Where-Object { $_.kind -ne "shell" })
        $shellMemory += Get-Total -Rows $shell -Column "private_working_set_mb"
        $webviewMemory += Get-Total -Rows $webview -Column "private_working_set_mb"
        $shellPrivateBytes += Get-Total -Rows $shell -Column "private_bytes_mb"
        $webviewPrivateBytes += Get-Total -Rows $webview -Column "private_bytes_mb"
        $processCounts += $reading.Group.Count
        $threads += Get-Total -Rows $reading.Group -Column "threads"
        $handles += Get-Total -Rows $reading.Group -Column "handles"
    }

    return [pscustomobject]@{
        state                             = $State
        seconds                           = [Math]::Round($seconds, 1)
        readings                          = $readings
        shell_cpu_seconds                 = [Math]::Round($shellCpu, 3)
        webview_cpu_seconds               = [Math]::Round($webviewCpu, 3)
        # Processor time as a share of one processor core.
        shell_cpu_percent_of_one_core     = [Math]::Round(100 * $shellCpu / $seconds, 3)
        webview_cpu_percent_of_one_core   = [Math]::Round(100 * $webviewCpu / $seconds, 3)
        shell_private_working_set_mb      = [Math]::Round((Get-Median $shellMemory), 1)
        webview_private_working_set_mb    = [Math]::Round((Get-Median $webviewMemory), 1)
        shell_private_bytes_mb            = [Math]::Round((Get-Median $shellPrivateBytes), 1)
        webview_private_bytes_mb          = [Math]::Round((Get-Median $webviewPrivateBytes), 1)
        processes                         = Get-Median $processCounts
        processes_most                    = ($processCounts | Measure-Object -Maximum).Maximum
        threads                           = Get-Median $threads
        handles                           = Get-Median $handles
        netstat_readings                  = $netstatCalls
        sockets_seen                      = @($sockets.Keys | Sort-Object | ForEach-Object {
                "$_ (in $($sockets[$_].Readings) of $netstatCalls readings; at most $($sockets[$_].MostAtOnce) at once)"
            })
        system_processor_load_percent     = Get-ProcessorLoadPercent -Before $processorBefore -After $processorAfter
    }
}

function Wait-InterfaceReady {
    param([Parameter(Mandatory)]$Window)
    $ready = Wait-Until -TimeoutMilliseconds 20000 -IntervalMilliseconds 100 -Condition {
        Get-PageTexts -Window $Window | Where-Object { $_ -like "Engine: connected*" } | Select-Object -First 1
    }
    if (-not $ready) {
        throw "The interface did not connect to the engine."
    }
}

function Stop-ProgramAndWait {
    param($Program)
    $null = Request-ProgramQuit
    if (-not $Program.WaitForExit(15000)) {
        throw "The program did not quit."
    }
    if (-not (Wait-WebViewEnded)) {
        throw "The WebView's processes did not end."
    }
}

# Stops with a complaint unless a run that has just started keeps its database in the folder it
# was given: numbers of a run on other folders are not the numbers of this script.
function Assert-RunKeepsToItsFolder {
    param([Parameter(Mandatory)][string]$Folder)
    if (-not (Test-Path -LiteralPath (Join-Path $Folder "data\dlm.sqlite3"))) {
        Stop-ProgramQuietly
        throw "The program did not make its database in the folder of the run: $(Hide-UserFolder $Folder)"
    }
}

# What is said when the script is done: whether the application's folder of the user is as it
# was, and the folder of the runs removed. Returns the exit code of the script.
function Complete-Runs {
    $ownAfter = Get-OwnFolderState
    $null = Wait-WebViewEnded
    if ($ownAfter -ne $ownBefore) {
        Write-Host "FAIL  the application's folder of the user is not as it was before this run"
        Write-Host "        before: $ownBefore"
        Write-Host "        after:  $ownAfter"
        Write-Host "the folder of this run is kept: $(Hide-UserFolder $folders)"
        return 1
    }
    Write-Host "the application's folder of the user is as it was before this run"
    Remove-RunFolders
    return 0
}

# --- What is being measured, and on what -----------------------------------------------------------

$programPath = Get-ProgramPath
$programFile = Get-Item -LiteralPath $programPath
$system = Get-CimInstance -ClassName Win32_OperatingSystem
$processor = Get-CimInstance -ClassName Win32_Processor | Select-Object -First 1
$battery = Get-CimInstance -ClassName Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
$power = "no battery (mains)"
if ($null -ne $battery) {
    # 2 means the battery is not discharging: the machine is on mains power.
    if ($battery.BatteryStatus -eq 2 -or $battery.BatteryStatus -ge 6) {
        $power = "mains"
    } else {
        $power = "battery"
    }
}
$commit = (& git -C (Get-RepositoryRoot) rev-parse --short HEAD 2>$null)
$uncommitted = @(& git -C (Get-RepositoryRoot) status --porcelain 2>$null).Count

$environment = [ordered]@{
    measured_at_local            = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss zzz")
    program                      = $programPath
    program_bytes                = $programFile.Length
    program_sha256               = (Get-FileHash -LiteralPath $programPath -Algorithm SHA256).Hash.ToLowerInvariant()
    program_built_local          = $programFile.LastWriteTime.ToString("yyyy-MM-dd HH:mm:ss")
    source_commit                = "$commit"
    source_files_not_committed   = $uncommitted
    operating_system             = "$($system.Caption) build $($system.BuildNumber)"
    processor                    = $processor.Name.Trim()
    logical_processors           = [int]$processor.NumberOfLogicalProcessors
    memory_gb                    = [Math]::Round($system.TotalVisibleMemorySize / 1MB, 1)
    power                        = $power
    webview_runtime              = $null
    starts                       = $Starts
    settle_seconds_before_idle   = $SettleSeconds
    idle_minutes_per_state       = $IdleMinutes
    network_log_minutes          = $NetworkLogMinutes
    run_folders                  = "a folder of this run's own below target/tmp/desktop-runs; the settings are the defaults of a new data folder"
    note                         = "Other programs were running on this machine while it was measured."
}

# --- The start-up of two builds, in turns -----------------------------------------------------------

if ($CompareWith) {
    $otherPath = (Resolve-Path -LiteralPath $CompareWith).Path
    $otherFile = Get-Item -LiteralPath $otherPath
    # Said before anything is started: a build from before `--folders` would pass the argument
    # over and run on the folders of the user. Start-Program refuses it as well.
    if (-not (Test-ProgramKnowsFolders -Path $otherPath)) {
        Remove-RunFolders
        throw "The other build was made before the argument that keeps a run to a folder of its own (--folders). Started by this script it would run on the folders of the user, so it is not started, and cannot be compared this way."
    }
    $builds = [ordered]@{
        "as built"        = $programPath
        "the other build" = $otherPath
    }
    # Each build keeps to a folder of its own inside the folder of this run.
    $below = @{ "as built" = "as-built"; "the other build" = "the-other-build" }
    $environment.other_build = $otherPath
    $environment.other_build_bytes = $otherFile.Length
    $environment.other_build_sha256 = (Get-FileHash -LiteralPath $otherPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $environment.other_build_built_local = $otherFile.LastWriteTime.ToString("yyyy-MM-dd HH:mm:ss")

    Write-Host "start-up of two builds in turns: $Starts starts of each after one of each that is not counted ..."
    $comparedRows = New-Object System.Collections.Generic.List[object]
    for ($run = 0; $run -le $Starts; $run++) {
        $order = @($builds.Keys)
        if ($run % 2 -eq 1) {
            [array]::Reverse($order)
        }
        foreach ($build in $order) {
            $path = $builds[$build]
            $reportPath = Join-Path $scratch "timing-compared.json"
            Remove-Item -LiteralPath $reportPath -ErrorAction SilentlyContinue
            $launched = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
            $watch = [Diagnostics.Stopwatch]::StartNew()
            $program = Start-Program -Path $path -Below $below[$build] -Arguments @("--timing-report", $reportPath)
            $window = Wait-MainWindow -ProcessId $program.Id
            $windowSeen = $watch.ElapsedMilliseconds
            if ($null -eq $window) {
                throw "The window of '$build' did not appear."
            }
            Assert-RunKeepsToItsFolder -Folder (Join-Path $folders $below[$build])
            $written = Wait-Until -TimeoutMilliseconds 20000 -IntervalMilliseconds 25 -Condition { Test-Path -LiteralPath $reportPath }
            if (-not $written) {
                throw "'$build' did not write its timings."
            }
            # The file is written in one go, but give the write a moment to finish.
            Start-Sleep -Milliseconds 100
            $timing = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
            if ($null -eq $environment.webview_runtime) {
                $browser = @(Get-WebViewProcesses) | Select-Object -First 1
                if ($null -ne $browser -and $browser.ExecutablePath -match '\\(\d+\.\d+\.\d+\.\d+)\\') {
                    $environment.webview_runtime = "WebView2 $($Matches[1])"
                }
            }
            # Each build is asked to quit by itself.
            $request = Start-Program -Path $path -Below $below[$build] -Arguments @("--quit")
            if (-not $request.WaitForExit(10000)) {
                throw "The quit request to '$build' did not finish."
            }
            if (-not $program.WaitForExit(15000)) {
                throw "'$build' did not quit."
            }
            if (-not (Wait-WebViewEnded)) {
                throw "The WebView's processes of '$build' did not end."
            }
            if ($run -gt 0) {
                $comparedRows.Add([pscustomobject]@{
                        build                      = $build
                        run                        = $run
                        launch_to_process_start_ms = [long]$timing.process_started_unix_ms - $launched
                        engine_ready_ms            = [Math]::Round([double]$timing.milliseconds.engine_ready, 1)
                        window_created_ms          = [Math]::Round([double]$timing.milliseconds.window_created, 1)
                        page_loaded_ms             = [Math]::Round([double]$timing.milliseconds.page_loaded, 1)
                        interface_ready_ms         = [Math]::Round([double]$timing.milliseconds.interface_ready, 1)
                        window_seen_by_script_ms   = $windowSeen
                    })
            }
            Start-Sleep -Seconds 1
        }
    }
    Write-Table -Rows $comparedRows.ToArray() -Path (Join-Path $OutputFolder "startup-compared.csv")
    $compared = [ordered]@{}
    foreach ($build in $builds.Keys) {
        $of = @($comparedRows | Where-Object { $_.build -eq $build })
        $columns = [ordered]@{}
        foreach ($column in @("launch_to_process_start_ms", "engine_ready_ms", "window_created_ms", "page_loaded_ms", "interface_ready_ms", "window_seen_by_script_ms")) {
            $columns[$column] = Get-Summary -Values @($of | ForEach-Object { [double]$_.$column })
        }
        $compared[$build] = $columns
        Write-Host ("  {0,-16} engine ready after {1,6:N1} ms, interface ready after {2,7:N1} ms (the middle one of {3} starts; {4:N1} to {5:N1})" -f `
            $build, $columns.engine_ready_ms.median, $columns.interface_ready_ms.median, $of.Count, `
            $columns.interface_ready_ms.min, $columns.interface_ready_ms.max)
    }
    Write-Json -Value ([ordered]@{ environment = $environment; startup = $compared }) -Path (Join-Path $OutputFolder "startup-compared.json")
    Write-Host "written to $($OutputFolder | Hide-UserFolder)"
    exit (Complete-Runs)
}

# --- Start-up ---------------------------------------------------------------------------------------

Write-Host "start-up: $Starts starts after one that is not counted ..."
$startRows = New-Object System.Collections.Generic.List[object]
for ($run = 0; $run -le $Starts; $run++) {
    $reportPath = Join-Path $scratch "timing-$run.json"
    Remove-Item -LiteralPath $reportPath -ErrorAction SilentlyContinue
    $launched = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $program = Start-Program -Arguments @("--timing-report", $reportPath)
    $window = Wait-MainWindow -ProcessId $program.Id
    $windowSeen = $watch.ElapsedMilliseconds
    if ($null -eq $window) {
        throw "The window did not appear."
    }
    Assert-RunKeepsToItsFolder -Folder $folders
    $written = Wait-Until -TimeoutMilliseconds 20000 -IntervalMilliseconds 25 -Condition { Test-Path -LiteralPath $reportPath }
    if (-not $written) {
        throw "The program did not write its timings."
    }
    # The file is written in one go, but give the write a moment to finish.
    Start-Sleep -Milliseconds 100
    $timing = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
    if ($null -eq $environment.webview_runtime) {
        $browser = @(Get-WebViewProcesses) | Select-Object -First 1
        if ($null -ne $browser -and $browser.ExecutablePath -match '\\(\d+\.\d+\.\d+\.\d+)\\') {
            $environment.webview_runtime = "WebView2 $($Matches[1])"
        }
    }
    Stop-ProgramAndWait -Program $program
    if ($run -eq 0) {
        continue
    }
    $startRows.Add([pscustomobject]@{
            run                          = $run
            # From the script asking for the program until the program's own code began to run.
            launch_to_process_start_ms   = [long]$timing.process_started_unix_ms - $launched
            # From the program's own start, by its own clock.
            engine_ready_ms              = [Math]::Round([double]$timing.milliseconds.engine_ready, 1)
            window_created_ms            = [Math]::Round([double]$timing.milliseconds.window_created, 1)
            page_loaded_ms               = [Math]::Round([double]$timing.milliseconds.page_loaded, 1)
            interface_ready_ms           = [Math]::Round([double]$timing.milliseconds.interface_ready, 1)
            # From the script asking for the program until it found the window, looking every 50 ms.
            window_seen_by_script_ms     = $windowSeen
        })
    Start-Sleep -Seconds 1
}
Write-Table -Rows $startRows.ToArray() -Path (Join-Path $OutputFolder "startup.csv")
$startSummary = [ordered]@{}
foreach ($column in @("launch_to_process_start_ms", "engine_ready_ms", "window_created_ms", "page_loaded_ms", "interface_ready_ms", "window_seen_by_script_ms")) {
    $startSummary[$column] = Get-Summary -Values @($startRows | ForEach-Object { [double]$_.$column })
}

# --- Idle -------------------------------------------------------------------------------------------

$samples = New-Object System.Collections.Generic.List[object]
$idle = New-Object System.Collections.Generic.List[object]
$program = Start-Program
try {
    $window = Wait-MainWindow -ProcessId $program.Id
    if ($null -eq $window) {
        throw "The window did not appear."
    }
    Wait-InterfaceReady -Window $window
    Write-Host "letting the program settle for $SettleSeconds s ..."
    Start-Sleep -Seconds $SettleSeconds
    $idle.Add((Measure-Idle -State "window open" -RootId $program.Id -Minutes $IdleMinutes -Samples $samples))

    Set-WindowMinimized -Window $window
    Start-Sleep -Seconds 15
    $idle.Add((Measure-Idle -State "window minimised" -RootId $program.Id -Minutes $IdleMinutes -Samples $samples))

    Close-Window -Window $window
    if (-not (Wait-WebViewEnded)) {
        throw "The WebView's processes did not end when the window was closed."
    }
    if (@(Get-RunningPrograms).Count -ne 1) {
        throw "The program did not stay in the tray, as it does with the settings of a new data folder."
    }
    Start-Sleep -Seconds 15
    $idle.Add((Measure-Idle -State "closed to tray" -RootId $program.Id -Minutes $IdleMinutes -Samples $samples))
} finally {
    Stop-ProgramQuietly
    $null = Wait-WebViewEnded
}
Write-Table -Rows $samples.ToArray() -Path (Join-Path $OutputFolder "idle-samples.csv")

# --- The WebView's own network log ------------------------------------------------------------------

$network = $null
if ($NetworkLogMinutes -gt 0) {
    Write-Host "window open with the WebView's network log, $NetworkLogMinutes min ..."
    $networkLogPath = Join-Path $scratch "network-log.json"
    Remove-Item -LiteralPath $networkLogPath -ErrorAction SilentlyContinue
    [Environment]::SetEnvironmentVariable($argumentsVariable, "--log-net-log=`"$networkLogPath`"")
    try {
        $program = Start-Program
    } finally {
        [Environment]::SetEnvironmentVariable($argumentsVariable, $null)
    }
    try {
        $window = Wait-MainWindow -ProcessId $program.Id
        if ($null -eq $window) {
            throw "The window did not appear."
        }
        Wait-InterfaceReady -Window $window
        Start-Sleep -Seconds ([int]($NetworkLogMinutes * 60))
        Stop-ProgramAndWait -Program $program
    } finally {
        Stop-ProgramQuietly
        $null = Wait-WebViewEnded
    }
    $log = Read-NetworkLog -Path $networkLogPath
    $requests = @($log.Requests | ForEach-Object {
            # What follows the question mark can identify this machine, so it is not kept.
            $address, $query = $_.Url -split "\?", 2
            [pscustomobject]@{ address = $address; had_query = [bool]$query; outcome = $_.Error }
        })
    $network = [ordered]@{
        minutes                 = $NetworkLogMinutes
        events                  = $log.Events
        unreadable_events       = $log.Unreadable
        names_looked_up         = @($log.Lookups)
        connections_attempted   = @($log.ConnectionAttempts)
        sends                   = @($log.Sends)
        requests                = @($requests | Group-Object address, outcome | ForEach-Object {
                [pscustomobject]@{ times = $_.Count; address = $_.Group[0].address; outcome = $_.Group[0].outcome }
            })
        requests_not_failed     = @($requests | Where-Object { -not $_.outcome }).Count
    }
}

# --- Results ----------------------------------------------------------------------------------------

$summary = [ordered]@{
    environment = $environment
    startup     = $startSummary
    idle        = $idle.ToArray()
    network_log = $network
}
Write-Json -Value $summary -Path (Join-Path $OutputFolder "measurements.json")

Write-Host ""
Write-Host "start-up, milliseconds ($Starts starts)"
Write-Host ("  {0,-28} {1,8} {2,8} {3,8} {4,8}" -f "", "min", "median", "mean", "max")
foreach ($column in $startSummary.Keys) {
    $row = $startSummary[$column]
    Write-Host ("  {0,-28} {1,8} {2,8} {3,8} {4,8}" -f ($column -replace "_ms$", ""), $row.min, $row.median, $row.mean, $row.max)
}
Write-Host ""
Write-Host "idle ($IdleMinutes min per state)"
Write-Host ("  {0,-18} {1,12} {2,12} {3,12} {4,12} {5,6} {6,8} {7,8} {8,8}" -f "state", "shell cpu %", "webview cpu %", "shell MB", "webview MB", "procs", "threads", "handles", "system %")
foreach ($row in $idle) {
    Write-Host ("  {0,-18} {1,12} {2,12} {3,12} {4,12} {5,6} {6,8} {7,8} {8,8}" -f $row.state, $row.shell_cpu_percent_of_one_core, $row.webview_cpu_percent_of_one_core, $row.shell_private_working_set_mb, $row.webview_private_working_set_mb, $row.processes, $row.threads, $row.handles, $row.system_processor_load_percent)
    foreach ($socket in $row.sockets_seen) {
        Write-Host "      socket: $socket"
    }
}
Write-Host "  (cpu: share of one processor core; MB: private working set, middle value of the readings)"
if ($null -ne $network) {
    Write-Host ""
    Write-Host "the WebView's own network log, window open for $NetworkLogMinutes min"
    Write-Host "  names looked up: $($network.names_looked_up.Count); connections attempted: $($network.connections_attempted.Count); sends: $($network.sends.Count); requests not failed: $($network.requests_not_failed)"
    foreach ($request in $network.requests) {
        Write-Host "  $($request.times) x $($request.outcome)  $($request.address)"
    }
}
Write-Host ""
Write-Host "written: $(Join-Path $OutputFolder 'measurements.json' | Hide-UserFolder)"
Write-Host "written: $(Join-Path $OutputFolder 'startup.csv' | Hide-UserFolder)"
Write-Host "written: $(Join-Path $OutputFolder 'idle-samples.csv' | Hide-UserFolder)"
exit (Complete-Runs)
