<#
.SYNOPSIS
    Watches the sockets of a running `dlm-engine` from outside: every connection must go to the test
    server, there must never be more of them at once than the ceiling, and the program must listen
    on nothing.

.DESCRIPTION
    The engine writes down what it connects to, and its tests compare that record with the test
    server. This script does not ask the engine. It asks Windows, about twice a second, which
    connections and which listening or datagram sockets belong to the process, while the process
    downloads a file from the test server at a speed that makes the download last.

    It does so twice. The server gives every connection one mebibyte per second, so a download
    that is left to itself adds connections:

      one connection  with `--max-connections 1`: Windows and the server must see one connection
                      and no more, as in Phase 4A
      a ceiling       with `--max-connections <Ceiling>`: several connections must be seen at
                      once, and never more than the ceiling, by Windows and by the server

    What this cannot see: a connection that opens and closes between two readings. Seeing every
    connection needs a trace that only an administrator can start, which this script does not do.
    The server's own count has no such gap, and is checked beside what Windows showed.

    Reading the table of connections takes Windows longer the more closed connections it still
    remembers, which is many for two minutes after a run of the tests. The script waits for the
    table to be quick to read before it starts, for three minutes at most.

    Both programs use the loopback interface only. Files are written below `target\tmp` and removed
    at the end. Nothing is installed and no elevation is needed.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-network.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\engine-network.ps1 -Profile release -Seconds 30 -OutputFile docs\reports\data\phase-4b\engine-network.json
