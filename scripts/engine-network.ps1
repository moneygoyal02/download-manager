<#
.SYNOPSIS
    Watches the sockets of a running `dlm-engine` from outside: every connection must go to the test
    server, and the program must listen on nothing.

.DESCRIPTION
    The engine writes down what it connects to, and its tests compare that record with the test
    server. This script does not ask the engine. It asks Windows, about once a second, which
    connections and which listening or datagram sockets belong to the process, while the process
    downloads a file from the test server at a speed that makes the download last.

    What this cannot see: a connection that opens and closes between two readings. Seeing every
    connection needs a trace that only an administrator can start, which this script does not do.

    Both programs use the loopback interface only. Files are written below `target\tmp` and removed
    at the end. Nothing is installed and no elevation is needed.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-network.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-network.ps1 -Profile release -Seconds 30 -OutputFile docs\reports\data\phase-4a\engine-network.json
#>
[CmdletBinding()]
param(
    [ValidateSet("debug", "release")][string]$Profile = "debug",
    # About how long the download lasts. The server sends one mebibyte per second.
    [int]$Seconds = 20,
    # Where a summary of the readings is written, if anywhere.
    [string]$OutputFile,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

$programs = Build-EnginePrograms -Profile $Profile -SkipBuild:$SkipBuild
$scratch = New-ScratchFolder -Name "engine-network"
$checks = New-CheckList
$size = $Seconds * 1024 * 1024
$server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$size", "--seed", "5")
$serverAddress = $server.Info.address
$exitCode = 1

try {
    $harness = Start-CapturedProgram -Path $programs.Harness -CaptureErrors -Arguments @(
        "download", "http://$serverAddress/slow", "--dir", $scratch, "--name", "watched.bin", "--events", "none")
    $output = $harness.StandardOutput.ReadToEndAsync()
    $errors = $harness.StandardError.ReadToEndAsync()

    $readings = 0
    $withConnection = 0
    $remotes = @{}
    $listening = New-Object System.Collections.Generic.List[string]
    $datagram = New-Object System.Collections.Generic.List[string]
    $mostAtOnce = 0
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while (-not $harness.HasExited) {
        # Windows' own table of TCP connections and of UDP sockets, for this one process.
        $tcp = @(Get-NetTCPConnection -OwningProcess $harness.Id -ErrorAction SilentlyContinue)
        $udp = @(Get-NetUDPEndpoint -OwningProcess $harness.Id -ErrorAction SilentlyContinue)
        if ($harness.HasExited) {
            break
        }
        $readings += 1
        $connected = @($tcp | Where-Object { $_.State -ne "Listen" -and $_.State -ne "Bound" -and $_.RemotePort -ne 0 })
        if ($connected.Count -gt 0) {
            $withConnection += 1
        }
        $mostAtOnce = [Math]::Max($mostAtOnce, $connected.Count)
        foreach ($row in $connected) {
            $remote = "$($row.RemoteAddress):$($row.RemotePort)"
            $remotes[$remote] = 1 + [int]$remotes[$remote]
        }
        foreach ($row in @($tcp | Where-Object { $_.State -eq "Listen" })) {
            $listening.Add("$($row.LocalAddress):$($row.LocalPort)")
        }
        foreach ($row in $udp) {
            $datagram.Add("$($row.LocalAddress):$($row.LocalPort)")
        }
        Start-Sleep -Milliseconds 100
    }
    $harness.WaitForExit()
    $elapsed = $watch.Elapsed.TotalSeconds
    $last = $null
    $lines = @($output.Result -split "`r?`n" | Where-Object { $_ -ne "" })
    if ($lines.Count -gt 0 -and $lines[-1].StartsWith("{")) {
        $last = $lines[-1] | ConvertFrom-Json
    }
    $summary = Stop-FaultServer $server
    $file = Join-Path $scratch "watched.bin"

    Add-Check $checks "the download completed and the file has the SHA-256 the server generated" `
        ($harness.ExitCode -eq 0 -and (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $server.Info.sha256) `
        "exit code $($harness.ExitCode), $([Math]::Round($elapsed, 1)) s"
    Add-Check $checks "Windows was asked often enough to say something" ($readings -ge 10) "$readings readings"
    Add-Check $checks "a connection of the process was seen in most readings" `
        ($readings -gt 0 -and $withConnection -ge [Math]::Floor($readings * 0.8)) "$withConnection of $readings"
    $others = @($remotes.Keys | Where-Object { $_ -ne $serverAddress })
    Add-Check $checks "every connection that was seen went to the test server" `
        ($remotes.Count -eq 1 -and $others.Count -eq 0) (($remotes.Keys | Sort-Object) -join ", ")
    Add-Check $checks "never more than one connection at once" ($mostAtOnce -eq 1) "most at once: $mostAtOnce"
    Add-Check $checks "the process never listened on a TCP port" ($listening.Count -eq 0) (($listening | Sort-Object -Unique) -join ", ")
    Add-Check $checks "the process never had a UDP socket" ($datagram.Count -eq 0) (($datagram | Sort-Object -Unique) -join ", ")
    # What the engine itself wrote down: where answers came from, and everything a request was
    # sent towards, answered or not.
    $reported = @()
    $asked = @()
    if ($null -ne $last) {
        $reported = @($last.connected)
        $asked = @($last.requested)
    }
    Add-Check $checks "what the engine wrote down agrees with what Windows showed" `
        ($reported.Count -eq 1 -and $reported[0] -eq $serverAddress -and
        $asked.Count -eq 1 -and $asked[0] -eq $serverAddress) ($reported -join ", ")
    Add-Check $checks "the server saw one connection and only GET requests without a body" `
        ($null -ne $summary -and $summary.connections -eq 1 -and $summary.violations -eq 0) `
        "connections: $($summary.connections), requests: $($summary.requests)"

    if ($OutputFile) {
        $folder = Split-Path -Parent $OutputFile
        if ($folder) {
            $null = New-Item -ItemType Directory -Force -Path $folder
        }
        [pscustomobject]@{
            measured_at          = (Get-Date).ToString("s")
            profile              = $Profile
            download_seconds     = [Math]::Round($elapsed, 1)
            readings             = $readings
            readings_with_a_connection = $withConnection
            remote_endpoints     = @($remotes.Keys | Sort-Object)
            test_server          = $serverAddress
            most_connections_at_once = $mostAtOnce
            listening_sockets    = @($listening | Sort-Object -Unique)
            udp_sockets          = @($datagram | Sort-Object -Unique)
            engine_reported      = $reported
            engine_requested     = $asked
            server_connections   = $summary.connections
            server_requests      = $summary.requests
            checks_passed        = $checks.Passed
            checks_failed        = $checks.Failed
            limit                = "a connection that opens and closes between two readings is not seen"
        } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $OutputFile -Encoding ASCII
    }
    $exitCode = Complete-CheckList $checks "network watch"
} finally {
    $null = Stop-FaultServer $server
    Remove-ScratchFolder $scratch
}
exit $exitCode
