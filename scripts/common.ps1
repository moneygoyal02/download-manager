# Helpers shared by the test and measurement scripts. Windows only: other systems are tested in CI.
#
# The scripts start the built program, watch it from outside and ask it to quit. They need no
# elevation and install nothing. They read the window through UI Automation, the interface that
# screen readers use, so they see what the window says without taking pictures of the screen.
#
# Every run of the program that a script starts keeps to a folder of its own below `target\tmp`
# (New-RunFolders): its database, its log and the files of its WebView are there, and the
# application's folder of the user is neither read nor written. `clean-dev-data.ps1` is the one
# script that works on that folder, and it starts nothing.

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

# What a script prints or writes may be kept in the repository as part of a report, and the
# repository is public. The folder of the user who runs a script carries the name of the account,
# so it is never written out: it is written as this placeholder (docs/roadmap.md, D74).
$script:UserFolderPlaceholder = "<USERPROFILE>"

# A text, or each text of a pipeline, with the folder of the user written as the placeholder: as
# Windows writes the folder, with every backslash doubled or doubled twice, as JSON has it, and
# with forward slashes. Letters count without regard to their case, as in a path of Windows. A
# longer name that only begins like the folder is another folder. A text that names nobody comes
# out as it went in.
function Hide-UserFolder {
    [CmdletBinding()]
    param([Parameter(Position = 0, ValueFromPipeline)][AllowNull()][AllowEmptyString()][string]$Text)
    process {
        $folder = "$env:USERPROFILE".TrimEnd("\")
        if ([string]::IsNullOrEmpty($Text) -or $folder.Length -lt 4) {
            return $Text
        }
        $forms = @(
            $folder,
            $folder.Replace("\", "\\"),
            $folder.Replace("\", "\\\\"),
            $folder.Replace("\", "/")
        )
        foreach ($form in $forms) {
            $pattern = [regex]::Escape($form) + "(?![A-Za-z0-9_-])"
            $Text = [regex]::Replace($Text, $pattern, $script:UserFolderPlaceholder, "IgnoreCase")
        }
        return $Text
    }
}

# The name and identifier are defined once, in the shell's configuration file.
function Get-ShellConfiguration {
    $path = Join-Path $script:ShellFolder "tauri.conf.json"
    return Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
}

# The application's own folder of the user: where a run keeps its files that was not given a
# folder. No script starts such a run. The folder is named here for `clean-dev-data.ps1`, and for
# Get-OwnFolderState, which looks at it from outside.
function Get-ApplicationFolder {
    return Join-Path $env:LOCALAPPDATA (Get-ShellConfiguration).identifier
}

# --- The folder of a script's runs ------------------------------------------------------------------
#
# A script names one folder, and every run of the program it starts keeps to it: the program is
# started with `--folders`, a diagnostic argument, and puts its data, its log and its cache with
# the files of the WebView below the folder it is given (docs/phase-5b-plan.md, section 4.10).

$script:RunFoldersRoot = Join-Path $script:RepositoryRoot "target\tmp\desktop-runs"
$script:RunFolders = $null

# Makes a new, empty folder for the runs of this script and returns it. `Name` says which script
# it belongs to; the rest of its name is made up, so that no run finds what another one left.
function New-RunFolders {
    param([Parameter(Mandatory)][ValidatePattern('^[a-z0-9-]+$')][string]$Name)
    $folder = Join-Path $script:RunFoldersRoot ("{0}-{1}" -f $Name, [Guid]::NewGuid().ToString("N").Substring(0, 8))
    $null = New-Item -ItemType Directory -Force -Path $folder
    $script:RunFolders = $folder
    return $folder
}

# The folder of this script's runs. A script that has named none starts nothing: the program
# would otherwise run on the folders of the user.
function Get-RunFolders {
    if (-not $script:RunFolders) {
        throw "This script has not named the folder its runs keep to (New-RunFolders). The program is not started on the folders of the user."
    }
    return $script:RunFolders
}

# Removes the folder of this script's runs, and refuses anything that is not below the folder
# for such folders. What the WebView's processes still hold for a moment after they were told to
# end is waited for.
function Remove-RunFolders {
    if (-not $script:RunFolders) {
        return
    }
    $full = [IO.Path]::GetFullPath($script:RunFolders)
    $root = [IO.Path]::GetFullPath($script:RunFoldersRoot).TrimEnd("\") + "\"
    if (-not $full.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to remove '$full': it is not below $root"
    }
    $removed = Wait-Until -TimeoutMilliseconds 10000 -IntervalMilliseconds 250 -Condition {
        if (Test-Path -LiteralPath $full) {
            Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction SilentlyContinue
        }
        -not (Test-Path -LiteralPath $full)
    }
    if (-not $removed) {
        Write-Warning "The folder of this run could not be removed: $(Hide-UserFolder $full)"
    }
    $script:RunFolders = $null
}

# What the application's own folder of the user looks like from outside: whether it is there, and
# if it is, how many files and folders it holds, how many bytes, and when the newest of the
# files was written. A script takes this before its runs and after them: the two must be the
# same, because its runs keep to a folder of their own. Nothing in the folder is opened.
function Get-OwnFolderState {
    $folder = Get-ApplicationFolder
    if (-not (Test-Path -LiteralPath $folder)) {
        return "it is not there"
    }
    $files = 0
    $folders = 0
    $bytes = [long]0
    $newest = [DateTime]::MinValue
    foreach ($entry in @(Get-ChildItem -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue)) {
        if ($entry.PSIsContainer) {
            $folders += 1
            continue
        }
        $files += 1
        $bytes += $entry.Length
        if ($entry.LastWriteTimeUtc -gt $newest) {
            $newest = $entry.LastWriteTimeUtc
        }
    }
    return "{0} files in {1} folders, {2} bytes, the newest written at {3:yyyy-MM-ddTHH:mm:ss.fffZ}" -f $files, $folders, $bytes, $newest
}

# Adds the check that the application's folder of the user is what it was when `Before` was taken
# (Get-OwnFolderState), before the script started anything.
function Add-OwnFolderCheck {
    param(
        [Parameter(Mandatory)]$List,
        [Parameter(Mandatory)][string]$Before,
        [string]$Name = "the application's folder of the user is as it was before this run"
    )
    $after = Get-OwnFolderState
    $detail = "before: $Before; after: $after"
    if ($after -eq $Before) {
        # How many files it holds is all that is said of a folder that did not change.
        $detail = ($after -split ",", 2)[0] + ": none was added and none written"
        if ($after -notmatch "^\d+ files") {
            $detail = $after
        }
    }
    Add-Check $List $Name ($after -eq $Before) $detail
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

# Builds of the program that were looked at, and whether they know the argument `--folders`.
$script:KnowsFolders = @{}

# Whether a build of the program knows the argument that keeps a run to a folder of its own. A
# build from before that argument would pass it over, as it passes over every argument it does
# not know, and run on the folders of the user. So the file is looked at before it is started.
# Nothing is run for this.
#
# What is looked for is the beginning of what the program says when it refuses a launch whose
# `--folders` names no folder (apps\desktop\src-tauri\src\arguments.rs, where a test holds the
# sentence to these words). The names of the arguments themselves are not in a built program as
# they are written: the compiler compares them piece by piece.
$script:WordsOfABuildThatKnowsFolders = "--folders needs a folder"

function Test-ProgramKnowsFolders {
    param([Parameter(Mandatory)][string]$Path)
    $file = Get-Item -LiteralPath $Path
    $key = "{0}|{1}|{2}" -f $file.FullName, $file.Length, $file.LastWriteTimeUtc.Ticks
    if (-not $script:KnowsFolders.ContainsKey($key)) {
        # Read as Latin-1, every byte is one character and none is lost, so the text can be searched.
        $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($file.FullName))
        $script:KnowsFolders[$key] = $text.Contains($script:WordsOfABuildThatKnowsFolders)
    }
    return $script:KnowsFolders[$key]
}

# Starts the program and returns its process. The run keeps to the folder of this script's runs
# (New-RunFolders): it is started with `--folders`, and with the switch of the environment that
# makes the program honour its diagnostic arguments, of which that is one.
#
# With -Path another build of the program is started than the one in `target\release`. With
# -Below the run keeps to a folder of that name inside the folder of the script's runs, for a
# script that starts runs which must not share their files.
#
# A build that does not know `--folders`, or does not refuse a launch that names no folder with
# it, is not started at all (Test-ProgramKnowsFolders).
function Start-Program {
    param(
        [string[]]$Arguments = @(),
        [string]$Path,
        [ValidatePattern('^[a-z0-9-]*$')][string]$Below = ""
    )
    if (-not $Path) {
        $Path = Get-ProgramPath
    }
    $folders = Get-RunFolders
    if ($Below) {
        $folders = Join-Path $folders $Below
    }
    if (-not (Test-ProgramKnowsFolders -Path $Path)) {
        throw "$(Hide-UserFolder $Path) is not a build that refuses a launch whose --folders names no folder: it was made before the argument existed, or it no longer refuses. It is not started, because it could run on the folders of the user. Build the program again (pnpm build)."
    }
    $line = (@(@("--folders", $folders) + $Arguments | ForEach-Object { ConvertTo-QuotedArgument $_ })) -join " "
    $previous = $env:DLM_DIAGNOSTICS
    $env:DLM_DIAGNOSTICS = "1"
    try {
        $process = Start-Process -FilePath $Path -ArgumentList $line -PassThru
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

# How many times as long as on a developer's machine every wait of a script may last. The waits
# were chosen on such a machine, where the program shows its page half a second after it was
# started. A runner of the workflow needs many times that, most of all the first time it starts
# the system WebView, so a script takes the factor from its -Patience parameter (Set-Patience).
#
# The factor is not kept under the name of that parameter. This file is read into the scope of
# the script that uses it, where a variable of the script's scope and a parameter of the script
# are one and the same: until step 2 of Phase 5B the line below was `$script:Patience = 1.0`, and
# reading this file put the script's -Patience back to 1 before the script had looked at it.
# Every run waited as on a developer's machine, whatever it was told. No name of this file's
# scope may be the name of a parameter of a script that reads it; the smoke test checks that
# the patience it was given is in force.
$script:PatienceFactor = 1.0

function Set-Patience {
    param([Parameter(Mandatory)][double]$Factor)
    if ($Factor -lt 1 -or $Factor -gt 60) {
        throw "-Patience is a number from 1 to 60: how many times as long every wait may last."
    }
    $script:PatienceFactor = $Factor
}

# A number of milliseconds as this run waits them: that many times the patience of the run.
function Get-Patient {
    param([Parameter(Mandatory)][int]$Milliseconds)
    return [int][Math]::Ceiling($Milliseconds * $script:PatienceFactor)
}

# Adds the check that the patience a script was started with is the patience its waits have.
# `Bound` is the script's $PSBoundParameters: what it was told on its command line, which no
# assignment to a variable changes.
function Add-PatienceCheck {
    param(
        [Parameter(Mandatory)]$List,
        [Parameter(Mandatory)]$Bound
    )
    $told = 1.0
    if ($Bound.ContainsKey("Patience")) {
        $told = [double]$Bound["Patience"]
    }
    $second = Get-Patient 1000
    Add-Check $List "the patience this run was told is the patience its waits have" (
        $second -eq [int][Math]::Ceiling(1000 * $told)) "told: $told; a wait of one second lasts up to $second ms"
}

# Repeats a check until it returns something, or the time runs out. Returns the result or $null.
# The time is the one given times the patience of the run.
function Wait-Until {
    param(
        [Parameter(Mandatory)][scriptblock]$Condition,
        [int]$TimeoutMilliseconds = 10000,
        [int]$IntervalMilliseconds = 50
    )
    $limit = Get-Patient $TimeoutMilliseconds
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $result = & $Condition
        if ($result) {
            return $result
        }
        if ($watch.ElapsedMilliseconds -ge $limit) {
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

# The texts of the page: the name of every element that has one. An element that went away
# while the page was being read, as happens while a dialog closes, has none.
function Get-PageTexts {
    param([Parameter(Mandatory)]$Window)
    $texts = New-Object System.Collections.Generic.List[string]
    foreach ($element in (Get-PageElements -Window $Window)) {
        $name = $null
        try {
            $name = $element.Current.Name
        } catch {
            continue
        }
        if ($name) {
            $texts.Add($name)
        }
    }
    return $texts.ToArray()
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

# Waits until the page shows a text that matches a pattern, and returns the first that does, or
# $null if none comes. A page that cannot be read at the moment, because it is being loaded or
# its window is on its way back, is read again.
function Wait-PageText {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Pattern,
        [int]$TimeoutMilliseconds = 10000
    )
    return Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        try {
            Get-PageTexts -Window $Window | Where-Object { $_ -match $Pattern } | Select-Object -First 1
        } catch {
            $null
        }
    }
}

# The first element of the page that has this name in the document, or $null. The page gives
# such names to what a script has to find whatever it says: the list of the downloads and its
# rows.
function Find-PageElementById {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Id
    )
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
    return $Window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

# The first button of the page whose name matches a pattern, or $null. The buttons of the groups
# beside the list carry their counts in their names: "Paused 12".
function Find-PageButtonLike {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Pattern
    )
    foreach ($element in (Get-PageElements -Window $Window)) {
        $kind = $element.Current.ControlType.ProgrammaticName -replace "^ControlType\.", ""
        if ($kind -eq "Button" -and "$($element.Current.Name)" -match $Pattern) {
            return $element
        }
    }
    return $null
}

# Presses the first button whose name matches a pattern, the way a screen reader's "activate" does.
function Invoke-PageButtonLike {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Pattern
    )
    $button = Wait-Until -TimeoutMilliseconds 10000 -IntervalMilliseconds 100 -Condition {
        Find-PageButtonLike -Window $Window -Pattern $Pattern
    }
    if ($null -eq $button) {
        throw "The window has no button whose name matches '$Pattern'."
    }
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

# What has the keys at this moment: the field or the button that whoever sits at the machine
# types into, in whichever window it is. Nothing, if the system does not say.
function Get-HolderOfTheKeys {
    try {
        return [System.Windows.Automation.AutomationElement]::FocusedElement
    } catch {
        # A window that went away while it was being asked: there is nothing to name.
        return $null
    }
}

# Gives the keys back to what had them, and says whether the system took that. A script that
# had to take the keys for a check returns them with this, so that whoever sits at the machine
# goes on typing where they were.
function Set-HolderOfTheKeys {
    param($Holder)
    if ($null -eq $Holder) {
        return $false
    }
    try {
        $Holder.SetFocus()
        return $true
    } catch {
        return $false
    }
}

# While a script holds the keys in the window on purpose (Invoke-HoldingTheKeys), nothing
# gives them back in between.
$script:KeysAreHeld = $false

# Does to the page what makes its window take the keys, and gives the keys back to what had
# them. The system WebView gives a field the focus when its text is set, and a list when it is
# scrolled; on a machine somebody works at, every key that person presses would go to this
# window from then on.
function Invoke-AndReturnTheKeys {
    param([Parameter(Mandatory)][scriptblock]$Action)
    if ($script:KeysAreHeld) {
        & $Action
        return
    }
    $before = Get-HolderOfTheKeys
    try {
        & $Action
    } finally {
        $null = Set-HolderOfTheKeys -Holder $before
    }
}

# Gives an element of the page the keys for as long as a block runs, and then gives them back
# to what had them before. Nothing the block calls returns them in between. It is for what a
# page may do only while its window has the keys, as writing to the clipboard is; the block is
# kept as short as that takes. What the block returns is handed on.
function Invoke-HoldingTheKeys {
    param(
        [Parameter(Mandatory)]$Element,
        [Parameter(Mandatory)][scriptblock]$Action
    )
    $before = Get-HolderOfTheKeys
    $script:KeysAreHeld = $true
    try {
        $Element.SetFocus()
        & $Action
    } finally {
        $script:KeysAreHeld = $false
        $null = Set-HolderOfTheKeys -Holder $before
    }
}

# Puts a text into a field of the page, as a screen reader's "set value" does. The page hears of
# it as it hears of typing.
function Set-PageFieldText {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][AllowEmptyString()][string]$Text
    )
    $field = Wait-PageElement -Window $Window -Name $Name -Kind "Edit"
    if ($null -eq $field) {
        throw "The window has no field named '$Name'."
    }
    Invoke-AndReturnTheKeys {
        $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($Text)
    }
}

# --- The list of the downloads ------------------------------------------------------------------
#
# The page shows the downloads as a grid (apps\desktop\src\list). Only the rows that are on
# screen and a few beside them are in the document, whatever the list holds; each carries its
# place among all rows in its name in the document, `downloads-row-<place>`, counted from 0.

$script:ListGridId = "downloads-grid"
$script:ListRowOnItsWay = "Reading this row."

# The table of the downloads, or $null while the page shows none.
function Get-ListGrid {
    param([Parameter(Mandatory)]$Window)
    return Find-PageElementById -Window $Window -Id $script:ListGridId
}

# How many rows the list says it has, the row of its heads not counted: what a screen reader is
# told, whatever part of the list is in the document. -1 while the page shows no list.
function Get-ListRowCount {
    param([Parameter(Mandatory)]$Window)
    try {
        $grid = Get-ListGrid -Window $Window
        if ($null -eq $grid) {
            return -1
        }
        $pattern = $grid.GetCurrentPattern([System.Windows.Automation.GridPattern]::Pattern)
        return [int]$pattern.Current.RowCount - 1
    } catch {
        # The list was being drawn again while it was asked.
        return -1
    }
}

# The rows of the list that are in the document, in their order: each with its place among all
# rows, counted from 0, and what it says, its cells one after the other. They are read in one
# request, however many there are.
function Get-ListRows {
    param([Parameter(Mandatory)]$Window)
    $rows = New-Object System.Collections.Generic.List[object]
    $grid = Get-ListGrid -Window $Window
    if ($null -eq $grid) {
        return $rows.ToArray()
    }
    $request = New-Object System.Windows.Automation.CacheRequest
    $request.Add([System.Windows.Automation.AutomationElement]::AutomationIdProperty)
    $request.Add([System.Windows.Automation.AutomationElement]::NameProperty)
    $request.Push()
    try {
        $found = $grid.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition)
    } finally {
        $request.Pop()
    }
    foreach ($element in $found) {
        if ("$($element.Cached.AutomationId)" -match '^downloads-row-(\d+)$') {
            $rows.Add([pscustomobject]@{
                    Position = [int]$Matches[1]
                    Text     = ("$($element.Cached.Name)" -replace "\s+", " ").Trim()
                })
        }
    }
    return @($rows | Sort-Object Position)
}

# What the row at a place says, once it is in the document and has been read, and matches the
# pattern if one is given. $null if that does not happen in time.
function Wait-ListRow {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][int]$Position,
        [string]$Pattern = "",
        [int]$TimeoutMilliseconds = 10000
    )
    return Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        try {
            $row = Find-PageElementById -Window $Window -Id "downloads-row-$Position"
            if ($null -ne $row) {
                $text = ("$($row.Current.Name)" -replace "\s+", " ").Trim()
                if ($text -and $text -ne $script:ListRowOnItsWay -and ($Pattern -eq "" -or $text -match $Pattern)) {
                    $text
                }
            }
        } catch {
            # The row went out of the document while it was being read.
        }
    }
}

# Scrolls the list to a part of its length, from 0, its first row, to 100, its last, as a screen
# reader's scroll command does.
function Set-ListScroll {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][ValidateRange(0, 100)][double]$Percent
    )
    $grid = Get-ListGrid -Window $Window
    if ($null -eq $grid) {
        throw "The page shows no list of downloads."
    }
    Invoke-AndReturnTheKeys {
        $pattern = $grid.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
        $pattern.SetScrollPercent([System.Windows.Automation.ScrollPattern]::NoScroll, $Percent)
    }
}

