# Helpers shared by the test and measurement scripts. Windows only: other systems are tested in CI.
#
# The scripts start the built program, watch it from outside and ask it to quit. They need no
# elevation and install nothing. They read the window through UI Automation, the interface that
# screen readers use, so they see what the window says without taking pictures of the screen.

# A function that returns an empty list hands back nothing at all in PowerShell, so callers that
# count results wrap the call: @(Get-RunningPrograms).Count.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$script:RepositoryRoot = Split-Path -Parent $PSScriptRoot
$script:ShellFolder = Join-Path $script:RepositoryRoot "apps\desktop\src-tauri"
$script:ProgramName = "dlm-desktop"
$script:WebViewProcessName = "msedgewebview2.exe"
$script:MainWindowClass = "Tauri Window"

function Get-RepositoryRoot {
    return $script:RepositoryRoot
}

# The name and identifier are defined once, in the shell's configuration file.
function Get-ShellConfiguration {
    $path = Join-Path $script:ShellFolder "tauri.conf.json"
    return Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
}

function Get-ApplicationFolder {
    return Join-Path $env:LOCALAPPDATA (Get-ShellConfiguration).identifier
}

function Get-ProgramPath {
    $path = Join-Path $script:RepositoryRoot "target\release\$script:ProgramName.exe"
    if (-not (Test-Path -LiteralPath $path)) {
        throw "The program has not been built. Run: pnpm --filter @dlm/desktop tauri build --no-bundle"
    }
    return $path
}

function Get-RunningPrograms {
    return @(Get-Process -Name $script:ProgramName -ErrorAction SilentlyContinue)
}

function Assert-ProgramNotRunning {
    if (@(Get-RunningPrograms).Count -gt 0) {
        throw "$script:ProgramName is already running. Quit it first (tray menu, or: $script:ProgramName.exe --quit)."
    }
}

# Starts the program and returns its process. With -Diagnostics the diagnostic arguments are honoured.
function Start-Program {
    param(
        [string[]]$Arguments = @(),
        [switch]$Diagnostics
    )
    $previous = $env:DLM_DIAGNOSTICS
    if ($Diagnostics) {
        $env:DLM_DIAGNOSTICS = "1"
    } else {
        Remove-Item Env:DLM_DIAGNOSTICS -ErrorAction SilentlyContinue
    }
    try {
        $options = @{ FilePath = (Get-ProgramPath); PassThru = $true }
        if ($Arguments.Count -gt 0) {
            $options.ArgumentList = $Arguments
        }
        $process = Start-Process @options
        # Reading the handle now is what makes the exit code readable after the process has ended.
        $null = $process.Handle
        return $process
    } finally {
        if ($null -ne $previous) {
            $env:DLM_DIAGNOSTICS = $previous
        } else {
            Remove-Item Env:DLM_DIAGNOSTICS -ErrorAction SilentlyContinue
        }
    }
}

# Repeats a check until it returns something, or the time runs out. Returns the result or $null.
function Wait-Until {
    param(
        [Parameter(Mandatory)][scriptblock]$Condition,
        [int]$TimeoutMilliseconds = 10000,
        [int]$IntervalMilliseconds = 50
    )
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $result = & $Condition
        if ($result) {
            return $result
        }
        if ($watch.ElapsedMilliseconds -ge $TimeoutMilliseconds) {
            return $null
        }
        Start-Sleep -Milliseconds $IntervalMilliseconds
    }
}

# The program's main window as a UI Automation element, or $null if it has none.
function Get-MainWindow {
    param([Parameter(Mandatory)][int]$ProcessId)
    $automation = [System.Windows.Automation.AutomationElement]
    $ofProcess = New-Object System.Windows.Automation.PropertyCondition($automation::ProcessIdProperty, $ProcessId)
    $windows = $automation::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, $ofProcess)
    foreach ($window in $windows) {
        if ($window.Current.ClassName -eq $script:MainWindowClass) {
            return $window
        }
    }
    return $null
}

function Wait-MainWindow {
    param(
        [Parameter(Mandatory)][int]$ProcessId,
        [int]$TimeoutMilliseconds = 20000
    )
    return Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -Condition { Get-MainWindow -ProcessId $ProcessId }
}