#>
[CmdletBinding()]
param(
    [ValidateSet("debug", "release")][string]$Profile = "debug",
    # About how long each of the two downloads lasts.
    [int]$Seconds = 20,
    # The ceiling of the second download: its `--max-connections`.
    [ValidateRange(2, 8)][int]$Ceiling = 4,
    # Where a summary of the readings is written, if anywhere.
    [string]$OutputFile,
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")

$programs = Build-EnginePrograms -Profile $Profile -SkipBuild:$SkipBuild
$scratch = New-ScratchFolder -Name "engine-network"
$checks = New-CheckList
$mebibyte = 1024 * 1024
$exitCode = 1

# A connection in one of these states has been closed by the program: it is no longer one of the
# connections the program has.
$closedStates = @("Closed", "Closing", "FinWait1", "FinWait2", "LastAck", "TimeWait", "DeleteTCB")

# How long Windows takes to list the connections of one process.
function Measure-TableReading {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $null = @(Get-NetTCPConnection -OwningProcess $PID -ErrorAction SilentlyContinue)
    return $watch.ElapsedMilliseconds
}

# Waits until the table of connections is quick to read: until then a download would be over
# before it had been looked at ten times.
function Wait-ForQuickTable {
    # The first reading also loads the commands that read the table, and says nothing about it.
    $null = Measure-TableReading
    $limit = [Diagnostics.Stopwatch]::StartNew()
    $reading = Measure-TableReading
    while ($reading -gt 1000 -and $limit.Elapsed.TotalSeconds -lt 180) {
        Write-Host ("  the table of connections takes {0} ms to read; waiting for Windows to forget closed connections" -f $reading)
        Start-Sleep -Seconds 15
        $reading = Measure-TableReading
    }
    return $reading
}

# The mebibytes a download fetches in a number of seconds at one mebibyte per second and
# connection, when it grows as the controller of the Balanced mode lets it: one connection for
# the first epoch of three seconds, and from then on more of them every other epoch, two, four,
# and then two more each time, until it has as many as it may.
function Get-MebibytesFetched {
    param([int]$InSeconds, [int]$Connections)
    $total = 0
    for ($second = 0; $second -lt $InSeconds; $second++) {
        $additions = [int][Math]::Floor(($second + 3) / 6)
        $wanted = 4 + 2 * ($additions - 2)
        if ($additions -le 2) {
            $wanted = [int][Math]::Pow(2, $additions)
        }
        $total += [Math]::Min($Connections, $wanted)
    }
    return $total
}

# One download, watched: what Windows showed, what the engine wrote down, what the server counted.
function Watch-Download {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][int]$MaxConnections,
        [Parameter(Mandatory)][long]$Bytes
    )
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$Bytes", "--seed", "5")
    $serverAddress = $server.Info.address
    $folder = Join-Path $scratch $Name
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $harness = Start-Harness -Path $programs.Harness -Arguments @(
            "download", "http://$serverAddress/slow", "--dir", $folder, "--name", "watched.bin",
            "--max-connections", "$MaxConnections", "--events", "none")
        $process = $harness.Process

        $readings = 0
        $withConnection = 0
        $remotes = @{}
        $listening = New-Object System.Collections.Generic.List[string]
        $datagram = New-Object System.Collections.Generic.List[string]
        $mostAtOnce = 0
        $watch = [Diagnostics.Stopwatch]::StartNew()
        while (-not $process.HasExited) {
            # Windows' own table of TCP connections and of UDP sockets, for this one process.
            $tcp = @(Get-NetTCPConnection -OwningProcess $process.Id -ErrorAction SilentlyContinue)
            $udp = @(Get-NetUDPEndpoint -OwningProcess $process.Id -ErrorAction SilentlyContinue)
            if ($process.HasExited) {
                break
            }
            $readings += 1
            $connected = @($tcp | Where-Object { $_.State -ne "Listen" -and $_.State -ne "Bound" -and $_.RemotePort -ne 0 })
            # The connections the program has at this moment: open, or being opened.
            $held = @($connected | Where-Object { $closedStates -notcontains "$($_.State)" })
            if ($held.Count -gt 0) {
                $withConnection += 1
            }
            $mostAtOnce = [Math]::Max($mostAtOnce, $held.Count)
            # Where connections went is asked of every one that is listed, closed ones included.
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
        $elapsed = $watch.Elapsed.TotalSeconds
        $result = Wait-Harness -Started $harness
        $summary = Stop-FaultServer $server
        $file = Join-Path $folder "watched.bin"
        # What the engine wrote down, and what the server counted. Either may be missing if a
        # program ended badly; the checks then fail on the missing number.
        $reported = @()
        $asked = @()
        $engineMost = $null
        $engineOpened = $null
        if ($null -ne $result.Last) {
            $reported = @($result.Last.connected)
            $asked = @($result.Last.requested)
            $engineMost = $result.Last.most_connections
            $engineOpened = $result.Last.connections_opened
        }
        $counted = [pscustomobject]@{ connections = $null; peak_connections = $null; requests = $null; violations = $null }
        if ($null -ne $summary) {
            $counted = $summary
        }
        return [pscustomobject]@{
            name                       = $Name
            max_connections            = $MaxConnections
            bytes                      = $Bytes
            exit_code                  = $result.ExitCode
            sha256_matches             = (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $server.Info.sha256
            download_seconds           = [Math]::Round($elapsed, 1)
            readings                   = $readings
            readings_with_a_connection = $withConnection
            remote_endpoints           = @($remotes.Keys | Sort-Object)
            test_server                = $serverAddress
            most_connections_at_once   = $mostAtOnce
            listening_sockets          = @($listening | Sort-Object -Unique)
            udp_sockets                = @($datagram | Sort-Object -Unique)
            engine_reported            = $reported
            engine_requested           = $asked
            engine_most_connections    = $engineMost
            engine_connections_opened  = $engineOpened
            server_connections         = $counted.connections
            server_most_at_once        = $counted.peak_connections
            server_requests            = $counted.requests
            server_violations          = $counted.violations
        }
    } finally {
        $null = Stop-FaultServer $server
    }
}