# The rows of the list that are in the document, once `Holds` says of them that they are what
# is waited for: a block that is handed the rows and answers yes or no. Nothing, if they are not
# so in time. A list that is being read again is looked at again.
function Wait-ListRows {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][scriptblock]$Holds,
        [int]$TimeoutMilliseconds = 10000
    )
    $waitedFor = Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        try {
            $inDocument = @(Get-ListRows -Window $Window)
            if ($inDocument.Count -gt 0 -and (& $Holds $inDocument)) {
                # One object, so that a single row is handed on as a list of one.
                [pscustomobject]@{ Rows = $inDocument }
            }
        } catch {
            # The list was being drawn again while it was read.
        }
    }
    if ($null -eq $waitedFor) {
        return @()
    }
    return $waitedFor.Rows
}

# How the head of a column says the list is sorted by it, as a screen reader is told:
# "ascending", "descending", or nothing where the list is not sorted by that column. The column
# is named as the protocol names it: name, size, state. $null while the page shows no such head.
function Get-ListHeadSort {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Column
    )
    try {
        $head = Find-PageElementById -Window $Window -Id "downloads-head-$Column"
        if ($null -eq $head) {
            return $null
        }
        return "$($head.Current.ItemStatus)"
    } catch {
        # The list was being drawn again while its head was asked.
        return $null
    }
}

