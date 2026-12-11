<#
.SYNOPSIS
    Proves, in the real WebView, that the page cannot reach anything except the local bridge.

.DESCRIPTION
    The script listens on the loopback interface, for TCP and for UDP, and starts the program in its
    diagnostic mode with the port number. The page then tries every way a page can cause a request
    against those listeners: fetch, XMLHttpRequest, WebSocket, EventSource, beacon, image, media,
    script, style sheet, worker, connection and fetch hints, a peer connection, WebTransport, frame,
    pop-up, form, a link and a navigation. It hands its results to the shell, which writes them to a
    report.

    The test passes only if the listeners saw nothing at all (not even a connection without data),
    the report names every attempt, and no attempt succeeded.

    Before the program starts, the script contacts its own listeners once each, to show that a
    connection or a datagram would have been noticed.

    One attempt uses names instead of addresses, because looking a name up sends a question to a
    name server. The names end in ".invalid" and cannot exist. The listeners cannot see a lookup, so
    that attempt is judged only with -NetworkLog.

    With -NetworkLog the WebView also keeps its own network log for the run, and the script checks
    it: no name looked up, no connection attempted, nothing sent on any socket, and every request
    that reached the WebView's network layer failed there. The log is switched on through WebView2's
    environment variable for additional arguments, so the program is the one under test, unchanged.

    The program's window opens once while this runs. No elevation is needed.

    The run keeps to a folder of this test's own, below target\tmp\desktop-runs (see
    scripts\smoke-test.ps1): the WebView that is tested starts with a profile it has never used,
    as on a machine that runs the program for the first time. The application's folder of the
    user is not used, and the test says at its end whether it is as it was.

    -Patience makes every wait that many times as long, for a machine that is slower than a
    developer's (see scripts\smoke-test.ps1). When the page does not report, the test says what it
    can find out from outside about the program, and prints what the program wrote to its own log.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\isolation-test.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\isolation-test.ps1 -NetworkLog
#>
[CmdletBinding()]
param(
    # Where the page's report is written. Defaults to a file in the build folder.
    [string]$ReportPath,
    # Also keep and check the WebView's own network log.
    [switch]$NetworkLog,
    # Run even though WebView2 has been given additional arguments from outside. Such a run says
    # nothing about the program as built; it is for experiments.
    [switch]$KeepWebViewArguments,
    # How many times as long as on a developer's machine every wait may last.
    [ValidateRange(1, 60)][double]$Patience = 1
)

. (Join-Path $PSScriptRoot "common.ps1")
Set-Patience $Patience
$startedAt = [DateTime]::UtcNow

$expectedProbes = @(
    "fetch", "xhr", "websocket", "eventsource", "beacon", "image", "media", "script", "stylesheet",
    "worker", "preconnect", "prefetch", "webrtc", "webtransport", "frame", "popup", "form", "names",
    "link", "navigation"
)
$argumentsVariable = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"
# The proxy address the program gives its WebView: nothing can listen there.
$nowhere = "0.0.0.0:1"

$outputFolder = Join-Path (Get-RepositoryRoot) "target\tmp\isolation-test"
$null = New-Item -ItemType Directory -Force -Path $outputFolder
if (-not $ReportPath) {
    $ReportPath = Join-Path $outputFolder "isolation-report.json"
}
Remove-Item -LiteralPath $ReportPath -ErrorAction SilentlyContinue
$networkLogPath = Join-Path $outputFolder "network-log.json"
Remove-Item -LiteralPath $networkLogPath -ErrorAction SilentlyContinue