# Every element of the page inside a window. The title bar and its buttons are not part of it.
function Get-PageElements {
    param([Parameter(Mandatory)]$Window)
    $documentType = [System.Windows.Automation.ControlType]::Document
    $isDocument = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty, $documentType)
    $document = $Window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $isDocument)
    if ($null -eq $document) {
        return @()
    }
    $all = [System.Windows.Automation.Condition]::TrueCondition
    return @($document.FindAll([System.Windows.Automation.TreeScope]::Descendants, $all))
}

function Get-PageTexts {
    param([Parameter(Mandatory)]$Window)
    return @(Get-PageElements -Window $Window | ForEach-Object { $_.Current.Name } | Where-Object { $_ })
}

# The first element of the page with this name and, if given, this kind (Button, RadioButton, ...).
function Find-PageElement {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name,
        [string]$Kind
    )
    foreach ($element in (Get-PageElements -Window $Window)) {
        if ($element.Current.Name -ne $Name) {
            continue
        }
        $kindOfElement = $element.Current.ControlType.ProgrammaticName -replace "^ControlType\.", ""
        if (-not $Kind -or $kindOfElement -eq $Kind) {
            return $element
        }
    }
    return $null
}

function Wait-PageElement {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name,
        [string]$Kind,
        [int]$TimeoutMilliseconds = 10000
    )
    return Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        Find-PageElement -Window $Window -Name $Name -Kind $Kind
    }
}

# Presses a button the way a screen reader's "activate" does.
function Invoke-PageButton {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    $button = Wait-PageElement -Window $Window -Name $Name -Kind "Button"
    if ($null -eq $button) {
        throw "The window has no button named '$Name'."
    }
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Test-PageOptionSelected {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    $option = Find-PageElement -Window $Window -Name $Name -Kind "RadioButton"
    if ($null -eq $option) {
        return $false
    }
    return $option.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected
}

# Chooses an option and waits until the page shows it as chosen, which it does only after the
# engine has confirmed the change.
function Select-PageOption {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    $option = Wait-PageElement -Window $Window -Name $Name -Kind "RadioButton"
    if ($null -eq $option) {
        throw "The window has no option named '$Name'."
    }
    $option.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    $confirmed = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Test-PageOptionSelected -Window $Window -Name $Name
    }
    if (-not $confirmed) {
        throw "The option '$Name' was chosen but the page never showed it as selected."
    }
}

function Close-Window {
    param([Parameter(Mandatory)]$Window)
    $Window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
}

function Set-WindowMinimized {
    param([Parameter(Mandatory)]$Window)
    $pattern = $Window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
    $pattern.SetWindowVisualState([System.Windows.Automation.WindowVisualState]::Minimized)
}

# The program's process and every process below it: the system WebView's processes.
function Get-ProcessTree {
    param([Parameter(Mandatory)][int]$RootId)
    $all = @(Get-CimInstance -ClassName Win32_Process)
    $byParent = @{}
    foreach ($process in $all) {
        $parent = [int]$process.ParentProcessId
        if (-not $byParent.ContainsKey($parent)) {
            $byParent[$parent] = New-Object System.Collections.Generic.List[object]
        }
        $byParent[$parent].Add($process)
    }
    $tree = New-Object System.Collections.Generic.List[object]
    $root = $all | Where-Object { [int]$_.ProcessId -eq $RootId } | Select-Object -First 1
    if ($null -eq $root) {
        return @()
    }
    $queue = New-Object System.Collections.Generic.Queue[object]
    $queue.Enqueue($root)
    while ($queue.Count -gt 0) {
        $current = $queue.Dequeue()
        $tree.Add($current)
        $id = [int]$current.ProcessId
        if ($byParent.ContainsKey($id)) {
            foreach ($child in $byParent[$id]) {
                # A process id can be reused; a child cannot be older than its parent.
                if ($child.CreationDate -ge $current.CreationDate) {
                    $queue.Enqueue($child)
                }
            }
        }
    }
    return $tree.ToArray()
}

# What a process in the tree is: the shell itself, or which part of the system WebView.
function Get-ProcessKind {
    param([Parameter(Mandatory)]$Process)
    if ($Process.Name -ne $script:WebViewProcessName) {
        return "shell"
    }
    $commandLine = [string]$Process.CommandLine
    if ($commandLine -match "--utility-sub-type=([\w\.]+)") {
        return "webview utility ($($Matches[1] -replace '^.*\.mojom\.', ''))"
    }
    if ($commandLine -match "--type=([\w\-]+)") {
        return "webview $($Matches[1])"
    }
    return "webview browser"
}

