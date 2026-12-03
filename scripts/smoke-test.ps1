<#
.SYNOPSIS
    Starts the built program and checks, from the outside, that it behaves as a desktop program should.

.DESCRIPTION
    Covers the life cycle (start, close to the tray, second launch, quit), the two settings and their
    persistence, and what the diagnostics view reports. The window is read and operated through
    UI Automation, so the test sees and presses what a screen reader user would.

    The program's window opens and closes several times while this runs. Nothing is installed and
    no elevation is needed. The test changes the two settings and puts them back.

    What it cannot check: that the tray icon is visible, and how the themes look.

    The waits of the test were chosen on a developer's machine, where the page is there half a
    second after the program was started. -Patience makes every one of them that many times as
    long, for a machine that is slower: the workflow passes it, because a runner starts the system
    WebView for the first time in its life and takes many times as long over it. A check that names
    a time, such as how long quitting may take, names the time this run allowed.

    When a check fails, the test says what it can find out from outside: whether the program still
    runs, the processes of its WebView, what UI Automation shows below the window, and, at the end,
    what the program wrote to its own log during the run.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\smoke-test.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\smoke-test.ps1 -Patience 8
#>
[CmdletBinding()]
param(
    # How many times as long as on a developer's machine every wait may last.
    [ValidateRange(1, 60)][double]$Patience = 1
)

. (Join-Path $PSScriptRoot "common.ps1")
Set-Patience $Patience

$startedAt = [DateTime]::UtcNow
$checks = New-CheckList
$configuration = Get-ShellConfiguration
$databaseFile = Join-Path (Get-ApplicationFolder) "data\dlm.sqlite3"

function Wait-EngineStatus {
    param($Window)
    return Wait-Until -TimeoutMilliseconds 15000 -IntervalMilliseconds 100 -Condition {
        Get-PageTexts -Window $Window | Where-Object { $_ -like "Engine: connected*" } | Select-Object -First 1
    }
}

function Open-Settings {
    param($Window)
    Invoke-PageButton -Window $Window -Name "Settings"
    $ready = Wait-PageElement -Window $Window -Name "Follow the system" -Kind "RadioButton"
    if ($null -eq $ready) {
        throw "The settings dialog did not open."
    }
}

function Close-Settings {
    param($Window)
    Invoke-PageButton -Window $Window -Name "Close"
    $closed = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        -not (Find-PageElement -Window $Window -Name "Follow the system" -Kind "RadioButton")
    }
    if (-not $closed) {
        throw "The settings dialog did not close."
    }
}

