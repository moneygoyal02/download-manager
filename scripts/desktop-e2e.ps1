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

      - The test server starts and says what it serves. The program starts beside it, on the
        folder of this run, and its window connects to the engine.
      - What the engine names for its database, its data, its log and its cache lies in the
        folder of this run, and nothing of it in the application's folder of the user.
      - A setting is changed through the window. Then the page is loaded again, with the button
        the window has for it: the new page begins in its first view, connects to the engine
        again and shows the setting, which it can only have read from the engine.
      - The program quits in order. Its log says that a page was loaded over another one, whose
        session with the engine ended, and says it once. Its delivery report says that the page
        asked for its events twice, once for each time it was loaded, and that the one event
        there was, the changed setting, was handed to the window.
      - The test server was asked for nothing: the program has no download on record, and a
        program without one has nothing to say to a server.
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

# Named before anything can fail, for what is said about a run that stopped early.
$server = $null
$program = $null
$window = $null
try {
    # --- The test server -----------------------------------------------------------------------
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "1048576")
    $serves = $server.Info
    Add-Check $checks "the test server listens on the loopback interface and says what it serves" (
        "$($serves.address)" -match '^127\.0\.0\.1:\d+$' -and [long]$serves.size -eq 1048576 -and
        "$($serves.sha256)" -match '^[0-9a-f]{64}$') "$($serves.size) bytes at $($serves.address)"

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
    Add-Check $checks "the settings are at their defaults, as in every new data folder" $atDefaults
    Select-PageOption -Window $window -Name "Dark"
    Add-Check $checks "a setting is changed through the window, and shown once the engine has confirmed it" (
        Test-PageOptionSelected -Window $window -Name "Dark")
    Close-Settings -Window $window

    # The page is on its second view, the diagnostics. A page that is loaded again begins in its
    # first, so the view tells the page that was there from the one that follows it.
    $onDiagnostics = @(Get-PageTexts -Window $window | Where-Object { $_ -like "*dlm.sqlite3" }).Count -gt 0
    Add-Check $checks "before it is loaded again, the page shows its second view" $onDiagnostics
    $watch.Restart()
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
        Add-Check $checks "and that the one event there was, the changed setting, was handed to the window" (
            $changed.Delivered -eq 1 -and $changed.NotDelivered -eq 0) "handed over: $($changed.Delivered); not handed over: $($changed.NotDelivered)"
        $others = @($report.events | Where-Object { $_.event -ne "settings.changed" } | ForEach-Object { $_.event })
        Add-Check $checks "nothing else was sent to the window: it follows no download yet" ($others.Count -eq 0) "$($others -join ', ')"
        # Each event that was handed over has the second it was handed over in, by the clock of
        # the system: a later step lays these beside the moments at which it minimised and
        # closed the window.
        $from = [long][Math]::Floor([double]$report.process_started_unix_ms / 1000)
        $to = [long][Math]::Ceiling([double]$report.written_unix_ms / 1000)
        $seconds = @($report.seconds)
        $inTime = @($seconds | Where-Object { [long]$_.unix_s -ge $from -and [long]$_.unix_s -le $to })
        $counted = 0
        foreach ($second in $seconds) {
            $counted += [long]$second.delivered
        }
        Add-Check $checks "every event that was handed over has its second, within the time the program ran" (
            $seconds.Count -ge 1 -and $inTime.Count -eq $seconds.Count -and $counted -eq $changed.Delivered -and
            [long]$report.delivered_beyond_the_seconds -eq 0) "seconds with an event: $($seconds.Count)"
    }

    # --- What the test server saw --------------------------------------------------------------
    $account = Stop-FaultServer -Server $server
    $server = $null
    $asked = "it gave no account"
    if ($null -ne $account) {
        $asked = "$($account.requests) requests on $($account.connections) connections"
    }
    Add-Check $checks "the test server was asked for nothing: the program has no download on record" (
        $null -ne $account -and [long]$account.requests -eq 0 -and [long]$account.connections -eq 0 -and
        [long]$account.violations -eq 0) $asked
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
