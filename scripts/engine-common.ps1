# Helpers shared by the scripts that run the engine's harness. Windows only: other systems are
# tested in CI.
#
# The scripts start two programs of this repository, `dlm-engine` and the test server, on the
# loopback interface, and read what they print and what the system counted for them. They need no
# elevation, install nothing, and write only below `target\tmp` and, for results, below
# `docs\reports\data`.

. (Join-Path $PSScriptRoot "common.ps1")

$script:EngineScratchRoot = Join-Path (Get-RepositoryRoot) "target\tmp"

# Runs cargo from the repository's root and stops the script if it fails.
function Invoke-Cargo {
    param([Parameter(Mandatory)][string[]]$Arguments)
    Push-Location (Get-RepositoryRoot)
    try {
        & cargo @Arguments
        if ($LASTEXITCODE -ne 0) {
            throw "cargo $($Arguments -join ' ') failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

# Where cargo puts the programs of a profile.
function Get-ProfileFolder {
    param([Parameter(Mandatory)][ValidateSet("debug", "release")][string]$Profile)
    return Join-Path (Get-RepositoryRoot) "target\$Profile"
}

# Builds the harness and the test server and returns where they are.
function Build-EnginePrograms {
    param(
        [Parameter(Mandatory)][ValidateSet("debug", "release")][string]$Profile,
        [switch]$SkipBuild
    )
    $profileArguments = @()
    if ($Profile -eq "release") {
        $profileArguments = @("--release")
    }
    if (-not $SkipBuild) {
        Invoke-Cargo (@("build", "--locked", "--package", "dlm-engine") + $profileArguments)
        Invoke-Cargo (@("build", "--locked", "--package", "test-support", "--example", "fault-server") + $profileArguments)
    }
    $folder = Get-ProfileFolder -Profile $Profile
    $programs = [pscustomobject]@{
        Harness = Join-Path $folder "dlm-engine.exe"
        Server  = Join-Path $folder "examples\fault-server.exe"
    }
    foreach ($path in @($programs.Harness, $programs.Server)) {
        if (-not (Test-Path -LiteralPath $path)) {
            throw "$path has not been built. Run this script without -SkipBuild."
        }
    }
    return $programs
}

# A fresh, empty folder below target\tmp. Nothing a script writes goes anywhere else.
function New-ScratchFolder {
    param([Parameter(Mandatory)][string]$Name)
    $folder = Join-Path $script:EngineScratchRoot ("{0}-{1}" -f $Name, [Guid]::NewGuid().ToString("N").Substring(0, 8))
    $null = New-Item -ItemType Directory -Force -Path $folder
    return $folder
}

# Removes a folder made by New-ScratchFolder, and refuses anything that is not below target\tmp.
function Remove-ScratchFolder {
    param([Parameter(Mandatory)][string]$Path)
    $full = [IO.Path]::GetFullPath($Path)
    $root = [IO.Path]::GetFullPath($script:EngineScratchRoot).TrimEnd("\") + "\"
    if (-not $full.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to remove '$full': it is not below $root"
    }
    if (Test-Path -LiteralPath $full) {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
}

# One argument as Windows programs expect to find it on their command line.
function ConvertTo-QuotedArgument {
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Argument)
    if ($Argument -ne "" -and $Argument -notmatch '[\s"]') {
        return $Argument
    }
    # Backslashes count double in front of a quotation mark, and in front of the closing one.
    $escaped = $Argument -replace '(\\*)"', '$1$1\"'
    $escaped = $escaped -replace '(\\+)$', '$1$1'
    return '"' + $escaped + '"'
}

# Makes sure that a program this script starts finds on its standard input what the script
# writes there, and nothing in front of it.
#
# In Windows PowerShell, .NET gives the writer for a program's standard input the encoding of the
# console, and has it write the byte-order mark of that encoding the moment the program is
# started. Where the console's code page is UTF-8 (65001), three bytes that nobody wrote stand in
# front of the first line: a harness that is told `pause` reads a word it does not know and goes
# on to the end of its download. This was met on a runner of GitHub Actions, and `chcp 65001`
# before a script shows it on any machine; the usual console of a Windows in English has code page
# 437, which has no such mark and hides it. PowerShell 7 never writes the mark.
#
# The console is given the same encoding without the mark: its code page stays what it was. The
# two programs of this repository skip the mark as well, for a caller that does not do this.
function Set-InputEncodingWithoutMark {
    $encoding = [Console]::InputEncoding
    if ($encoding.GetPreamble().Length -eq 0) {
        return
    }
    if ($encoding.CodePage -ne 65001) {
        Write-Host "  the console's encoding, $($encoding.WebName), writes a byte-order mark and is left as it is"
        return
    }
    try {
        [Console]::InputEncoding = New-Object System.Text.UTF8Encoding $false
    } catch {
        Write-Host "  the console's encoding could not be replaced by one without a byte-order mark: $($_.Exception.Message)"
    }
}

# Starts a program without a window, with its output captured. With -KeepInputOpen the program's
# standard input stays connected: Send-ProgramLine writes a line to it, and closing it can tell
# the program to end.
function Start-CapturedProgram {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string[]]$Arguments = @(),
        [switch]$KeepInputOpen,
        [switch]$CaptureErrors
    )
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $Path
    $start.Arguments = (@($Arguments | ForEach-Object { ConvertTo-QuotedArgument $_ })) -join " "
    $start.WorkingDirectory = Get-RepositoryRoot
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = [bool]$CaptureErrors
    $start.RedirectStandardInput = [bool]$KeepInputOpen
    # The programs of this repository print UTF-8. Left to itself, .NET reads what a program prints
    # in the code page of the console, which is not the same on every machine.
    $start.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    if ($CaptureErrors) {
        $start.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    }
    if ($KeepInputOpen) {
        Set-InputEncodingWithoutMark
    }
    $process = [System.Diagnostics.Process]::Start($start)
    # Reading the handle now is what keeps the process's counters readable after it has ended.
    $null = $process.Handle
    return $process
}

# Writes one line to the standard input of a program that Start-CapturedProgram started with
# -KeepInputOpen. Every word the programs understand is plain ASCII, so the bytes are the same in
# every code page; anything else is refused instead of being sent in the encoding of the day.
function Send-ProgramLine {
    param(
        [Parameter(Mandatory)][System.Diagnostics.Process]$Process,
        [Parameter(Mandatory)][string]$Line
    )
    if ($Line -notmatch '^[\x20-\x7E]+$') {
        throw "Only a line of printable ASCII is written to a program's standard input: '$Line'"
    }
    $Process.StandardInput.Write($Line + "`n")
    $Process.StandardInput.Flush()
}

# Starts the test server and returns it together with what it said about itself: its address, the
# size and SHA-256 of the file it serves, and, with TLS, the certificate of its authority.
function Start-FaultServer {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string[]]$Arguments = @()
    )
    $process = Start-CapturedProgram -Path $Path -Arguments (@("serve") + $Arguments) -KeepInputOpen
    $line = $process.StandardOutput.ReadLine()
    if (-not $line) {
        throw "The test server ended without saying where it listens."
    }
    return [pscustomobject]@{ Process = $process; Info = ($line | ConvertFrom-Json) }
}

