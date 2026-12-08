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

    It does so five times. The server gives every connection one mebibyte per second, so a
    download that is left to itself adds connections:

      one connection  with `--max-connections 1`: Windows and the server must see one connection
                      and no more, as in Phase 4A
      a ceiling       with `--max-connections <Ceiling>`: several connections must be seen at
                      once, and never more than the ceiling, by Windows and by the server
      a data folder   the same download with `--data-dir`: it is paused half way by a word on its
                      standard input, and the next run of the program takes it up. Both runs are
                      watched: a program that keeps a database must still talk to the test server
                      alone and listen on nothing
      through a proxy the same download through the test proxy, which runs as a third program and
                      wants a user and a password, with the server given by a name that only the
                      proxy knows: every connection Windows shows must go to the proxy, and none
                      to the server
      as it comes     a download that is told nothing about proxies and follows the setting of
                      this machine, which is read and not changed. Whatever that setting is,
                      following it must open no connection of its own: every connection must go
                      where the engine says it went

    The first three say `--proxy none`, so that what they show does not depend on the machine.

    Then it watches `dlm-engine serve`, the download service of the desktop program, which is
    told what to do in the engine's protocol on its standard input:

      the service     before it is given anything it must have no connection, listen on nothing
                      and have no UDP socket. Then it is given four downloads, each from a test
                      server of its own, of which three are at work at once: every connection
                      Windows shows must go to an address the service has on record for one of
                      its downloads, and there must never be more of them than the sixteen the
                      Balanced mode allows in all. When the files are there it must let go of the
                      connections it kept, and be as it was before: speaking to its caller, and to
                      nobody else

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

# Asks Windows about twice a second which sockets a running harness has, until it ends or
# `Until` says that it has been watched for long enough.
function Watch-Sockets {
    param(
        [Parameter(Mandatory)][System.Diagnostics.Process]$Process,
        [scriptblock]$Until
    )
    $readings = 0
    $withConnection = 0
    $remotes = @{}
    $listening = New-Object System.Collections.Generic.List[string]
    $datagram = New-Object System.Collections.Generic.List[string]
    $mostAtOnce = 0
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while (-not $Process.HasExited) {
        if ($null -ne $Until -and (& $Until $watch.Elapsed.TotalSeconds)) {
            break
        }
        # Windows' own table of TCP connections and of UDP sockets, for this one process.
        $tcp = @(Get-NetTCPConnection -OwningProcess $Process.Id -ErrorAction SilentlyContinue)
        $udp = @(Get-NetUDPEndpoint -OwningProcess $Process.Id -ErrorAction SilentlyContinue)
        if ($Process.HasExited) {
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
    return [pscustomobject]@{
        Seconds        = $watch.Elapsed.TotalSeconds
        Readings       = $readings
        WithConnection = $withConnection
        Remotes        = @($remotes.Keys | Sort-Object)
        MostAtOnce     = $mostAtOnce
        Listening      = @($listening | Sort-Object -Unique)
        Datagram       = @($datagram | Sort-Object -Unique)
    }
}

# What one watched run showed, with what the engine wrote down of it. What the server counted is
# added by the caller, who knows which runs used the server. `ServerAddress` is where every
# connection of the run is expected to go: the test server, or the proxy of a run that was told
# to use one. `Requested` is what the engine is expected to say it asked for, where that is not
# the same: the server by the name a proxy knows it by.
function New-Watched {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][int]$MaxConnections,
        [Parameter(Mandatory)][long]$Bytes,
        [Parameter(Mandatory)]$Seen,
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ServerAddress,
        [Parameter(Mandatory)][bool]$Sha256Matches,
        $Summary,
        [string]$Requested
    )
    if (-not $Requested) {
        $Requested = $ServerAddress
    }
    # What the engine wrote down, and what the server counted. Either may be missing if a
    # program ended badly; the checks then fail on the missing number.
    $reported = @()
    $asked = @()
    $engineMost = $null
    $engineOpened = $null
    if ($null -ne $Result.Last) {
        $reported = @($Result.Last.connected)
        $asked = @($Result.Last.requested)
        $engineMost = $Result.Last.most_connections
        $engineOpened = $Result.Last.connections_opened
    }
    $counted = [pscustomobject]@{ connections = $null; peak_connections = $null; requests = $null; violations = $null }
    if ($null -ne $Summary) {
        $counted = $Summary
    }
    return [pscustomobject]@{
        name                       = $Name
        max_connections            = $MaxConnections
        bytes                      = $Bytes
        exit_code                  = $Result.ExitCode
        sha256_matches             = $Sha256Matches
        download_seconds           = [Math]::Round($Seen.Seconds, 1)
        readings                   = $Seen.Readings
        readings_with_a_connection = $Seen.WithConnection
        remote_endpoints           = $Seen.Remotes
        test_server                = $ServerAddress
        expected_request           = $Requested
        most_connections_at_once   = $Seen.MostAtOnce
        listening_sockets          = $Seen.Listening
        udp_sockets                = $Seen.Datagram
        engine_reported            = $reported
        engine_requested           = $asked
        engine_most_connections    = $engineMost
        engine_connections_opened  = $engineOpened
        server_connections         = $counted.connections
        server_most_at_once        = $counted.peak_connections
        server_requests            = $counted.requests
        server_violations          = $counted.violations
    }
}