Assert-ProgramNotRunning
# Named before anything can fail, for what is said about a run that stopped early.
$program = $null
$window = $null
try {
    # --- Start -------------------------------------------------------------------------------
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $program = Start-Program
    $window = Wait-MainWindow -ProcessId $program.Id
    Add-Check $checks "the program starts and shows its window" ($null -ne $window) "$($watch.ElapsedMilliseconds) ms"
    if ($null -eq $window) {
        throw "The program showed no window."
    }
    Add-Check $checks "the window carries the configured name" ($window.Current.Name -eq $configuration.productName) $window.Current.Name

    $status = Wait-EngineStatus -Window $window
    $said = "nothing"
    if ($status) {
        $said = "$status"
    }
    Add-Check $checks "the interface connects to the engine" ([bool]$status) "$said, $($watch.ElapsedMilliseconds) ms after the start"
    if (-not $status) {
        Write-PageDiagnostics -Program $program -Window $window
    }
    $texts = Get-PageTexts -Window $window
    Add-Check $checks "the page says there is no download engine yet" ($texts -contains "No downloads yet")

    # --- Diagnostics -------------------------------------------------------------------------
    Invoke-PageButton -Window $window -Name "Diagnostics"
    $reported = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Get-PageTexts -Window $window | Where-Object { $_ -like "*dlm.sqlite3" } | Select-Object -First 1
    }
    Add-Check $checks "diagnostics report the database in the application's own folder" ($reported -eq $databaseFile) "$reported"
    Add-Check $checks "that folder is not a roaming or synchronised one" ("$reported" -notmatch "Roaming|OneDrive")
    Add-Check $checks "the database file exists where the engine says it is" (Test-Path -LiteralPath $databaseFile)
    Invoke-PageButton -Window $window -Name "Downloads"

    # --- The settings must be at their defaults for the rest of the test ----------------------
    Open-Settings -Window $window
    $atDefaults = (Test-PageOptionSelected -Window $window -Name "Follow the system") -and
        (Test-PageOptionSelected -Window $window -Name "Keep running in the tray")
    Add-Check $checks "the settings are at their defaults" $atDefaults
    Close-Settings -Window $window
    if (-not $atDefaults) {
        throw "Restore the default settings (or run scripts\clean-dev-data.ps1) and run this test again."
    }

    # --- Close to the tray -------------------------------------------------------------------
    Close-Window -Window $window
    $windowGone = Wait-Until -TimeoutMilliseconds 5000 -Condition { -not (Get-MainWindow -ProcessId $program.Id) }
    Start-Sleep -Milliseconds (Get-Patient 1500)
    $program.Refresh()
    Add-Check $checks "closing the window leaves the program running" (-not $program.HasExited)
    Add-Check $checks "the window is gone" ([bool]$windowGone)
    $webViewGone = Wait-Until -TimeoutMilliseconds 8000 -IntervalMilliseconds 200 -Condition { @(Get-WebViewProcesses).Count -eq 0 }
    Add-Check $checks "the system WebView's processes end with the window" ([bool]$webViewGone)

    # --- A second launch ---------------------------------------------------------------------
    $second = Start-Program
    $secondExited = $second.WaitForExit((Get-Patient 10000))
    Add-Check $checks "a second launch exits by itself" ($secondExited -and $second.ExitCode -eq 0) "exit code $($second.ExitCode)"
    $window = Wait-MainWindow -ProcessId $program.Id -TimeoutMilliseconds 10000
    Add-Check $checks "the second launch brings the window back in the first instance" ($null -ne $window)
    Add-Check $checks "exactly one instance is running" (@(Get-RunningPrograms).Count -eq 1)
    if ($null -eq $window) {
        throw "The window did not come back."
    }
    $status = Wait-EngineStatus -Window $window
    Add-Check $checks "the new window connects to the same running engine" ([bool]$status)

    # --- Settings take effect ----------------------------------------------------------------
    Open-Settings -Window $window
    Select-PageOption -Window $window -Name "Dark"
    Select-PageOption -Window $window -Name "Quit the application"
    $shown = (Test-PageOptionSelected -Window $window -Name "Dark") -and
        (Test-PageOptionSelected -Window $window -Name "Quit the application")
    Add-Check $checks "changed settings are shown once the engine has confirmed them" $shown
    Close-Settings -Window $window

    Close-Window -Window $window
    $quitOnClose = $program.WaitForExit((Get-Patient 10000))
    Add-Check $checks "with the close button set to quit, closing the window quits the program" $quitOnClose
    if ($quitOnClose) {
        Add-Check $checks "it exits with code 0" ($program.ExitCode -eq 0) "exit code $($program.ExitCode)"
    }
    $nothingLeft = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 200 -Condition {
        @(Get-RunningPrograms).Count -eq 0 -and @(Get-WebViewProcesses).Count -eq 0
    }
    Add-Check $checks "no process is left behind" ([bool]$nothingLeft)

    # --- Settings persist --------------------------------------------------------------------
    $program = Start-Program
    $window = Wait-MainWindow -ProcessId $program.Id
    if ($null -eq $window) {
        throw "The program showed no window after the restart."
    }
    $null = Wait-EngineStatus -Window $window
    Open-Settings -Window $window
    $persisted = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        (Test-PageOptionSelected -Window $window -Name "Dark") -and
        (Test-PageOptionSelected -Window $window -Name "Quit the application")
    }
    Add-Check $checks "both settings are still in place after a restart" ([bool]$persisted)

    Select-PageOption -Window $window -Name "Follow the system"
    Select-PageOption -Window $window -Name "Keep running in the tray"
    $restored = (Test-PageOptionSelected -Window $window -Name "Follow the system") -and
        (Test-PageOptionSelected -Window $window -Name "Keep running in the tray")
    Add-Check $checks "the default settings are restored" $restored
    Close-Settings -Window $window

    # --- Quit --------------------------------------------------------------------------------
    $watch.Restart()
    $requestCode = Request-ProgramQuit
    $quitWithin = Get-Patient 5000
    $quit = $program.WaitForExit($quitWithin)
    Add-Check $checks "--quit ends the program within $($quitWithin / 1000) s" $quit "$($watch.ElapsedMilliseconds) ms"
    Add-Check $checks "the quit request and the program both exit with code 0" ($quit -and $requestCode -eq 0 -and $program.ExitCode -eq 0)
    $nothingLeft = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 200 -Condition {
        @(Get-RunningPrograms).Count -eq 0 -and @(Get-WebViewProcesses).Count -eq 0
    }
    Add-Check $checks "no child process is left" ([bool]$nothingLeft)
    Add-Check $checks "the database was closed cleanly: no write-ahead log remains" (-not (Test-Path -LiteralPath "$databaseFile-wal"))

    # --- Quit with nothing running -----------------------------------------------------------
    $lonely = Start-Program -Arguments @("--quit")
    $lonelyExited = $lonely.WaitForExit((Get-Patient 10000))
    Start-Sleep -Milliseconds (Get-Patient 500)
    Add-Check $checks "--quit with nothing running exits at once and starts nothing" (
        $lonelyExited -and $lonely.ExitCode -eq 0 -and @(Get-RunningPrograms).Count -eq 0)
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
}

$exitCode = Complete-CheckList $checks "smoke test"
if ($exitCode -ne 0) {
    Write-ProgramLog -Since $startedAt
}
exit $exitCode