# Tells the test server to end and returns what it counted: requests, connections, and requests
# that were not a GET or a HEAD without a body.
function Stop-FaultServer {
    param([Parameter(Mandatory)]$Server)
    $process = $Server.Process
    $summary = $null
    if (-not $process.HasExited) {
        Send-ProgramLine -Process $process -Line "stop"
        $process.StandardInput.Close()
        $line = $process.StandardOutput.ReadLine()
        if ($line) {
            $summary = $line | ConvertFrom-Json
        }
        if (-not $process.WaitForExit(10000)) {
            $process.Kill()
        }
    }
    return $summary
}

# Starts the test proxy and returns it together with what it said about itself: its address, its
# address with its kind in front (`url`), its kind, and, for a proxy that is reached over TLS, the
# certificate of its authority. It listens on the loopback interface and connects to loopback
# addresses only, whatever it is asked for (see the top of tests\support\examples\fault-server.rs).
#
# `Arguments` are the options of `fault-server proxy`: `--kind http|https|socks5`, `--user` and
# `--password` for a proxy that lets nobody through who does not sign in, and `--name host=address`
# for each host name it is to know.
function Start-FaultProxy {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string[]]$Arguments = @()
    )
    $process = Start-CapturedProgram -Path $Path -Arguments (@("proxy") + $Arguments) -KeepInputOpen
    $line = $process.StandardOutput.ReadLine()
    if (-not $line) {
        throw "The test proxy ended without saying where it listens."
    }
    return [pscustomobject]@{ Process = $process; Info = ($line | ConvertFrom-Json) }
}