# One download, watched: what Windows showed, what the engine wrote down, what the server counted.
# `Way` is what the run is told about proxies: none, unless the caller leaves it to the machine.
function Watch-Download {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][int]$MaxConnections,
        [Parameter(Mandatory)][long]$Bytes,
        [string[]]$Way = @("--proxy", "none")
    )
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$Bytes", "--seed", "5")
    $serverAddress = $server.Info.address
    $folder = Join-Path $scratch $Name
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $harness = Start-Harness -Path $programs.Harness -Arguments (@(
                "download", "http://$serverAddress/slow", "--dir", $folder, "--name", "watched.bin",
                "--max-connections", "$MaxConnections", "--events", "none") + $Way)
        $seen = Watch-Sockets -Process $harness.Process
        $result = Wait-Harness -Started $harness
        $summary = Stop-FaultServer $server
        $file = Join-Path $folder "watched.bin"
        $sameFile = (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $server.Info.sha256
        $watched = New-Watched -Name $Name -MaxConnections $MaxConnections -Bytes $Bytes -Seen $seen -Result $result `
            -ServerAddress $serverAddress -Sha256Matches $sameFile -Summary $summary
        # Which way the run was told to go, and what the engine says that came to.
        $watched | Add-Member -NotePropertyName engine_proxy -NotePropertyValue $(if ($null -ne $result.Last) { $result.Last.proxy } else { $null })
        $watched | Add-Member -NotePropertyName engine_proxy_notes -NotePropertyValue $(if ($null -ne $result.Last) { @($result.Last.proxy_notes) } else { @() })
        return $watched
    } finally {
        $null = Stop-FaultServer $server
    }
}

# One download through the test proxy, watched: what Windows showed, what the engine wrote down,
# and what the server and the proxy counted. The server is asked for by a name that the proxy
# knows and this machine does not, and the proxy lets nobody through without its user and its
# password.
function Watch-ProxiedDownload {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][int]$MaxConnections,
        [Parameter(Mandatory)][long]$Bytes
    )
    $user = "network-user-4d"
    $password = "network-password-4d"
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$Bytes", "--seed", "7")
    $proxy = Start-FaultProxy -Path $programs.Server -Arguments @(
        "--kind", "http", "--user", $user, "--password", $password, "--name", "files.test=127.0.0.1")
    $serverAddress = $server.Info.address
    $proxyAddress = $proxy.Info.address
    $port = ([Uri]"http://$serverAddress").Port
    $folder = Join-Path $scratch $Name
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $harness = Start-Harness -Path $programs.Harness -Arguments @(
            "download", "http://files.test:$port/slow", "--dir", $folder, "--name", "watched.bin",
            "--max-connections", "$MaxConnections", "--events", "none",
            "--proxy", "http://${user}:$password@$proxyAddress")
        $seen = Watch-Sockets -Process $harness.Process
        $result = Wait-Harness -Started $harness
        $passages = @(Get-ProxyPassages $proxy)
        $account = Stop-FaultProxy $proxy
        $summary = Stop-FaultServer $server
        $file = Join-Path $folder "watched.bin"
        $sameFile = (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $server.Info.sha256
        $watched = New-Watched -Name $Name -MaxConnections $MaxConnections -Bytes $Bytes -Seen $seen -Result $result `
            -ServerAddress $proxyAddress -Sha256Matches $sameFile -Summary $summary -Requested "files.test:$port"
        $resolved = @()
        if ($null -ne $result.Last) {
            $resolved = @($result.Last.resolved)
        }
        # Where the proxy connected for what it was asked, and whether it was asked by name and
        # with the user: every entry that is not as it must be.
        $odd = @($passages | Where-Object {
                $_.reached -ne $serverAddress -or -not $_.named -or $_.host -ne "files.test" -or $_.user -ne $user })
        $watched | Add-Member -NotePropertyName source -NotePropertyValue $serverAddress
        $watched | Add-Member -NotePropertyName engine_resolved -NotePropertyValue $resolved
        $watched | Add-Member -NotePropertyName proxy_connections -NotePropertyValue $(if ($null -ne $account) { $account.connections } else { $null })
        $watched | Add-Member -NotePropertyName proxy_most_at_once -NotePropertyValue $(if ($null -ne $account) { $account.peak_connections } else { $null })
        $watched | Add-Member -NotePropertyName proxy_passages -NotePropertyValue $passages.Count
        $watched | Add-Member -NotePropertyName proxy_passages_not_as_expected -NotePropertyValue $odd.Count
        $watched | Add-Member -NotePropertyName proxy_violations -NotePropertyValue $(if ($null -ne $account) { $account.violations } else { $null })
        $watched | Add-Member -NotePropertyName said -NotePropertyValue ($result.Output + $result.Errors)
        $watched | Add-Member -NotePropertyName secrets -NotePropertyValue @($user, $password)
        return $watched
    } finally {
        $null = Stop-FaultServer $proxy
        $null = Stop-FaultServer $server
    }
}