# Presses the head of a column, which has the list sorted by it. The head of a column the list
# cannot be sorted by is no button, and pressing it is refused.
function Invoke-ListHead {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Column
    )
    $head = Wait-Until -TimeoutMilliseconds 10000 -IntervalMilliseconds 100 -Condition {
        Find-PageElementById -Window $Window -Id "downloads-head-$Column"
    }
    if ($null -eq $head) {
        throw "The list has no column '$Column'."
    }
    $isButton = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Button)
    $button = $head.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $isButton)
    if ($null -eq $button) {
        throw "The list cannot be sorted by its column '$Column': the head of that column is no button."
    }
    Invoke-AndReturnTheKeys {
        $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
}

# --- The commands for the downloads -------------------------------------------------------------
#
# Above the list stand the commands for what is selected (apps\desktop\src\list). A script
# selects a row as a screen reader selects it and presses a command as a screen reader presses
# a button; what a command that is not offered says of itself is what it tells whoever asks it.
# Each of these can make the window take the keys, so what had them before gets them back.

# Whether the row at a place of the list says that it is selected.
function Test-ListRowSelected {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][int]$Position
    )
    try {
        $row = Find-PageElementById -Window $Window -Id "downloads-row-$Position"
        if ($null -eq $row) {
            return $false
        }
        $asItem = $row.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
        return [bool]$asItem.Current.IsSelected
    } catch {
        # The row was being drawn again while it was asked.
        return $false
    }
}