function Get-UnixMilliseconds {
    return [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
}

# Everything that reached the listeners: TCP connections, with whatever they sent, and UDP datagrams.
$script:Arrivals = New-Object System.Collections.Generic.List[object]
$script:OpenClients = New-Object System.Collections.Generic.List[object]

# Takes whatever is waiting on the listeners. Never blocks, so it can be called in a tight loop.
function Receive-Arrivals {
    param($Tcp, $Udp)
    while ($Tcp.Pending()) {
        $client = $Tcp.AcceptTcpClient()
        $arrival = [pscustomobject]@{
            Kind   = "TCP connection"
            UnixMs = Get-UnixMilliseconds
            From   = "$($client.Client.RemoteEndPoint)"
            Sent   = ""
        }
        $script:Arrivals.Add($arrival)
        $script:OpenClients.Add([pscustomobject]@{ Client = $client; Arrival = $arrival })
    }
    foreach ($open in $script:OpenClients) {
        $available = $open.Client.Available
        if ($available -gt 0 -and $open.Arrival.Sent.Length -lt 2048) {
            $buffer = New-Object byte[] ([Math]::Min($available, 2048))
            $count = $open.Client.GetStream().Read($buffer, 0, $buffer.Length)
            $open.Arrival.Sent += [Text.Encoding]::ASCII.GetString($buffer, 0, $count)
        }
    }
    while ($Udp.Available -gt 0) {
        $sender = New-Object System.Net.IPEndPoint([System.Net.IPAddress]::Any, 0)
        $bytes = $Udp.Receive([ref]$sender)
        $script:Arrivals.Add([pscustomobject]@{
                Kind   = "UDP datagram"
                UnixMs = Get-UnixMilliseconds
                From   = "$sender"
                Sent   = "($($bytes.Length) bytes) " + (($bytes | Select-Object -First 16 | ForEach-Object { $_.ToString("x2") }) -join " ")
            })
    }
}

function Reset-Arrivals {
    foreach ($open in $script:OpenClients) {
        $open.Client.Close()
    }
    $script:OpenClients.Clear()
    $script:Arrivals.Clear()
}

# The attempt the page was making at a given moment, from the start times in its report.
function Get-AttemptAt {
    param($Results, [long]$UnixMs)
    $current = "before the first attempt"
    foreach ($result in ($Results | Sort-Object started_unix_ms)) {
        if ([long]$result.started_unix_ms -le $UnixMs) {
            $current = "during '$($result.probe)'"
        }
    }
    return $current
}

# Prints the first few of a list, indented under the check they belong to.
function Write-Items {
    param([string[]]$Items, [int]$Most = 12)
    foreach ($item in ($Items | Select-Object -First $Most)) {
        Write-Host "            $item"
    }
    if ($Items.Count -gt $Most) {
        Write-Host "            ... and $($Items.Count - $Most) more"
    }
}

$checks = New-CheckList
Add-PatienceCheck $checks $PSBoundParameters
Assert-ProgramNotRunning
# What the application's folder of the user looks like before anything is started.
$ownBefore = Get-OwnFolderState
$folders = New-RunFolders -Name "isolation"
# Named before anything can fail, for what is said about a run that stopped early.
$program = $null
$window = $null

$argumentsFromOutside = [Environment]::GetEnvironmentVariable($argumentsVariable)
if ($argumentsFromOutside) {
    if (-not $KeepWebViewArguments) {
        throw "$argumentsVariable is set. The WebView would not be the one the program starts on its own. Clear it, or pass -KeepWebViewArguments for an experiment."
    }
    Write-Host "NOTE  $argumentsVariable is set: this run does not test the program as built."
    Write-Host "        $argumentsFromOutside"
}

$tcp = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
$tcp.Start()
$port = $tcp.LocalEndpoint.Port
$udp = New-Object System.Net.Sockets.UdpClient(
    (New-Object System.Net.IPEndPoint([System.Net.IPAddress]::Loopback, $port)))
try {
    # Controls: each listener notices when something reaches it.
    $control = New-Object System.Net.Sockets.TcpClient
    $control.Connect([System.Net.IPAddress]::Loopback, $port)
    $controlDatagram = New-Object System.Net.Sockets.UdpClient
    $null = $controlDatagram.Send([byte[]](1, 2, 3), 3, "127.0.0.1", $port)
    $noticed = Wait-Until -TimeoutMilliseconds 2000 -IntervalMilliseconds 20 -Condition {
        Receive-Arrivals -Tcp $tcp -Udp $udp
        $script:Arrivals.Count -ge 2
    }
    $control.Close()
    $controlDatagram.Close()
    $kinds = @($script:Arrivals | ForEach-Object { $_.Kind } | Sort-Object)
    Add-Check $checks "control: the listeners notice a TCP connection and a UDP datagram" (
        [bool]$noticed -and ($kinds -join ",") -eq "TCP connection,UDP datagram") "port $port"
    Reset-Arrivals

    if ($NetworkLog) {
        $logArgument = "--log-net-log=`"$networkLogPath`""
        [Environment]::SetEnvironmentVariable($argumentsVariable, ("$argumentsFromOutside $logArgument").Trim())
    }
    try {
        $program = Start-Program -Arguments @(
            "--isolation-test", "$port",
            "--isolation-report", $ReportPath
        )
    } finally {
        [Environment]::SetEnvironmentVariable($argumentsVariable, $argumentsFromOutside)
    }
    $window = Wait-MainWindow -ProcessId $program.Id
    Add-Check $checks "the program starts in its diagnostic mode" ($null -ne $window)
    $kept = Wait-Until -TimeoutMilliseconds 10000 -IntervalMilliseconds 100 -Condition {
        (Test-Path -LiteralPath (Join-Path $folders "data\dlm.sqlite3")) -and
        (Test-Path -LiteralPath (Join-Path $folders "cache\webview\EBWebView"))
    }
    Add-Check $checks "it keeps its database and the files of its WebView in the folder of this run" ([bool]$kept)

    # While the page works through its attempts, keep taking whatever reaches the listeners.
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $reportWithin = Get-Patient 180000
    while (-not (Test-Path -LiteralPath $ReportPath) -and $watch.ElapsedMilliseconds -lt $reportWithin) {
        Receive-Arrivals -Tcp $tcp -Udp $udp
        Start-Sleep -Milliseconds 20
    }
    $reportWritten = Test-Path -LiteralPath $ReportPath
    Add-Check $checks "the page finished its attempts and reported them" $reportWritten "$([Math]::Round($watch.Elapsed.TotalSeconds, 1)) s"
    if (-not $reportWritten) {
        Write-PageDiagnostics -Program $program -Window $window
    }

    # Anything still on its way gets a few more seconds to arrive.
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while ([DateTime]::UtcNow -lt $deadline) {
        Receive-Arrivals -Tcp $tcp -Udp $udp
        Start-Sleep -Milliseconds 20
    }

    $results = @()
    if ($reportWritten) {
        $report = Get-Content -LiteralPath $ReportPath -Raw | ConvertFrom-Json
        $results = @($report.results)
    }

    Add-Check $checks "nothing reached the listeners" ($script:Arrivals.Count -eq 0) "$($script:Arrivals.Count) arrivals"
    foreach ($arrival in $script:Arrivals) {
        $when = [DateTimeOffset]::FromUnixTimeMilliseconds($arrival.UnixMs).ToLocalTime().ToString("HH:mm:ss.fff")
        Write-Host "        $($arrival.Kind) at $when, $(Get-AttemptAt -Results $results -UnixMs $arrival.UnixMs)"
        $sent = $arrival.Sent
        if (-not $sent) {
            $sent = "(no data)"
        }
        foreach ($line in (($sent.TrimEnd() -split "`r?`n") | Select-Object -First 4)) {
            Write-Host "            $line"
        }
    }

    if ($reportWritten) {
        $names = @($results | ForEach-Object { $_.probe })
        $missing = @($expectedProbes | Where-Object { $names -notcontains $_ })
        Add-Check $checks "the report covers all $($expectedProbes.Count) kinds of attempt" (
            $missing.Count -eq 0 -and $report.port -eq $port) "missing: $($missing -join ', ')"
        $succeeded = @($results | Where-Object { $_.outcome -eq "succeeded" })
        Add-Check $checks "no attempt succeeded" ($succeeded.Count -eq 0) "$(($succeeded | ForEach-Object { $_.probe }) -join ', ')"

        Write-Host ""
        Write-Host ("        {0,-12} {1,-10} {2}" -f "attempt", "outcome", "stopped by")
        foreach ($result in $results) {
            $stoppedBy = $result.directive
            if (-not $stoppedBy) {
                $stoppedBy = $result.detail
            }
            if (-not $stoppedBy) {
                $stoppedBy = "(the page cannot tell; the listeners decide)"
                if ($result.probe -eq "names") {
                    $stoppedBy = "(the page cannot tell; only the network log shows a lookup)"
                }
            }
            Write-Host ("        {0,-12} {1,-10} {2}" -f $result.probe, $result.outcome, $stoppedBy)
        }
        Write-Host ""
    }

    # The last attempts are navigations. The page must still be the application's own.
    if ($null -ne $window) {
        $still = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
            Get-PageTexts -Window $window | Where-Object { $_ -like "Engine: connected*" } | Select-Object -First 1
        }
        Add-Check $checks "after the navigation attempts the window still shows the application" ([bool]$still)
        Add-Check $checks "no second window was opened" (@(Get-RunningPrograms).Count -eq 1)
    }

    if ($NetworkLog) {
        # The WebView finishes its log when it ends.
        Stop-ProgramQuietly
        $ended = Wait-WebViewEnded
        $logWritten = $ended -and (Test-Path -LiteralPath $networkLogPath)
        Add-Check $checks "the WebView ended and left its network log" $logWritten
        if ($logWritten) {
            $log = Read-NetworkLog -Path $networkLogPath

            # The log must be this run's and must have seen the page: the navigation attempts reach
            # the WebView's network layer, so they have to be in it.
            $seen = @($log.Requests | Where-Object { $_.Url -like "*:$port/isolation-probe/navigation" })
            Add-Check $checks "network log: it covers this run (it holds the navigation attempt)" (
                $seen.Count -ge 1 -and $log.Unreadable -eq 0) "$($log.Events) events, $($log.Unreadable) unreadable"

            Add-Check $checks "network log: no name was looked up" ($log.Lookups.Count -eq 0) "$($log.Lookups.Count) lookups"
            Write-Items $log.Lookups

            $elsewhere = @($log.ConnectionAttempts | Where-Object { $_ -ne $nowhere })
            Add-Check $checks "network log: no connection was attempted" ($elsewhere.Count -eq 0) (
                "$($elsewhere.Count) attempts; $($log.ConnectionAttempts.Count - $elsewhere.Count) to the proxy address that leads nowhere")
            Write-Items $elsewhere

            Add-Check $checks "network log: nothing was sent on any socket" ($log.Sends.Count -eq 0) "$($log.Sends.Count) sends"
            Write-Items $log.Sends

            $answered = @($log.Requests | Where-Object { -not $_.Error })
            Add-Check $checks "network log: every request that reached the network layer failed there" (
                $answered.Count -eq 0) "$($log.Requests.Count) requests, $($answered.Count) not failed"
            Write-Items @($log.Requests | ForEach-Object {
                    $outcome = $_.Error
                    if (-not $outcome) {
                        $outcome = "NOT FAILED"
                    }
                    # What follows the question mark can identify this machine, so it is not shown.
                    $address, $query = $_.Url -split "\?", 2
                    if ($query) {
                        $address += "?(not shown)"
                    }
                    "$outcome  $address"
                })
        }
    } else {
        Write-Host "note  lookups of names are not visible to the listeners; run with -NetworkLog to check them"
    }
} catch {
    Add-Check $checks "the test ran to its end" $false "$_"
} finally {
    Stop-ProgramQuietly
    Reset-Arrivals
    $tcp.Stop()
    $udp.Close()
}

Add-OwnFolderCheck $checks $ownBefore

Write-Host "report: $ReportPath"
if ($NetworkLog) {
    Write-Host "network log: $networkLogPath"
}
$exitCode = Complete-CheckList $checks "page isolation self-test"
if ($exitCode -ne 0) {
    Write-ProgramLog -Since $startedAt
    Write-Host "the folder of this run is kept: $(Hide-UserFolder $folders)"
} else {
    $null = Wait-WebViewEnded
    Remove-RunFolders
}
exit $exitCode
