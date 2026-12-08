<#
.SYNOPSIS
    A download across a restart of Windows: the one case of recovery that no test can produce.

.DESCRIPTION
    Two steps, with a restart of Windows by the person at the machine between them
    (docs/phase-4c-plan.md, section 2.5).

      -Step before   Starts the test server on a fixed port of the loopback interface and a
                     download from it with a data folder, each in a window of its own. The file is
                     512 MiB and the server sends one MiB a second, so the download would take
                     eight and a half minutes. Restart Windows while it runs; nothing needs to be
                     closed first.

      -Step after    After the restart: starts the test server again on the same port, with the same
                     file; asks what is on record; takes the download up with `resume --all`; and
                     checks what came of it. The run must say that the database was not closed and
                     is in order, must take the download up with what was on record, must ask the
                     server for what was missing and for nothing else, and the finished file must
                     have the SHA-256 the server generated.

    A restart is not a power cut. Windows ends the programs, and what they had written reaches the
    disk; a cut loses what was not yet on the disk, which the tests play with a model
    (docs/phase-4c-plan.md, section 7.4).

    Both steps write below `target\tmp\restart-test`, which is still there after the restart, and
    the second step writes its result to `docs\reports\data\phase-4c\restart-test.txt`. Nothing is
    installed, no elevation is needed, and the server listens on this machine only.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-restart-test.ps1 -Step before

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-restart-test.ps1 -Step after
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet("before", "after")][string]$Step,
    # The port the test server listens on, in both steps.
    [int]$Port = 47821,
    [int]$Mebibytes = 512,
    # How fast the server sends before the restart. After it, it sends as fast as it can.
    [int]$MebibytesPerSecond = 1,
    # Start the two windows of the first step minimised.
    [switch]$Minimised,
    # Keep the folder of the test after the second step.
    [switch]$Keep,
    # For a trial of this script: the programs of the first step were ended by force, and Windows
    # was not restarted. The result is then written into the folder of the test and nowhere else.
    [switch]$WithoutRestart,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

$mebibyte = 1024 * 1024
$seed = 4747
$folder = Join-Path (Get-RepositoryRoot) "target\tmp\restart-test"
$data = Join-Path $folder "data"
$files = Join-Path $folder "files"
$stateFile = Join-Path $folder "state.json"
$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild

# Whether anything listens on a port of this machine.
function Test-Listening {
    param([Parameter(Mandatory)][int]$OnPort)
    return $null -ne (Get-NetTCPConnection -LocalPort $OnPort -State Listen -ErrorAction SilentlyContinue)
}

if ($Step -eq "before") {
    if (Test-Listening $Port) {
        throw "Something listens on port $Port already. Give another one with -Port."
    }
    if (Test-Path -LiteralPath $folder) {
        Remove-ScratchFolder $folder
    }
    $null = New-Item -ItemType Directory -Force -Path $files
    $bytes = [long]$Mebibytes * $mebibyte
    $style = "Normal"
    if ($Minimised) {
        $style = "Minimized"
    }
    $serverArguments = @("serve", "--size", "$bytes", "--seed", "$seed", "--port", "$Port",
        "--rate-total", "$($MebibytesPerSecond * $mebibyte)")
    $server = Start-Process -FilePath $programs.Server -ArgumentList $serverArguments -WindowStyle $style -PassThru
    foreach ($attempt in 1..50) {
        if (Test-Listening $Port) {
            break
        }
        Start-Sleep -Milliseconds 100
    }
    if (-not (Test-Listening $Port)) {
        throw "The test server did not begin to listen on port $Port."
    }
    $url = "http://127.0.0.1:$Port/file.bin"
    $harnessArguments = @("download", $url, "--dir", (ConvertTo-QuotedArgument $files),
        "--data-dir", (ConvertTo-QuotedArgument $data), "--events", "text")
    $harness = Start-Process -FilePath $programs.Harness -ArgumentList $harnessArguments -WindowStyle $style -PassThru
    [pscustomobject]@{
        started_at  = (Get-Date).ToString("s")
        port        = $Port
        bytes       = $bytes
        seed        = $seed
        url         = $url
        server_pid  = $server.Id
        harness_pid = $harness.Id
        harness     = (Invoke-Harness -Path $programs.Harness -Arguments @("--version")).Output.Trim()
    } | ConvertTo-Json | Set-Content -LiteralPath $stateFile -Encoding ASCII

    Write-Host ""
    Write-Host "A download of $Mebibytes MiB runs at $MebibytesPerSecond MiB a second, in a window of its own."
    Write-Host "Let it run for half a minute, so that its record has been brought up to date at least once."
    Write-Host "Then restart Windows while that window still counts: Start, Power, Restart."
    Write-Host "Nothing needs to be closed first."
    Write-Host ""
    Write-Host "When you have signed in again, run the second step from this folder:"
    Write-Host "    powershell -ExecutionPolicy Bypass -File scripts\engine-restart-test.ps1 -Step after"
    exit 0
}

# --- After the restart -----------------------------------------------------------------------------

if (-not (Test-Path -LiteralPath $stateFile)) {
    throw "There is no test to finish: run this script with -Step before first, and restart Windows."
}
$state = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json
$total = [long]$state.bytes
$started = [DateTime]$state.started_at
$booted = (Get-CimInstance -ClassName Win32_OperatingSystem).LastBootUpTime
$stillRunning = @(Get-Process -Id ([int]$state.server_pid), ([int]$state.harness_pid) -ErrorAction SilentlyContinue |
        Where-Object { $_.StartTime -gt $started.AddMinutes(-1) -and $_.StartTime -lt $started.AddMinutes(1) })