# One download with a data folder, watched in two runs: it is paused by a word on its standard
# input when it has been watched for half its time, and the next run takes it up and is watched
# to its end. Returns what each run showed, and what the server counted for the two together.
function Watch-ResumedDownload {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][int]$MaxConnections,
        [Parameter(Mandatory)][long]$Bytes,
        [Parameter(Mandatory)][int]$PauseAfterSeconds
    )
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$Bytes", "--seed", "6")
    $serverAddress = $server.Info.address
    $folder = Join-Path $scratch $Name
    $data = Join-Path $scratch "$Name data"
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        $first = Start-Harness -Path $programs.Harness -KeepInputOpen -Arguments @(
            "download", "http://$serverAddress/slow", "--dir", $folder, "--name", "watched.bin",
            "--max-connections", "$MaxConnections", "--data-dir", $data, "--control", "stdin", "--events", "none",
            "--proxy", "none")
        $seenFirst = Watch-Sockets -Process $first.Process -Until { param($seconds) $seconds -ge $PauseAfterSeconds }
        Send-HarnessWord -Started $first -Word "pause"
        $paused = Wait-Harness -Started $first

        $second = Start-Harness -Path $programs.Harness -Arguments @(
            "resume", "--all", "--data-dir", $data, "--events", "none", "--proxy", "none")
        $seenSecond = Watch-Sockets -Process $second.Process
        $resumed = Wait-Harness -Started $second
        $summary = Stop-FaultServer $server
        $file = Join-Path $folder "watched.bin"
        $sameFile = (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $server.Info.sha256
        $root = [IO.Path]::GetFullPath($data).TrimEnd("\") + "\"
        return [pscustomobject]@{
            paused      = New-Watched -Name "$Name, until the pause" -MaxConnections $MaxConnections -Bytes $Bytes `
                -Seen $seenFirst -Result $paused -ServerAddress $serverAddress -Sha256Matches $false -Summary $null
            resumed     = New-Watched -Name "$Name, taken up" -MaxConnections $MaxConnections -Bytes $Bytes `
                -Seen $seenSecond -Result $resumed -ServerAddress $serverAddress -Sha256Matches $sameFile -Summary $summary
            data_folder = @(Get-ChildItem -LiteralPath $data -Recurse -Force | ForEach-Object { $_.FullName.Substring($root.Length) } | Sort-Object)
            destination = @(Get-ChildItem -LiteralPath $folder -Force | ForEach-Object { $_.Name } | Sort-Object)
            bytes_missing = $(if ($null -ne $summary) { $summary.bytes_missing } else { $null })
        }
    } finally {
        $null = Stop-FaultServer $server
    }
}