# What the test proxy has seen so far, in numbers: connections of clients, what it was asked for
# and how, how many of those came with a sign-in, and what it was asked that an engine must never
# ask (`violations`).
function Get-ProxyAccount {
    param([Parameter(Mandatory)]$Proxy)
    return (Send-ServerLine -Server $Proxy -Line "account") | ConvertFrom-Json
}

# Everything the test proxy was asked for so far: the source by name or by address, in which way,
# whether a sign-in came with it and as which user, never the password, and where the proxy
# connected for it.
function Get-ProxyPassages {
    param([Parameter(Mandatory)]$Proxy)
    $log = (Send-ServerLine -Server $Proxy -Line "log") | ConvertFrom-Json
    return @($log.passages)
}

# Tells the test proxy to end and returns its account.
function Stop-FaultProxy {
    param([Parameter(Mandatory)]$Proxy)
    return Stop-FaultServer -Server $Proxy
}

# One line to the test server's standard input, and the line it answers with: `account`, `log`
# or `served` (see the top of tests\support\examples\fault-server.rs).
function Send-ServerLine {
    param([Parameter(Mandatory)]$Server, [Parameter(Mandatory)][ValidateSet("account", "log", "served")][string]$Line)
    Send-ProgramLine -Process $Server.Process -Line $Line
    return $Server.Process.StandardOutput.ReadLine()
}

# The bytes of the file the test server has handed to its sockets so far.
function Get-ServedBytes {
    param([Parameter(Mandatory)]$Server)
    $line = Send-ServerLine -Server $Server -Line "served"
    if ($line -match '"bytes_served":(\d+)') {
        return [long]$Matches[1]
    }
    throw "The server did not say what it has served: $line"
}

# Waits until the test server has sent `Bytes` of its file, or until `Process`, the program that
# fetches the file, has ended. Returns what the server had sent when the wait was over. A script
# that wants its download to be at a certain point asks this instead of waiting a number of
# seconds: how long a program takes to get there is not the same on every machine.
function Wait-ForServedBytes {
    param(
        [Parameter(Mandatory)]$Server,
        [Parameter(Mandatory)][long]$Bytes,
        [Parameter(Mandatory)][System.Diagnostics.Process]$Process,
        [int]$TimeoutSeconds = 120
    )
    $limit = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $served = Get-ServedBytes -Server $Server
        if ($served -ge $Bytes -or $Process.HasExited) {
            return $served
        }
        if ($limit.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
            throw "The test server had sent $served of the $Bytes bytes waited for after $TimeoutSeconds seconds."
        }
        Start-Sleep -Milliseconds 20
    }
}

# Starts the harness and returns at once, so that several can run at the same time. Wait-Harness
# waits for one of them. With -KeepInputOpen the harness can be told a word on its standard input,
# which it reads when it was started with `--control stdin`: see Send-HarnessWord.
function Start-Harness {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string[]]$Arguments = @(),
        [switch]$KeepInputOpen
    )
    $process = Start-CapturedProgram -Path $Path -Arguments $Arguments -CaptureErrors -KeepInputOpen:$KeepInputOpen
    return [pscustomobject]@{
        Process   = $process
        Arguments = $Arguments
        # Read while the program runs: a program whose output nobody reads stops when the pipe is full.
        Output    = $process.StandardOutput.ReadToEndAsync()
        Errors    = $process.StandardError.ReadToEndAsync()
    }
}

# Tells a harness that was started with -KeepInputOpen and `--control stdin` one word: `pause`,
# `stop` or `quit`.
function Send-HarnessWord {
    param(
        [Parameter(Mandatory)]$Started,
        [Parameter(Mandatory)][ValidateSet("pause", "stop", "quit")][string]$Word
    )
    try {
        Send-ProgramLine -Process $Started.Process -Line $Word
    } catch [System.IO.IOException] {
        # The harness has ended and hears nothing. What the caller checks next says how it ended.
        Write-Host "  the harness had ended before it could be told '$Word'"
    }
}

# Ends a harness that Start-Harness started as the system ends a program by force: it runs no code
# of its own after this, closes nothing and writes nothing. Only this one process is ended, by the
# handle the script holds of it.
function Stop-HarnessByForce {
    param([Parameter(Mandatory)]$Started)
    if (-not $Started.Process.HasExited) {
        $Started.Process.Kill()
    }
    $Started.Process.WaitForExit()
}