# The system WebView's processes that belong to this application, wherever they sit in the tree.
function Get-WebViewProcesses {
    $identifier = [regex]::Escape((Get-ShellConfiguration).identifier)
    return @(Get-CimInstance -ClassName Win32_Process -Filter "Name='$script:WebViewProcessName'" |
        Where-Object { $_.CommandLine -match $identifier })
}

# Waits until the system WebView's processes for this application have ended.
function Wait-WebViewEnded {
    param([int]$TimeoutMilliseconds = 15000)
    return [bool](Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 200 -Condition {
            @(Get-WebViewProcesses).Count -eq 0
        })
}

# One table of the network log's constants, such as the numbers of its event types. Each table is a
# flat list of "NAME":number pairs, so it is cut out and read on its own; the rest of the constants
# are of no use here.
function Get-NetworkLogTable {
    param(
        [Parameter(Mandatory)][string]$Constants,
        [Parameter(Mandatory)][string]$Name
    )
    $match = [regex]::Match($Constants, '"' + [regex]::Escape($Name) + '":\s*\{([^{}]*)\}')
    if (-not $match.Success) {
        throw "The network log has no table named '$Name'. Its format has changed; the checks must be reviewed."
    }
    $table = @{}
    foreach ($pair in [regex]::Matches($match.Groups[1].Value, '"([^"]+)":\s*(-?\d+)')) {
        $table[$pair.Groups[1].Value] = [int]$pair.Groups[2].Value
    }
    return $table
}

# Reads the network log that WebView2 keeps when it is started with --log-net-log, and returns what
# matters for privacy: the names it looked up, the connections it attempted, what it sent, and the
# requests that reached its network layer.
#
# The log is written by the WebView's own network code, so it also shows what the listeners of the
# isolation test cannot see, such as a question to a name server. It holds one event per line, which
# is how it is read here; a log that was cut short when the program ended is still readable.
function Read-NetworkLog {
    param([Parameter(Mandatory)][string]$Path)

    $text = [IO.File]::ReadAllText($Path)
    $marker = '"events": ['
    $start = $text.IndexOf($marker)
    if ($start -lt 0) {
        throw "The network log has no list of events: $Path"
    }
    $constants = $text.Substring(0, $start)
    $eventTypes = Get-NetworkLogTable -Constants $constants -Name "logEventTypes"
    $errorCodes = Get-NetworkLogTable -Constants $constants -Name "netError"
    $errorNames = @{}
    foreach ($name in $errorCodes.Keys) {
        $errorNames[$errorCodes[$name]] = $name
    }

    # If WebView2 renames one of these, the checks would pass by seeing nothing. So every one of
    # them has to exist.
    $wanted = @{}
    foreach ($name in @(
            "HOST_RESOLVER_MANAGER_JOB", "TCP_CONNECT_ATTEMPT", "UDP_BYTES_SENT", "SOCKET_BYTES_SENT",
            "SSL_SOCKET_BYTES_SENT", "QUIC_SESSION_PACKET_SENT", "URL_REQUEST_START_JOB")) {
        if (-not $eventTypes.ContainsKey($name)) {
            throw "The network log does not define the event '$name'. Its format has changed; the checks must be reviewed."
        }
        $wanted[$eventTypes[$name]] = $name
    }

    $lookups = New-Object System.Collections.Generic.List[string]
    $attempts = New-Object System.Collections.Generic.List[string]
    $sends = New-Object System.Collections.Generic.List[string]
    $requests = New-Object System.Collections.Generic.List[object]
    $requestBySource = @{}
    $eventCount = 0
    $unreadable = 0
    $beginPhase = 1

    foreach ($line in ($text.Substring($start + $marker.Length) -split "`n")) {
        $line = $line.Trim()
        if (-not $line.StartsWith("{")) {
            continue
        }
        $eventCount += 1
        # The event's own type is the last field of the line.
        $typeMatch = [regex]::Match($line, '"type":\s*(\d+)\s*\}\s*\]?\s*,?\s*$')
        if (-not $typeMatch.Success) {
            $unreadable += 1
            continue
        }
        $type = [int]$typeMatch.Groups[1].Value
        if (-not $wanted.ContainsKey($type)) {
            continue
        }
        try {
            # The last event is followed by the bracket that closes the list.
            $entry = ($line -replace '\]?\s*,?\s*$', '') | ConvertFrom-Json
        } catch {
            $unreadable += 1
            continue
        }
        $parameters = $null
        if ($entry.PSObject.Properties.Name -contains "params") {
            $parameters = $entry.params
        }
        $fields = @()
        if ($null -ne $parameters) {
            $fields = @($parameters.PSObject.Properties.Name)
        }
        switch ($wanted[$type]) {
            "HOST_RESOLVER_MANAGER_JOB" {
                if ($entry.phase -eq $beginPhase -and $fields -contains "host") {
                    $lookups.Add([string]$parameters.host)
                }
            }
            "TCP_CONNECT_ATTEMPT" {
                if ($entry.phase -eq $beginPhase -and $fields -contains "address") {
                    $attempts.Add([string]$parameters.address)
                }
            }
            "URL_REQUEST_START_JOB" {
                $source = [string]$entry.source.id
                if ($entry.phase -eq $beginPhase -and $fields -contains "url") {
                    $request = [pscustomobject]@{ Url = [string]$parameters.url; Error = $null }
                    $requestBySource[$source] = $request
                    $requests.Add($request)
                } elseif ($fields -contains "net_error" -and $requestBySource.ContainsKey($source)) {
                    $code = [int]$parameters.net_error
                    $name = "error $code"
                    if ($errorNames.ContainsKey($code)) {
                        $name = $errorNames[$code]
                    }
                    $requestBySource[$source].Error = $name
                }
            }
            default {
                # One of the events that record bytes leaving on a socket.
                $size = "some"
                if ($fields -contains "byte_count") {
                    $size = [string]$parameters.byte_count
                }
                $to = ""
                if ($fields -contains "address") {
                    $to = " to $($parameters.address)"
                }
                $sends.Add("$($wanted[$type]): $size bytes$to")
            }
        }
    }

    return [pscustomobject]@{
        Path               = $Path
        Events             = $eventCount
        Unreadable         = $unreadable
        Lookups            = $lookups.ToArray()
        ConnectionAttempts = $attempts.ToArray()
        Sends              = $sends.ToArray()
        Requests           = $requests.ToArray()
    }
}