# The service, watched: `dlm-engine serve` on a data folder of its own, from before it is given
# anything until after everything it was given is there. It is given four downloads, each from a
# test server of its own, which gives a connection one mebibyte per second: three are at work at
# once, and the fourth takes the place of the first that is complete.
function Watch-Service {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][long]$Bytes,
        # How long it is watched while it has nothing to do, before its downloads and after them.
        [int]$IdleSeconds = 5
    )
    $servers = @()
    $service = $null
    $folder = Join-Path $scratch $Name
    $data = Join-Path $scratch "$Name data"
    $null = New-Item -ItemType Directory -Force -Path $folder
    try {
        foreach ($seed in 21..24) {
            $servers += Start-FaultServer -Path $programs.Server -Arguments @("--size", "$Bytes", "--seed", "$seed")
        }
        $service = Start-EngineService -Path $programs.Harness -DataDir $data
        $hello = Send-ServiceHello -Service $service
        # To the servers of the script, whatever this machine is set to.
        $null = Get-ServiceResult -Service $service -Method "settings.set" -Params @{ engine = @{ proxy = @{ kind = "none" } } }
        $null = Get-ServiceResult -Service $service -Method "events.subscribe" -Params @{ topics = @("downloads") }

        # With nothing to do.
        $before = Watch-Sockets -Process $service.Process -Until { param($seconds) $seconds -ge $IdleSeconds }

        $ids = @()
        foreach ($server in $servers) {
            $added = Get-ServiceResult -Service $service -Method "downloads.add" -Params @{
                url     = "http://$($server.Info.address)/slow"
                options = @{ folder = $folder; file_name = "watched-$($ids.Count + 1).bin" }
            }
            $ids += [long]$added.id
        }
        $left = New-Object System.Collections.Generic.HashSet[long]
        foreach ($id in $ids) {
            $null = $left.Add($id)
        }
        # Watched until the service has said of each download that it is complete.
        $seen = Watch-Sockets -Process $service.Process -Until {
            param($seconds)
            while ($true) {
                $said = Read-ServiceLine -Service $service -TimeoutMilliseconds 1
                if ($null -eq $said) {
                    break
                }
                if (Test-ServiceEvent -Said $said -Name "download.updated" -State "completed") {
                    $null = $left.Remove([long]$said.data.id)
                }
            }
            return $left.Count -eq 0 -or $seconds -ge 600
        }

        # Where the service says it went: the address of each download, and the address its
        # redirects ended at.
        $onRecord = @()
        $states = @()
        foreach ($id in $ids) {
            $detail = Get-ServiceResult -Service $service -Method "downloads.get" -Params @{ id = $id }
            $states += $detail.download.state
            foreach ($address in @($detail.download.url, (Get-JsonField $detail "final_url"))) {
                if ($address) {
                    $uri = [Uri]$address
                    $onRecord += "$($uri.Host):$($uri.Port)"
                }
            }
        }
        $onRecord = @($onRecord | Sort-Object -Unique)

        # A connection that is not needed any more is kept for a while and then let go of. Asked
        # every half second until none is left, for a minute at most.
        $letGo = [Diagnostics.Stopwatch]::StartNew()
        $stillHeld = -1
        while ($letGo.Elapsed.TotalSeconds -lt 60 -and -not $service.Process.HasExited) {
            $tcp = @(Get-NetTCPConnection -OwningProcess $service.Process.Id -ErrorAction SilentlyContinue)
            $stillHeld = @($tcp | Where-Object {
                    $_.State -ne "Listen" -and $_.State -ne "Bound" -and $_.RemotePort -ne 0 -and $closedStates -notcontains "$($_.State)" }).Count
            if ($stillHeld -eq 0) {
                break
            }
            Start-Sleep -Milliseconds 500
        }
        $secondsUntilNone = [Math]::Round($letGo.Elapsed.TotalSeconds, 1)

        # With nothing to do again.
        $after = Watch-Sockets -Process $service.Process -Until { param($seconds) $seconds -ge $IdleSeconds }

        $ended = Stop-EngineService -Service $service
        $service = $null
        $summaries = @()
        $sameFiles = 0
        for ($index = 0; $index -lt $servers.Count; $index++) {
            $summaries += Stop-FaultServer $servers[$index]
            $file = Join-Path $folder "watched-$($index + 1).bin"
            if ((Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $servers[$index].Info.sha256) {
                $sameFiles += 1
            }
        }
        $counted = @($summaries | Where-Object { $null -ne $_ })
        return [pscustomobject]@{
            name                        = $Name
            role                        = $(if ($hello.ok) { $hello.result.role } else { $null })
            downloads                   = $ids.Count
            bytes_each                  = $Bytes
            states                      = $states
            files_with_their_sha256     = $sameFiles
            exit_code                   = $ended.ExitCode
            download_seconds            = [Math]::Round($seen.Seconds, 1)
            readings                    = $seen.Readings
            readings_with_a_connection  = $seen.WithConnection
            remote_endpoints            = $seen.Remotes
            test_servers                = @($servers | ForEach-Object { $_.Info.address } | Sort-Object)
            on_record                   = $onRecord
            most_connections_at_once    = $seen.MostAtOnce
            listening_sockets           = @($before.Listening + $seen.Listening + $after.Listening | Sort-Object -Unique)
            udp_sockets                 = @($before.Datagram + $seen.Datagram + $after.Datagram | Sort-Object -Unique)
            idle_before                 = [pscustomobject]@{
                seconds = [Math]::Round($before.Seconds, 1); readings = $before.Readings
                readings_with_a_connection = $before.WithConnection; remote_endpoints = $before.Remotes
            }
            seconds_until_no_connection = $secondsUntilNone
            connections_still_held      = $stillHeld
            idle_after                  = [pscustomobject]@{
                seconds = [Math]::Round($after.Seconds, 1); readings = $after.Readings
                readings_with_a_connection = $after.WithConnection; remote_endpoints = $after.Remotes
            }
            servers_counted             = $counted.Count
            server_most_at_once         = @($counted | ForEach-Object { $_.peak_connections })
            server_connections          = @($counted | ForEach-Object { $_.connections })
            server_violations           = @($counted | ForEach-Object { $_.violations })
            servers_that_sent_every_byte_once = @($counted | Where-Object { $_.served_exactly_once -eq $true }).Count
        }
    } finally {
        if ($null -ne $service) {
            Stop-EngineServiceByForce $service
        }
        foreach ($server in $servers) {
            $null = Stop-FaultServer $server
        }
    }
}

