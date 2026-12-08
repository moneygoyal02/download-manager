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

    The part after that is about a data folder. A download with `--data-dir` is on record: it is
    paused by a word on its standard input, taken up by the next run, ended by force in the
    middle of that, as the system ends a program, and taken up again by a run that finds the
    database not closed. The file must be the server's, the server must have sent every byte of
    it, and the data folder must hold the database and its lock at the end, and nothing else. A
    last download of 256 MiB into the same data folder may make the database 64 KiB larger, and
    no more (docs/database.md, section 3.1). This part takes about twenty seconds and writes
    280 MiB.

    A part in between is about proxies. The test proxy runs as a third program, as an HTTP proxy
    that wants a user and a password and as a SOCKS5 proxy. A download through each must leave
    the file of the server, every connection of the harness must go to the proxy, the name of
    the source must be left to the proxy, and the user and the password must be in nothing the
    harness prints. One download is left to itself: it follows the proxy setting of the machine
    the script runs on, which the script reads and does not change. Every other download of the
    script says `--proxy none`, so that what it checks does not depend on that machine.

    The last part is about `serve`: the download service of the desktop program on a data folder,
    told what to do in the engine's protocol on its standard input, one JSON envelope a line. It
    must give the role `cli` and no other, answer a line that is no request and go on, and turn a
    second engine away from its folder. A download it is given is paused in the protocol; the end
    of its input must end it in order, with the download on record as paused; the next one must
    find it paused, resume it when told, and be ended by force; and the one after that must take
    the download up without a word and complete it, with the SHA-256 the server generated. This
    part takes about half a minute and writes 16 MiB.

    The programs talk over the loopback interface only. Files are written below `target\tmp` and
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
# Said once: what reached the programs of a script once depended on the second of these
# (see Set-InputEncodingWithoutMark in engine-common.ps1), and a log should show where it ran.
Write-Host ("PowerShell {0}, console code page {1}" -f $PSVersionTable.PSVersion, [Console]::InputEncoding.CodePage)
$size = 3 * 1024 * 1024 + 17
$server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$size", "--seed", "8")
$base = "http://$($server.Info.address)"
# The servers and the proxies of the later parts: started there, and stopped at the end whatever
# happens.
$limited = $null
$recorded = $null
$large = $null
$signedIn = $null
$socks = $null
$served = $null
# `dlm-engine serve` of the last part, while one runs: ended at the end whatever happens.
$service = $null
$exitCode = 1
# The words for a run that goes to its source whatever the machine is set to.
$noProxy = @("--proxy", "none")

# Starts `download` into a folder of its own and returns at once. Without a word about proxies in
# `Options` the download is told to use none; with -AsItComes it is told nothing, and follows the
# setting of this machine.
function Start-Download {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Url,
        [string[]]$Options = @(),
        [string]$Folder,
        [switch]$AsItComes
    )
    if (-not $Folder) {
        $Folder = Join-Path $scratch $Name
        $null = New-Item -ItemType Directory -Force -Path $Folder
    }
    if (-not $AsItComes -and $Options -notcontains "--proxy") {
        $Options = $Options + $noProxy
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
        [string]$Folder,
        [switch]$AsItComes
    )
    return Complete-Download (Start-Download -Name $Name -Url $Url -Options $Options -Folder $Folder -AsItComes:$AsItComes)
}

# The entries of a list in the final object, each as text: a destination, an address, or a pair
# of a destination and the proxy it was asked for through, written as `destination via proxy`. A
# list that is empty or missing comes back as an empty one.
function Get-List {
    param($Object, [Parameter(Mandatory)][string]$Name)
    $entries = New-Object System.Collections.Generic.List[string]
    if ($null -ne $Object -and $null -ne $Object.PSObject.Properties[$Name]) {
        # Read from the property itself, and walked with a loop: a list of one pair that is
        # passed through a pipeline or returned from a function arrives as the two halves.
        $value = $Object.PSObject.Properties[$Name].Value
        if ($null -ne $value) {
            foreach ($entry in $value) {
                $entries.Add((@($entry) -join " via "))
            }
        }
    }
    return $entries.ToArray()
}

# A port of this machine on which nothing listens: one the system has just given out and taken
# back.
function Get-UnusedPort {
    $listener = New-Object System.Net.Sockets.TcpListener ([System.Net.IPAddress]::Loopback), 0
    $listener.Start()
    try {
        return $listener.LocalEndpoint.Port
    } finally {
        $listener.Stop()
    }
}

function Get-Field {
    param($Object, [Parameter(Mandatory)][string]$Name)
    if ($null -eq $Object -or $null -eq $Object.PSObject.Properties[$Name]) {
        return $null
    }
    return $Object.$Name
}

# The first of a list, or nothing if the list is empty. An index into an empty list ends a script
# in strict mode, and the checks after it would never be reported.
function Get-First {
    param($Items)
    $list = @($Items)
    if ($list.Count -eq 0) {
        return $null
    }
    return $list[0]
}

