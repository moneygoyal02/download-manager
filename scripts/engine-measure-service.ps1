<#
.SYNOPSIS
    Measures the download service of the desktop program, run on a data folder by
    `dlm-engine serve` and told what to do in the engine's protocol: a thousand small files in
    each mode, a history of a hundred thousand downloads, what the service costs beside the
    engine, and a start after a run that was ended by force.

.DESCRIPTION
    The measurements of docs/phase-5a-plan.md, section 9, that are made through the service.
    Every run starts the test server in a process of its own, so that what the server costs is
    not counted as the service's, and starts `dlm-engine serve`, the release build without any
    option of a measurement, on a data folder below `target\tmp`. The script speaks to it as any
    client does: one request a line on its standard input, answers and events on its standard
    output. Everything stays on the loopback interface, over plain HTTP: `serve` cannot be told
    to trust the authority of the test server, and gets no option for it (docs/roadmap.md, D76).
    What the engine's memory comes to over TLS is measured with the harness itself
    (scripts\engine-measure-records.ps1, the scenarios `held-tls-8-4t` and `three-tls-4t`).

    The scenarios:

      s5        S5: a thousand files of 1 MiB, added in one request, once in each mode. The time
                from the adding to the last completion, by the moments the service itself puts
                on record; the processor time, the peak memory and the threads of the service;
                how many downloads were at work at once, by the events of the service, against
                the ceiling of the mode, and how many connections the server saw at once; what
                the database grew by, and what the service wrote beside the files
      cost      one download of 512 MiB at full speed, three ways in turns: by the harness
                itself with a data folder (`download`); through the service with a client that
                follows the downloads; and through the service with a client that follows their
                progress as well. Processor time for each GiB and peak memory, of the whole
                process from its start to its end
      three     three downloads of 128 MiB at once, at full speed: taken up together by the
                harness (`resume --all`), and added together through the service. The peak
                memory of each, like with like: what the service adds to the engine
      history   S12, the engine's side. A test of the crate `storage` puts a history of a hundred
                thousand downloads at rest on record, with what happened to each, times a start,
                the cut of the history, a snapshot and every list at the level of the crate, and
                leaves the database for the service. A test of `service-host` reads the same
                lists from a copy of it through the client the desktop program uses, inside one
                process. Then `dlm-engine serve` is started on it and asked through its pipe:
                the first start, which cuts the history and makes a snapshot; a window of 500
                rows at the start, in the middle and at the end of every list, by each sort key,
                in both directions, for each group of states; a text in the name or the
                address; the memory of the service with that history; a start after an end in
                order, and one after a forced end, where the whole database is checked first.
                The three levels are laid side by side: what the pipe and its reader add to a
                list is not the engine's
      restart   a start after a run that was ended by force while downloads were at work: from
                the start of the program to the first request for the bytes of a download that
                was at work, by the clock of the server, with 4 and with 400 unfinished
                downloads on record. Of the 400, three are at work, 39 are paused with a part of
                their file, and the others wait for a place. The server sends 256 KiB a second
                in all, so that nothing completes meanwhile

    Scenarios whose runs are compared take turns, and the turn changes direction with every
    round. Every file a run completes is compared with the SHA-256 the server generated, and
    everything is deleted before the next run. The results go to `docs\reports\data\phase-5a`.
    Other programs keep running while this measures; the system's processor load during each
    run is recorded with it.

    A time that a row calls the service's own is the difference of two moments on record, in
    whole milliseconds. A time of a request is taken by this script, from the writing of the
    line to the arrival of the whole answer; the answer is not read as JSON inside that time.
    The start of a program is the moment Windows records for it, which like the clock of the
    server is the system's clock.

    A run that fails does not take the others with it: their rows are written, the failure is
    named at the end, and the script ends with exit code 1.

    Nothing is installed and no elevation is needed. With the defaults the script writes about
    10 GiB in all, never has more than 2 GiB on the disk at once, and takes about a quarter of
    an hour.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure-service.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-measure-service.ps1 -Scenarios s5,restart -Runs 1 -Scale 0.05 -OutputFolder target\tmp\service-trial