# What Windows showed of one watched run, whatever its ceiling and however it ended.
function Add-SocketChecks {
    param([Parameter(Mandatory)]$Watched)
    $name = $Watched.name
    Add-Check $checks "${name}: Windows was asked often enough to say something" ($Watched.readings -ge 10) "$($Watched.readings) readings"
    Add-Check $checks "${name}: a connection of the process was seen in most readings" `
        ($Watched.readings -gt 0 -and $Watched.readings_with_a_connection -ge [Math]::Floor($Watched.readings * 0.8)) `
        "$($Watched.readings_with_a_connection) of $($Watched.readings)"
    $others = @($Watched.remote_endpoints | Where-Object { $_ -ne $Watched.test_server })
    $where = "the test server"
    if ($null -ne $Watched.PSObject.Properties["source"]) {
        $where = "the proxy, and none to the server"
    }
    Add-Check $checks "${name}: every connection that was seen went to $where" `
        ($Watched.remote_endpoints.Count -eq 1 -and $others.Count -eq 0) ($Watched.remote_endpoints -join ", ")
    Add-Check $checks "${name}: the process never listened on a TCP port" ($Watched.listening_sockets.Count -eq 0) ($Watched.listening_sockets -join ", ")
    Add-Check $checks "${name}: the process never had a UDP socket" ($Watched.udp_sockets.Count -eq 0) ($Watched.udp_sockets -join ", ")
    # What the engine itself wrote down: where answers came from, and everything a request was
    # sent towards, answered or not.
    Add-Check $checks "${name}: what the engine wrote down agrees with what Windows showed" `
        ($Watched.engine_reported.Count -eq 1 -and $Watched.engine_reported[0] -eq $Watched.test_server -and
        $Watched.engine_requested.Count -eq 1 -and $Watched.engine_requested[0] -eq $Watched.expected_request) `
        "connected to $($Watched.engine_reported -join ', '), asked for $($Watched.engine_requested -join ', ')"
}

# The checks that hold for a download that was watched from its start to its end, whatever its
# ceiling.
function Add-WatchChecks {
    param([Parameter(Mandatory)]$Watched)
    $name = $Watched.name
    Add-Check $checks "${name}: the download completed and the file has the SHA-256 the server generated" `
        ($Watched.exit_code -eq 0 -and $Watched.sha256_matches) "exit code $($Watched.exit_code), $($Watched.download_seconds) s"
    Add-SocketChecks $Watched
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

    # --- with a data folder -----------------------------------------------------------------------
    # The same download with a record of it: paused half way, and taken up by the next run.
    $half = [int][Math]::Floor($Seconds / 2)
    $recorded = Watch-ResumedDownload -Name "with a data folder" -MaxConnections $Ceiling `
        -Bytes ((Get-MebibytesFetched -InSeconds $Seconds -Connections $Ceiling) * $mebibyte) -PauseAfterSeconds $half
    Add-Check $checks "with a data folder: told to pause, the first run ends with exit code 5" `
        ($recorded.paused.exit_code -eq 5) "exit code $($recorded.paused.exit_code), $($recorded.paused.download_seconds) s"
    Add-SocketChecks $recorded.paused
    Add-Check $checks "with a data folder: the run that takes the download up completes it, with the SHA-256 the server generated" `
        ($recorded.resumed.exit_code -eq 0 -and $recorded.resumed.sha256_matches) `
        "exit code $($recorded.resumed.exit_code), $($recorded.resumed.download_seconds) s"
    Add-SocketChecks $recorded.resumed
    foreach ($run in @($recorded.paused, $recorded.resumed)) {
        Add-Check $checks "$($run.name): Windows never showed more than $Ceiling connections at once" `
            ($run.most_connections_at_once -ge 1 -and $run.most_connections_at_once -le $Ceiling) `
            "most at once: $($run.most_connections_at_once)"
    }
    $openedInBoth = [long]$recorded.paused.engine_connections_opened + [long]$recorded.resumed.engine_connections_opened
    Add-Check $checks "with a data folder: the server counted the connections the two runs say they opened, never more than $Ceiling at once, and only GET requests without a body" `
        ($null -ne $recorded.resumed.server_connections -and $recorded.resumed.server_connections -eq $openedInBoth -and
        $recorded.resumed.server_most_at_once -le $Ceiling -and $recorded.resumed.server_violations -eq 0) `
        "server: $($recorded.resumed.server_connections), the two runs: $openedInBoth, most at once: $($recorded.resumed.server_most_at_once)"
    Add-Check $checks "with a data folder: the server sent every byte of the file" ($recorded.bytes_missing -eq 0) "missing: $($recorded.bytes_missing)"
    Add-Check $checks "with a data folder: the data folder holds the database and the lock, and the destination the file" `
        (($recorded.data_folder -join ",") -eq "dlm.sqlite3,engine.lock" -and ($recorded.destination -join ",") -eq "watched.bin") `
        "$($recorded.data_folder -join ', ') | $($recorded.destination -join ', ')"

    # --- through a proxy --------------------------------------------------------------------------
    # The download of the ceiling once more, with the test proxy between: what Windows shows of
    # the harness must be connections to the proxy and to nothing else.
    $proxied = Watch-ProxiedDownload -Name "through a proxy" -MaxConnections $Ceiling `
        -Bytes ((Get-MebibytesFetched -InSeconds $Seconds -Connections $Ceiling) * $mebibyte)
    Add-Check $checks "through a proxy: the download completed and the file has the SHA-256 the server generated" `
        ($proxied.exit_code -eq 0 -and $proxied.sha256_matches) "exit code $($proxied.exit_code), $($proxied.download_seconds) s"
    Add-SocketChecks $proxied
    Add-Check $checks "through a proxy: Windows showed several connections at once, and never more than $Ceiling" `
        ($proxied.most_connections_at_once -ge 2 -and $proxied.most_connections_at_once -le $Ceiling) `
        "most at once: $($proxied.most_connections_at_once)"
    Add-Check $checks "through a proxy: the engine looked up no name, and left the name of the server to the proxy" `
        ($proxied.engine_resolved.Count -eq 0) "looked up here: $($proxied.engine_resolved.Count)"
    Add-Check $checks "through a proxy: the proxy counted the connections the engine says it opened, and never more than $Ceiling at once" `
        ($null -ne $proxied.proxy_connections -and $proxied.proxy_connections -eq $proxied.engine_connections_opened -and
        $proxied.proxy_most_at_once -ge 2 -and $proxied.proxy_most_at_once -le $Ceiling) `
        "proxy: $($proxied.proxy_connections), engine: $($proxied.engine_connections_opened), most at once: $($proxied.proxy_most_at_once)"
    Add-Check $checks "through a proxy: everything the proxy was asked came by name and with its user, and it connected to the test server alone" `
        ($proxied.proxy_passages -gt 0 -and $proxied.proxy_passages_not_as_expected -eq 0 -and $proxied.proxy_violations -eq 0) `
        "asked: $($proxied.proxy_passages), not as expected: $($proxied.proxy_passages_not_as_expected)"
    Add-Check $checks "through a proxy: the server saw as many connections as the proxy made for the engine, and only GET requests without a body" `
        ($null -ne $proxied.server_connections -and $proxied.server_connections -ge 1 -and
        $proxied.server_connections -le $proxied.proxy_passages -and $proxied.server_violations -eq 0) `
        "server: $($proxied.server_connections), requests: $($proxied.server_requests)"
    $shown = @($proxied.secrets | Where-Object { $proxied.said.Contains($_) })
    Add-Check $checks "through a proxy: the user and the password of the proxy are in nothing the harness printed" `
        ($proxied.said.Length -gt 0 -and $shown.Count -eq 0) "$($proxied.said.Length) characters were looked through"
    # What was printed and the two words looked for are not part of the summary.
    $proxied.PSObject.Properties.Remove("said")
    $proxied.PSObject.Properties.Remove("secrets")

    # --- as it comes ------------------------------------------------------------------------------
    # Told nothing about proxies, the harness reads the setting of this machine and follows it.
    # Reading it must open nothing, and on a machine that is set to detect a proxy the engine must
    # not go looking for one: every connection Windows shows is one the engine says it made.
    $asItComes = Watch-Download -Name "as it comes" -MaxConnections 1 -Bytes ([Math]::Min($Seconds, 10) * $mebibyte) -Way @()
    Add-Check $checks "as it comes: the harness followed the system's setting and completed the download" `
        ($asItComes.engine_proxy -eq "system" -and $asItComes.exit_code -eq 0 -and $asItComes.sha256_matches) `
        "proxy: $($asItComes.engine_proxy), exit code $($asItComes.exit_code), notes: $($asItComes.engine_proxy_notes -join ' | ')"
    $unaccounted = @($asItComes.remote_endpoints | Where-Object { $asItComes.engine_reported -notcontains $_ })
    Add-Check $checks "as it comes: every connection Windows showed is one the engine says it made" `
        ($asItComes.remote_endpoints.Count -ge 1 -and $unaccounted.Count -eq 0) `
        "Windows: $($asItComes.remote_endpoints -join ', '); the engine: $($asItComes.engine_reported -join ', ')"
    Add-Check $checks "as it comes: the process never listened on a TCP port and never had a UDP socket" `
        ($asItComes.listening_sockets.Count -eq 0 -and $asItComes.udp_sockets.Count -eq 0) `
        "$($asItComes.listening_sockets -join ', ') $($asItComes.udp_sockets -join ', ')"

    # --- the service ------------------------------------------------------------------------------
    # `dlm-engine serve`: what Windows shows of it before it is given anything, while four
    # downloads run of which three are at work at once, and after they are there.
    $half = [int][Math]::Max(5, [Math]::Floor($Seconds / 2))
    $served = Watch-Service -Name "the service" -Bytes ((Get-MebibytesFetched -InSeconds $half -Connections 4) * $mebibyte)
    Add-Check $checks "the service: whoever speaks to it has the role cli" ($served.role -eq "cli") "role: $($served.role)"
    Add-Check $checks "the service: before it is given a download it has no connection" `
        ($served.idle_before.readings -ge 3 -and $served.idle_before.readings_with_a_connection -eq 0 -and
        $served.idle_before.remote_endpoints.Count -eq 0) `
        "$($served.idle_before.readings) readings in $($served.idle_before.seconds) s, $($served.idle_before.readings_with_a_connection) with a connection"
    Add-Check $checks "the service: the four downloads complete, each file with the SHA-256 its server generated" `
        ($served.downloads -eq 4 -and @($served.states | Where-Object { $_ -eq "completed" }).Count -eq 4 -and
        $served.files_with_their_sha256 -eq 4) "$($served.states -join ', '); $($served.download_seconds) s"
    Add-Check $checks "the service: Windows was asked often enough to say something, and saw a connection in most readings" `
        ($served.readings -ge 10 -and $served.readings_with_a_connection -ge [Math]::Floor($served.readings * 0.8)) `
        "$($served.readings_with_a_connection) of $($served.readings) readings"
    $unaccounted = @($served.remote_endpoints | Where-Object { $served.on_record -notcontains $_ })
    Add-Check $checks "the service: every connection that was seen went to an address it has on record for one of its downloads" `
        ($served.remote_endpoints.Count -ge 1 -and $unaccounted.Count -eq 0) `
        "Windows: $($served.remote_endpoints -join ', '); on record: $($served.on_record -join ', ')"
    Add-Check $checks "the service: what it has on record are the four test servers, and each of them was seen" `
        (($served.on_record -join ",") -eq ($served.test_servers -join ",") -and
        ($served.remote_endpoints -join ",") -eq ($served.test_servers -join ",")) "$($served.test_servers -join ', ')"
    Add-Check $checks "the service: Windows showed several connections at once, and never more than the sixteen the Balanced mode allows in all" `
        ($served.most_connections_at_once -ge 2 -and $served.most_connections_at_once -le 16) "most at once: $($served.most_connections_at_once)"
    Add-Check $checks "the service: the process never listened on a TCP port and never had a UDP socket, at work or at rest" `
        ($served.listening_sockets.Count -eq 0 -and $served.udp_sockets.Count -eq 0) `
        "$($served.listening_sockets -join ', ') $($served.udp_sockets -join ', ')"
    Add-Check $checks "the service: no server had more than the eight connections of one download, each sent every byte once, and none was asked anything but GET without a body" `
        ($served.servers_counted -eq 4 -and @($served.server_most_at_once | Where-Object { $_ -lt 1 -or $_ -gt 8 }).Count -eq 0 -and
        $served.servers_that_sent_every_byte_once -eq 4 -and @($served.server_violations | Where-Object { $_ -ne 0 }).Count -eq 0) `
        "most at once: $($served.server_most_at_once -join ', '); connections in all: $($served.server_connections -join ', ')"
    Add-Check $checks "the service: when its downloads are there it lets go of the connections it kept" `
        ($served.connections_still_held -eq 0) "none was left after $($served.seconds_until_no_connection) s"
    Add-Check $checks "the service: at rest after its downloads it has no connection again" `
        ($served.idle_after.readings -ge 3 -and $served.idle_after.readings_with_a_connection -eq 0 -and
        $served.idle_after.remote_endpoints.Count -eq 0) `
        "$($served.idle_after.readings) readings in $($served.idle_after.seconds) s, $($served.idle_after.readings_with_a_connection) with a connection"
    Add-Check $checks "the service: the end of its input ends it with exit code 0" ($served.exit_code -eq 0) "exit code $($served.exit_code)"

    if ($OutputFile) {
        $folder = Split-Path -Parent $OutputFile
        if ($folder) {
            $null = New-Item -ItemType Directory -Force -Path $folder
        }
        [pscustomobject]@{
            measured_at           = (Get-Date).ToString("s")
            profile               = $Profile
            table_reading_ms      = $tableReading
            downloads             = @($one, $several, $recorded.paused, $recorded.resumed, $proxied, $asItComes)
            service               = $served
            checks_passed         = $checks.Passed
            checks_failed         = $checks.Failed
            limit                 = "a connection that opens and closes between two readings is not seen by Windows; the server's count has no such gap"
        } | ConvertTo-Json -Depth 5 | Hide-UserFolder | Set-Content -LiteralPath $OutputFile -Encoding ASCII
    }
    $exitCode = Complete-CheckList $checks "network watch"
} finally {
    Remove-ScratchFolder $scratch
}
exit $exitCode
