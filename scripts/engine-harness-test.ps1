<#
.SYNOPSIS
    Runs the built `dlm-engine` against the test server, each in a process of its own, and checks
    the exit code and the result of every kind of outcome.

.DESCRIPTION
    The engine's tests run it inside the test program. This script checks the program that is
    actually built: its command line, its exit codes, and that the file it leaves behind has the
    SHA-256 of what the server generated.

    Its last part is about connections. A second test server gives every connection one mebibyte
    per second, and two downloads of its file run at the same time: one as it comes, which must
    add a connection by itself and be the faster for it, and one held to a single connection with
    `--max-connections 1`. The server's count of connections must be the sum of what the two
    downloads say they opened. This part takes about twenty seconds, because a connection is
    added only to a download that will last.

    Both programs talk over the loopback interface only. Files are written below `target\tmp` and
    removed at the end. Nothing is installed and no elevation is needed.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-harness-test.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-harness-test.ps1 -Profile release -SkipBuild
#>
[CmdletBinding()]
param(
    [ValidateSet("debug", "release")][string]$Profile = "debug",
    # Use the programs as they were last built.
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

$programs = Build-EnginePrograms -Profile $Profile -SkipBuild:$SkipBuild
$scratch = New-ScratchFolder -Name "engine-harness-test"
$checks = New-CheckList
$size = 3 * 1024 * 1024 + 17
$server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$size", "--seed", "8")
$base = "http://$($server.Info.address)"
# The server of the last part: started there, and stopped at the end whatever happens.
$limited = $null
$exitCode = 1

# Starts `download` into a folder of its own and returns at once.
function Start-Download {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Url,
        [string[]]$Options = @(),
        [string]$Folder
    )
    if (-not $Folder) {
        $Folder = Join-Path $scratch $Name
        $null = New-Item -ItemType Directory -Force -Path $Folder
    }
    $started = Start-Harness -Path $programs.Harness -Arguments (@("download", $Url, "--dir", $Folder, "--events", "none") + $Options)
    $started | Add-Member -NotePropertyName Folder -NotePropertyValue $Folder
    return $started
}

# Waits for a download that Start-Download started and returns the result with its folder.
function Complete-Download {
    param([Parameter(Mandatory)]$Started)
    $result = Wait-Harness -Started $Started
    $result | Add-Member -NotePropertyName Folder -NotePropertyValue $Started.Folder
    return $result
}

# Runs `download` into a folder of its own and returns the result with that folder.
function Invoke-Download {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Url,
        [string[]]$Options = @(),
        [string]$Folder
    )
    return Complete-Download (Start-Download -Name $Name -Url $Url -Options $Options -Folder $Folder)
}

function Get-Field {
    param($Object, [Parameter(Mandatory)][string]$Name)
    if ($null -eq $Object -or $null -eq $Object.PSObject.Properties[$Name]) {
        return $null
    }
    return $Object.$Name
}