# Waits for a harness that Start-Harness started and returns its exit code, what it printed, and
# its last line of output read as JSON when it is JSON.
function Wait-Harness {
    param(
        [Parameter(Mandatory)]$Started,
        [int]$TimeoutSeconds = 600
    )
    $process = $Started.Process
    if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
        $process.Kill()
        throw "dlm-engine did not end within $TimeoutSeconds seconds: $($Started.Arguments -join ' ')"
    }
    $process.WaitForExit()
    $text = $Started.Output.Result
    $last = $null
    $lines = @($text -split "`r?`n" | Where-Object { $_ -ne "" })
    if ($lines.Count -gt 0 -and $lines[-1].StartsWith("{")) {
        $last = $lines[-1] | ConvertFrom-Json
    }
    return [pscustomobject]@{
        ExitCode = $process.ExitCode
        Output   = $text
        Errors   = $Started.Errors.Result
        Last     = $last
        Process  = $process
    }
}

# Runs the harness to its end and returns its exit code, what it printed, and its last line of
# output read as JSON when it is JSON.
function Invoke-Harness {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string[]]$Arguments = @(),
        [int]$TimeoutSeconds = 600
    )
    $started = Start-Harness -Path $Path -Arguments $Arguments
    return Wait-Harness -Started $started -TimeoutSeconds $TimeoutSeconds
}

# A field of an object that was read from JSON, or nothing if the object has no such field. In
# strict mode a field that is not there ends a script, and what it was checking would never be
# reported.
function Get-JsonField {
    param($Object, [Parameter(Mandatory)][string]$Name)
    if ($null -eq $Object -or $null -eq $Object.PSObject.Properties[$Name]) {
        return $null
    }
    return $Object.$Name
}

# Starts `dlm-engine serve` on a data folder and returns it with what is needed to talk to it: the
# download service of the desktop program, which reads requests of the engine's protocol from its
# standard input, one JSON envelope a line, and writes its answers and its events to its standard
# output, one a line. Its input stays open; closing it ends the service in order
# (Stop-EngineService).
function Start-EngineService {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$DataDir
    )
    $process = Start-CapturedProgram -Path $Path -Arguments @("serve", "--data-dir", $DataDir) -KeepInputOpen -CaptureErrors
    return [pscustomobject]@{
        Process = $process
        DataDir = $DataDir
        # The number of the last request.
        Asked   = 0
        # What the service said without being asked, and nobody has looked at yet.
        Events  = (New-Object System.Collections.Generic.List[object])
        # Every line it wrote, as it came.
        Lines   = (New-Object System.Collections.Generic.List[string])
        # A reading of its output that has begun and has not come back yet.
        Pending = $null
        # Its output has ended: it wrote its last line.
        Ended   = $false
        Errors  = $process.StandardError.ReadToEndAsync()
    }
}

# The next line the service writes, read as JSON. Nothing if none comes within the time, or if its
# output has ended; `Ended` says which.
function Read-ServiceLine {
    param(
        [Parameter(Mandatory)]$Service,
        [int]$TimeoutMilliseconds = 30000
    )
    if ($Service.Ended) {
        return $null
    }
    if ($null -eq $Service.Pending) {
        $Service.Pending = $Service.Process.StandardOutput.ReadLineAsync()
    }
    if (-not $Service.Pending.Wait($TimeoutMilliseconds)) {
        return $null
    }
    $line = $Service.Pending.Result
    $Service.Pending = $null
    if ($null -eq $line) {
        $Service.Ended = $true
        return $null
    }
    $Service.Lines.Add($line)
    return ($line | ConvertFrom-Json)
}

# Writes one line to the service's standard input, as it is: a request, or something that is none.
function Send-ServiceLine {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Line
    )
    Send-ProgramLine -Process $Service.Process -Line $Line
}