# Selects the row at a place of the list, and no other, as a screen reader's "select" does, and
# waits until the row says that it is selected. Rows are selected one at a time in this way: the
# page takes a screen reader's "add to the selection" for the same, and has a button that
# selects everything it lists.
function Select-ListRow {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][int]$Position
    )
    $why = "it never said that it is selected"
    foreach ($attempt in 1..3) {
        $row = Wait-Until -TimeoutMilliseconds 10000 -IntervalMilliseconds 100 -Condition {
            Find-PageElementById -Window $Window -Id "downloads-row-$Position"
        }
        if ($null -eq $row) {
            throw "The list has no row at the place $Position in the document."
        }
        try {
            Invoke-AndReturnTheKeys {
                $row.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
            }
        } catch {
            # The row was drawn again while it was being selected: it is looked for once more.
            $why = "$_"
            continue
        }
        $saysSo = Wait-Until -TimeoutMilliseconds 3000 -IntervalMilliseconds 100 -Condition {
            Test-ListRowSelected -Window $Window -Position $Position
        }
        if ($saysSo) {
            return
        }
    }
    throw "The row at the place $Position could not be selected: $why."
}

# The commands of a toolbar, or of a menu that is open, in their order: what each is called,
# whether it is offered, and what it says of itself where it is not, which is why. `Kind` is
# ToolBar or Menu, and `Name` what that toolbar or menu is called. None while the page shows no
# such thing.
function Get-PageCommands {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][ValidateSet("ToolBar", "Menu")][string]$Kind,
        [Parameter(Mandatory)][string]$Name
    )
    $commands = New-Object System.Collections.Generic.List[object]
    $automation = [System.Windows.Automation.AutomationElement]
    $ofThatKind = New-Object System.Windows.Automation.PropertyCondition(
        $automation::ControlTypeProperty, [System.Windows.Automation.ControlType]::$Kind)
    $calledSo = New-Object System.Windows.Automation.PropertyCondition($automation::NameProperty, $Name)
    $both = New-Object System.Windows.Automation.AndCondition($ofThatKind, $calledSo)
    try {
        $holder = $Window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $both)
        if ($null -eq $holder) {
            return $commands.ToArray()
        }
        $inside = $holder.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($element in $inside) {
            $kindOfElement = $element.Current.ControlType.ProgrammaticName -replace "^ControlType\.", ""
            if ($kindOfElement -eq "Button" -or $kindOfElement -eq "MenuItem") {
                $commands.Add([pscustomobject]@{
                        Name    = "$($element.Current.Name)"
                        Offered = [bool]$element.Current.IsEnabled
                        Why     = "$($element.Current.HelpText)"
                    })
            }
        }
    } catch {
        # The page was being drawn again while it was read: what was read so far is not handed on.
        return @()
    }
    return $commands.ToArray()
}