# Every line of what a run printed that is a JSON object, read as one.
function Get-Objects {
    param([AllowEmptyString()][string]$Output)
    return @($Output -split "`r?`n" | Where-Object { $_.StartsWith("{") } | ForEach-Object { $_ | ConvertFrom-Json })
}

# The names of everything in a folder, at any depth, as paths from it.
function Get-NamesBelow {
    param([Parameter(Mandatory)][string]$Folder)
    $root = [IO.Path]::GetFullPath($Folder).TrimEnd("\") + "\"
    return @(Get-ChildItem -LiteralPath $Folder -Recurse -Force | ForEach-Object { $_.FullName.Substring($root.Length) } | Sort-Object)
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
    $run = Invoke-Harness -Path $programs.Harness -Arguments (@("inspect", "$base/file.bin", "--events", "json") + $noProxy)
    Add-Check $checks "inspect reports the name and the size, and exits with 0" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "file_name") -eq "file.bin" -and (Get-Field $run.Last "total") -eq $size)
    $run = Invoke-Harness -Path $programs.Harness -Arguments (@("inspect", "$base/status/404", "--events", "json") + $noProxy)
    Add-Check $checks "inspect of a missing file exits with 1" ($run.ExitCode -eq 1 -and (Get-Field $run.Last "code") -eq "http_404")

    # --- which way the connections go -------------------------------------------------------------
    # Left to itself, the harness follows the proxy setting of this machine, which is read and not
    # changed. On a machine that names no proxy, or none for what is meant for itself, that is a
    # connection to the test server; what the machine is set to is printed with the check.
    $run = Invoke-Download -Name "as-it-comes" -Url "$base/file.bin" -AsItComes
    $followed = Get-Field $run.Last "proxy"
    $said = @(Get-List $run.Last "proxy_notes")
    Add-Check $checks "told nothing about proxies, the harness follows the system's setting and says what that came to" `
        ($followed -eq "system" -and $run.ExitCode -eq 0 -and
        (Get-Sha256 (Join-Path $run.Folder "file.bin")) -eq $server.Info.sha256) `
        "proxy: $followed, exit code $($run.ExitCode), went through: $((Get-List $run.Last 'via') -join ', '), notes: $($said -join ' | ')"
    $run = Invoke-Download -Name "none-by-name" -Url "$base/file.bin"
    Add-Check $checks "with --proxy none the final object says so, and names no proxy and no note" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "proxy") -eq "none" -and
        @(Get-List $run.Last "via").Count -eq 0 -and @(Get-List $run.Last "proxy_notes").Count -eq 0)

    # An HTTP proxy that lets nobody through without its user and its password, and a SOCKS5
    # proxy that asks for neither. Both know the test server by a name that nothing else knows.
    $user = "harness-user-4d"
    $password = "harness-password-4d"
    $port = ([Uri]$base).Port
    $named = "http://files.test:$port"
    $destination = "files.test:$port"
    $signedIn = Start-FaultProxy -Path $programs.Server -Arguments @(
        "--kind", "http", "--user", $user, "--password", $password, "--name", "files.test=127.0.0.1")
    $socks = Start-FaultProxy -Path $programs.Server -Arguments @("--kind", "socks5", "--name", "files.test=127.0.0.1")
    $withAccount = "http://${user}:$password@$($signedIn.Info.address)"
    $everythingSaid = ""
    foreach ($case in @(
            @{ Name = "an HTTP proxy with a user and a password"; Proxy = $signedIn; Way = $withAccount; InTheClear = $true },
            @{ Name = "a SOCKS5 proxy"; Proxy = $socks; Way = $socks.Info.url; InTheClear = $false }
        )) {
        $folderName = "through-" + $case.Proxy.Info.kind
        $run = Invoke-Download -Name $folderName -Url "$named/file.bin" -Options @("--proxy", $case.Way)
        $everythingSaid += $run.Output + $run.Errors
        $file = Join-Path $run.Folder "file.bin"
        Add-Check $checks "through $($case.Name): the download completes with the SHA-256 of what the server generated" `
            ($run.ExitCode -eq 0 -and (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $server.Info.sha256) `
            "exit code $($run.ExitCode)"
        $connected = @(Get-List $run.Last "connected")
        $opened = @(Get-List $run.Last "opened")
        Add-Check $checks "through $($case.Name): every connection of the harness went to the proxy" `
            ($connected.Count -eq 1 -and $connected[0] -eq $case.Proxy.Info.address -and
            $opened.Count -eq 1 -and $opened[0] -eq $case.Proxy.Info.address) ($opened -join ", ")
        Add-Check $checks "through $($case.Name): the final object says which way the source was asked for, without the user and the password" `
            ((Get-Field $run.Last "proxy") -eq $case.Proxy.Info.url -and
            ((Get-List $run.Last "via") -join ";") -eq "$destination via $($case.Proxy.Info.url)" -and
            (Get-Field $run.Last "proxy_password_in_the_clear") -eq $case.InTheClear) `
            "proxy: $(Get-Field $run.Last 'proxy'), via: $((Get-List $run.Last 'via') -join ';')"
        Add-Check $checks "through $($case.Name): the name of the source was looked up by the proxy and not here, and the object says so" `
            (@(Get-List $run.Last "resolved").Count -eq 0 -and
            ((Get-List $run.Last "names_left_to_a_proxy") -join ";") -eq $destination) `
            "resolved here: $((Get-List $run.Last 'resolved') -join ', ')"
    }

    # The same in words, with what is said before a password crosses the network unencrypted.
    $worded = Join-Path $scratch "through-in-words"
    $null = New-Item -ItemType Directory -Force -Path $worded
    $run = Invoke-Harness -Path $programs.Harness -Arguments @(
        "download", "$named/file.bin", "--dir", $worded, "--proxy", $withAccount)
    $everythingSaid += $run.Output + $run.Errors
    Add-Check $checks "in words, the run says first that the password will not be hidden, and at its end which way it went" `
        ($run.ExitCode -eq 0 -and $run.Output.StartsWith("note: the user and the password for the proxy cross the network to it unencrypted") -and
        $run.Output.Contains("`n  through $($signedIn.Info.url): $destination") -and
        $run.Output.Contains("`n  names left to the proxy: $destination ("))

    $run = Invoke-Harness -Path $programs.Harness -Arguments @(
        "inspect", "$named/file.bin", "--events", "json", "--proxy", $withAccount)
    $everythingSaid += $run.Output + $run.Errors
    Add-Check $checks "inspect asks through the proxy too" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "total") -eq $size -and
        ((Get-List $run.Last "connected") -join ";") -eq $signedIn.Info.address -and
        ((Get-List $run.Last "via") -join ";") -eq "$destination via $($signedIn.Info.url)")

    # A host of the list is reached without the proxy, which then hears nothing of it.
    $before = (Get-ProxyAccount $signedIn).connections
    $run = Invoke-Download -Name "listed" -Url "$base/file.bin" -Options @(
        "--proxy", $withAccount, "--proxy-bypass", "127.0.0.0/8,.intranet.example")
    $everythingSaid += $run.Output + $run.Errors
    Add-Check $checks "a host of --proxy-bypass is reached without the proxy" `
        ($run.ExitCode -eq 0 -and ((Get-List $run.Last "connected") -join ";") -eq $server.Info.address -and
        @(Get-List $run.Last "via").Count -eq 0 -and (Get-ProxyAccount $signedIn).connections -eq $before) `
        "connected to $((Get-List $run.Last 'connected') -join ', ')"

    # A proxy that is given no account, and one that is given the wrong one, leave the download
    # waiting; the source hears of neither.
    foreach ($case in @(
            @{ Name = "no user and no password"; Way = $signedIn.Info.url },
            @{ Name = "the wrong password"; Way = "http://${user}:not-the-password@$($signedIn.Info.address)" }
        )) {
        $run = Invoke-Download -Name ("refused-" + $case.Name.Replace(" ", "-")) -Url "$named/file.bin" -Options @("--proxy", $case.Way)
        $everythingSaid += $run.Output + $run.Errors
        Add-Check $checks "a proxy that is given $($case.Name) leaves the download waiting, with exit code 3 (proxy_auth_required)" `
            ($run.ExitCode -eq 3 -and (Get-Field $run.Last "kind") -eq "credentials" -and
            (Get-Field $run.Last "code") -eq "proxy_auth_required" -and
            @(Get-ChildItem -LiteralPath $run.Folder -Force).Count -eq 0) "exit code $($run.ExitCode), $(Get-Field $run.Last 'code')"
    }

    # A proxy that is not there is no reason to go to the source without it.
    $nobody = "127.0.0.1:$(Get-UnusedPort)"
    $nowhere = "http://${user}:$password@$nobody"
    $run = Invoke-Download -Name "no-such-proxy" -Url "$named/file.bin" -Options @("--proxy", $nowhere, "--max-attempts", "0")
    $everythingSaid += $run.Output + $run.Errors
    Add-Check $checks "a proxy that is not there fails the download in words that name the proxy, and nothing is fetched" `
        ($run.ExitCode -eq 1 -and "$(Get-Field $run.Last 'detail')".StartsWith("the proxy http://$nobody") -and
        @(Get-List $run.Last "connected").Count -eq 0 -and @(Get-ChildItem -LiteralPath $run.Folder -Force).Count -eq 0) `
        "exit code $($run.ExitCode), $(Get-Field $run.Last 'code'): $(Get-Field $run.Last 'detail')"

    # Mistakes in the two options, and what the program says of them.
    foreach ($case in @(
            @{ Name = "an address without a port"; Arguments = @("--proxy", "http://${user}:$password@127.0.0.1") },
            @{ Name = "a kind the engine cannot use"; Arguments = @("--proxy", "socks4://${user}:$password@127.0.0.1:1080") },
            @{ Name = "a list without a proxy that is named"; Arguments = @("--proxy", "system", "--proxy-bypass", "localhost") }
        )) {
        $run = Invoke-Harness -Path $programs.Harness -Arguments (@("download", "$named/file.bin", "--dir", $scratch) + $case.Arguments)
        $everythingSaid += $run.Output + $run.Errors
        Add-Check $checks "a wrong command line exits with 2 and prints the usage: $($case.Name)" `
            ($run.ExitCode -eq 2 -and $run.Errors.Contains("Usage:") -and $run.Output -eq "") "exit code $($run.ExitCode)"
    }
    Add-Check $checks "the user and the password of the proxy are in nothing the harness printed, on either stream" `
        ($everythingSaid.Length -gt 0 -and -not $everythingSaid.Contains($user) -and -not $everythingSaid.Contains($password) -and
        -not $everythingSaid.Contains("not-the-password")) "$($everythingSaid.Length) characters were looked through"

    # What the two proxies saw. Each was asked by name, connected to the test server and to
    # nothing else, and was asked for nothing an engine must never ask.
    $passages = @(Get-ProxyPassages $signedIn)
    $letThrough = @($passages | Where-Object { $_.outcome -eq "reached" })
    $turnedAway = @($passages | Where-Object { $_.outcome -eq "not_signed_in" })
    Add-Check $checks "the HTTP proxy let through what came with its user, turned away the two downloads that did not, and reached the test server alone" `
        ($letThrough.Count -ge 3 -and @($letThrough | Where-Object { $_.offered -ne "account" -or $_.user -ne $user -or $_.reached -ne $server.Info.address }).Count -eq 0 -and
        $turnedAway.Count -eq 2 -and ($letThrough.Count + $turnedAway.Count) -eq $passages.Count) `
        "let through: $($letThrough.Count), turned away: $($turnedAway.Count), asked in all: $($passages.Count)"
    Add-Check $checks "every source the HTTP proxy was asked for was given by name" `
        (@($passages | Where-Object { -not $_.named -or $_.host -ne "files.test" }).Count -eq 0)
    $signedInSummary = Stop-FaultProxy $signedIn
    $socksPassages = @(Get-ProxyPassages $socks)
    $socksSummary = Stop-FaultProxy $socks
    Add-Check $checks "the SOCKS5 proxy was asked once, by name, and reached the test server" `
        ($socksPassages.Count -eq 1 -and $socksPassages[0].way -eq "socks" -and $socksPassages[0].named -eq $true -and
        $socksPassages[0].host -eq "files.test" -and $socksPassages[0].reached -eq $server.Info.address) `
        "asked: $($socksPassages.Count)"
    Add-Check $checks "neither proxy was asked for anything an engine must never ask" `
        ($null -ne $signedInSummary -and $signedInSummary.violations -eq 0 -and
        $null -ne $socksSummary -and $socksSummary.violations -eq 0) `
        "HTTP: $(Get-Field $signedInSummary 'passages') asked, SOCKS5: $(Get-Field $socksSummary 'passages') asked"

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

    # --- a data folder ----------------------------------------------------------------------------
    # A server that gives a connection two mebibytes per second, and a file that lasts twelve
    # seconds at that speed: long enough to be paused, taken up, ended by force and taken up again.
    # The pause and the forced end come when the server has sent four mebibytes more, which is two
    # seconds of the download on a machine of any speed.
    $recordedSize = 24 * 1024 * 1024 + 4321
    $aWhile = 4 * 1024 * 1024
    $recorded = Start-FaultServer -Path $programs.Server -Arguments @(
        "--size", "$recordedSize", "--seed", "10", "--rate-per-connection", "2097152")
    $data = Join-Path $scratch "data"
    $kept = Join-Path $scratch "recorded"
    $null = New-Item -ItemType Directory -Force -Path $kept
    $recordedOptions = @("--data-dir", $data, "--events", "json", "--checkpoint-interval", "250") + $noProxy

    # Paused by a word on its standard input, a while in.
    $started = Start-Harness -Path $programs.Harness -KeepInputOpen -Arguments (
        @("download", $recorded.Info.url, "--dir", $kept, "--name", "recorded.bin", "--max-connections", "1",
            "--control", "stdin") + $recordedOptions)
    $servedAtPause = Wait-ForServedBytes -Server $recorded -Bytes $aWhile -Process $started.Process
    Send-HarnessWord -Started $started -Word "pause"
    $run = Wait-Harness -Started $started
    $heldAtPause = [long](Get-Field $run.Last "bytes")
    # What the program said on standard error belongs to the answer: a word it did not know is
    # named there, and nowhere else.
    $said = $run.Errors.Trim()
    if ($said -ne "") {
        $said = "; on standard error: $said"
    }
    Add-Check $checks "told to pause, a download with a data folder exits with 5 and says that it is paused" `
        ($run.ExitCode -eq 5 -and (Get-Field $run.Last "outcome") -eq "paused" -and
        $heldAtPause -gt 0 -and $heldAtPause -lt $recordedSize) `
        "exit code $($run.ExitCode), $heldAtPause bytes, told when the server had sent $servedAtPause$said"
    $first = Get-First (Get-Objects $run.Output)
    Add-Check $checks "the first thing such a download says is its number on record" `
        ((Get-Field $first "event") -eq "recorded" -and (Get-Field $first "id") -eq 1)

    $run = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $data, "--events", "json")
    $onRecord = @(Get-Objects $run.Output | Where-Object { $_.event -eq "download" })
    $listed = Get-First $onRecord
    Add-Check $checks "list shows the download as paused, with what it held when it was paused" `
        ($run.ExitCode -eq 0 -and $onRecord.Count -eq 1 -and (Get-Field $listed "state") -eq "paused" -and
        [long](Get-Field $listed "bytes") -eq $heldAtPause -and (Get-Field $listed "clean_stop") -eq $true) `
        "state: $(Get-Field $listed 'state'), bytes: $(Get-Field $listed 'bytes')"

    # Taken up by the next run, which is ended by force a while in.
    $servedBefore = Get-ServedBytes -Server $recorded
    $started = Start-Harness -Path $programs.Harness -Arguments (@("resume", "--all") + $recordedOptions)
    $null = Wait-ForServedBytes -Server $recorded -Bytes ($servedBefore + $aWhile) -Process $started.Process
    Stop-HarnessByForce $started
    $resumed = @(Get-Objects $started.Output.Result | Where-Object { $_.event -eq "resumed" })
    $takenUp = Get-First $resumed
    Add-Check $checks "the next run takes the download up with exactly what was on record at the pause" `
        ($resumed.Count -eq 1 -and [long](Get-Field $takenUp "held") -eq $heldAtPause) "held: $(Get-Field $takenUp 'held')"
    Add-Check $checks "a run that is ended by force leaves the log of the database beside it" `
        (Test-Path -LiteralPath (Join-Path $data "dlm.sqlite3-wal"))

    # The run after that finds the database not closed, checks it, and goes on to the end.
    $run = Invoke-Harness -Path $programs.Harness -Arguments (@("resume", "--all") + $recordedOptions)
    $objects = @(Get-Objects $run.Output)
    $notes = @($objects | Where-Object { $_.event -eq "note" } | ForEach-Object { $_.text })
    $resumed = @($objects | Where-Object { $_.event -eq "resumed" })
    $heldAfterKill = -1
    if ($resumed.Count -eq 1) {
        $heldAfterKill = [long]$resumed[0].held
    }
    $file = Join-Path $kept "recorded.bin"
    Add-Check $checks "after a kill the next run says that the database was not closed, and that it is in order" `
        (@($notes | Where-Object { $_ -like "*did not close the database*in order*" }).Count -eq 1) ($notes -join " | ")
    Add-Check $checks "it takes the download up with more than was held at the pause, and not from the start" `
        ($heldAfterKill -gt $heldAtPause -and $heldAfterKill -lt $recordedSize -and
        @($objects | Where-Object { $_.event -eq "started_over" }).Count -eq 0) "held: $heldAfterKill"
    Add-Check $checks "the download completes with exit code 0 and the SHA-256 of what the server generated" `
        ($run.ExitCode -eq 0 -and (Get-Field $run.Last "outcome") -eq "completed" -and
        (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $recorded.Info.sha256) "exit code $($run.ExitCode)"
    $recordedSummary = Stop-FaultServer $recorded
    # A kill costs what arrived since the last checkpoint, what the engine held in memory and what
    # was on the wire: at two mebibytes per second and a checkpoint every 250 ms, well under four.
    Add-Check $checks "the server sent every byte of the file, to one connection at a time, and little of it twice" `
        ($null -ne $recordedSummary -and $recordedSummary.bytes_missing -eq 0 -and $recordedSummary.violations -eq 0 -and
        $recordedSummary.peak_connections -eq 1 -and $recordedSummary.bytes_repeated -le 4 * 1024 * 1024) `
        "missing: $(Get-Field $recordedSummary 'bytes_missing'), sent twice: $(Get-Field $recordedSummary 'bytes_repeated'), most at once: $(Get-Field $recordedSummary 'peak_connections')"

    # A large download into the same data folder: the database grows by its record, not by its size.
    $databaseFile = Join-Path $data "dlm.sqlite3"
    $before = (Get-Item -LiteralPath $databaseFile).Length
    $largeSize = 256 * 1024 * 1024
    $large = Start-FaultServer -Path $programs.Server -Arguments @(
        "--size", "$largeSize", "--seed", "11", "--rate-per-connection", "67108864")
    $run = Invoke-Harness -Path $programs.Harness -Arguments (
        @("download", $large.Info.url, "--dir", $kept, "--name", "large.bin") + $recordedOptions)
    $after = (Get-Item -LiteralPath $databaseFile).Length
    $largeFile = Join-Path $kept "large.bin"
    Add-Check $checks "a download of 256 MiB with a checkpoint every 250 ms completes" `
        ($run.ExitCode -eq 0 -and (Test-Path -LiteralPath $largeFile) -and (Get-Sha256 $largeFile) -eq $large.Info.sha256) `
        "exit code $($run.ExitCode), $([Math]::Round([double](Get-Field $run.Last 'elapsed_ms') / 1000, 1)) s"
    Add-Check $checks "it makes the database no more than 64 KiB larger" `
        ($after -ge $before -and ($after - $before) -le 65536) "$before bytes before, $after after"
    $largeSummary = Stop-FaultServer $large
    Add-Check $checks "the server of the large file sent every byte once" `
        ($null -ne $largeSummary -and $largeSummary.served_exactly_once -eq $true -and $largeSummary.violations -eq 0)

    $run = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $data, "--events", "json")
    $onRecord = @(Get-Objects $run.Output | Where-Object { $_.event -eq "download" })
    Add-Check $checks "both downloads are on record as completed, and neither names a partial file" `
        ($onRecord.Count -eq 2 -and @($onRecord | Where-Object { $_.state -eq "completed" -and $null -eq $_.partial_path }).Count -eq 2)
    $inData = @(Get-NamesBelow $data)
    $inKept = @(Get-NamesBelow $kept)
    Add-Check $checks "the data folder holds the database and the lock, and nothing else" `
        (($inData -join ",") -eq "dlm.sqlite3,engine.lock") ($inData -join ", ")
    Add-Check $checks "the destination holds the two files, and nothing else" `
        (($inKept -join ",") -eq "large.bin,recorded.bin") ($inKept -join ", ")

    # --- the service ------------------------------------------------------------------------------
    # `dlm-engine serve`: the download service of the desktop program on a data folder, told what
    # to do in the engine's protocol. A server that gives a connection one mebibyte per second, and
    # a file that lasts long enough at that speed to be paused, ended by force and taken up. The
    # pause and the forced end come when the server has sent three mebibytes more.
    $servedSize = 16 * 1024 * 1024 + 123
    $aWhile = 3 * 1024 * 1024
    $served = Start-FaultServer -Path $programs.Server -Arguments @(
        "--size", "$servedSize", "--seed", "12", "--rate-per-connection", "1048576")
    $serviceData = Join-Path $scratch "service data"
    $serviceFiles = Join-Path $scratch "service files"
    $null = New-Item -ItemType Directory -Force -Path $serviceFiles

    $run = Invoke-Harness -Path $programs.Harness -Arguments @("serve")
    Add-Check $checks "serve without a data folder exits with 2 and prints the usage" `
        ($run.ExitCode -eq 2 -and $run.Errors.Contains("--data-dir") -and
        $run.Errors.Contains("dlm-engine serve --data-dir <folder>") -and $run.Output -eq "") "exit code $($run.ExitCode)"

    $service = Start-EngineService -Path $programs.Harness -DataDir $serviceData
    $answer = Invoke-ServiceRequest -Service $service -Method "engine.info"
    Add-Check $checks "serve refuses what comes before the handshake" `
        (-not $answer.ok -and $answer.error.code -eq "handshake_required") "$(Get-JsonField (Get-JsonField $answer 'error') 'code')"
    $answer = Send-ServiceHello -Service $service -Role "ui"
    Add-Check $checks "whoever speaks to serve has the role cli: asking for another is refused" `
        (-not $answer.ok -and $answer.error.code -eq "bad_request" -and
        $answer.error.message -eq "client.role must be cli on this connection") `
        "$(Get-JsonField (Get-JsonField $answer 'error') 'message')"
    $answer = Send-ServiceHello -Service $service
    Add-Check $checks "the handshake as cli is taken, in version 1 of the protocol" `
        ($answer.ok -and $answer.result.role -eq "cli" -and $answer.result.protocol -eq 1) "role: $(Get-JsonField (Get-JsonField $answer 'result') 'role')"

    # A word the other commands understand on their standard input is no request of the protocol.
    Send-ServiceLine -Service $service -Line "pause"
    $refusal = Read-ServiceLine -Service $service -TimeoutMilliseconds 10000
    Add-Check $checks "a line that is no request is answered with bad_request and the number 0, and serve goes on" `
        ($null -ne $refusal -and (Get-JsonField $refusal "id") -eq 0 -and (Get-JsonField $refusal "ok") -eq $false -and
        $refusal.error.code -eq "bad_request") "$(Get-JsonField (Get-JsonField $refusal 'error') 'message')"

    $info = Get-ServiceResult -Service $service -Method "engine.info"
    Add-Check $checks "the service is on the data folder it was given, in the Balanced mode" `
        ($info.paths.data_dir -eq [IO.Path]::GetFullPath($serviceData) -and $info.mode -eq "balanced" -and
        $info.paths.database_file -eq (Join-Path ([IO.Path]::GetFullPath($serviceData)) "dlm.sqlite3")) `
        "$($info.paths.data_dir), mode: $($info.mode)"
    # To the server of the script, whatever this machine is set to. The setting is on record.
    $null = Get-ServiceResult -Service $service -Method "settings.set" -Params @{ engine = @{ proxy = @{ kind = "none" } } }
    $null = Get-ServiceResult -Service $service -Method "events.subscribe" -Params @{ topics = @("downloads") }

    # One engine has a folder at a time.
    $second = Invoke-Harness -Path $programs.Harness -Arguments @("serve", "--data-dir", $serviceData) -TimeoutSeconds 30
    Add-Check $checks "a second serve on the same data folder ends at once with 1 and says that another engine has it" `
        ($second.ExitCode -eq 1 -and $second.Errors.Contains("another engine is using the data folder") -and $second.Output -eq "") `
        "exit code $($second.ExitCode)"
    $meanwhile = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $serviceData, "--events", "json")
    Add-Check $checks "a run of the harness is turned away from the folder as well, while the service has it" `
        ($meanwhile.ExitCode -eq 1 -and $meanwhile.Output.Contains("another engine is using the data folder")) "exit code $($meanwhile.ExitCode)"

    # A download, given in the protocol with the digest its file must have, and paused in the
    # protocol a while in.
    $added = Get-ServiceResult -Service $service -Method "downloads.add" -Params @{
        url     = $served.Info.url
        options = @{ folder = $serviceFiles; file_name = "served.bin"; digest = "sha-256:$($served.Info.sha256)" }
    }
    $id = [long]$added.id
    $downloading = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "downloading" -TimeoutSeconds 30
    Add-Check $checks "a download that is added is queued under a number, and the service says when it is fetched" `
        ($id -ge 1 -and $added.state -eq "queued" -and $null -ne $downloading) "number $id, added as $($added.state)"
    $null = Wait-ForServedBytes -Server $served -Bytes $aWhile -Process $service.Process
    $pausing = Get-ServiceResult -Service $service -Method "downloads.pause" -Params @{ ids = @($id) }
    $atRest = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "paused" -TimeoutSeconds 30
    $heldAtPause = -1
    if ($null -ne $atRest) {
        $heldAtPause = [long]$atRest.data.downloaded_size
    }
    Add-Check $checks "paused in the protocol, the download comes to rest with what it had" `
        (@($pausing.accepted).Count -eq 1 -and @($pausing.refused).Count -eq 0 -and
        $heldAtPause -gt 0 -and $heldAtPause -lt $servedSize) "$heldAtPause bytes on record"

    # The end of the input is `engine.shutdown` with `pause_all`.
    $ended = Stop-EngineService -Service $service
    $service = $null
    Add-Check $checks "the end of its input ends serve in order: exit code 0, nothing on standard error, the database closed" `
        ($ended.ExitCode -eq 0 -and $ended.Errors.Trim() -eq "" -and
        -not (Test-Path -LiteralPath (Join-Path $serviceData "dlm.sqlite3-wal"))) "exit code $($ended.ExitCode) $($ended.Errors.Trim())"
    $run = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $serviceData, "--events", "json")
    $onRecord = @(Get-Objects $run.Output | Where-Object { $_.event -eq "download" })
    $listed = Get-First $onRecord
    Add-Check $checks "the harness's own list reads the records of the service: the download is paused, with what it held" `
        ($run.ExitCode -eq 0 -and $onRecord.Count -eq 1 -and (Get-Field $listed "state") -eq "paused" -and
        [long](Get-Field $listed "bytes") -eq $heldAtPause) "state: $(Get-Field $listed 'state'), bytes: $(Get-Field $listed 'bytes')"

    # The next service finds it paused, and leaves it so until it is told. Resumed, it is ended
    # by force a while in.
    $service = Start-EngineService -Path $programs.Harness -DataDir $serviceData
    $null = Send-ServiceHello -Service $service
    $list = Get-ServiceResult -Service $service -Method "downloads.list" -Params @{ length = 10 }
    $settings = Get-ServiceResult -Service $service -Method "settings.get"
    $row = Get-First $list.rows
    Add-Check $checks "the next serve has the download on record as paused, with what it held, and the setting that was set" `
        ($list.matching -eq 1 -and (Get-JsonField $row "state") -eq "paused" -and
        [long](Get-JsonField $row "downloaded_size") -eq $heldAtPause -and $settings.engine.proxy.kind -eq "none") `
        "state: $(Get-JsonField $row 'state'), proxy: $($settings.engine.proxy.kind)"
    $servedBefore = Get-ServedBytes -Server $served
    $resuming = Get-ServiceResult -Service $service -Method "downloads.resume" -Params @{ ids = @($id) }
    $null = Wait-ForServedBytes -Server $served -Bytes ($servedBefore + $aWhile) -Process $service.Process
    Stop-EngineServiceByForce $service
    $service = $null
    Add-Check $checks "resumed in the protocol and ended by force, serve leaves the log of the database beside it" `
        (@($resuming.accepted).Count -eq 1 -and (Test-Path -LiteralPath (Join-Path $serviceData "dlm.sqlite3-wal")))

    # The service after that is told nothing but the handshake: it takes the download up by
    # itself, and completes it.
    $service = Start-EngineService -Path $programs.Harness -DataDir $serviceData
    $null = Send-ServiceHello -Service $service
    $null = Get-ServiceResult -Service $service -Method "events.subscribe" -Params @{ topics = @("downloads") }
    $completed = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "completed" -TimeoutSeconds 180
    $detail = Get-ServiceResult -Service $service -Method "downloads.get" -Params @{ id = $id; history = 200 }
    $info = Get-ServiceResult -Service $service -Method "engine.info"
    $file = Join-Path $serviceFiles "served.bin"
    Add-Check $checks "after a forced end the next serve takes the download up without a word and completes it, with the digest it was given" `
        ($null -ne $completed -and $detail.download.state -eq "completed" -and $detail.download.integrity -eq "hash_verified" -and
        [long]$detail.download.downloaded_size -eq $servedSize -and
        (Test-Path -LiteralPath $file) -and (Get-Sha256 $file) -eq $served.Info.sha256) `
        "state: $($detail.download.state), integrity: $($detail.download.integrity)"
    $takenUp = @($detail.history | Where-Object { $_.kind -eq "taken_up" })
    $startedOver = @($detail.history | Where-Object { $_.kind -eq "started_over" })
    $heldAfterKill = -1
    if ($takenUp.Count -ge 1) {
        $heldAfterKill = [long]$takenUp[-1].bytes
    }
    Add-Check $checks "it went on from what was on record, and not from the start" `
        ($detail.generation -eq 0 -and $startedOver.Count -eq 0 -and $heldAfterKill -ge $heldAtPause -and $heldAfterKill -lt $servedSize) `
        "taken up $($takenUp.Count) times, the last time with $heldAfterKill bytes; $heldAtPause were held at the pause"
    Add-Check $checks "the database that was not closed passed its check: none was moved aside" `
        ($null -eq (Get-JsonField $info "database_moved_aside"))
    $ended = Stop-EngineService -Service $service
    $service = $null
    $servedSummary = Stop-FaultServer $served
    Add-Check $checks "serve ends with 0 again, and the server sent every byte of the file and nothing but answers to GET and HEAD" `
        ($ended.ExitCode -eq 0 -and $null -ne $servedSummary -and $servedSummary.bytes_missing -eq 0 -and
        $servedSummary.violations -eq 0 -and $servedSummary.peak_connections -le 8) `
        "exit code $($ended.ExitCode), missing: $(Get-Field $servedSummary 'bytes_missing'), sent twice: $(Get-Field $servedSummary 'bytes_repeated'), most connections at once: $(Get-Field $servedSummary 'peak_connections')"

    # What the service leaves: its database, the lock, its log and one snapshot of the database
    # in the data folder, and the file where it was to go.
    $serviceRoot = [IO.Path]::GetFullPath($serviceData).TrimEnd("\") + "\"
    $inService = @(Get-ChildItem -LiteralPath $serviceData -Recurse -Force -File | ForEach-Object { $_.FullName.Substring($serviceRoot.Length) } | Sort-Object)
    $notItsOwn = @($inService | Where-Object { $_ -notmatch '^(dlm\.sqlite3|engine\.lock|logs\\dlm\.log|snapshots\\snapshot-\d+\.sqlite3)$' })
    $inFiles = @(Get-NamesBelow $serviceFiles)
    Add-Check $checks "the data folder of the service holds its database, the lock, its log and a snapshot, and the destination the file" `
        ($notItsOwn.Count -eq 0 -and $inService -contains "dlm.sqlite3" -and $inService -contains "logs\dlm.log" -and
        @($inService | Where-Object { $_ -like "snapshots\*" }).Count -eq 1 -and ($inFiles -join ",") -eq "served.bin") `
        "$($inService -join ', ') | $($inFiles -join ', ')"
    $log = Get-Content -LiteralPath (Join-Path $serviceData "logs\dlm.log") -Raw
    $foundOpen = ([regex]::Matches($log, "the database was not closed by the run before; it passed its check")).Count
    Add-Check $checks "the log of the service says once that the database had not been closed, and that it passed its check" `
        ($foundOpen -eq 1) "said $foundOpen times"

    $exitCode = Complete-CheckList $checks "harness test"
} finally {
    if ($null -ne $service) {
        Stop-EngineServiceByForce $service
    }
    $null = Stop-FaultServer $server
    foreach ($other in @($limited, $recorded, $large, $signedIn, $socks, $served)) {
        if ($null -ne $other) {
            $null = Stop-FaultServer $other
        }
    }
    Remove-ScratchFolder $scratch
}
exit $exitCode