# Sends one request of the protocol and returns the answer, the whole envelope: `ok` says whether
# it was taken, `result` what came of it and `error` why it was refused. What the service says
# meanwhile without being asked is kept in `Events`.
function Invoke-ServiceRequest {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Method,
        $Params = $null,
        [int]$TimeoutSeconds = 30
    )
    $Service.Asked += 1
    $id = $Service.Asked
    $request = [ordered]@{ v = 1; id = $id; method = $Method }
    if ($null -ne $Params) {
        $request.params = $Params
    }
    Send-ServiceLine -Service $Service -Line ($request | ConvertTo-Json -Compress -Depth 8)
    $limit = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $message = Read-ServiceLine -Service $Service -TimeoutMilliseconds 200
        if ($null -eq $message) {
            if ($Service.Ended) {
                throw "The service ended before it answered ${Method}: $($Service.Errors.Result)"
            }
            if ($limit.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
                throw "The service did not answer $Method within $TimeoutSeconds seconds."
            }
            continue
        }
        if ($null -ne (Get-JsonField $message "event")) {
            $Service.Events.Add($message)
            continue
        }
        if ((Get-JsonField $message "id") -ne $id) {
            throw "The service answered what it was not asked: $($Service.Lines[$Service.Lines.Count - 1])"
        }
        return $message
    }
}

# The result of a request that has to be taken. A refusal ends the script, with the reason.
function Get-ServiceResult {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Method,
        $Params = $null
    )
    $answer = Invoke-ServiceRequest -Service $Service -Method $Method -Params $Params
    if (-not $answer.ok) {
        throw "The service refused ${Method}: $($answer.error.code): $($answer.error.message)"
    }
    return $answer.result
}

# The handshake of a client of `serve`: the role is `cli`, the only one this way to the engine
# gives. Returns the answer, the whole envelope.
function Send-ServiceHello {
    param(
        [Parameter(Mandatory)]$Service,
        [string]$Role = "cli"
    )
    return Invoke-ServiceRequest -Service $Service -Method "engine.hello" -Params @{
        protocols = @(1)
        client    = @{ role = $Role; name = "script"; version = "0" }
    }
}

# Whether something the service said is the event `Name`, about the download `Id` if one is
# named, and with that download in `State` if a state is named.
function Test-ServiceEvent {
    param(
        $Said,
        [Parameter(Mandatory)][string]$Name,
        [long]$Id = 0,
        [string]$State = ""
    )
    if ((Get-JsonField $Said "event") -ne $Name) {
        return $false
    }
    $data = Get-JsonField $Said "data"
    if ($Id -ne 0 -and (Get-JsonField $data "id") -ne $Id) {
        return $false
    }
    return $State -eq "" -or (Get-JsonField $data "state") -eq $State
}

# Waits until the service has said the event `Name`, about the download `Id` if one is named and
# with it in `State` if a state is named, and returns the event as it came. What it said before
# that and is not it stays in `Events` for whoever asks next. Nothing, if the event does not come
# within the time or the service ends first.
function Wait-ServiceEvent {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Name,
        [long]$Id = 0,
        [string]$State = "",
        [int]$TimeoutSeconds = 120
    )
    $limit = [Diagnostics.Stopwatch]::StartNew()
    $looked = 0
    while ($true) {
        while ($looked -lt $Service.Events.Count) {
            $said = $Service.Events[$looked]
            if (Test-ServiceEvent -Said $said -Name $Name -Id $Id -State $State) {
                $Service.Events.RemoveAt($looked)
                return $said
            }
            $looked += 1
        }
        if ($Service.Ended -or $limit.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
            return $null
        }
        $message = Read-ServiceLine -Service $Service -TimeoutMilliseconds 200
        if ($null -ne $message) {
            if ($null -eq (Get-JsonField $message "event")) {
                throw "The service answered what it was not asked: $($Service.Lines[$Service.Lines.Count - 1])"
            }
            $Service.Events.Add($message)
        }
    }
}

# Ends the service in order, by the end of its input, reads what it still has to say, and returns
# its exit code with what it wrote to its standard error.
function Stop-EngineService {
    param(
        [Parameter(Mandatory)]$Service,
        [int]$TimeoutSeconds = 60
    )
    $process = $Service.Process
    if (-not $process.HasExited) {
        $process.StandardInput.Close()
    }
    $limit = [Diagnostics.Stopwatch]::StartNew()
    while (-not $Service.Ended -and $limit.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $message = Read-ServiceLine -Service $Service -TimeoutMilliseconds 200
        if ($null -ne $message -and $null -ne (Get-JsonField $message "event")) {
            $Service.Events.Add($message)
        }
    }
    if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
        $process.Kill()
        throw "dlm-engine serve did not end within $TimeoutSeconds seconds of the end of its input."
    }
    $process.WaitForExit()
    return [pscustomobject]@{ ExitCode = $process.ExitCode; Errors = $Service.Errors.Result }
}