if ($stillRunning.Count -gt 0) {
    throw "The programs of the first step are still running: Windows has not been restarted since. Restart it, and run this step again."
}

$lines = New-Object System.Collections.Generic.List[string]
$script:failed = $false
function Add-Line {
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text)
    $lines.Add($Text)
    Write-Host $Text
}
function Add-Check {
    param([Parameter(Mandatory)][bool]$Holds, [Parameter(Mandatory)][string]$What)
    if ($Holds) {
        Add-Line "ok    $What"
    } else {
        Add-Line "FAIL  $What"
        $script:failed = $true
    }
}

Add-Line "A download across a restart of Windows (scripts\engine-restart-test.ps1), $((Get-Date).ToString('s'))"
Add-Line "The download was started at $($state.started_at) with $($state.harness). Windows was started at $($booted.ToString('s'))."
Add-Line ""
if ($WithoutRestart) {
    Add-Line "note  a trial of the script: the programs of the first step were ended by force, and Windows was not restarted"
} else {
    Add-Check ($booted -gt $started) "Windows was restarted after the download had begun"
}

$server = Start-FaultServer -Path $programs.Server -Arguments @(
    "--size", "$total", "--seed", "$($state.seed)", "--port", "$($state.port)", "--threads", "8")
$expected = $server.Info.sha256
$summary = $null
$resumed = $null
$objects = @()
$listedObjects = @()
$onRecord = @()
try {
    # What is on record, before anything is changed. This is the first program to open the
    # database after the restart, so it is the one that finds it not closed and checks it.
    $listed = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $data, "--events", "json")
    $listedObjects = @($listed.Output -split "`r?`n" | Where-Object { $_.StartsWith("{") } | ForEach-Object { $_ | ConvertFrom-Json })
    $onRecord = @($listedObjects | Where-Object { $_.event -eq "download" })
    $resumed = Invoke-Harness -Path $programs.Harness -Arguments @("resume", "--all", "--data-dir", $data, "--events", "json")
    $objects = @($resumed.Output -split "`r?`n" | Where-Object { $_.StartsWith("{") } | ForEach-Object { $_ | ConvertFrom-Json })
} finally {
    $summary = Stop-FaultServer $server
}

Add-Check ($onRecord.Count -eq 1) "one download was on record"
$recorded = [long]-1
$stoppedInOrder = $false
if ($onRecord.Count -eq 1) {
    $recorded = [long]$onRecord[0].bytes
    $stoppedInOrder = "$($onRecord[0].clean_stop)" -eq "True"
    Add-Line "      on record: state $($onRecord[0].state), $recorded bytes of $($onRecord[0].total), stopped in order: $($onRecord[0].clean_stop)"
}
$notes = @(@($listedObjects) + @($objects) | Where-Object { $_.event -eq "note" } | ForEach-Object { "$($_.text)" })
foreach ($note in $notes) {
    Add-Line "      the programs said: $note"
}
Add-Check ($resumed.ExitCode -eq 0) "the run that took the download up ended with exit code 0 (it was $($resumed.ExitCode))"
if ($stoppedInOrder) {
    Add-Line "note  the engine had ended in order before Windows went down, and its database was closed"
} else {
    $unclosed = @($notes | Where-Object { $_ -match "did not close the database" -and $_ -match "in order" }).Count -gt 0
    Add-Check $unclosed "the first program to open the database found that it had not been closed, checked it, and found it in order"
}
$takenUp = @($objects | Where-Object { $_.event -eq "resumed" })
$held = [long]0
if ($takenUp.Count -eq 1) {
    $held = [long]$takenUp[0].held
}
Add-Check ($takenUp.Count -eq 1 -and $held -gt 0 -and $held -lt $total) "the download was taken up with $held bytes of $total"
Add-Check ($held -eq $recorded) "that is what was on record"
$sent = [long]0
if ($null -ne $summary) {
    $sent = [long]$summary.bytes_served
}
Add-Check ($null -ne $summary -and $sent -eq ($total - $held)) "the server was asked for the $($total - $held) bytes that were missing and for nothing else (it sent $sent)"
Add-Check ($null -ne $summary -and $summary.violations -eq 0) "every request was a download"
$finished = @($objects | Where-Object { $_.event -eq "finished" })
$path = $null
if ($finished.Count -eq 1 -and $null -ne $finished[0].PSObject.Properties["path"]) {
    $path = $finished[0].path
}
$hashOk = $false
if ($path -and (Test-Path -LiteralPath $path)) {
    $hashOk = (Get-Item -LiteralPath $path).Length -eq $total -and (Get-Sha256 $path) -eq $expected
}
Add-Check $hashOk "the finished file has the SHA-256 the server generated ($expected)"

$resultFile = Join-Path (Get-RepositoryRoot) "docs\reports\data\phase-4c\restart-test.txt"
if ($WithoutRestart) {
    $resultFile = Join-Path $folder "result.txt"
}
$lines | Hide-UserFolder | Set-Content -LiteralPath $resultFile -Encoding ASCII
Write-Host ""
Write-Host "Written to $resultFile"
if ($script:failed) {
    Write-Host "The folder of the test is kept: $folder"
    exit 1
}
if (-not $Keep) {
    Remove-ScratchFolder $folder
}
exit 0