# Whether commands, as Get-PageCommands returns them, say of themselves what is expected.
# `Expected` names commands: with an empty text one that is offered, and with the reason it
# gives one that is not.
function Test-PageCommands {
    param(
        [object[]]$Commands = @(),
        [Parameter(Mandatory)][hashtable]$Expected
    )
    foreach ($name in $Expected.Keys) {
        $command = @($Commands | Where-Object { $_.Name -eq $name }) | Select-Object -First 1
        if ($null -eq $command) {
            return $false
        }
        $why = "$($Expected[$name])"
        if ($why -eq "") {
            if (-not $command.Offered) {
                return $false
            }
        } elseif ($command.Offered -or $command.Why -ne $why) {
            return $false
        }
    }
    return $true
}

# Commands in a line, as a check says what it saw: each with whether it is offered, and why
# not. Commands that follow each other and say the same of themselves are named together.
function Get-PageCommandsSaid {
    param([object[]]$Commands = @())
    if ($Commands.Count -eq 0) {
        return "no command is shown"
    }
    $said = New-Object System.Collections.Generic.List[string]
    $names = New-Object System.Collections.Generic.List[string]
    $saysOfItself = $null
    foreach ($command in $Commands) {
        $thisOne = "offered"
        if (-not $command.Offered) {
            $thisOne = "not offered ('$($command.Why)')"
        }
        if ($names.Count -gt 0 -and $thisOne -ne $saysOfItself) {
            $said.Add("$($names -join ', '): $saysOfItself")
            $names.Clear()
        }
        $names.Add("$($command.Name)")
        $saysOfItself = $thisOne
    }
    $said.Add("$($names -join ', '): $saysOfItself")
    return $said -join "; "
}

