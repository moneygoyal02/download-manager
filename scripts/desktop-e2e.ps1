<#
.SYNOPSIS
    Drives the built program through its window, end to end, against the engine's test server.

.DESCRIPTION
    The frame of the end-to-end tests of the interface (docs/phase-5b-plan.md, Decision A and
    section 7): the release program with the engine inside, on a folder of its own, beside the
    engine's test server on the loopback interface, which a user may name as a source. The window
    is read and operated through UI Automation, as in scripts\smoke-test.ps1, so the test sees
    and presses what a screen reader user would. The steps of Phase 5B put their parts into this
    frame as the window learns them: the list, the commands, adding, the answers, the settings.

    What it holds so far:

      - The test server starts and says what it serves: a file that takes a quarter of an hour
        at the rate it is served at, so that the download is at work for as long as the test
        runs. The window cannot add a download yet, so one is put on record before the program
        starts, through the engine's own service (`dlm-engine serve`) on the data folder of
        this run: it fetches the file for a moment, and queues the download again when it ends.
      - The program starts on the folder of this run, and its window connects to the engine,
        which has taken up the download. The status bar says that one download is at work, and
        shows a rate: numbers the page can only have from the engine.
      - The window is minimised and brought back. The download goes on meanwhile; the page asks
        for nothing and is sent nothing while nobody can see it, and follows the numbers again
        when it is seen. The program's delivery report says what was handed to the window in
        each second, and is laid beside the moments at which the script minimised the window
        and brought it back; the program's log says that it told its page each time. A button
        of the page that had the keys before has them again afterwards. For that check the
        window takes the keys for two moments, and what had them before gets them back.
      - What the engine names for its database, its data, its log and its cache lies in the
        folder of this run, and nothing of it in the application's folder of the user.
      - A setting is changed through the window. Then the page is loaded again, with the button
        the window has for it: the new page begins in its first view, connects to the engine
        again and shows the setting and the download at work, which it can only have read from
        the engine. The download went on while the page was away.
      - The program quits in order. Its log says that a page was loaded over another one, whose
        session with the engine ended, and says it once. Its delivery report says that the page
        asked for its events twice, once for each time it was loaded, and that nothing was sent
        to the window but the changed setting and what happened to the download.
      - The download is on record as queued again, with bytes it has fetched: the next start
        takes it up. The test server was asked for its file, and for nothing an engine must
        not ask.
      - The application's folder of the user is as it was before the test.

    Every run of the program keeps to a folder of this test's own, below target\tmp\desktop-runs
    (see scripts\smoke-test.ps1). A test that passes removes it; one that fails keeps it and
    says where it is.

    The program's window opens once while this runs. Nothing is installed and no elevation is
    needed. Without -SkipBuild the test server and the harness are built first, as by the scripts
    of the engine; the program itself has to be built already (pnpm build).

    -Patience makes every wait that many times as long, for a machine that is slower than a
    developer's (see scripts\smoke-test.ps1). When a check fails, the test says what it can find
    out from outside about the program, and prints what the program wrote to its own log.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\desktop-e2e.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\desktop-e2e.ps1 -SkipBuild -Patience 8