#>
[CmdletBinding()]
param(
    # Which scenarios to run, separated by commas. Without this, all of them.
    [string[]]$Scenarios,
    # How often each scenario runs. Zero for the numbers of the plan.
    [int]$Runs = 0,
    # The modes the scenario `s5` runs in, separated by commas. Without this, all three. For one
    # mode that is to be measured again: into a folder of its own, since the rows of a scenario
    # that is measured replace those the output folder holds of it.
    [string[]]$Modes,
    # A factor on the sizes and the counts, for a trial of the script. One for those of the plan.
    [double]$Scale = 1.0,
    # Free space that must remain on the drive after the largest scenario has been written.
    [long]$ReserveGibibytes = 30,
    [string]$OutputFolder,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

# Numbers are written the same way whatever the language of the machine.
[System.Threading.Thread]::CurrentThread.CurrentCulture = [System.Globalization.CultureInfo]::InvariantCulture

$mebibyte = 1024 * 1024
$gibibyte = 1024 * $mebibyte

# How often each scenario runs, where nothing else is said.
$catalogue = [ordered]@{
    "s5"      = @{ Runs = 1 }
    "cost"    = @{ Runs = 3 }
    "three"   = @{ Runs = 2 }
    "history" = @{ Runs = 1 }
    "restart" = @{ Runs = 3 }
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

# The modes, and how many downloads each has at work at once (docs/roadmap.md, D51).
$ceilings = [ordered]@{ "economy" = 1; "balanced" = 3; "performance" = 5 }
if (-not $Modes) {
    $Modes = @($ceilings.Keys)
}
$Modes = @($Modes | ForEach-Object { $_ -split "," } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($mode in $Modes) {
    if (-not $ceilings.Contains($mode)) {
        throw "'$mode' is not a mode. The modes are: $(@($ceilings.Keys) -join ', ')."
    }
}
# The states in which a download holds a place.
$atWorkStates = @("connecting", "downloading", "waiting_retry", "verifying", "processing")
# How long the engine lets pass between two checkpoints of a download, in the product, and a
# little more: after this a download that was at work all the while has bytes on record.
$untilACheckpointSeconds = 12

function Get-ScenarioRuns {
    param([Parameter(Mandatory)][string]$Scenario)
    if ($Runs -gt 0) {
        return $Runs
    }
    return [int]$catalogue[$Scenario].Runs
}

# A size of the plan in bytes, with the factor of a trial applied: whole mebibytes, 16 at least.
function Get-ScaledBytes {
    param([Parameter(Mandatory)][long]$Mebibytes)
    return [long]([Math]::Max(16, [Math]::Round($Mebibytes * $Scale))) * $mebibyte
}

# A count of the plan with the factor of a trial applied, and no fewer than `Least`.
function Get-ScaledCount {
    param([Parameter(Mandatory)][int]$Count, [Parameter(Mandatory)][int]$Least)
    return [int][Math]::Max($Least, [Math]::Round($Count * $Scale))
}

if (-not $OutputFolder) {
    $OutputFolder = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-5a"
}
$null = New-Item -ItemType Directory -Force -Path $OutputFolder
$OutputFolder = (Resolve-Path -LiteralPath $OutputFolder).Path
$scratch = New-ScratchFolder -Name "engine-measure-service"

# --- Before anything is written --------------------------------------------------------------------

$largest = [long]0
if ($Scenarios -contains "s5") {
    $largest = [Math]::Max($largest, [long](Get-ScaledCount 1000 20) * $mebibyte)
}
if ($Scenarios -contains "cost") {
    $largest = [Math]::Max($largest, (Get-ScaledBytes 512))
}
if ($Scenarios -contains "three") {
    $largest = [Math]::Max($largest, 3 * (Get-ScaledBytes 128))
}
if ($Scenarios -contains "history") {
    $largest = [Math]::Max($largest, [long]512 * $mebibyte)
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

# A moment of the system's clock in microseconds since 1970, as the test server writes its own.
function ConvertTo-UnixMicroseconds {
    param([Parameter(Mandatory)][DateTime]$Time)
    return [long][Math]::Floor(($Time.ToUniversalTime().Ticks - 621355968000000000) / 10)
}

# The size of a file, or nothing where it is not there.
function Get-FileBytes {
    param([Parameter(Mandatory)][string]$Path)
    if (Test-Path -LiteralPath $Path) {
        return (Get-Item -LiteralPath $Path).Length
    }
    return [long]0
}

# The sizes of the files of a folder together, or nothing where it is not there.
function Get-FolderBytes {
    param([Parameter(Mandatory)][string]$Path)
    $total = [long]0
    if (Test-Path -LiteralPath $Path) {
        foreach ($file in @(Get-ChildItem -LiteralPath $Path -File)) {
            $total += $file.Length
        }
    }
    return $total
}

# --- The programs ----------------------------------------------------------------------------------

$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild
$kind = (Invoke-Harness -Path $programs.Harness -Arguments @("--version")).Output.Trim()
if ($kind -match "measurement") {
    throw "target\release\dlm-engine.exe is a build for measurements: $kind. The service is measured as the plain build has it."
}

# --- Speaking to the service -----------------------------------------------------------------------

# A request as the line it is sent as: JSON in which every character that is not printable ASCII
# is written as its escape, so that the bytes are the same in every code page.
function ConvertTo-RequestLine {
    param([Parameter(Mandatory)]$Request)
    $json = $Request | ConvertTo-Json -Compress -Depth 8
    return [regex]::Replace($json, '[^\x20-\x7E]', { param($found) '\u{0:x4}' -f [int][char]$found.Value })
}

# Sends one request and returns its number. The answer is for whoever reads the lines.
function Send-ServiceRequest {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Method,
        $Params = $null
    )
    $Service.Asked += 1
    $request = [ordered]@{ v = 1; id = $Service.Asked; method = $Method }
    if ($null -ne $Params) {
        $request.params = $Params
    }
    Send-ServiceLine -Service $Service -Line (ConvertTo-RequestLine $request)
    return $Service.Asked
}

# The next line the service writes, as it came and not read as JSON. Nothing if none comes
# within the time, or if its output has ended; `Ended` says which.
function Read-RawServiceLine {
    param(
        [Parameter(Mandatory)]$Service,
        [int]$TimeoutMilliseconds = 30000
    )
    if ($Service.Ended) {
        return $null
    }
    if ($null -eq $Service.Pending) {
        $Service.Pending = $Service.Process.StandardOutput.ReadLineAsync()
    }
    if (-not $Service.Pending.Wait($TimeoutMilliseconds)) {
        return $null
    }
    $line = $Service.Pending.Result
    $Service.Pending = $null
    if ($null -eq $line) {
        $Service.Ended = $true
    }
    return $line
}

# Sends one request and takes the time until its whole answer has arrived. The answer is
# returned as the line it came as: reading it as JSON is no part of the time. For a service
# that says nothing without being asked, so that the next line is the answer.
function Measure-ServiceRequest {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Method,
        $Params = $null
    )
    if ($null -ne $Service.Pending) {
        throw "A reading of the service's output is under way: its next line may be no answer."
    }
    $Service.Asked += 1
    $id = $Service.Asked
    $request = [ordered]@{ v = 1; id = $id; method = $Method }
    if ($null -ne $Params) {
        $request.params = $Params
    }
    $line = (ConvertTo-RequestLine $request) + "`n"
    $toService = $Service.Process.StandardInput
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $toService.Write($line)
    $toService.Flush()
    $reading = $Service.Process.StandardOutput.ReadLineAsync()
    if (-not $reading.Wait(120000)) {
        throw "The service did not answer $Method within two minutes."
    }
    $clock.Stop()
    $answer = $reading.Result
    if ($null -eq $answer) {
        throw "The service ended before it answered ${Method}: $($Service.Errors.Result)"
    }
    if (-not $answer.StartsWith("{`"v`":1,`"id`":$id,`"ok`":true,")) {
        throw "The service did not take ${Method}: $($answer.Substring(0, [Math]::Min(300, $answer.Length)))"
    }
    return [pscustomobject]@{ Milliseconds = $clock.Elapsed.TotalMilliseconds; Line = $answer }
}

# Starts the service on a data folder and shakes hands. Returns it with the time from the start
# of the program to the answer of the handshake, by this script's clock.
function Start-MeasuredService {
    param([Parameter(Mandatory)][string]$DataDir)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $service = Start-EngineService -Path $programs.Harness -DataDir $DataDir
    $hello = Send-ServiceHello -Service $service
    $helloMilliseconds = $clock.Elapsed.TotalMilliseconds
    if (-not $hello.ok) {
        throw "The service refused the handshake: $($hello.error.code): $($hello.error.message)"
    }
    $service | Add-Member -NotePropertyName HelloMilliseconds -NotePropertyValue $helloMilliseconds
    $service | Add-Member -NotePropertyName ThreadsMost -NotePropertyValue 0
    return $service
}

# To the servers of the script, whatever this machine is set to; the mode that is asked for;
# and the topics the client follows.
function Set-ServiceForARun {
    param(
        [Parameter(Mandatory)]$Service,
        [string]$Mode = "",
        [string[]]$Topics = @()
    )
    $null = Get-ServiceResult -Service $Service -Method "settings.set" -Params @{ engine = @{ proxy = @{ kind = "none" } } }
    if ($Mode) {
        $null = Get-ServiceResult -Service $Service -Method "engine.set_mode" -Params @{ mode = $Mode }
    }
    if ($Topics.Count -gt 0) {
        $null = Get-ServiceResult -Service $Service -Method "events.subscribe" -Params @{ topics = @($Topics) }
    }
}

# Notes how many threads the service has at this moment, if they are more than were seen before.
function Watch-ServiceThreads {
    param([Parameter(Mandatory)]$Service)
    try {
        $Service.Process.Refresh()
        $Service.ThreadsMost = [Math]::Max($Service.ThreadsMost, $Service.Process.Threads.Count)
    } catch {
        # The process ended between two readings.
    }
}

# Ends the service in order and returns what Windows counted for the whole of its run.
function Complete-MeasuredService {
    param([Parameter(Mandatory)]$Service)
    Watch-ServiceThreads -Service $Service
    $ended = Stop-EngineService -Service $Service
    if ($ended.ExitCode -ne 0) {
        throw "dlm-engine serve ended with exit code $($ended.ExitCode): $($ended.Errors)"
    }
    $process = $Service.Process
    $counters = Get-ProcessCounters -Process $process
    return [pscustomobject]@{
        Counters       = $counters
        ProcessSeconds = ($process.ExitTime - $process.StartTime).TotalSeconds
        ThreadsMost    = $Service.ThreadsMost
    }
}

# How many downloads are in the states named, by the service's own count.
function Get-ServiceCount {
    param([Parameter(Mandatory)]$Service, [string[]]$States)
    $asked = @{ length = 0 }
    if ($States) {
        $asked.states = @($States)
    }
    return [long](Get-ServiceResult -Service $Service -Method "downloads.list" -Params $asked).matching
}

$readsAnUpdate = [regex]'"id":(\d+),"integrity".*?"state":"([a-z_]+)"'
$readsTheAdding = [regex]'"added_at":(\d+)'
$readsTheCompletion = [regex]'"completed_at":(\d+)'

# Reads what the service says until `Count` downloads are complete, and returns what its events
# showed on the way. Each event is read by its words and not as JSON, so that a client as slow
# as this one keeps up with the service: a client that falls far behind loses events
# (docs/api.md, section 1.7).
function Wait-ForCompletions {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][int]$Count,
        # The number of a request whose answer is still to come among the events, or zero.
        [long]$Answer = 0,
        [int]$QuietSeconds = 180
    )
    $atWork = New-Object 'System.Collections.Generic.HashSet[long]'
    $seen = [pscustomobject]@{
        Completed      = 0
        MostAtWork     = 0
        Events         = 0
        ProgressEvents = 0
        OutputBytes    = [long]0
        FirstAdded     = [long]::MaxValue
        LastCompleted  = [long]0
        AnswerLine     = $null
    }
    $quiet = [Diagnostics.Stopwatch]::StartNew()
    $watched = [Diagnostics.Stopwatch]::StartNew()
    while ($seen.Completed -lt $Count -or ($Answer -gt 0 -and $null -eq $seen.AnswerLine)) {
        $line = Read-RawServiceLine -Service $Service -TimeoutMilliseconds 250
        if ($watched.ElapsedMilliseconds -ge 200) {
            Watch-ServiceThreads -Service $Service
            $watched.Restart()
        }
        if ($null -eq $line) {
            if ($Service.Ended) {
                throw "The service ended with $($seen.Completed) of $Count downloads complete: $($Service.Errors.Result)"
            }
            if ($quiet.Elapsed.TotalSeconds -ge $QuietSeconds) {
                throw "The service said nothing for $QuietSeconds seconds, with $($seen.Completed) of $Count downloads complete."
            }
            continue
        }
        $quiet.Restart()
        $seen.OutputBytes += $line.Length + 1
        if ($line.StartsWith('{"v":1,"event":"download.updated"')) {
            $seen.Events += 1
            $found = $readsAnUpdate.Match($line)
            if (-not $found.Success) {
                throw "An event of the service could not be read: $($line.Substring(0, [Math]::Min(300, $line.Length)))"
            }
            $number = [long]$found.Groups[1].Value
            $state = $found.Groups[2].Value
            if ($atWorkStates -contains $state) {
                $null = $atWork.Add($number)
                if ($atWork.Count -gt $seen.MostAtWork) {
                    $seen.MostAtWork = $atWork.Count
                }
            } else {
                $null = $atWork.Remove($number)
                if ($state -eq "completed") {
                    $seen.Completed += 1
                    $moment = [long]$readsTheCompletion.Match($line).Groups[1].Value
                    if ($moment -gt $seen.LastCompleted) {
                        $seen.LastCompleted = $moment
                    }
                } elseif ($state -ne "queued") {
                    throw "Download $number is $state, and was to be completed: $($line.Substring(0, [Math]::Min(600, $line.Length)))"
                }
            }
        } elseif ($line.StartsWith('{"v":1,"event":"download.added"')) {
            $seen.Events += 1
            $moment = [long]$readsTheAdding.Match($line).Groups[1].Value
            if ($moment -lt $seen.FirstAdded) {
                $seen.FirstAdded = $moment
            }
        } elseif ($line.StartsWith('{"v":1,"event":"download.progress"')) {
            $seen.ProgressEvents += 1
        } elseif ($Answer -gt 0 -and $line.StartsWith("{`"v`":1,`"id`":$Answer,")) {
            if (-not $line.StartsWith("{`"v`":1,`"id`":$Answer,`"ok`":true,")) {
                throw "The service refused the request: $($line.Substring(0, [Math]::Min(600, $line.Length)))"
            }
            $seen.AnswerLine = $line
        }
    }
    return $seen
}

# Whether every file of a folder is the file the server generated, and how many there are.
function Test-Files {
    param([Parameter(Mandatory)][string]$Folder, [Parameter(Mandatory)]$Server, [Parameter(Mandatory)][int]$Count)
    $found = @(Get-ChildItem -LiteralPath $Folder -File)
    if ($found.Count -ne $Count) {
        Write-Host "  $($found.Count) files where $Count were to be"
        return $false
    }
    foreach ($file in $found) {
        if ($file.Length -ne [long]$Server.Info.size -or (Get-Sha256 $file.FullName) -ne $Server.Info.sha256) {
            Write-Host "  $($file.Name) is not the file the server generated"
            return $false
        }
    }
    return $true
}

# The address of a file of the test server, which serves its one file under every path.
function Get-ServerAddress {
    param([Parameter(Mandatory)]$Server, [Parameter(Mandatory)][string]$Name)
    return ($Server.Info.url -replace "/file\.bin$", "") + "/" + $Name
}

$failures = New-Object System.Collections.Generic.List[string]

# --- S5: a thousand small files, in each mode ------------------------------------------------------

$s5Rows = New-Object System.Collections.Generic.List[object]

function Invoke-S5Run {
    param([Parameter(Mandatory)][string]$Mode, [Parameter(Mandatory)][int]$Run)
    $ceiling = [int]$ceilings[$Mode]
    $count = Get-ScaledCount 1000 20
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$mebibyte", "--seed", "$(7000 + $Run)", "--threads", "8")
    $folder = Join-Path $scratch "s5-$Mode-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    $service = $null
    try {
        $loadBefore = Get-ProcessorReading
        $service = Start-MeasuredService -DataDir $data
        Set-ServiceForARun -Service $service -Mode $Mode -Topics @("downloads")
        $databaseFile = Join-Path $data "dlm.sqlite3"
        $databaseBefore = Get-FileBytes $databaseFile
        $urls = @(1..$count | ForEach-Object { Get-ServerAddress -Server $server -Name ("file-{0:D4}.bin" -f $_) })
        $asked = Send-ServiceRequest -Service $service -Method "downloads.add_batch" -Params @{ urls = $urls; options = @{ folder = $files } }
        $seen = Wait-ForCompletions -Service $service -Count $count -Answer $asked
        $added = [regex]::Matches($seen.AnswerLine, '"outcome":"added"').Count
        $onRecord = Get-ServiceCount -Service $service -States @("completed")
        if ($added -ne $count -or $onRecord -ne $count) {
            throw "$added of $count addresses were added, and $onRecord downloads are on record as complete."
        }
        $helloMilliseconds = $service.HelloMilliseconds
        $cost = Complete-MeasuredService -Service $service
        $service = $null
        $loadAfter = Get-ProcessorReading
        $summary = Stop-FaultServer $server
        $hashOk = Test-Files -Folder $files -Server $server -Count $count

        $seconds = ($seen.LastCompleted - $seen.FirstAdded) / 1000.0
        $fileBytes = [long]$count * $mebibyte
        $databaseAfter = Get-FileBytes $databaseFile
        $logBytes = Get-FileBytes (Join-Path $data "logs\dlm.log")
        $snapshotBytes = Get-FolderBytes (Join-Path $data "snapshots")
        $processor = $cost.Counters.UserSeconds + $cost.Counters.KernelSeconds
        # What the service wrote and what was no file of a download and no line to its client:
        # the database and its log, mostly, with the program's own log and the first snapshot.
        $beside = [long]$cost.Counters.BytesWritten - $fileBytes - $seen.OutputBytes
        $row = [pscustomobject]@{
            scenario                     = "s5"
            mode                         = $Mode
            run                          = $Run
            downloads                    = $count
            bytes_each                   = $mebibyte
            ceiling                      = $ceiling
            most_at_work                 = $seen.MostAtWork
            server_most_connections      = $summary.peak_connections
            seconds                      = [Math]::Round($seconds, 3)
            downloads_per_second         = [Math]::Round($count / $seconds, 1)
            mebibytes_per_second         = [Math]::Round(($fileBytes / $mebibyte) / $seconds, 1)
            cpu_user_seconds             = [Math]::Round($cost.Counters.UserSeconds, 3)
            cpu_kernel_seconds           = [Math]::Round($cost.Counters.KernelSeconds, 3)
            cpu_milliseconds_per_download = [Math]::Round(1000 * $processor / $count, 2)
            cpu_seconds_per_gib          = [Math]::Round($processor / ($fileBytes / $gibibyte), 3)
            peak_private_mib             = [Math]::Round($cost.Counters.PeakPrivateBytes / $mebibyte, 2)
            peak_working_set_mib         = [Math]::Round($cost.Counters.PeakWorkingSet / $mebibyte, 2)
            threads_most                 = $cost.ThreadsMost
            events                       = $seen.Events
            output_bytes                 = $seen.OutputBytes
            bytes_written                = $cost.Counters.BytesWritten
            written_beside_the_files     = $beside
            written_beside_per_download  = [Math]::Round($beside / $count, 0)
            database_bytes_before        = $databaseBefore
            database_bytes               = $databaseAfter
            database_growth_per_download = [Math]::Round(($databaseAfter - $databaseBefore) / $count, 0)
            log_bytes                    = $logBytes
            snapshot_bytes               = $snapshotBytes
            server_requests              = $summary.requests
            server_violations            = $summary.violations
            sha256_matches               = $hashOk
            hello_milliseconds           = [Math]::Round($helloMilliseconds, 1)
            system_load_percent          = Get-ProcessorLoadPercent $loadBefore $loadAfter
        }
        $s5Rows.Add($row)
        Write-Host ("s5 {0,-12} run {1}: {2} files in {3,7:N2} s ({4,6:N1} a second), at most {5} at work of {6}, {7,6:N2} ms of processor time each, peak private {8,6:N2} MiB, threads {9}, database +{10:N0} bytes each, written beside the files {11:N0} bytes each, hash {12}" -f `
            $Mode, $Run, $count, $row.seconds, $row.downloads_per_second, $row.most_at_work, $ceiling, $row.cpu_milliseconds_per_download, `
            $row.peak_private_mib, $row.threads_most, $row.database_growth_per_download, $row.written_beside_per_download, $hashOk)
    } finally {
        if ($null -ne $service) {
            Stop-EngineServiceByForce $service
        }
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- What the service costs beside the engine ------------------------------------------------------

$costRows = New-Object System.Collections.Generic.List[object]

# Runs the harness to its end and returns what it printed and what Windows counted for it.
function Invoke-MeasuredHarness {
    param([Parameter(Mandatory)][string[]]$Arguments)
    $harness = Start-CapturedProgram -Path $programs.Harness -Arguments $Arguments -CaptureErrors
    $output = $harness.StandardOutput.ReadToEndAsync()
    $errors = $harness.StandardError.ReadToEndAsync()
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
    $lines = @($output.Result -split "`r?`n" | Where-Object { $_.StartsWith("{") })
    return [pscustomobject]@{
        ExitCode       = $harness.ExitCode
        Finished       = @($lines | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { (Get-JsonField $_ "event") -eq "finished" })
        Errors         = $errors.Result
        Counters       = Get-ProcessCounters -Process $harness
        ProcessSeconds = ($harness.ExitTime - $harness.StartTime).TotalSeconds
        ThreadsMost    = $threadsMost
    }
}

function Add-CostRow {
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][System.Collections.Generic.List[object]]$Rows,
        [Parameter(Mandatory)][string]$Scenario,
        [Parameter(Mandatory)][string]$Way,
        [Parameter(Mandatory)][int]$Run,
        [Parameter(Mandatory)][int]$Downloads,
        [Parameter(Mandatory)][long]$BytesEach,
        [Parameter(Mandatory)][long]$Fetched,
        [Parameter(Mandatory)][double]$Seconds,
        [Parameter(Mandatory)]$Cost,
        [Parameter(Mandatory)]$Summary,
        [Parameter(Mandatory)][bool]$HashOk,
        [int]$ProgressEvents = 0,
        $LoadPercent = $null
    )
    $processor = $Cost.Counters.UserSeconds + $Cost.Counters.KernelSeconds
    $row = [pscustomobject]@{
        scenario                = $Scenario
        way                     = $Way
        run                     = $Run
        downloads               = $Downloads
        bytes_each              = $BytesEach
        fetched                 = $Fetched
        seconds                 = [Math]::Round($Seconds, 3)
        mebibytes_per_second    = [Math]::Round(($Fetched / $mebibyte) / $Seconds, 1)
        process_seconds         = [Math]::Round($Cost.ProcessSeconds, 3)
        cpu_user_seconds        = [Math]::Round($Cost.Counters.UserSeconds, 3)
        cpu_kernel_seconds      = [Math]::Round($Cost.Counters.KernelSeconds, 3)
        cpu_seconds_per_gib     = [Math]::Round($processor / ($Fetched / $gibibyte), 3)
        peak_private_mib        = [Math]::Round($Cost.Counters.PeakPrivateBytes / $mebibyte, 2)
        peak_working_set_mib    = [Math]::Round($Cost.Counters.PeakWorkingSet / $mebibyte, 2)
        threads_most            = $Cost.ThreadsMost
        bytes_written           = $Cost.Counters.BytesWritten
        written_over_fetched    = [Math]::Round($Cost.Counters.BytesWritten / $Fetched, 5)
        progress_events         = $ProgressEvents
        server_most_connections = $Summary.peak_connections
        server_violations       = $Summary.violations
        sha256_matches          = $HashOk
        system_load_percent     = $LoadPercent
    }
    $Rows.Add($row)
    Write-Host ("{0,-6} {1,-15} run {2}: {3,7:N1} MiB/s in {4,6:N2} s, {5,6:N3} CPU s/GiB, peak private {6,6:N2} MiB, working set {7,6:N2} MiB, threads {8}, connections at once {9}, progress events {10}, hash {11}" -f `
        $Scenario, $Way, $Run, $row.mebibytes_per_second, $row.seconds, $row.cpu_seconds_per_gib, $row.peak_private_mib, `
        $row.peak_working_set_mib, $row.threads_most, $row.server_most_connections, $ProgressEvents, $HashOk)
}

function Invoke-CostRun {
    param([Parameter(Mandatory)][string]$Way, [Parameter(Mandatory)][int]$Run)
    $bytes = Get-ScaledBytes 512
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$bytes", "--seed", "$(7100 + $Run)", "--threads", "8")
    $folder = Join-Path $scratch "cost-$Way-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    $service = $null
    try {
        $loadBefore = Get-ProcessorReading
        $progressEvents = 0
        if ($Way -eq "harness") {
            # The engine with its records and nothing around it: the Balanced mode, one thread
            # for the sockets, and to the server whatever this machine is set to.
            $cost = Invoke-MeasuredHarness -Arguments @(
                "download", $server.Info.url, "--dir", $files, "--data-dir", $data, "--events", "none", "--proxy", "none")
            if ($cost.ExitCode -ne 0 -or $cost.Finished.Count -ne 1) {
                throw "The harness ended with exit code $($cost.ExitCode): $($cost.Errors)"
            }
            $seconds = [double]$cost.Finished[0].elapsed_ms / 1000.0
        } else {
            $service = Start-MeasuredService -DataDir $data
            $topics = @("downloads")
            if ($Way -eq "serve-progress") {
                $topics += "progress"
            }
            Set-ServiceForARun -Service $service -Topics $topics
            $asked = Send-ServiceRequest -Service $service -Method "downloads.add" -Params @{
                url     = $server.Info.url
                options = @{ folder = $files }
            }
            $seen = Wait-ForCompletions -Service $service -Count 1 -Answer $asked
            $progressEvents = $seen.ProgressEvents
            $seconds = ($seen.LastCompleted - $seen.FirstAdded) / 1000.0
            $cost = Complete-MeasuredService -Service $service
            $service = $null
        }
        $loadAfter = Get-ProcessorReading
        $summary = Stop-FaultServer $server
        $hashOk = Test-Files -Folder $files -Server $server -Count 1
        Add-CostRow -Rows $costRows -Scenario "cost" -Way $Way -Run $Run -Downloads 1 -BytesEach $bytes -Fetched $bytes -Seconds $seconds `
            -Cost $cost -Summary $summary -HashOk $hashOk -ProgressEvents $progressEvents -LoadPercent (Get-ProcessorLoadPercent $loadBefore $loadAfter)
    } finally {
        if ($null -ne $service) {
            Stop-EngineServiceByForce $service
        }
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- Three downloads at once -----------------------------------------------------------------------

$threeRows = New-Object System.Collections.Generic.List[object]

function Invoke-ThreeRun {
    param([Parameter(Mandatory)][string]$Way, [Parameter(Mandatory)][int]$Run)
    $bytes = Get-ScaledBytes 128
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$bytes", "--seed", "$(7200 + $Run)", "--threads", "8")
    $folder = Join-Path $scratch "three-$Way-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    $service = $null
    try {
        $names = @("file-1.bin", "file-2.bin", "file-3.bin")
        $heldBefore = [long]0
        if ($Way -eq "harness") {
            # Three downloads are put on record and paused before they have fetched much.
            foreach ($name in $names) {
                $put = Start-Harness -Path $programs.Harness -KeepInputOpen -Arguments @(
                    "download", (Get-ServerAddress -Server $server -Name $name), "--dir", $files, "--data-dir", $data,
                    "--events", "none", "--proxy", "none", "--control", "stdin")
                Send-HarnessWord -Started $put -Word "pause"
                $paused = Wait-Harness -Started $put
                if ($paused.ExitCode -ne 5) {
                    throw "$name was not paused at its start: exit code $($paused.ExitCode): $($paused.Errors)"
                }
                $heldBefore += [long](Get-JsonField $paused.Last "bytes")
            }
            # One run takes all three up.
            $loadBefore = Get-ProcessorReading
            $cost = Invoke-MeasuredHarness -Arguments @("resume", "--all", "--data-dir", $data, "--events", "none", "--proxy", "none")
            if ($cost.ExitCode -ne 0 -or $cost.Finished.Count -ne 3) {
                throw "The harness ended with exit code $($cost.ExitCode) and $($cost.Finished.Count) downloads finished: $($cost.Errors)"
            }
            $seconds = ($cost.Finished | ForEach-Object { [double]$_.elapsed_ms } | Measure-Object -Maximum).Maximum / 1000.0
        } else {
            $loadBefore = Get-ProcessorReading
            $service = Start-MeasuredService -DataDir $data
            Set-ServiceForARun -Service $service -Topics @("downloads")
            $urls = @($names | ForEach-Object { Get-ServerAddress -Server $server -Name $_ })
            $asked = Send-ServiceRequest -Service $service -Method "downloads.add_batch" -Params @{ urls = $urls; options = @{ folder = $files } }
            $seen = Wait-ForCompletions -Service $service -Count 3 -Answer $asked
            $seconds = ($seen.LastCompleted - $seen.FirstAdded) / 1000.0
            $cost = Complete-MeasuredService -Service $service
            $service = $null
        }
        $loadAfter = Get-ProcessorReading
        $summary = Stop-FaultServer $server
        $hashOk = Test-Files -Folder $files -Server $server -Count 3
        Add-CostRow -Rows $threeRows -Scenario "three" -Way $Way -Run $Run -Downloads 3 -BytesEach $bytes -Fetched (3 * $bytes - $heldBefore) `
            -Seconds $seconds -Cost $cost -Summary $summary -HashOk $hashOk -LoadPercent (Get-ProcessorLoadPercent $loadBefore $loadAfter)
    } finally {
        if ($null -ne $service) {
            Stop-EngineServiceByForce $service
        }
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- A long history --------------------------------------------------------------------------------

$listRows = New-Object System.Collections.Generic.List[object]
$startRows = New-Object System.Collections.Generic.List[object]
$historyFacts = New-Object System.Collections.Generic.List[object]

# The groups of states a list is asked for, as the test of the crate `storage` asks for them.
$stateGroups = [ordered]@{
    "every state"                    = $null
    "completed"                      = @("completed")
    "at work"                        = @("connecting", "downloading", "waiting_retry", "verifying", "processing")
    "failed or waiting for the user" = @("failed", "needs_attention")
    "paused"                         = @("paused")
    "not completed"                  = @("queued", "connecting", "downloading", "waiting_retry", "needs_attention", "paused",
        "stopped", "verifying", "processing", "failed")
}

# A text as it can stand in a file of plain ASCII: what is not ASCII as its escape.
function ConvertTo-AsciiText {
    param([Parameter(Mandatory)][string]$Text)
    return [regex]::Replace($Text, '[^\x20-\x7E]', { param($found) '\u{0:x4}' -f [int][char]$found.Value })
}

# Asks for one list several times and returns the middle one and the longest of the times, with
# what the last answer held.
function Measure-List {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][hashtable]$Query,
        [int]$Readings = 5
    )
    $times = @()
    $last = $null
    foreach ($reading in 1..$Readings) {
        $last = Measure-ServiceRequest -Service $Service -Method "downloads.list" -Params $Query
        $times += $last.Milliseconds
    }
    return [pscustomobject]@{
        Middle   = Get-Median $times
        Longest  = ($times | Measure-Object -Maximum).Maximum
        Matching = [long]([regex]::Match($last.Line, '"matching":(\d+)').Groups[1].Value)
        Rows     = [regex]::Matches($last.Line, '"added_at":').Count
        Bytes    = $last.Line.Length
    }
}

function Add-ListRow {
    param(
        [Parameter(Mandatory)][int]$Downloads,
        [Parameter(Mandatory)][string]$Kind,
        [Parameter(Mandatory)][string]$Sort,
        [Parameter(Mandatory)][string]$Order,
        [Parameter(Mandatory)][string]$Group,
        [Parameter(Mandatory)][string]$Where,
        [Parameter(Mandatory)][long]$Offset,
        [string]$Text = "",
        [Parameter(Mandatory)]$Timed,
        # How many rows the window has to have, or -1 where only the service knows.
        [long]$Expected = -1
    )
    $asExpected = $true
    if ($Expected -ge 0) {
        $asExpected = $Timed.Rows -eq $Expected
    }
    $listRows.Add([pscustomobject]@{
            scenario     = "history"
            downloads    = $Downloads
            kind         = $Kind
            sort         = $Sort
            order        = $Order
            states       = $Group
            where        = $Where
            offset       = $Offset
            text         = $Text
            matching     = $Timed.Matching
            rows         = $Timed.Rows
            middle_ms    = [Math]::Round($Timed.Middle, 2)
            longest_ms   = [Math]::Round($Timed.Longest, 2)
            answer_bytes = $Timed.Bytes
            as_expected  = $asExpected
        })
}

# Starts the service on a data folder and takes the time to the answer of the handshake and to
# the answer of a first request to the download service, which is served when the start has
# sorted the records and cut the history. The service is returned, still running.
function Measure-Start {
    param(
        [Parameter(Mandatory)][string]$DataDir,
        [Parameter(Mandatory)][string]$Kind,
        [Parameter(Mandatory)][int]$Run,
        [Parameter(Mandatory)][int]$Downloads,
        [switch]$WaitForASnapshot
    )
    $database = Join-Path $DataDir "dlm.sqlite3"
    $logBefore = Get-FileBytes "$database-wal"
    $databaseBefore = Get-FileBytes $database
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $service = Start-MeasuredService -DataDir $DataDir
    $null = Measure-ServiceRequest -Service $service -Method "downloads.list" -Params @{ length = 0 }
    $firstList = $clock.Elapsed.TotalMilliseconds
    $snapshot = $null
    $snapshotBytes = $null
    if ($WaitForASnapshot) {
        $folder = Join-Path $DataDir "snapshots"
        while ($clock.Elapsed.TotalSeconds -lt 120) {
            if ([IO.Directory]::Exists($folder)) {
                $made = @([IO.Directory]::GetFiles($folder, "snapshot-*.sqlite3"))
                if ($made.Count -gt 0) {
                    $snapshot = $clock.Elapsed.TotalMilliseconds
                    $snapshotBytes = (Get-Item -LiteralPath $made[0]).Length
                    break
                }
            }
            Start-Sleep -Milliseconds 10
        }
    }
    $startRows.Add([pscustomobject]@{
            scenario              = "history"
            downloads             = $Downloads
            kind                  = $Kind
            run                   = $Run
            log_bytes_before      = $logBefore
            database_bytes_before = $databaseBefore
            hello_ms              = [Math]::Round($service.HelloMilliseconds, 1)
            first_list_ms         = [Math]::Round($firstList, 1)
            snapshot_ms           = $(if ($null -ne $snapshot) { [Math]::Round($snapshot, 1) } else { $null })
            snapshot_bytes        = $snapshotBytes
        })
    Write-Host ("history: {0}, run {1}: handshake answered after {2:N0} ms, a first list after {3:N0} ms{4}" -f `
        $Kind, $Run, $service.HelloMilliseconds, $firstList, $(if ($null -ne $snapshot) { ", the snapshot there after {0:N0} ms" -f $snapshot } else { "" }))
    return $service
}

# Runs one test that measures, by name, on a release build, and returns what it wrote down: its
# lines of notes, which begin with three dashes, and its rows, which begin with a count and
# `Label`. A letter that is not ASCII arrives in the code page of the console, and is written as
# its escape.
function Invoke-MeasuringTest {
    param(
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Label
    )
    Push-Location (Get-RepositoryRoot)
    try {
        $said = @(& cargo test --release --locked @Arguments -- --ignored --nocapture $Name)
        if ($LASTEXITCODE -ne 0) {
            throw "The test $Name failed with exit code $LASTEXITCODE."
        }
    } finally {
        Pop-Location
    }
    $rows = "^(---|\d+ " + [regex]::Escape($Label) + ",)"
    return @($said | Where-Object { $_ -match $rows } | ForEach-Object { $_ -replace '[^\x00-\x7F]+BUNG-4', '\u00fcBUNG-4' })
}

function Invoke-HistoryRun {
    param([Parameter(Mandatory)][int]$Run)
    $downloads = Get-ScaledCount 100000 2000
    $folder = Join-Path $scratch "history-$Run"
    $data = Join-Path $folder "data"
    $null = New-Item -ItemType Directory -Force -Path $data
    $database = Join-Path $data "dlm.sqlite3"
    $service = $null
    try {
        # The crate puts the history on record, times it at its own level, and leaves the
        # database where the service is started on it. Then the same lists are read from a
        # copy of it through the client of the desktop program, inside one process.
        $env:DLM_TESTS_HISTORY_DOWNLOADS = "$downloads"
        $env:DLM_TESTS_HISTORY_KEPT_AS = $database
        try {
            $ofTheCrate = @(Invoke-MeasuringTest -Arguments @("--package", "storage", "--lib") -Name "a_long_history_at_rest" -Label "at rest")
            $inTheProcess = @(Invoke-MeasuringTest -Arguments @("--package", "service-host", "--test", "history") `
                    -Name "the_lists_of_a_long_history" -Label "in the process")
        } finally {
            Remove-Item Env:DLM_TESTS_HISTORY_DOWNLOADS -ErrorAction SilentlyContinue
            Remove-Item Env:DLM_TESTS_HISTORY_KEPT_AS -ErrorAction SilentlyContinue
        }
        $ofTheCrate | Hide-UserFolder | Set-Content -LiteralPath (Join-Path $OutputFolder "service-history-storage.txt") -Encoding ASCII
        $inTheProcess | Hide-UserFolder | Set-Content -LiteralPath (Join-Path $OutputFolder "service-history-in-process.txt") -Encoding ASCII
        $entries = [long]0
        foreach ($line in $ofTheCrate) {
            if ($line -match '^--- \d+ downloads and (\d+) entries') {
                $entries = [long]$Matches[1]
            }
        }
        $databaseAsMade = Get-FileBytes $database
        if ($databaseAsMade -eq 0) {
            throw "The test of the crate left no database for the service."
        }

        # The first start: the history is cut to what the engine keeps, and a snapshot is made.
        $loadBefore = Get-ProcessorReading
        $service = Measure-Start -DataDir $data -Kind "the first start: the history is cut and a snapshot is made" -Run 1 -Downloads $downloads -WaitForASnapshot
        Start-Sleep -Seconds 2
        $service.Process.Refresh()
        $privateAtRest = $service.Process.PrivateMemorySize64
        $workingAtRest = $service.Process.WorkingSet64

        # How many downloads each group holds.
        $counts = @{}
        foreach ($group in $stateGroups.Keys) {
            $query = @{ length = 0 }
            if ($null -ne $stateGroups[$group]) {
                $query.states = @($stateGroups[$group])
            }
            $timed = Measure-List -Service $service -Query $query
            $counts[$group] = $timed.Matching
            Add-ListRow -Downloads $downloads -Kind "the count alone" -Sort "added" -Order "ascending" -Group $group -Where "none" -Offset 0 `
                -Timed $timed -Expected 0
        }
        if ($counts["every state"] -ne $downloads) {
            throw "The service counts $($counts['every state']) downloads where $downloads were put on record."
        }

        # A window of 500 at the start, in the middle and at the end of every list.
        foreach ($sort in @("added", "name", "size", "state", "completed")) {
            foreach ($order in @("ascending", "descending")) {
                foreach ($group in $stateGroups.Keys) {
                    $matching = [long]$counts[$group]
                    $positions = [ordered]@{
                        "start"  = [long]0
                        "middle" = [long][Math]::Max(0, [Math]::Floor($matching / 2) - 250)
                        "end"    = [long][Math]::Max(0, $matching - 500)
                    }
                    foreach ($where in $positions.Keys) {
                        $offset = [long]$positions[$where]
                        $query = @{ sort = $sort; order = $order; offset = $offset; length = 500 }
                        if ($null -ne $stateGroups[$group]) {
                            $query.states = @($stateGroups[$group])
                        }
                        $timed = Measure-List -Service $service -Query $query
                        Add-ListRow -Downloads $downloads -Kind "a window" -Sort $sort -Order $order -Group $group -Where $where -Offset $offset `
                            -Timed $timed -Expected ([Math]::Min(500, $matching - $offset))
                    }
                }
            }
        }

        # A text, looked for in the name and in the address: the first window, the newest first
        # and by name.
        $texts = @("holiday-12", "example.org", "HTTPS://", "no download has this", "$([char]0xFC)BUNG-4")
        foreach ($text in $texts) {
            foreach ($group in $stateGroups.Keys) {
                foreach ($sort in @("added", "name")) {
                    $query = @{ text = $text; sort = $sort; order = "descending"; offset = 0; length = 500 }
                    if ($null -ne $stateGroups[$group]) {
                        $query.states = @($stateGroups[$group])
                    }
                    $timed = Measure-List -Service $service -Query $query
                    Add-ListRow -Downloads $downloads -Kind "a text" -Sort $sort -Order "descending" -Group $group -Where "start" -Offset 0 `
                        -Text (ConvertTo-AsciiText $text) -Timed $timed -Expected ([Math]::Min(500, $timed.Matching))
                }
            }
        }

        $service.Process.Refresh()
        $privateAfterLists = $service.Process.PrivateMemorySize64
        $workingAfterLists = $service.Process.WorkingSet64
        $cost = Complete-MeasuredService -Service $service
        $service = $null
        $loadAfter = Get-ProcessorReading
        $windows = @($listRows | Where-Object { $_.kind -eq "a window" })
        $searches = @($listRows | Where-Object { $_.kind -eq "a text" })
        Write-Host ("history: {0} lists read; the slowest window took {1:N1} ms and the slowest search {2:N1} ms (the middle one of five readings); the service had {3:N1} MiB of its own at rest and {4:N1} MiB at most" -f `
            $listRows.Count, ($windows | Measure-Object -Property middle_ms -Maximum).Maximum, ($searches | Measure-Object -Property middle_ms -Maximum).Maximum, `
            ($privateAtRest / $mebibyte), ($cost.Counters.PeakPrivateBytes / $mebibyte))

        # A start after a run that ended in order: nothing to cut, and no snapshot is due.
        foreach ($again in 1..3) {
            $service = Measure-Start -DataDir $data -Kind "a start after an end in order" -Run $again -Downloads $downloads
            $null = Complete-MeasuredService -Service $service
            $service = $null
        }

        # A start after a run that was ended by force: something was written, so the log of the
        # database lies beside it, and the whole database is checked before it is used.
        foreach ($again in 1..2) {
            $service = Start-MeasuredService -DataDir $data
            $theme = @("dark", "light")[$again % 2]
            $null = Get-ServiceResult -Service $service -Method "settings.set" -Params @{ general = @{ theme = $theme } }
            Stop-EngineServiceByForce $service
            $service = $null
            if ((Get-FileBytes "$database-wal") -eq 0) {
                throw "The forced end left no log beside the database."
            }
            $service = Measure-Start -DataDir $data -Kind "a start after a forced end: the database is checked first" -Run $again -Downloads $downloads
            $null = Complete-MeasuredService -Service $service
            $service = $null
        }

        $snapshotBytes = Get-FolderBytes (Join-Path $data "snapshots")
        $historyFacts.Add([pscustomobject][ordered]@{
                downloads                   = $downloads
                entries_of_the_history      = $entries
                database_bytes_as_made      = $databaseAsMade
                database_bytes_at_the_end   = Get-FileBytes $database
                snapshot_bytes              = $snapshotBytes
                lists_read                  = $listRows.Count
                private_at_rest_mib         = [Math]::Round($privateAtRest / $mebibyte, 2)
                working_set_at_rest_mib     = [Math]::Round($workingAtRest / $mebibyte, 2)
                private_after_lists_mib     = [Math]::Round($privateAfterLists / $mebibyte, 2)
                working_set_after_lists_mib = [Math]::Round($workingAfterLists / $mebibyte, 2)
                peak_private_mib            = [Math]::Round($cost.Counters.PeakPrivateBytes / $mebibyte, 2)
                peak_working_set_mib        = [Math]::Round($cost.Counters.PeakWorkingSet / $mebibyte, 2)
                cpu_seconds_of_the_first_run = [Math]::Round($cost.Counters.UserSeconds + $cost.Counters.KernelSeconds, 3)
                threads_most                = $cost.ThreadsMost
                system_load_percent         = Get-ProcessorLoadPercent $loadBefore $loadAfter
            })
    } finally {
        if ($null -ne $service) {
            Stop-EngineServiceByForce $service
        }
        Remove-ScratchFolder $folder
    }
}

# --- A start after a run that was ended by force ---------------------------------------------------

$restartRows = New-Object System.Collections.Generic.List[object]

# Every connection and every request the server has seen, with the time of each.
function Get-ServerLog {
    param([Parameter(Mandatory)]$Server)
    return (Send-ServerLine -Server $Server -Line "log") | ConvertFrom-Json
}

function Invoke-RestartRun {
    param([Parameter(Mandatory)][int]$Unfinished, [Parameter(Mandatory)][int]$Run)
    $bytes = 8 * $mebibyte
    # All connections together get 256 KiB a second: nothing completes while this is measured.
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$bytes", "--seed", "$(7300 + $Run)", "--rate-total", "262144")
    $folder = Join-Path $scratch "restart-$Unfinished-$Run"
    $data = Join-Path $folder "data"
    $files = Join-Path $folder "files"
    $null = New-Item -ItemType Directory -Force -Path $files
    $database = Join-Path $data "dlm.sqlite3"
    $working = @("connecting", "downloading", "waiting_retry", "verifying")
    $service = $null
    try {
        $service = Start-MeasuredService -DataDir $data
        Set-ServiceForARun -Service $service
        $urls = @(1..$Unfinished | ForEach-Object { Get-ServerAddress -Server $server -Name ("file-{0:D4}.bin" -f $_) })
        $added = Get-ServiceResult -Service $service -Method "downloads.add_batch" -Params @{ urls = $urls; options = @{ folder = $files } }
        if (@($added.items | Where-Object { $_.outcome -eq "added" }).Count -ne $Unfinished) {
            throw "Not every address was added."
        }
        # Of many downloads some are paused with a part of their file: those at work are
        # paused, and the next ones get their places.
        $rounds = [int][Math]::Max(0, [Math]::Min(13, [Math]::Floor(($Unfinished - 6) / 6)))
        for ($round = 0; $round -lt $rounds; $round++) {
            Start-Sleep -Milliseconds 700
            $now = Get-ServiceResult -Service $service -Method "downloads.list" -Params @{ states = @($working); length = 10 }
            $ids = @($now.rows | ForEach-Object { [long]$_.id })
            if ($ids.Count -gt 0) {
                $null = Get-ServiceResult -Service $service -Method "downloads.pause" -Params @{ ids = $ids }
            }
        }
        # Until those at work have bytes on record.
        Start-Sleep -Seconds $untilACheckpointSeconds
        $now = Get-ServiceResult -Service $service -Method "downloads.list" -Params @{ states = @($working); length = 10 }
        $atWork = @($now.rows | ForEach-Object { [long]$_.id } | Sort-Object)
        $onRecord = [long]0
        foreach ($row in @($now.rows)) {
            $onRecord += [long]$row.downloaded_size
        }
        $paused = Get-ServiceResult -Service $service -Method "downloads.list" -Params @{ states = @("paused"); length = 500 }
        $pausedWithBytes = @($paused.rows | Where-Object { [long]$_.downloaded_size -gt 0 }).Count
        $queued = Get-ServiceCount -Service $service -States @("queued")
        if ($atWork.Count + [long]$paused.matching + $queued -ne $Unfinished) {
            throw "$($atWork.Count) at work, $($paused.matching) paused and $queued waiting are not the $Unfinished that were added."
        }

        Stop-EngineServiceByForce $service
        $service = $null
        $logBytes = Get-FileBytes "$database-wal"
        $databaseBytes = Get-FileBytes $database
        $requestsBefore = @((Get-ServerLog $server).requests).Count

        # The next start is told nothing but the handshake.
        $loadBefore = Get-ProcessorReading
        $service = Start-MeasuredService -DataDir $data
        $startedUnix = ConvertTo-UnixMicroseconds $service.Process.StartTime
        $log = $null
        $limit = [Diagnostics.Stopwatch]::StartNew()
        while ($true) {
            $log = Get-ServerLog $server
            if (@($log.requests).Count -gt $requestsBefore) {
                break
            }
            if ($limit.Elapsed.TotalSeconds -ge 60) {
                throw "The server saw no request within a minute of the start."
            }
            Start-Sleep -Milliseconds 20
        }
        $loadAfter = Get-ProcessorReading
        $serverStarted = [long]$log.started_unix_us
        $first = @($log.requests | Select-Object -Skip $requestsBefore | Sort-Object { [long]$_.at_us })[0]
        $firstRequest = ($serverStarted + [long]$first.at_us - $startedUnix) / 1000.0
        $opened = @($log.connections | ForEach-Object { $serverStarted + [long]$_.opened_us } | Where-Object { $_ -ge $startedUnix } | Sort-Object)
        $firstConnection = $null
        if ($opened.Count -gt 0) {
            $firstConnection = ($opened[0] - $startedUnix) / 1000.0
        }

        # What was at work is at work again, and nothing else has moved.
        $atWorkAfter = @()
        $limit.Restart()
        while ($limit.Elapsed.TotalSeconds -lt 15) {
            $now = Get-ServiceResult -Service $service -Method "downloads.list" -Params @{ states = @($working); length = 10 }
            $atWorkAfter = @($now.rows | ForEach-Object { [long]$_.id } | Sort-Object)
            if ($atWorkAfter.Count -eq $atWork.Count) {
                break
            }
            Start-Sleep -Milliseconds 100
        }
        $pausedAfter = Get-ServiceCount -Service $service -States @("paused")
        $queuedAfter = Get-ServiceCount -Service $service -States @("queued")
        $asBefore = (($atWorkAfter -join ",") -eq ($atWork -join ",")) -and $pausedAfter -eq [long]$paused.matching -and $queuedAfter -eq $queued
        $helloMilliseconds = $service.HelloMilliseconds
        $null = Complete-MeasuredService -Service $service
        $service = $null

        $row = [pscustomobject]@{
            scenario                      = "restart"
            unfinished                    = $Unfinished
            run                           = $Run
            at_work                       = $atWork.Count
            paused                        = [long]$paused.matching
            paused_with_bytes             = $pausedWithBytes
            waiting                       = $queued
            bytes_on_record_of_those_at_work = $onRecord
            log_bytes_at_the_start        = $logBytes
            database_bytes                = $databaseBytes
            hello_milliseconds            = [Math]::Round($helloMilliseconds, 1)
            first_connection_milliseconds = $(if ($null -ne $firstConnection) { [Math]::Round($firstConnection, 1) } else { $null })
            first_request_milliseconds    = [Math]::Round($firstRequest, 1)
            first_request_method          = $first.method
            first_request_from_byte       = $first.first
            as_before_the_end             = $asBefore
            system_load_percent           = Get-ProcessorLoadPercent $loadBefore $loadAfter
        }
        $restartRows.Add($row)
        Write-Host ("restart {0,3} unfinished, run {1}: {2} at work with {3:N0} bytes on record, {4} paused ({5} with bytes), {6} waiting; handshake after {7:N0} ms, first connection after {8:N0} ms, first request after {9:N0} ms ({10} from byte {11}); as before the end: {12}" -f `
            $Unfinished, $Run, $row.at_work, $onRecord, $row.paused, $pausedWithBytes, $queued, $helloMilliseconds, $firstConnection, $firstRequest, `
            $first.method, $first.first, $asBefore)
    } finally {
        if ($null -ne $service) {
            Stop-EngineServiceByForce $service
        }
        $null = Stop-FaultServer $server
        Remove-ScratchFolder $folder
    }
}

# --- The runs --------------------------------------------------------------------------------------

# Runs one part of a scenario. A run that fails keeps the rows of the others.
function Invoke-Part {
    param([Parameter(Mandatory)][string]$Name, [Parameter(Mandatory)][scriptblock]$Run)
    try {
        & $Run
    } catch {
        $failures.Add("${Name}: $_")
        Write-Host "FAILED ${Name}: $_"
    }
}

# The parts of a scenario in the order of this round: every second round in the opposite order,
# so that what else the machine is doing meets all of them.
function Get-Turn {
    param([Parameter(Mandatory)][object[]]$Parts, [Parameter(Mandatory)][int]$Round)
    $order = @($Parts)
    if ($Round % 2 -eq 0) {
        [array]::Reverse($order)
    }
    return $order
}

$started = Get-Date
$unfinishedCounts = @(4, (Get-ScaledCount 400 20))
try {
    foreach ($scenario in $catalogue.Keys) {
        if ($Scenarios -notcontains $scenario) {
            continue
        }
        foreach ($round in 1..(Get-ScenarioRuns $scenario)) {
            switch ($scenario) {
                "s5" {
                    foreach ($mode in (Get-Turn -Parts @($ceilings.Keys | Where-Object { $Modes -contains $_ }) -Round $round)) {
                        Invoke-Part "run $round of s5 in the mode $mode" { Invoke-S5Run -Mode $mode -Run $round }
                    }
                }
                "cost" {
                    foreach ($way in (Get-Turn -Parts @("harness", "serve", "serve-progress") -Round $round)) {
                        Invoke-Part "run $round of cost, $way" { Invoke-CostRun -Way $way -Run $round }
                    }
                }
                "three" {
                    foreach ($way in (Get-Turn -Parts @("harness", "serve") -Round $round)) {
                        Invoke-Part "run $round of three, $way" { Invoke-ThreeRun -Way $way -Run $round }
                    }
                }
                "history" {
                    Invoke-Part "run $round of history" { Invoke-HistoryRun -Run $round }
                }
                "restart" {
                    foreach ($unfinished in (Get-Turn -Parts $unfinishedCounts -Round $round)) {
                        Invoke-Part "run $round of restart with $unfinished unfinished" { Invoke-RestartRun -Unfinished $unfinished -Run $round }
                    }
                }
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
    harness_bytes      = (Get-Item -LiteralPath $programs.Harness).Length
    interface          = "loopback, plain HTTP"
    size_factor        = $Scale
    note               = "Other programs were running. No antivirus exclusion was added."
}

# The rows of a scenario that was measured replace the file of that scenario; the files of the
# others stay as they are.
function Write-Rows {
    param([Parameter(Mandatory)][string]$Name, [object[]]$Rows)
    if ($null -eq $Rows -or $Rows.Count -eq 0) {
        return
    }
    $Rows | ConvertTo-Csv -NoTypeInformation | Hide-UserFolder | Set-Content -LiteralPath (Join-Path $OutputFolder $Name) -Encoding ASCII
}

Write-Rows -Name "service-s5.csv" -Rows $s5Rows.ToArray()
Write-Rows -Name "service-cost.csv" -Rows $costRows.ToArray()
Write-Rows -Name "service-three.csv" -Rows $threeRows.ToArray()
Write-Rows -Name "service-lists.csv" -Rows $listRows.ToArray()
Write-Rows -Name "service-starts.csv" -Rows $startRows.ToArray()
Write-Rows -Name "service-restart.csv" -Rows $restartRows.ToArray()

function Get-Column {
    param($Rows, [Parameter(Mandatory)][string]$Name)
    return @($Rows | Where-Object { "$($_.$Name)" -ne "" } | ForEach-Object { [double]$_.$Name })
}

# What the ways of a comparison came to, each with its lowest, its middle and its highest run.
function Get-WaySummary {
    param([object[]]$Rows)
    $ways = [ordered]@{}
    foreach ($way in @($Rows | ForEach-Object { $_.way } | Select-Object -Unique)) {
        $of = @($Rows | Where-Object { $_.way -eq $way })
        $ways[$way] = [pscustomobject][ordered]@{
            downloads            = [int]$of[0].downloads
            bytes_each           = [long]$of[0].bytes_each
            mebibytes_per_second = Get-Spread (Get-Column $of "mebibytes_per_second")
            cpu_seconds_per_gib  = Get-Spread (Get-Column $of "cpu_seconds_per_gib") 3
            peak_private_mib     = Get-Spread (Get-Column $of "peak_private_mib") 2
            peak_working_set_mib = Get-Spread (Get-Column $of "peak_working_set_mib") 2
            threads_most         = [int]((Get-Column $of "threads_most" | Measure-Object -Maximum).Maximum)
            progress_events      = Get-Spread (Get-Column $of "progress_events") 0
            every_hash_matches   = @($of | Where-Object { -not $_.sha256_matches }).Count -eq 0
            system_load_percent  = Get-Spread (Get-Column $of "system_load_percent")
        }
    }
    return [pscustomobject]$ways
}

$measured = [ordered]@{}
if ($s5Rows.Count -gt 0) {
    $byMode = [ordered]@{}
    foreach ($mode in $ceilings.Keys) {
        $of = @($s5Rows | Where-Object { $_.mode -eq $mode })
        if ($of.Count -eq 0) {
            continue
        }
        $byMode[$mode] = [pscustomobject][ordered]@{
            downloads                     = [int]$of[0].downloads
            ceiling                       = [int]$of[0].ceiling
            most_at_work                  = [int]((Get-Column $of "most_at_work" | Measure-Object -Maximum).Maximum)
            server_most_connections       = [int]((Get-Column $of "server_most_connections" | Measure-Object -Maximum).Maximum)
            seconds                       = Get-Spread (Get-Column $of "seconds") 2
            downloads_per_second          = Get-Spread (Get-Column $of "downloads_per_second")
            cpu_milliseconds_per_download = Get-Spread (Get-Column $of "cpu_milliseconds_per_download") 2
            peak_private_mib              = Get-Spread (Get-Column $of "peak_private_mib") 2
            peak_working_set_mib          = Get-Spread (Get-Column $of "peak_working_set_mib") 2
            threads_most                  = [int]((Get-Column $of "threads_most" | Measure-Object -Maximum).Maximum)
            database_growth_per_download  = Get-Spread (Get-Column $of "database_growth_per_download") 0
            written_beside_per_download   = Get-Spread (Get-Column $of "written_beside_per_download") 0
            every_hash_matches            = @($of | Where-Object { -not $_.sha256_matches }).Count -eq 0
            system_load_percent           = Get-Spread (Get-Column $of "system_load_percent")
        }
    }
    $measured["s5"] = [pscustomobject]$byMode
}
if ($costRows.Count -gt 0) {
    $measured["cost"] = Get-WaySummary -Rows $costRows.ToArray()
}
if ($threeRows.Count -gt 0) {
    $measured["three"] = Get-WaySummary -Rows $threeRows.ToArray()
}
if ($historyFacts.Count -gt 0) {
    $windows = @($listRows | Where-Object { $_.kind -eq "a window" })
    $searches = @($listRows | Where-Object { $_.kind -eq "a text" })
    $starts = [ordered]@{}
    foreach ($startKind in @($startRows | ForEach-Object { $_.kind } | Select-Object -Unique)) {
        $of = @($startRows | Where-Object { $_.kind -eq $startKind })
        $starts[$startKind] = [pscustomobject][ordered]@{
            hello_ms      = Get-Spread (Get-Column $of "hello_ms")
            first_list_ms = Get-Spread (Get-Column $of "first_list_ms")
            snapshot_ms   = Get-Spread (Get-Column $of "snapshot_ms")
        }
    }
    $measured["history"] = [pscustomobject][ordered]@{
        facts                     = $historyFacts[$historyFacts.Count - 1]
        windows_read              = $windows.Count
        slowest_window_ms         = ($windows | Measure-Object -Property middle_ms -Maximum).Maximum
        longest_single_window_ms  = ($windows | Measure-Object -Property longest_ms -Maximum).Maximum
        windows_middle_ms         = Get-Spread (Get-Column $windows "middle_ms") 2
        searches_read             = $searches.Count
        slowest_search_ms         = ($searches | Measure-Object -Property middle_ms -Maximum).Maximum
        longest_single_search_ms  = ($searches | Measure-Object -Property longest_ms -Maximum).Maximum
        every_window_as_expected  = @($listRows | Where-Object { -not $_.as_expected }).Count -eq 0
        starts                    = [pscustomobject]$starts
    }
}
if ($restartRows.Count -gt 0) {
    $byCount = [ordered]@{}
    foreach ($unfinished in @($restartRows | ForEach-Object { $_.unfinished } | Select-Object -Unique)) {
        $of = @($restartRows | Where-Object { $_.unfinished -eq $unfinished })
        $byCount["$unfinished unfinished"] = [pscustomobject][ordered]@{
            at_work                       = [int]$of[0].at_work
            paused                        = Get-Spread (Get-Column $of "paused") 0
            paused_with_bytes             = Get-Spread (Get-Column $of "paused_with_bytes") 0
            waiting                       = Get-Spread (Get-Column $of "waiting") 0
            hello_milliseconds            = Get-Spread (Get-Column $of "hello_milliseconds")
            first_connection_milliseconds = Get-Spread (Get-Column $of "first_connection_milliseconds")
            first_request_milliseconds    = Get-Spread (Get-Column $of "first_request_milliseconds")
            every_start_as_before_the_end = @($of | Where-Object { -not $_.as_before_the_end }).Count -eq 0
            system_load_percent           = Get-Spread (Get-Column $of "system_load_percent")
        }
    }
    $measured["restart"] = [pscustomobject]$byCount
}

# The summary keeps what earlier sessions measured of the scenarios that were not measured now.
$summaryFile = Join-Path $OutputFolder "service-summary.json"
$earlierConditions = @()
$summary = [ordered]@{}
$previous = $null
if (Test-Path -LiteralPath $summaryFile) {
    $previous = Get-Content -LiteralPath $summaryFile -Raw | ConvertFrom-Json
    $earlierConditions = @((Get-JsonField $previous "conditions") | Where-Object { $null -ne $_ } | Where-Object {
            $covered = @($_.scenarios -split ",\s*")
            @($covered | Where-Object { -not $measured.Contains($_) }).Count -gt 0
        })
}
foreach ($scenario in $known) {
    if ($measured.Contains($scenario)) {
        $summary[$scenario] = $measured[$scenario]
    } elseif ($null -ne (Get-JsonField (Get-JsonField $previous "scenarios") $scenario)) {
        $summary[$scenario] = $previous.scenarios.$scenario
    }
}
[pscustomobject][ordered]@{
    conditions = @($earlierConditions) + @($conditions)
    scenarios  = [pscustomobject]$summary
} | ConvertTo-Json -Depth 10 | Hide-UserFolder | Set-Content -LiteralPath $summaryFile -Encoding ASCII

# --- What has to hold ------------------------------------------------------------------------------

$problems = New-Object System.Collections.Generic.List[string]
foreach ($row in $s5Rows) {
    if (-not $row.sha256_matches) {
        $problems.Add("s5, $($row.mode), run $($row.run): a file is not the one the server generated")
    }
    if ($row.most_at_work -gt $row.ceiling) {
        $problems.Add("s5, $($row.mode), run $($row.run): $($row.most_at_work) downloads were at work at once, where the mode allows $($row.ceiling)")
    }
}
foreach ($row in @($costRows.ToArray()) + @($threeRows.ToArray())) {
    if (-not $row.sha256_matches) {
        $problems.Add("$($row.scenario), $($row.way), run $($row.run): a file is not the one the server generated")
    }
}
foreach ($row in @($listRows | Where-Object { -not $_.as_expected })) {
    $problems.Add("history: the list by $($row.sort), $($row.order), of $($row.states), at $($row.where) $($row.text) held $($row.rows) rows of $($row.matching)")
}
foreach ($row in $restartRows) {
    if (-not $row.as_before_the_end) {
        $problems.Add("restart with $($row.unfinished) unfinished, run $($row.run): after the start the downloads were not where they had been")
    }
}

Write-Host ""
Write-Host "Written to $($OutputFolder | Hide-UserFolder): $(@(Get-ChildItem -LiteralPath $OutputFolder -Filter 'service-*' | ForEach-Object { $_.Name }) -join ', ')"
foreach ($problem in $problems) {
    Write-Host "NOT AS IT HAS TO BE: $problem"
}
foreach ($failure in $failures) {
    Write-Host "FAILED: $failure"
}
if ($problems.Count -gt 0 -or $failures.Count -gt 0) {
    Write-Host "engine-measure-service: $($failures.Count) runs failed, and $($problems.Count) things are not as they have to be"
    exit 1
}
Write-Host "engine-measure-service: every run was made, every file is the server's, and no more downloads were at work at once than the mode allows"
exit 0