# The commands of a toolbar or of an open menu, once they say of themselves what is expected
# (see Test-PageCommands), or as they are when the time is over. `Held` says which of the two.
function Wait-PageCommands {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][ValidateSet("ToolBar", "Menu")][string]$Kind,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][hashtable]$Expected,
        [int]$TimeoutMilliseconds = 5000
    )
    $asExpected = Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        $shownNow = @(Get-PageCommands -Window $Window -Kind $Kind -Name $Name)
        if (Test-PageCommands -Commands $shownNow -Expected $Expected) {
            # One object, so that a single command is handed on as a list of one.
            [pscustomobject]@{ Commands = $shownNow }
        }
    }
    if ($null -ne $asExpected) {
        return [pscustomobject]@{ Held = $true; Said = (Get-PageCommandsSaid -Commands $asExpected.Commands) }
    }
    $atLast = @(Get-PageCommands -Window $Window -Kind $Kind -Name $Name)
    return [pscustomobject]@{ Held = $false; Said = (Get-PageCommandsSaid -Commands $atLast) }
}

# Presses a button the way a screen reader's "activate" does, and gives the keys back to what
# had them: the page gives a button that is pressed the focus, and a question it asks too.
function Invoke-PageCommand {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    Invoke-AndReturnTheKeys {
        Invoke-PageButton -Window $Window -Name $Name
    }
}

# Opens the menu behind a button of the page, as a screen reader's "expand" does, and waits
# until the menu is there. Such a button is not pressed like the others: it says of itself that
# it opens something, and whether that is open.
function Open-PageMenu {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Button,
        [Parameter(Mandatory)][string]$Menu
    )
    $opens = Wait-PageElement -Window $Window -Name $Button -Kind "Button"
    if ($null -eq $opens) {
        throw "The window has no button named '$Button'."
    }
    Invoke-AndReturnTheKeys {
        $opens.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    }
    $shown = Wait-PageElement -Window $Window -Name $Menu -Kind "Menu" -TimeoutMilliseconds 5000
    if ($null -eq $shown) {
        throw "The button '$Button' was told to open its menu, and no menu named '$Menu' came."
    }
}

# Whether the button of a menu says that its menu is open, as a screen reader is told.
function Test-PageMenuOpen {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Button
    )
    try {
        $opens = Find-PageElement -Window $Window -Name $Button -Kind "Button"
        if ($null -eq $opens) {
            return $false
        }
        $state = $opens.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Current.ExpandCollapseState
        return "$state" -eq "Expanded"
    } catch {
        return $false
    }
}

# Closes the menu behind a button again, as a screen reader's "collapse" does. Says whether the
# menu went and its button says so.
function Close-PageMenu {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Button,
        [Parameter(Mandatory)][string]$Menu
    )
    $opens = Find-PageElement -Window $Window -Name $Button -Kind "Button"
    if ($null -eq $opens) {
        throw "The window has no button named '$Button'."
    }
    Invoke-AndReturnTheKeys {
        $opens.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Collapse()
    }
    $gone = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        ($null -eq (Find-PageElement -Window $Window -Name $Menu -Kind "Menu")) -and
        -not (Test-PageMenuOpen -Window $Window -Button $Button)
    }
    return [bool]$gone
}