#>
[CmdletBinding()]
param(
    # How many times as long as on a developer's machine every wait may last.
    [ValidateRange(1, 60)][double]$Patience = 1,
    # Use the test server as it was built before.
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")
Set-Patience $Patience
$startedAt = [DateTime]::UtcNow

$argumentsVariable = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"
if ([Environment]::GetEnvironmentVariable($argumentsVariable)) {
    throw "$argumentsVariable is set. The WebView would not be the one the program starts on its own. Clear it first."
}
Assert-ProgramNotRunning
# The program is looked for before anything is built or started.
$null = Get-ProgramPath
$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild

$checks = New-CheckList
Add-PatienceCheck $checks $PSBoundParameters
# What the application's folder of the user looks like before anything is started.
$ownBefore = Get-OwnFolderState
$folders = New-RunFolders -Name "e2e"
$deliveryReport = Join-Path $folders "delivery-report.json"

# How often an event of one name was handed to a window, and how often it could not be, as a
# delivery report has it. A name that is not in the report was never sent.
function Get-Delivered {
    param([Parameter(Mandatory)]$Report, [Parameter(Mandatory)][string]$Name)
    $row = @($Report.events | Where-Object { $_.event -eq $Name }) | Select-Object -First 1
    if ($null -eq $row) {
        return [pscustomobject]@{ Delivered = 0; NotDelivered = 0 }
    }
    return [pscustomobject]@{ Delivered = [long]$row.delivered; NotDelivered = [long]$row.not_delivered }
}

# What a delivery report says was handed to a window in the whole seconds between two moments,
# of events of one name or of every name: how many seconds those are, and how many events. The
# moments are in milliseconds since 1970, by the clock of the system, as the report's seconds are.
function Get-HandedOver {
    param(
        [Parameter(Mandatory)]$Report,
        [Parameter(Mandatory)][long]$From,
        [Parameter(Mandatory)][long]$To,
        [string]$Name = ""
    )
    $first = [long][Math]::Ceiling($From / 1000.0)
    $last = [long][Math]::Floor($To / 1000.0) - 1
    $delivered = 0L
    foreach ($row in @($Report.seconds)) {
        $second = [long]$row.unix_s
        if ($second -ge $first -and $second -le $last -and ($Name -eq "" -or $row.event -eq $Name)) {
            $delivered += [long]$row.delivered
        }
    }
    return [pscustomobject]@{ Seconds = [Math]::Max(0L, $last - $first + 1); Delivered = $delivered }
}

function Get-UnixMilliseconds {
    return [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
}

# Where the keys go at this moment: what kind of element has them and what it is called, and
# whether it belongs to the program, which is its own process and those of its WebView.
function Get-KeyboardFocus {
    param([Parameter(Mandatory)][System.Diagnostics.Process]$Program)
    try {
        $focused = [System.Windows.Automation.AutomationElement]::FocusedElement
        $kind = $focused.Current.ControlType.ProgrammaticName -replace "^ControlType\.", ""
        $owner = [int]$focused.Current.ProcessId
        $ofTheProgram = $owner -eq $Program.Id -or @(Get-WebViewProcesses | Where-Object { [int]$_.ProcessId -eq $owner }).Count -gt 0
        return [pscustomobject]@{ On = "$kind '$($focused.Current.Name)'"; OfTheProgram = $ofTheProgram }
    } catch {
        return [pscustomobject]@{ On = "nothing that can be read"; OfTheProgram = $false }
    }
}

# The file of the test server: a quarter of a gibibyte, at a quarter of a mebibyte a second. The
# download of it is at work for as long as this test runs, on any machine.
$fileSize = 268435456
$fileRate = 262144
# A rate as the status bar writes it.
$rateText = '^\d+(\.\d)? (B|KiB|MiB|GiB)/s$'

# Named before anything can fail, for what is said about a run that stopped early.
$server = $null
$service = $null
$program = $null
$window = $null
try {
    # --- The test server -----------------------------------------------------------------------
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$fileSize", "--rate-total", "$fileRate")
    $serves = $server.Info
    Add-Check $checks "the test server listens on the loopback interface and says what it serves" (
        "$($serves.address)" -match '^127\.0\.0\.1:\d+$' -and [long]$serves.size -eq $fileSize -and
        "$($serves.sha256)" -match '^[0-9a-f]{64}$') "$($serves.size) bytes at $($serves.address), at most $fileRate a second"

    # --- A download is put on record before the program starts ---------------------------------
    # The window cannot add one yet. The engine's own service can, on the data folder the
    # program is about to use: what it leaves there is what the program's engine finds.
    $data = Join-Path $folders "data"
    $destination = Join-Path $folders "downloads"
    $null = New-Item -ItemType Directory -Force -Path $destination
    $service = Start-EngineService -Path $programs.Harness -DataDir $data
    $null = Send-ServiceHello -Service $service
    # To the server of the script, whatever this machine is set to. The setting is on record.
    $null = Get-ServiceResult -Service $service -Method "settings.set" -Params @{ engine = @{ proxy = @{ kind = "none" } } }
    $null = Get-ServiceResult -Service $service -Method "events.subscribe" -Params @{ topics = @("downloads") }
    $added = Get-ServiceResult -Service $service -Method "downloads.add" -Params @{
        url     = $serves.url
        options = @{ folder = $destination; file_name = "from-the-test-server.bin" }
    }
    $id = [long]$added.id
    $fetched = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "downloading" -TimeoutSeconds (
        [int][Math]::Ceiling((Get-Patient 30000) / 1000))
    $ended = Stop-EngineService -Service $service
    # The service has ended: what it said last is looked through, and nothing is waited for.
    $queued = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "queued" -TimeoutSeconds 1
    $service = $null
    Add-Check $checks "a download is on record before the program starts: the engine's service fetched it for a moment and queued it again as it ended" (
        $null -ne $fetched -and $null -ne $queued -and $ended.ExitCode -eq 0) "number $id; the service ended with exit code $($ended.ExitCode)"

    # --- Start ---------------------------------------------------------------------------------
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $program = Start-Program -Arguments @("--delivery-report", $deliveryReport)
    $window = Wait-MainWindow -ProcessId $program.Id
    Add-Check $checks "the program starts and shows its window" ($null -ne $window) "$($watch.ElapsedMilliseconds) ms"
    if ($null -eq $window) {
        throw "The program showed no window."
    }
    $status = Wait-EngineStatus -Window $window
    $said = "nothing"
    if ($status) {
        $said = "$status"
    }
    Add-Check $checks "the interface connects to the engine" ([bool]$status) "$said, $($watch.ElapsedMilliseconds) ms after the start"
    if (-not $status) {
        throw "The interface did not connect to the engine."
    }

    # --- The download at work, in the status bar -----------------------------------------------
    $counted = Wait-PageText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 15000
    Add-Check $checks "the status bar says that one download is at work: the engine took up what was on record, and the page had it counted" (
        [bool]$counted) "$($watch.ElapsedMilliseconds) ms after the start"
    $rate = Wait-PageText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    Add-Check $checks "beside it the status bar shows a rate, which the page can only have from the numbers the engine sends" (
        [bool]$rate) "$rate"

    # --- Seen, minimised, and seen again -------------------------------------------------------
    # The moments are kept, and laid beside the program's delivery report when it has ended.
    $seenFrom = Get-UnixMilliseconds
    Start-Sleep -Milliseconds 3500
    $seenTo = Get-UnixMilliseconds
    # A button of the page is given the keys, to see where they are when the window is back. It
    # has them for as short a time as this takes, a moment before the window goes away and a
    # moment after it is back: on a machine somebody works at, every key that person presses
    # meanwhile goes to this window. What has the keys now gets them back.
    $before = Get-HolderOfTheKeys
    $hadTheKeys = $false
    try {
        $holder = Find-PageElement -Window $window -Name "Settings" -Kind "Button"
        $holder.SetFocus()
        $hadTheKeys = [bool](Wait-Until -TimeoutMilliseconds 2000 -Condition { $holder.Current.HasKeyboardFocus })
    } catch {
        # A system that lets no script move the keys says so here, and the check below says
        # that it could not judge.
        Write-Host "  the keys could not be given to a button of the page: $_"
    }
    $servedBefore = Get-ServedBytes -Server $server
    Set-WindowMinimized -Window $window
    $minimisedAt = Get-UnixMilliseconds
    # The page hears that it cannot be seen, and tells the engine to stop sending: a moment.
    Start-Sleep -Milliseconds (Get-Patient 1500)
    $stateAtFirst = Get-WindowVisualState -Window $window
    $unseenFrom = Get-UnixMilliseconds
    Start-Sleep -Milliseconds 4500
    $unseenTo = Get-UnixMilliseconds
    $stateAtLast = Get-WindowVisualState -Window $window
    $servedAfter = Get-ServedBytes -Server $server
    Set-WindowRestored -Window $window
    # The page was hidden and shown again by the program itself. Whoever works with the keys must
    # find them where they were: on the button of the page, and not on a window that passes
    # none of them on. Where the system does not give the window the keys back at all, because
    # it lets no script bring a window to the front, there is nothing to judge.
    $backOnTheButton = [bool](Wait-Until -TimeoutMilliseconds 3000 -Condition {
        $again = Find-PageElement -Window $window -Name "Settings" -Kind "Button"
        $null -ne $again -and $again.Current.HasKeyboardFocus
    })
    $keys = Get-KeyboardFocus -Program $program
    $givenBack = Set-HolderOfTheKeys -Holder $before
    # What the checks below say of a minimised window holds only if it was one all that time:
    # a key or a click that was meant for another window can bring this one back.
    Add-Check $checks "the window is minimised, and stays so until this script brings it back" (
        $stateAtFirst -eq "Minimized" -and $stateAtLast -eq "Minimized") "a moment after: $stateAtFirst; before it is brought back: $stateAtLast"
    $expected = [long](($unseenTo - $minimisedAt) / 1000.0 * $fileRate)
    Add-Check $checks "the download goes on while the window is minimised" (
        ($servedAfter - $servedBefore) -ge ($expected / 2)) "$($servedAfter - $servedBefore) bytes in $($unseenTo - $minimisedAt) ms; at the rate of the server about $expected"
    $judged = $hadTheKeys -and $keys.OfTheProgram
    $verdict = "not judged: the keys are with another program"
    if ($judged) {
        $verdict = "the keys are on $($keys.On)"
    } elseif (-not $hadTheKeys) {
        $verdict = "not judged: the button could not be given the keys before"
    }
    Add-Check $checks "brought back, the keys are where they were: on the button of the page that had them" (
        $backOnTheButton -or -not $judged) "$verdict; given back to what had them before: $givenBack"
    $rateAgain = Wait-PageText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    $stillAtWork = Wait-PageText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 5000
    Add-Check $checks "brought back, the window shows the download at work and a rate again" (
        [bool]$rateAgain -and [bool]$stillAtWork) "$stillAtWork; $rateAgain"
    $seenAgainFrom = Get-UnixMilliseconds
    Start-Sleep -Milliseconds 3500
    $seenAgainTo = Get-UnixMilliseconds

    # --- Where the run keeps its files ---------------------------------------------------------
    Invoke-PageButton -Window $window -Name "Diagnostics"
    $reported = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Get-PageTexts -Window $window | Where-Object { $_ -like "*dlm.sqlite3" } | Select-Object -First 1
    }
    $texts = Get-PageTexts -Window $window
    $expected = @(
        (Join-Path $folders "data\dlm.sqlite3"),
        (Join-Path $folders "data"),
        (Join-Path $folders "logs"),
        (Join-Path $folders "cache")
    )
    $named = @($expected | Where-Object { $texts -contains $_ })
    Add-Check $checks "the engine names its database, its data, its log and its cache in the folder of this run" (
        $named.Count -eq $expected.Count) "$reported"
    $own = Get-ApplicationFolder
    $ofTheUser = @($texts | Where-Object { "$_".StartsWith($own, [StringComparison]::OrdinalIgnoreCase) })
    Add-Check $checks "it names nothing in the application's folder of the user" ($ofTheUser.Count -eq 0)

    # --- A setting is changed, and the page is loaded again ------------------------------------
    Open-Settings -Window $window
    $atDefaults = (Test-PageOptionSelected -Window $window -Name "Follow the system") -and
        (Test-PageOptionSelected -Window $window -Name "Keep running in the tray")
    Add-Check $checks "the settings of the window are at their defaults: nobody has changed one in this data folder" $atDefaults
    Select-PageOption -Window $window -Name "Dark"
    Add-Check $checks "a setting is changed through the window, and shown once the engine has confirmed it" (
        Test-PageOptionSelected -Window $window -Name "Dark")
    Close-Settings -Window $window

    # The page is on its second view, the diagnostics. A page that is loaded again begins in its
    # first, so the view tells the page that was there from the one that follows it.
    $onDiagnostics = @(Get-PageTexts -Window $window | Where-Object { $_ -like "*dlm.sqlite3" }).Count -gt 0
    Add-Check $checks "before it is loaded again, the page shows its second view" $onDiagnostics
    $watch.Restart()
    $servedBeforeReload = Get-ServedBytes -Server $server
    Invoke-PageButton -Window $window -Name "Load the interface again"
    $again = Wait-Until -TimeoutMilliseconds 15000 -IntervalMilliseconds 100 -Condition {
        try {
            $now = Get-PageTexts -Window $window
            ($now -contains "No downloads yet") -and
            (@($now | Where-Object { $_ -like "Engine: connected*" }).Count -gt 0) -and
            (@($now | Where-Object { $_ -like "*dlm.sqlite3" }).Count -eq 0)
        } catch {
            # The page that is going away was being read. It is read again in a moment.
            $false
        }
    }
    Add-Check $checks "loaded again, the page begins in its first view and connects to the engine again" (
        [bool]$again) "$($watch.ElapsedMilliseconds) ms"
    if (-not $again) {
        throw "The page did not come back after it was loaded again."
    }
    $program.Refresh()
    Add-Check $checks "the program went on through it: the same process, and one of it" (
        -not $program.HasExited -and @(Get-RunningPrograms).Count -eq 1)

    # The new page holds nothing of the old one. What it shows of the settings it has read from
    # the engine, which went on while the page was away.
    Open-Settings -Window $window
    $readAnew = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        (Test-PageOptionSelected -Window $window -Name "Dark") -and
        (Test-PageOptionSelected -Window $window -Name "Keep running in the tray")
    }
    Add-Check $checks "the new page shows the setting that was changed: it has read it from the engine" ([bool]$readAnew)
    Close-Settings -Window $window
    # And the download, which the page before it had followed: the new one follows it for itself.
    $countedAnew = Wait-PageText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 10000
    $rateAnew = Wait-PageText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    $servedAfterReload = Get-ServedBytes -Server $server
    Add-Check $checks "the new page shows the download at work and its rate, and the download went on while the page was away" (
        [bool]$countedAnew -and [bool]$rateAnew -and $servedAfterReload -gt $servedBeforeReload) "$countedAnew; $rateAnew; $($servedAfterReload - $servedBeforeReload) bytes meanwhile"

    # --- Quit ----------------------------------------------------------------------------------
    $watch.Restart()
    $requestCode = Request-ProgramQuit
    $quitWithin = Get-Patient 10000
    $quit = $program.WaitForExit($quitWithin)
    Add-Check $checks "--quit ends the program within $($quitWithin / 1000) s, with exit code 0" (
        $quit -and $requestCode -eq 0 -and $program.ExitCode -eq 0) "$($watch.ElapsedMilliseconds) ms"
    $nothingLeft = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 200 -Condition {
        @(Get-RunningPrograms).Count -eq 0 -and @(Get-WebViewProcesses).Count -eq 0
    }
    Add-Check $checks "no process is left behind" ([bool]$nothingLeft)

    # --- What the program wrote down about the run ---------------------------------------------
    # The log is read when the program has ended: its last lines reach the file then.
    $logFile = Join-Path $folders "logs\dlm.log"
    $logLines = @()
    if (Test-Path -LiteralPath $logFile) {
        $logLines = @(Get-Content -LiteralPath $logFile)
    }
    $keptTo = @($logLines | Where-Object { $_ -like "*this run was given a folder*" })
    Add-Check $checks "the program's log is in the folder of this run, and says that the run was given one" (
        $keptTo.Count -eq 1) "lines in the log: $($logLines.Count)"
    # The first page of a window ends no session, for there is none. A page that is loaded over
    # another one ends that page's session, and the new page has to shake hands again.
    $loadedOver = @($logLines | Where-Object { $_ -like "*a page was loaded over another one*" })
    Add-Check $checks "it says once that a page was loaded over another one, whose session with the engine ended" (
        $loadedOver.Count -eq 1) "times it says so: $($loadedOver.Count)"
    # The system WebView does not hear by itself that its window was minimised: the program
    # tells its page, and says in its log that it did.
    $toldUnseen = @($logLines | Where-Object { $_ -like "*the window was minimised, and its page was told that nobody can see it*" })
    $toldSeen = @($logLines | Where-Object { $_ -like "*the window is back, and its page was told that it can be seen*" })
    Add-Check $checks "it says once that the window was minimised and its page told so, and once that the window was back" (
        $toldUnseen.Count -eq 1 -and $toldSeen.Count -eq 1) "minimised: $($toldUnseen.Count); back: $($toldSeen.Count)"

    # --- What was handed to the window ---------------------------------------------------------
    $written = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Test-Path -LiteralPath $deliveryReport
    }
    Add-Check $checks "the program wrote its delivery report when it ended" ([bool]$written)
    if ($written) {
        $report = Get-Content -LiteralPath $deliveryReport -Raw | ConvertFrom-Json
        Add-Check $checks "the report says that the page asked for its events twice: once each time it was loaded" (
            [long]$report.subscriptions -eq 2) "times it asked: $($report.subscriptions)"
        $changed = Get-Delivered -Report $report -Name "settings.changed"
        Add-Check $checks "that the changed setting was handed to the window, once" (
            $changed.Delivered -eq 1 -and $changed.NotDelivered -eq 0) "handed over: $($changed.Delivered); not handed over: $($changed.NotDelivered)"
        $numbers = Get-Delivered -Report $report -Name "download.progress"
        Add-Check $checks "that the numbers of the download were handed to the window, and none of them could not be" (
            $numbers.Delivered -gt 0 -and $numbers.NotDelivered -eq 0) "handed over: $($numbers.Delivered); not handed over: $($numbers.NotDelivered)"
        $ofTheDownload = @("settings.changed", "download.progress", "download.updated")
        $others = @($report.events | Where-Object { $ofTheDownload -notcontains $_.event } | ForEach-Object { $_.event })
        Add-Check $checks "and that nothing else was sent to the window but what happened to that download" ($others.Count -eq 0) "$($others -join ', ')"
        # Each event that was handed over has the second it was handed over in, by the clock of
        # the system.
        $from = [long][Math]::Floor([double]$report.process_started_unix_ms / 1000)
        $to = [long][Math]::Ceiling([double]$report.written_unix_ms / 1000)
        $seconds = @($report.seconds)
        $inTime = @($seconds | Where-Object { [long]$_.unix_s -ge $from -and [long]$_.unix_s -le $to })
        $inSeconds = 0
        foreach ($second in $seconds) {
            $inSeconds += [long]$second.delivered
        }
        $inAll = 0
        foreach ($row in @($report.events)) {
            $inAll += [long]$row.delivered
        }
        Add-Check $checks "every event that was handed over has its second, within the time the program ran" (
            $seconds.Count -ge 1 -and $inTime.Count -eq $seconds.Count -and $inSeconds -eq $inAll -and
            [long]$report.delivered_beyond_the_seconds -eq 0) "seconds with an event: $($seconds.Count); events: $inAll"

        # Those seconds, beside the moments at which the window was minimised and brought back.
        $whileSeen = Get-HandedOver -Report $report -From $seenFrom -To $seenTo -Name "download.progress"
        Add-Check $checks "while the window could be seen, the numbers were handed to it second after second" (
            $whileSeen.Seconds -ge 2 -and $whileSeen.Delivered -ge $whileSeen.Seconds) "$($whileSeen.Delivered) times in $($whileSeen.Seconds) whole seconds"
        $whileUnseen = Get-HandedOver -Report $report -From $unseenFrom -To $unseenTo
        Add-Check $checks "while it was minimised, nothing at all was handed to it: a page nobody sees follows no download and no numbers" (
            $whileUnseen.Seconds -ge 2 -and $whileUnseen.Delivered -eq 0) "$($whileUnseen.Delivered) events in $($whileUnseen.Seconds) whole seconds, from $($unseenFrom - $minimisedAt) ms after it was minimised"
        $seenAgain = Get-HandedOver -Report $report -From $seenAgainFrom -To $seenAgainTo -Name "download.progress"
        Add-Check $checks "brought back, it was handed the numbers second after second again" (
            $seenAgain.Seconds -ge 2 -and $seenAgain.Delivered -ge $seenAgain.Seconds) "$($seenAgain.Delivered) times in $($seenAgain.Seconds) whole seconds"
    }

    # --- What the program left on record -------------------------------------------------------
    $listed = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $data, "--events", "json") -TimeoutSeconds 60
    $onRecord = @($listed.Output -split "`r?`n" | Where-Object { $_.StartsWith("{") } | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { (Get-JsonField $_ "event") -eq "download" })
    $left = $null
    if ($onRecord.Count -ge 1) {
        $left = $onRecord[0]
    }
    Add-Check $checks "the program left the download on record as queued, with bytes it has fetched: the next start takes it up" (
        $listed.ExitCode -eq 0 -and $onRecord.Count -eq 1 -and (Get-JsonField $left "state") -eq "queued" -and
        [long](Get-JsonField $left "bytes") -gt 0 -and [long](Get-JsonField $left "bytes") -lt $fileSize) "state: $(Get-JsonField $left 'state'), bytes: $(Get-JsonField $left 'bytes')"

    # --- What the test server saw --------------------------------------------------------------
    $account = Stop-FaultServer -Server $server
    $server = $null
    $asked = "it gave no account"
    if ($null -ne $account) {
        $asked = "$($account.requests) requests on $($account.connections) connections"
    }
    Add-Check $checks "the test server was asked for the file of that download, and for nothing an engine must not ask" (
        $null -ne $account -and [long]$account.requests -ge 2 -and [long]$account.violations -eq 0) $asked
} catch {
    Add-Check $checks "the test ran to its end" $false "$_"
    # Where the test stopped, the window may show why.
    $shown = $null
    if ($null -ne $program -and -not $program.HasExited) {
        $shown = Get-MainWindow -ProcessId $program.Id
    }
    Write-PageDiagnostics -Program $program -Window $shown
} finally {
    Stop-ProgramQuietly
    if ($null -ne $service) {
        Stop-EngineServiceByForce $service
    }
    if ($null -ne $server) {
        $null = Stop-FaultServer -Server $server
    }
}

# Everything above ran on the folder of this test. The application's folder of the user must be
# what it was before: not made if it was not there, and no file in it written.
Add-OwnFolderCheck $checks $ownBefore

$exitCode = Complete-CheckList $checks "end-to-end test"
if ($exitCode -ne 0) {
    Write-ProgramLog -Since $startedAt
    Write-Host "the folder of this run is kept: $(Hide-UserFolder $folders)"
} else {
    $null = Wait-WebViewEnded
    Remove-RunFolders
}
exit $exitCode