try {
    # --- completed --------------------------------------------------------------------------------
    $run = Invoke-Download -Name "completed" -Url "$base/file.bin"
    $file = Join-Path $run.Folder "file.bin"
    Add-Check $checks "a download completes with exit code 0" ($run.ExitCode -eq 0) "exit code $($run.ExitCode)"
    Add-Check $checks "the file has the SHA-256 of what the server generated" `
        ((Test-Path -LiteralPath $file) -and ((Get-Sha256 $file) -eq $server.Info.sha256))
    Add-Check $checks "the final object names the outcome, the size and the integrity level" `
        ((Get-Field $run.Last "outcome") -eq "completed" -and (Get-Field $run.Last "bytes") -eq $size -and
        (Get-Field $run.Last "integrity") -eq "size_verified")
    # `connected` is where answers came from; `requested` is everything a request was sent
    # towards, answered or not. Both must name the test server alone.
    $connected = @(Get-Field $run.Last "connected")
    $requested = @(Get-Field $run.Last "requested")
    Add-Check $checks "the harness reached out to the test server and to nothing else" `
        ($connected.Count -eq 1 -and $connected[0] -eq $server.Info.address -and
        $requested.Count -eq 1 -and $requested[0] -eq $server.Info.address) ($requested -join ", ")
    Add-Check $checks "the folder holds the finished file and nothing else" `
        (@(Get-ChildItem -LiteralPath $run.Folder -Force).Count -eq 1)
    Add-Check $checks "a small file comes over one connection, in the Balanced mode unless another is named" `
        ((Get-Field $run.Last "most_connections") -eq 1 -and (Get-Field $run.Last "connections_opened") -eq 1 -and
        (Get-Field $run.Last "resource_mode") -eq "balanced" -and $null -eq (Get-Field $run.Last "max_connections")) `
        "most at once: $(Get-Field $run.Last 'most_connections'), mode: $(Get-Field $run.Last 'resource_mode')"

    $run = Invoke-Download -Name "economy" -Url "$base/file.bin" -Options @("--mode", "economy", "--max-connections", "2")
    $pool = Get-Field $run.Last "pool"
    Add-Check $checks "--mode economy reaches the engine: its buffers are sixteen of 256 KiB" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "resource_mode") -eq "economy" -and
        (Get-Field $run.Last "max_connections") -eq 2 -and
        (Get-Field $pool "block_size") -eq 262144 -and (Get-Field $pool "capacity") -eq 16) `
        "mode: $(Get-Field $run.Last 'resource_mode'), block: $(Get-Field $pool 'block_size')"

    $run = Invoke-Download -Name "verified" -Url "$base/file.bin" -Options @("--sha256", $server.Info.sha256)
    Add-Check $checks "a matching checksum completes as hash_verified" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "integrity") -eq "hash_verified")

    $run = Invoke-Download -Name "redirected" -Url "$base/redirect/3" -Options @("--name", "after redirects.bin")
    Add-Check $checks "redirects are followed" `
        ($run.ExitCode -eq 0 -and (Get-Sha256 (Join-Path $run.Folder "after redirects.bin")) -eq $server.Info.sha256)

    # --- checksum mismatch ------------------------------------------------------------------------
    $wrong = "0" * 64
    $run = Invoke-Download -Name "mismatch" -Url "$base/file.bin" -Options @("--sha256", $wrong)
    $left = @(Get-ChildItem -LiteralPath $run.Folder -Force)
    Add-Check $checks "a checksum that does not match exits with 4" ($run.ExitCode -eq 4) "exit code $($run.ExitCode)"
    Add-Check $checks "the file that failed its checksum is kept as a partial file, not under its name" `
        ($left.Count -eq 1 -and $left[0].Name.EndsWith(".dlmpart"))

    # --- failed -----------------------------------------------------------------------------------
    $run = Invoke-Download -Name "missing" -Url "$base/status/404"
    Add-Check $checks "a missing file exits with 1" `
        ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "http_404") "exit code $($run.ExitCode)"
    Add-Check $checks "a failed download leaves nothing behind" (@(Get-ChildItem -LiteralPath $run.Folder -Force).Count -eq 0)

    $run = Invoke-Download -Name "too-many-redirects" -Url "$base/redirect/11"
    Add-Check $checks "eleven redirects exit with 1 (redirect_limit)" `
        ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "redirect_limit")

    $run = Invoke-Download -Name "reset" -Url "$base/reset" -Options @("--max-attempts", "0")
    Add-Check $checks "a reset with no retries allowed exits with 1 (net_reset)" `
        ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "net_reset")

    $run = Invoke-Download -Name "capped" -Url "$base/file.bin" -Options @("--max-bytes", "1000")
    Add-Check $checks "a file larger than --max-bytes exits with 1 (size_limit)" `
        ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "size_limit")

    $run = Invoke-Download -Name "no-such-folder" -Url "$base/file.bin" -Folder (Join-Path $scratch "does-not-exist")
    Add-Check $checks "a destination that does not exist exits with 1 (path_invalid)" `
        ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "path_invalid")

    # --- a decision is needed ---------------------------------------------------------------------
    $run = Invoke-Download -Name "credentials" -Url "$base/status/401"
    Add-Check $checks "a request for credentials exits with 3" `
        ($run.ExitCode -eq 3 -and (Get-Field $run.Last "kind") -eq "credentials") "exit code $($run.ExitCode)"

    $taken = Join-Path $scratch "taken"
    $null = New-Item -ItemType Directory -Force -Path $taken
    Set-Content -LiteralPath (Join-Path $taken "file.bin") -Value "already here" -Encoding ASCII
    $run = Invoke-Download -Name "taken" -Url "$base/file.bin" -Folder $taken
    Add-Check $checks "an existing file exits with 3 and is left as it was" `
        ($run.ExitCode -eq 3 -and (Get-Field $run.Last "kind") -eq "file_exists" -and
        (Get-Content -LiteralPath (Join-Path $taken "file.bin") -Raw).Trim() -eq "already here")

    $run = Invoke-Download -Name "taken-skip" -Url "$base/file.bin" -Folder $taken -Options @("--on-conflict", "skip")
    Add-Check $checks "with --on-conflict skip the same case exits with 0 and downloads nothing" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "outcome") -eq "skipped")

    $run = Invoke-Download -Name "taken-rename" -Url "$base/file.bin" -Folder $taken -Options @("--on-conflict", "rename")
    Add-Check $checks "with --on-conflict rename the file gets a numbered name" `
        ($run.ExitCode -eq 0 -and (Test-Path -LiteralPath (Join-Path $taken "file (1).bin")))

    # --- the command line -------------------------------------------------------------------------
    foreach ($case in @(
            @{ Name = "no command"; Arguments = @() },
            @{ Name = "no --dir"; Arguments = @("download", "$base/file.bin") },
            @{ Name = "an unknown option"; Arguments = @("download", "$base/file.bin", "--dir", $scratch, "--speed", "fast") },
            @{ Name = "--trust-root in a plain build"; Arguments = @("download", "$base/file.bin", "--dir", $scratch, "--trust-root", "3082") },
            @{ Name = "a mode that does not exist"; Arguments = @("download", "$base/file.bin", "--dir", $scratch, "--mode", "turbo") },
            @{ Name = "a ceiling of no connections"; Arguments = @("download", "$base/file.bin", "--dir", $scratch, "--max-connections", "0") },
            @{ Name = "--connections in a plain build"; Arguments = @("download", "$base/file.bin", "--dir", $scratch, "--connections", "8") },
            @{ Name = "--threads in a plain build"; Arguments = @("download", "$base/file.bin", "--dir", $scratch, "--threads", "4") }
        )) {
        $run = Invoke-Harness -Path $programs.Harness -Arguments $case.Arguments
        Add-Check $checks "a wrong command line exits with 2 and prints the usage: $($case.Name)" `
            ($run.ExitCode -eq 2 -and $run.Errors.Contains("Usage:") -and $run.Output -eq "") "exit code $($run.ExitCode)"
    }
    $run = Invoke-Harness -Path $programs.Harness -Arguments @("--help")
    Add-Check $checks "--help prints the usage and exits with 0" ($run.ExitCode -eq 0 -and $run.Output.Contains("Exit codes:"))
    $run = Invoke-Harness -Path $programs.Harness -Arguments @("--version")
    Add-Check $checks "--version names the program and no measurement build" `
        ($run.ExitCode -eq 0 -and $run.Output -match '^dlm-engine \d+\.\d+\.\d+\s*$') $run.Output.Trim()

    # --- inspect ----------------------------------------------------------------------------------
    $run = Invoke-Harness -Path $programs.Harness -Arguments @("inspect", "$base/file.bin", "--events", "json")
    Add-Check $checks "inspect reports the name and the size, and exits with 0" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "file_name") -eq "file.bin" -and (Get-Field $run.Last "total") -eq $size)
    $run = Invoke-Harness -Path $programs.Harness -Arguments @("inspect", "$base/status/404", "--events", "json")
    Add-Check $checks "inspect of a missing file exits with 1" ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "http_404")

    # --- what the server saw ----------------------------------------------------------------------
    $summary = Stop-FaultServer $server
    Add-Check $checks "the server received nothing but GET and HEAD requests without a body" `
        ($null -ne $summary -and $summary.violations -eq 0) "requests: $(Get-Field $summary 'requests'), connections: $(Get-Field $summary 'connections')"

    # --- several connections ----------------------------------------------------------------------
    # A server that gives every connection one mebibyte per second, and a file that lasts long
    # enough at that speed for a second connection to pay. Two downloads of it run at the same
    # time: one as it comes, and one held to a single connection.
    $limitedSize = 20 * 1024 * 1024
    $limited = Start-FaultServer -Path $programs.Server -Arguments @(
        "--size", "$limitedSize", "--seed", "9", "--rate-per-connection", "1048576")
    $free = Start-Download -Name "left-to-itself" -Url $limited.Info.url
    $held = Start-Download -Name "held-to-one" -Url $limited.Info.url -Options @("--max-connections", "1")
    $free = Complete-Download $free
    $held = Complete-Download $held
    $limitedSummary = Stop-FaultServer $limited

    $freeMost = [int](Get-Field $free.Last "most_connections")
    $heldMost = [int](Get-Field $held.Last "most_connections")
    $freeOpened = [int](Get-Field $free.Last "connections_opened")
    $heldOpened = [int](Get-Field $held.Last "connections_opened")
    $freeSeconds = [Math]::Round([double](Get-Field $free.Last "elapsed_ms") / 1000, 1)
    $heldSeconds = [Math]::Round([double](Get-Field $held.Last "elapsed_ms") / 1000, 1)
    Add-Check $checks "both downloads complete with the SHA-256 of what the server generated" `
        ($free.ExitCode -eq 0 -and $held.ExitCode -eq 0 -and
        (Get-Sha256 (Join-Path $free.Folder "file.bin")) -eq $limited.Info.sha256 -and
        (Get-Sha256 (Join-Path $held.Folder "file.bin")) -eq $limited.Info.sha256) `
        "exit codes $($free.ExitCode) and $($held.ExitCode)"
    Add-Check $checks "left to itself, a download that lasts adds a connection, within the eight of its mode" `
        ($freeMost -ge 2 -and $freeMost -le 8) "most at once: $freeMost, opened in all: $freeOpened"
    Add-Check $checks "with --max-connections 1 the same file comes over one connection" `
        ($heldMost -eq 1 -and $heldOpened -eq 1 -and (Get-Field $held.Last "max_connections") -eq 1) `
        "most at once: $heldMost, opened in all: $heldOpened"
    Add-Check $checks "the download with more connections is the faster one" `
        ($freeSeconds -gt 0 -and $freeSeconds -lt $heldSeconds) "$freeSeconds s against $heldSeconds s"
    Add-Check $checks "the server counted the connections the two downloads say they opened, and never more at once" `
        ($null -ne $limitedSummary -and $limitedSummary.connections -eq ($freeOpened + $heldOpened) -and
        $limitedSummary.peak_connections -le ($freeMost + $heldMost) -and $limitedSummary.violations -eq 0) `
        "connections: $(Get-Field $limitedSummary 'connections'), most at once: $(Get-Field $limitedSummary 'peak_connections')"

    $exitCode = Complete-CheckList $checks "harness test"
} finally {
    $null = Stop-FaultServer $server
    if ($null -ne $limited) {
        $null = Stop-FaultServer $limited
    }
    Remove-ScratchFolder $scratch
}
exit $exitCode