# Presses a line of a menu that is open, the way a screen reader's "activate" does.
function Invoke-PageMenuItem {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    $item = Wait-PageElement -Window $Window -Name $Name -Kind "MenuItem"
    if ($null -eq $item) {
        throw "No menu of the window has a line named '$Name'."
    }
    Invoke-AndReturnTheKeys {
        $item.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
}

# Whether a box of the page is ticked, as a screen reader is told. $null where the page shows
# no box of that name.
function Test-PageBoxTicked {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    try {
        $box = Find-PageElement -Window $Window -Name $Name -Kind "CheckBox"
        if ($null -eq $box) {
            return $null
        }
        $state = $box.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
        return "$state" -eq "On"
    } catch {
        return $null
    }
}

# Ticks a box of the page, as a screen reader's "toggle" does, and waits until the box says
# that it is ticked. A box that is ticked already is left alone.
function Set-PageBoxTicked {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Name
    )
    $box = Wait-PageElement -Window $Window -Name $Name -Kind "CheckBox"
    if ($null -eq $box) {
        throw "The window has no box named '$Name'."
    }
    if (-not (Test-PageBoxTicked -Window $Window -Name $Name)) {
        Invoke-AndReturnTheKeys {
            $box.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
        }
    }
    $saysSo = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Test-PageBoxTicked -Window $Window -Name $Name
    }
    if (-not $saysSo) {
        throw "The box '$Name' was ticked and never said so."
    }
}

# --- The status bar -----------------------------------------------------------------------------
#
# The line at the foot of the window has a name in the document. The rate of a download stands
# in its row of the list as well, so what the status bar says is asked of the status bar.

$script:StatusBarId = "status-bar"

# The texts of the status bar, in their order. None while the page shows no status bar.
function Get-StatusBarTexts {
    param([Parameter(Mandatory)]$Window)
    $texts = New-Object System.Collections.Generic.List[string]
    $bar = Find-PageElementById -Window $Window -Id $script:StatusBarId
    if ($null -eq $bar) {
        return $texts.ToArray()
    }
    $parts = $bar.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($part in $parts) {
        $name = $null
        try {
            $name = $part.Current.Name
        } catch {
            continue
        }
        if ($name) {
            $texts.Add($name)
        }
    }
    return $texts.ToArray()
}

