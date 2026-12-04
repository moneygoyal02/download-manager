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