# Asks the running program to quit, the way `--quit` on the command line does. Returns the exit
# code of the request itself.
function Request-ProgramQuit {
    $request = Start-Program -Arguments @("--quit")
    if (-not $request.WaitForExit(10000)) {
        throw "The quit request did not finish within 10 s."
    }
    return $request.ExitCode
}

# Quits anything the script left running, without failing if nothing is.
function Stop-ProgramQuietly {
    if (@(Get-RunningPrograms).Count -eq 0) {
        return
    }
    try {
        $null = Request-ProgramQuit
    } catch {
        Write-Warning "The quit request failed: $_"
    }
    $gone = Wait-Until -TimeoutMilliseconds 10000 -Condition { @(Get-RunningPrograms).Count -eq 0 }
    if (-not $gone) {
        Write-Warning "$script:ProgramName is still running."
    }
}

# Collects named checks and prints them as they are made.
function New-CheckList {
    return [pscustomobject]@{ Passed = 0; Failed = 0; Failures = (New-Object System.Collections.Generic.List[string]) }
}

function Add-Check {
    param(
        [Parameter(Mandatory)]$List,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][bool]$Passed,
        [string]$Detail = ""
    )
    $suffix = ""
    if ($Detail) {
        $suffix = "  ($Detail)"
    }
    if ($Passed) {
        $List.Passed += 1
        Write-Host "ok    $Name$suffix"
    } else {
        $List.Failed += 1
        $List.Failures.Add($Name)
        Write-Host "FAIL  $Name$suffix"
    }
}

function Complete-CheckList {
    param(
        [Parameter(Mandatory)]$List,
        [Parameter(Mandatory)][string]$Title
    )
    $total = $List.Passed + $List.Failed
    if ($List.Failed -eq 0) {
        Write-Host "${Title}: passed ($total checks)"
        return 0
    }
    Write-Host "${Title}: $($List.Failed) of $total checks failed"
    return 1
}