# Waits until the status bar shows a text that matches a pattern, and returns the first that
# does, or $null if none comes.
function Wait-StatusBarText {
    param(
        [Parameter(Mandatory)]$Window,
        [Parameter(Mandatory)][string]$Pattern,
        [int]$TimeoutMilliseconds = 10000
    )
    return Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        try {
            Get-StatusBarTexts -Window $Window | Where-Object { $_ -match $Pattern } | Select-Object -First 1
        } catch {
            $null
        }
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

# Waits until the page says in its status bar that it has connected to the engine, and returns
# what it says there, or $null if it never does.
function Wait-EngineStatus {
    param(
        [Parameter(Mandatory)]$Window,
        [int]$TimeoutMilliseconds = 15000
    )
    return Wait-Until -TimeoutMilliseconds $TimeoutMilliseconds -IntervalMilliseconds 100 -Condition {
        Get-PageTexts -Window $Window | Where-Object { $_ -like "Engine: connected*" } | Select-Object -First 1
    }
}

# Opens the dialog of the settings, and waits until its options are there.
function Open-Settings {
    param([Parameter(Mandatory)]$Window)
    Invoke-PageButton -Window $Window -Name "Settings"
    $ready = Wait-PageElement -Window $Window -Name "Follow the system" -Kind "RadioButton"
    if ($null -eq $ready) {
        throw "The settings dialog did not open."
    }
}

function Close-Settings {
    param([Parameter(Mandatory)]$Window)
    Invoke-PageButton -Window $Window -Name "Close"
    $closed = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        -not (Find-PageElement -Window $Window -Name "Follow the system" -Kind "RadioButton")
    }
    if (-not $closed) {
        throw "The settings dialog did not close."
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

# Whether a window is minimised, maximised or neither (`Normal`), as the system says at this
# moment.
function Get-WindowVisualState {
    param([Parameter(Mandatory)]$Window)
    $pattern = $Window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
    return "$($pattern.Current.WindowVisualState)"
}

# Brings a window that was minimised back to the place and the size it had.
function Set-WindowRestored {
    param([Parameter(Mandatory)]$Window)
    $pattern = $Window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
    $pattern.SetWindowVisualState([System.Windows.Automation.WindowVisualState]::Normal)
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

# The system WebView's processes that belong to the runs of this script, wherever they sit in the
# tree: those that were started with a folder below the folder of the script's runs for their
# files. A script that starts nothing, and has named no folder, is told of those that keep their
# files in the application's own folder of the user (`clean-dev-data.ps1`).
function Get-WebViewProcesses {
    $theirs = (Get-ShellConfiguration).identifier
    if ($script:RunFolders) {
        $theirs = $script:RunFolders
    }
    $pattern = [regex]::Escape($theirs)
    return @(Get-CimInstance -ClassName Win32_Process -Filter "Name='$script:WebViewProcessName'" |
        Where-Object { $_.CommandLine -match $pattern })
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
    $limit = Get-Patient 10000
    if (-not $request.WaitForExit($limit)) {
        throw "The quit request did not finish within $($limit / 1000) s."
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

# --- What a run that failed can say about the program -----------------------------------------------
#
# A script that reads the window sees only what UI Automation shows it. When that is nothing, the
# reason may lie with the program, with the system WebView or with UI Automation on that machine,
# and a log that says "no button named ..." does not tell which. These functions put what can be
# known from outside into the log: they read, and change nothing.

# What UI Automation shows below a window: the kind, the class and the name of its first elements,
# in the order of the tree.
function Get-WindowOutline {
    param(
        [Parameter(Mandatory)]$Window,
        [int]$Most = 40
    )
    $lines = New-Object System.Collections.Generic.List[string]
    try {
        $all = $Window.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($element in $all) {
            if ($lines.Count -ge $Most) {
                $lines.Add("... and $($all.Count - $Most) more")
                break
            }
            $kind = $element.Current.ControlType.ProgrammaticName -replace "^ControlType\.", ""
            # A name may run over several lines, and may be long: one line of it is enough here.
            $name = ("$($element.Current.Name)" -replace "\s+", " ").Trim()
            if ($name.Length -gt 80) {
                $name = $name.Substring(0, 80) + "..."
            }
            $lines.Add(("{0} [{1}] '{2}'" -f $kind, $element.Current.ClassName, $name))
        }
    } catch {
        $lines.Add("the window could not be read: $_")
    }
    if ($lines.Count -eq 0) {
        $lines.Add("nothing at all")
    }
    return $lines.ToArray()
}

# The lines the program wrote to its own log since a moment, the newest last. The log says when
# the engine was ready, when the window existed, when the page had loaded and when the interface
# had connected, and it names what went wrong on the program's side.
function Get-ProgramLogSince {
    param(
        [Parameter(Mandatory)][DateTime]$Since,
        [int]$Most = 60,
        # The folder inside the folder of the script's runs that the run kept to (Start-Program).
        [ValidatePattern('^[a-z0-9-]*$')][string]$Below = ""
    )
    if (-not $script:RunFolders) {
        return @("(the script named no folder for its runs, so there is no log of them)")
    }
    $ofTheRun = $script:RunFolders
    if ($Below) {
        $ofTheRun = Join-Path $ofTheRun $Below
    }
    $file = Join-Path $ofTheRun "logs\dlm.log"
    if (-not (Test-Path -LiteralPath $file)) {
        return @("(the program wrote no log: $file is not there)")
    }
    $from = $Since.ToUniversalTime()
    $styles = [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal
    $kept = New-Object System.Collections.Generic.List[string]
    foreach ($line in @(Get-Content -LiteralPath $file -Tail 400)) {
        # Every line begins with the moment it was written, in universal time.
        $moment = [DateTime]::MinValue
        $first = ("$line" -split "\s+", 2)[0]
        $read = [DateTime]::TryParse($first, [Globalization.CultureInfo]::InvariantCulture, $styles, [ref]$moment)
        if ($read -and $moment -ge $from) {
            $kept.Add("$line")
        }
    }
    if ($kept.Count -eq 0) {
        return @("(the program wrote nothing to its log in this time)")
    }
    if ($kept.Count -gt $Most) {
        return @("... $($kept.Count - $Most) earlier lines not shown") + @($kept.ToArray() | Select-Object -Last $Most)
    }
    return $kept.ToArray()
}

# Says what is known about a program whose page could not be read: whether it still runs, which
# processes its WebView has, and what UI Automation shows below its window.
function Write-PageDiagnostics {
    param($Program, $Window)
    Write-Host "        what is known from outside about a page that could not be read:"
    $state = "not started"
    if ($null -ne $Program) {
        $Program.Refresh()
        $state = "running"
        if ($Program.HasExited) {
            $state = "over, with exit code $($Program.ExitCode)"
        }
    }
    Write-Host "          the program is $state"
    $kinds = @(Get-WebViewProcesses | ForEach-Object { Get-ProcessKind -Process $_ } | Group-Object |
        ForEach-Object { "$($_.Count) x $($_.Name)" })
    if ($kinds.Count -eq 0) {
        $kinds = @("none")
    }
    Write-Host "          the processes of its WebView: $($kinds -join ', ')"
    if ($null -eq $Window) {
        Write-Host "          it has no window"
        return
    }
    Write-Host "          what UI Automation shows below its window:"
    foreach ($line in (Get-WindowOutline -Window $Window)) {
        Write-Host "            $(Hide-UserFolder $line)"
    }
}

# Prints what the program wrote to its own log since a moment, under a run that failed.
function Write-ProgramLog {
    param(
        [Parameter(Mandatory)][DateTime]$Since,
        [ValidatePattern('^[a-z0-9-]*$')][string]$Below = ""
    )
    $which = "this run"
    if ($Below) {
        $which = "its run in the folder '$Below'"
    }
    Write-Host "what the program wrote to its own log during ${which}:"
    foreach ($line in (Get-ProgramLogSince -Since $Since -Below $Below)) {
        Write-Host "    $(Hide-UserFolder $line)"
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
    # What a check says is printed, and what is printed may be kept with a report.
    $Name = Hide-UserFolder $Name
    $suffix = ""
    if ($Detail) {
        $suffix = "  ($(Hide-UserFolder $Detail))"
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