# The checks that hold for a watched download whatever its ceiling.
function Add-WatchChecks {
    param([Parameter(Mandatory)]$Watched)
    $name = $Watched.name
    Add-Check $checks "${name}: the download completed and the file has the SHA-256 the server generated" `
        ($Watched.exit_code -eq 0 -and $Watched.sha256_matches) "exit code $($Watched.exit_code), $($Watched.download_seconds) s"
    Add-Check $checks "${name}: Windows was asked often enough to say something" ($Watched.readings -ge 10) "$($Watched.readings) readings"
    Add-Check $checks "${name}: a connection of the process was seen in most readings" `
        ($Watched.readings -gt 0 -and $Watched.readings_with_a_connection -ge [Math]::Floor($Watched.readings * 0.8)) `
        "$($Watched.readings_with_a_connection) of $($Watched.readings)"
    $others = @($Watched.remote_endpoints | Where-Object { $_ -ne $Watched.test_server })
    Add-Check $checks "${name}: every connection that was seen went to the test server" `
        ($Watched.remote_endpoints.Count -eq 1 -and $others.Count -eq 0) ($Watched.remote_endpoints -join ", ")
    Add-Check $checks "${name}: the process never listened on a TCP port" ($Watched.listening_sockets.Count -eq 0) ($Watched.listening_sockets -join ", ")
    Add-Check $checks "${name}: the process never had a UDP socket" ($Watched.udp_sockets.Count -eq 0) ($Watched.udp_sockets -join ", ")
    # What the engine itself wrote down: where answers came from, and everything a request was
    # sent towards, answered or not.
    Add-Check $checks "${name}: what the engine wrote down agrees with what Windows showed" `
        ($Watched.engine_reported.Count -eq 1 -and $Watched.engine_reported[0] -eq $Watched.test_server -and
        $Watched.engine_requested.Count -eq 1 -and $Watched.engine_requested[0] -eq $Watched.test_server) `
        ($Watched.engine_reported -join ", ")
    Add-Check $checks "${name}: the server counted the connections the engine says it opened, and only GET requests without a body" `
        ($null -ne $Watched.server_connections -and $Watched.server_connections -eq $Watched.engine_connections_opened -and
        $Watched.server_violations -eq 0) `
        "server: $($Watched.server_connections), engine: $($Watched.engine_connections_opened), requests: $($Watched.server_requests)"
}

try {
    $tableReading = Wait-ForQuickTable

    # --- one connection ---------------------------------------------------------------------------
    $one = Watch-Download -Name "one connection" -MaxConnections 1 -Bytes ($Seconds * $mebibyte)
    Add-WatchChecks $one
    Add-Check $checks "one connection: Windows never showed more than one connection at once" `
        ($one.most_connections_at_once -eq 1) "most at once: $($one.most_connections_at_once)"
    Add-Check $checks "one connection: the server saw one connection in all" `
        ($one.server_connections -eq 1 -and $one.server_most_at_once -eq 1) `
        "connections: $($one.server_connections), most at once: $($one.server_most_at_once)"

    # --- a ceiling --------------------------------------------------------------------------------
    $several = Watch-Download -Name "a ceiling of $Ceiling" -MaxConnections $Ceiling `
        -Bytes ((Get-MebibytesFetched -InSeconds $Seconds -Connections $Ceiling) * $mebibyte)
    Add-WatchChecks $several
    Add-Check $checks "a ceiling of ${Ceiling}: Windows showed several connections at once, and never more than $Ceiling" `
        ($several.most_connections_at_once -ge 2 -and $several.most_connections_at_once -le $Ceiling) `
        "most at once: $($several.most_connections_at_once)"
    Add-Check $checks "a ceiling of ${Ceiling}: the server never had more than $Ceiling connections at once" `
        ($null -ne $several.server_most_at_once -and $several.server_most_at_once -ge 2 -and $several.server_most_at_once -le $Ceiling) `
        "most at once: $($several.server_most_at_once), in all: $($several.server_connections)"
    Add-Check $checks "a ceiling of ${Ceiling}: the engine's own count is within it too" `
        ($several.engine_most_connections -ge 2 -and $several.engine_most_connections -le $Ceiling) `
        "most at once: $($several.engine_most_connections)"

    if ($OutputFile) {
        $folder = Split-Path -Parent $OutputFile
        if ($folder) {
            $null = New-Item -ItemType Directory -Force -Path $folder
        }
        [pscustomobject]@{
            measured_at           = (Get-Date).ToString("s")
            profile               = $Profile
            table_reading_ms      = $tableReading
            downloads             = @($one, $several)
            checks_passed         = $checks.Passed
            checks_failed         = $checks.Failed
            limit                 = "a connection that opens and closes between two readings is not seen by Windows; the server's count has no such gap"
        } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $OutputFile -Encoding ASCII
    }
    $exitCode = Complete-CheckList $checks "network watch"
} finally {
    Remove-ScratchFolder $scratch
}
exit $exitCode