# Ends the service as the system ends a program by force: it runs no code of its own after this,
# closes nothing and writes nothing. Only this one process is ended, by the handle the script
# holds of it.
function Stop-EngineServiceByForce {
    param([Parameter(Mandatory)]$Service)
    if (-not $Service.Process.HasExited) {
        $Service.Process.Kill()
    }
    $Service.Process.WaitForExit()
}

# The SHA-256 of a file, as lower-case hexadecimal digits.
function Get-Sha256 {
    param([Parameter(Mandatory)][string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# --- What Windows counted for a process ------------------------------------------------------------
#
# Peak memory and the bytes a process wrote are kept by Windows for as long as a handle to the
# process is open, also after it has ended. .NET's Process class does not read them then, so two
# functions of kernel32 are called directly. They are declared in memory: nothing is compiled to a
# file, and nothing is written to the system's temporary folder.

$script:NativeCounters = $null

function Get-NativeCounterFunctions {
    if ($null -ne $script:NativeCounters) {
        return $script:NativeCounters
    }
    if ([IntPtr]::Size -ne 8) {
        throw "The counters are read with the layout of a 64-bit process; run this in 64-bit PowerShell."
    }
    $name = New-Object System.Reflection.AssemblyName "EngineProcessCounters"
    $assembly = [System.Reflection.Emit.AssemblyBuilder]::DefineDynamicAssembly(
        $name, [System.Reflection.Emit.AssemblyBuilderAccess]::Run)
    $module = $assembly.DefineDynamicModule("EngineProcessCounters")
    $type = $module.DefineType("EngineProcessCounters.Native", "Public,Class,Abstract,Sealed")
    $attributes = [System.Reflection.MethodAttributes]"Public,Static,PinvokeImpl,HideBySig"
    $declare = {
        param($Function, [Type[]]$Parameters)
        $method = $type.DefinePInvokeMethod(
            $Function, "kernel32.dll", $attributes, [System.Reflection.CallingConventions]::Standard,
            [bool], $Parameters,
            [System.Runtime.InteropServices.CallingConvention]::Winapi,
            [System.Runtime.InteropServices.CharSet]::Auto)
        $method.SetImplementationFlags(
            $method.GetMethodImplementationFlags() -bor [System.Reflection.MethodImplAttributes]::PreserveSig)
    }
    # BOOL K32GetProcessMemoryInfo(HANDLE, PROCESS_MEMORY_COUNTERS_EX*, DWORD)
    & $declare "K32GetProcessMemoryInfo" @([IntPtr], [byte[]], [uint32])
    # BOOL GetProcessIoCounters(HANDLE, IO_COUNTERS*)
    & $declare "GetProcessIoCounters" @([IntPtr], [byte[]])
    $script:NativeCounters = $type.CreateType()
    return $script:NativeCounters
}

# What Windows counted for a process that this script started: processor time, peak memory, and
# the bytes it read and wrote. Works while the process runs and after it has ended.
function Get-ProcessCounters {
    param([Parameter(Mandatory)][System.Diagnostics.Process]$Process)
    $native = Get-NativeCounterFunctions
    $handle = $Process.Handle

    # PROCESS_MEMORY_COUNTERS_EX in a 64-bit process: 80 bytes, the sizes at fixed offsets.
    $memory = New-Object byte[] 80
    if (-not $native::K32GetProcessMemoryInfo($handle, $memory, 80)) {
        throw "The memory counters of process $($Process.Id) could not be read."
    }
    # IO_COUNTERS: six 64-bit numbers.
    $io = New-Object byte[] 48
    if (-not $native::GetProcessIoCounters($handle, $io)) {
        throw "The input and output counters of process $($Process.Id) could not be read."
    }
    return [pscustomobject]@{
        UserSeconds       = $Process.UserProcessorTime.TotalSeconds
        KernelSeconds     = $Process.PrivilegedProcessorTime.TotalSeconds
        PeakWorkingSet    = [BitConverter]::ToUInt64($memory, 8)
        # The most memory the process had committed for itself at any moment: its peak private bytes.
        PeakPrivateBytes  = [BitConverter]::ToUInt64($memory, 64)
        WriteOperations   = [BitConverter]::ToUInt64($io, 8)
        BytesRead         = [BitConverter]::ToUInt64($io, 24)
        BytesWritten      = [BitConverter]::ToUInt64($io, 32)
    }
}
