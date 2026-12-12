<#
.SYNOPSIS
    Drives the built program through its window, end to end, against the engine's test server.

.DESCRIPTION
    The end-to-end tests of the interface (docs/phase-5b-plan.md, Decision A and section 7): the
    release program with the engine inside, on a folder of its own, beside the engine's test
    server on the loopback interface, which a user may name as a source. The window is read and
    operated through UI Automation, as in scripts\smoke-test.ps1, so the test sees and presses
    what a screen reader user would. The steps of Phase 5B put their parts into it as the window
    learns them: the list and the commands for downloads are here; adding, the answers and the
    settings follow.

    What it holds so far:

      - Two test servers start. One serves a file that takes a quarter of an hour at the rate it
        is served at, so that the download of it is at work for as long as the test runs. The
        other is for the downloads that are at rest when the program starts.
      - The window cannot add a download yet, so a list is put on record before the program
        starts, through the engine's own service (`dlm-engine serve`) on the data folder of this
        run: ninety-six downloads that are paused from the start, two that are fetched to their
        end, one the server answers with "not found", and last the one that stays at work. The
        service queues that one again when it ends.
      - The program starts on the folder of this run, and its window connects to the engine,
        which has taken up the download. The status bar says that one download is at work, and
        shows a rate: numbers the page can only have from the engine.
      - The list shows the hundred downloads, the newest first: the one at work with its size,
        how far it is, its rate and the time it still takes, then the failed one, the two
        complete ones and the paused ones. The groups beside it count them as the engine does.
        Of the hundred rows only those on screen and a few beside them are in the document.
      - The window is minimised and brought back. The download goes on meanwhile; the page asks
        for nothing and is sent nothing while nobody can see it, and follows the numbers again
        when it is seen. The program's delivery report says what was handed to the window in
        each second, and is laid beside the moments at which the script minimised the window
        and brought it back; the program's log says that it told its page each time. Given the
        keys, the list names the row they are on, as a screen reader is told, and that row has
        them again when the window is back. For these checks the window takes the keys for two
        moments, and what had them before gets them back.
      - The list is scrolled to its end and back; sorted by the head of a column, turned round by
        a second press and given its own order back by a third, with the head saying each time
        how the list is sorted, as a screen reader is told; searched, with the page saying how
        many downloads were found, and that none was; and shown by one of its groups. Scrolling
        the list and typing into the search field take the keys for a moment each, and what had
        them before gets them back.
      - The commands above the list say why they are not offered while nothing is selected. The
        row of the download at work is selected as a screen reader selects a row, and the
        download is paused, resumed, stopped and started with the buttons of the toolbar: its
        row and the status bar say each time where it is, the page says it to whoever listens
        and does not look, and each command is offered or says why it is not, by the state of
        the download. While the download is paused, the test server is asked for nothing and
        hands over nothing.
      - One of the two complete downloads is removed and its file kept, the other is removed
        with its file. The question names the download; its box for deleting the file is empty
        each time it is asked, also after it was ticked and the question answered with no; and
        of the files in the folder of the downloads only the one whose box was ticked is gone.
        The menu of the commands that have no button is opened and closed as a screen reader
        does it. With -Clipboard the address of a download is copied through that menu and
        looked for on the clipboard: the window takes the keys for it, what the clipboard held
        is put back, and a clipboard that holds something a script cannot read is left alone.
        Without the switch nothing touches the clipboard. Selecting a row and pressing a
        command can make the window take the keys for a moment each, and what had them before
        gets them back.
      - What the engine names for its database, its data, its log and its cache lies in the
        folder of this run, and nothing of it in the application's folder of the user.
      - A setting is changed through the window. Then the page is loaded again, with the button
        the window has for it: the new page begins in its first view, connects to the engine
        again and shows the setting, the list and the download at work, which it can only have
        read from the engine. The download went on while the page was away.
      - The program quits in order. Its log says that a page was loaded over another one, whose
        session with the engine ended, and says it once. Its delivery report says that the page
        asked for its events twice, once for each time it was loaded, and that nothing was sent
        to the window but the changed setting and what happened to the downloads: their
        numbers, their changes of state and the two removals.
      - The download is on record as queued again, with bytes it has fetched: the next start
        takes it up. The two that were removed are no longer on record, and the other
        ninety-seven are as they were.
      - A second run of the program, on a folder of its own inside the folder of this test, with
        a long list: -Records downloads, 100,000 unless told otherwise, put on record paused, a
        thousand with each request. The list says it has all of them and shows the newest; no
        more rows are in the document than for a hundred; scrolled to its end and to its middle
        it shows the rows that stand there, each at its place; and it is sorted, searched and
        shown by a group as the short list was.
      - In that run a command is given for everything a search found, a thousand downloads that
        one button selects as a whole. The page says first how many downloads a command is for,
        which the engine counts: Pause is for none of them, and says so; Stop is for all of
        them and stops them; Remove takes them off the list, and asks with no box, since none
        of them has a file. The program quits in order, and the engine's own service counts what
        is left on record: every download but that thousand, paused as it was.
      - The first test server was asked for the file of its one download, and for nothing an
        engine must not ask. The second was asked nothing at all by the program: what is paused,
        complete or failed is left alone, in a list of a hundred and in the long one, and so is
        what is stopped or removed.
      - The application's folder of the user is as it was before the test.

    Every run of the program keeps to a folder of this test's own, below target\tmp\desktop-runs
    (see scripts\smoke-test.ps1). A test that passes removes it; one that fails keeps it and
    says where it is. The long list takes about a quarter of a gibibyte of disk writes for
    100,000 downloads, most of it the engine's database.

    The program's window opens twice while this runs. Nothing is installed and no elevation is
    needed. Without -SkipBuild the test server and the harness are built first, as by the scripts
    of the engine; the program itself has to be built already (pnpm build).

    -Patience makes every wait that many times as long, for a machine that is slower than a
    developer's (see scripts\smoke-test.ps1). When a check fails, the test says what it can find
    out from outside about the program, and prints what the program wrote to its own log.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\desktop-e2e.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\desktop-e2e.ps1 -SkipBuild -Patience 8

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\desktop-e2e.ps1 -SkipBuild -Records 5000

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\desktop-e2e.ps1 -SkipBuild -Clipboard
#>
[CmdletBinding()]
param(
    # How many times as long as on a developer's machine every wait may last.
    [ValidateRange(1, 60)][double]$Patience = 1,
    # How many downloads the long list of the second run holds: whole thousands, two of them at
    # the least, since one thousand is removed again, up to the million rows the list lays out.
    [ValidateRange(2000, 1000000)]
    [ValidateScript({
            if ($_ % 1000 -ne 0) {
                throw "-Records is a number of whole thousands: the downloads are added a thousand with each request."
            }
            $true
        })]
    [int]$Records = 100000,
    # Has the page copy an address to the clipboard, and looks for it there. What the clipboard
    # held is put back. Without this the clipboard of the machine is left alone.
    [switch]$Clipboard,
    # Use the test server as it was built before.
    [switch]$SkipBuild
)

. (Join-Path $PSScriptRoot "engine-common.ps1")
Set-Patience $Patience
$startedAt = [DateTime]::UtcNow
if ($Clipboard) {
    # The clipboard is read and given back through Windows Forms, on a thread of the kind the
    # clipboard of the system asks for. Windows PowerShell runs a script on one.
    Add-Type -AssemblyName System.Windows.Forms
    if ([Threading.Thread]::CurrentThread.GetApartmentState() -ne [Threading.ApartmentState]::STA) {
        throw "-Clipboard needs a single-threaded apartment: run this script with powershell.exe, or with pwsh -STA."
    }
}

$argumentsVariable = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"
if ([Environment]::GetEnvironmentVariable($argumentsVariable)) {
    throw "$argumentsVariable is set. The WebView would not be the one the program starts on its own. Clear it first."
}
Assert-ProgramNotRunning
# The program is looked for before anything is built or started.
$null = Get-ProgramPath
$programs = Build-EnginePrograms -Profile release -SkipBuild:$SkipBuild

$checks = New-CheckList
Add-PatienceCheck $checks $PSBoundParameters
# What the application's folder of the user looks like before anything is started.
$ownBefore = Get-OwnFolderState
$folders = New-RunFolders -Name "e2e"
$deliveryReport = Join-Path $folders "delivery-report.json"
# The second run of the program keeps to a folder of this name inside the folder of the test.
$longBelow = "long-list"

# How often an event of one name was handed to a window, and how often it could not be, as a
# delivery report has it. A name that is not in the report was never sent.
function Get-Delivered {
    param([Parameter(Mandatory)]$Report, [Parameter(Mandatory)][string]$Name)
    $row = @($Report.events | Where-Object { $_.event -eq $Name }) | Select-Object -First 1
    if ($null -eq $row) {
        return [pscustomobject]@{ Delivered = 0; NotDelivered = 0 }
    }
    return [pscustomobject]@{ Delivered = [long]$row.delivered; NotDelivered = [long]$row.not_delivered }
}

# What a delivery report says was handed to a window in the whole seconds between two moments,
# of events of one name or of every name: how many seconds those are, and how many events. The
# moments are in milliseconds since 1970, by the clock of the system, as the report's seconds are.
function Get-HandedOver {
    param(
        [Parameter(Mandatory)]$Report,
        [Parameter(Mandatory)][long]$From,
        [Parameter(Mandatory)][long]$To,
        [string]$Name = ""
    )
    $first = [long][Math]::Ceiling($From / 1000.0)
    $last = [long][Math]::Floor($To / 1000.0) - 1
    $delivered = 0L
    foreach ($row in @($Report.seconds)) {
        $second = [long]$row.unix_s
        if ($second -ge $first -and $second -le $last -and ($Name -eq "" -or $row.event -eq $Name)) {
            $delivered += [long]$row.delivered
        }
    }
    return [pscustomobject]@{ Seconds = [Math]::Max(0L, $last - $first + 1); Delivered = $delivered }
}

function Get-UnixMilliseconds {
    return [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
}

# Where the keys go at this moment: what kind of element has them, what it is called and what
# its name in the document is, and whether it belongs to the program, which is its own process
# and those of its WebView.
function Get-KeyboardFocus {
    param([Parameter(Mandatory)][System.Diagnostics.Process]$Program)
    try {
        $focused = [System.Windows.Automation.AutomationElement]::FocusedElement
        $kind = $focused.Current.ControlType.ProgrammaticName -replace "^ControlType\.", ""
        $owner = [int]$focused.Current.ProcessId
        $ofTheProgram = $owner -eq $Program.Id -or @(Get-WebViewProcesses | Where-Object { [int]$_.ProcessId -eq $owner }).Count -gt 0
        $called = ("$($focused.Current.Name)" -replace "\s+", " ").Trim()
        return [pscustomobject]@{ On = "$kind '$called'"; Id = "$($focused.Current.AutomationId)"; OfTheProgram = $ofTheProgram }
    } catch {
        return [pscustomobject]@{ On = "nothing that can be read"; Id = ""; OfTheProgram = $false }
    }
}

# Whether a row of the list has the keys, as a screen reader is told. The table has the focus
# and names the row the keys are on, so that row is the one that reports them.
function Test-RowHasTheKeys {
    param([Parameter(Mandatory)]$Window, [Parameter(Mandatory)][int]$Position)
    try {
        $row = Find-PageElementById -Window $Window -Id "downloads-row-$Position"
        return $null -ne $row -and [bool]$row.Current.HasKeyboardFocus
    } catch {
        # The row was being drawn again while it was asked.
        return $false
    }
}

# Whether the rows of the list from a place on say what is expected of them: one pattern for
# each row, in their order. `Rows` are rows as Get-ListRows returns them.
function Test-RowsFrom {
    param(
        [object[]]$Rows = @(),
        [Parameter(Mandatory)][int]$From,
        [Parameter(Mandatory)][string[]]$Patterns
    )
    for ($index = 0; $index -lt $Patterns.Count; $index++) {
        $place = $From + $index
        $row = @($Rows | Where-Object { $_.Position -eq $place }) | Select-Object -First 1
        if ($null -eq $row -or "$($row.Text)" -notmatch $Patterns[$index]) {
            return $false
        }
    }
    return $true
}

# The rows of the list that are in the document, in a line: what a check says it saw.
function Get-RowsSaid {
    param([Parameter(Mandatory)]$Window, [int]$Most = 4)
    try {
        $inDocument = @(Get-ListRows -Window $Window)
    } catch {
        return "the list could not be read"
    }
    if ($inDocument.Count -eq 0) {
        return "no row is in the document"
    }
    $said = @($inDocument | Select-Object -First $Most | ForEach-Object { "$($_.Position): $($_.Text)" })
    return "$($said -join ' | ') ... $($inDocument.Count) rows in the document, the places $($inDocument[0].Position) to $($inDocument[$inDocument.Count - 1].Position)"
}

# What a download of the long list is called at the end of its address: the thousand it was
# added with, and its place among them.
$partName = "part-{0:d3}-{1:d4}.bin"

# The name of a download of the long list by the order it was added in, counted from 0.
function Get-PartName {
    param([Parameter(Mandatory)][int]$Index)
    return $partName -f [int][Math]::Floor($Index / 1000.0), ($Index % 1000)
}

# Whether each of these rows of the long list says what stands at its place: the name of its
# download, and that it is paused. The list has the newest first by itself, so the download that
# was added last stands at place 0; with -OldestFirst the one that was added first does.
function Test-PartRows {
    param(
        [object[]]$Rows = @(),
        [Parameter(Mandatory)][int]$Count,
        [switch]$OldestFirst
    )
    if ($Rows.Count -eq 0) {
        return $false
    }
    foreach ($row in $Rows) {
        $index = $Count - 1 - $row.Position
        if ($OldestFirst) {
            $index = $row.Position
        }
        if ($index -lt 0 -or "$($row.Text)" -ne "$(Get-PartName $index) Paused") {
            return $false
        }
    }
    return $true
}

# Puts downloads on record through the engine's service, paused from the start, the addresses of
# one request at a time. Returns how many the service says it added.
function Add-PausedDownloads {
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string[]]$Addresses,
        [Parameter(Mandatory)][string]$Folder
    )
    $answer = Get-ServiceResult -Service $Service -Method "downloads.add_batch" -Params @{
        urls    = $Addresses
        options = @{ folder = $Folder; start_paused = $true }
    }
    return @($answer.items | Where-Object { (Get-JsonField $_ "outcome") -eq "added" }).Count
}

# How many requests a test server has been asked so far.
function Get-ServerRequests {
    param([Parameter(Mandatory)]$Server)
    return [long]((Send-ServerLine -Server $Server -Line "account") | ConvertFrom-Json).requests
}

# What the clipboard holds, in every form a script can read it in, kept so that it can be put
# back: in how many forms, and how many forms could not be read. Nothing of it is printed.
function Get-ClipboardHeld {
    $kept = New-Object System.Windows.Forms.DataObject
    $forms = 0
    $notRead = 0
    $holds = [System.Windows.Forms.Clipboard]::GetDataObject()
    if ($null -ne $holds) {
        foreach ($form in $holds.GetFormats($false)) {
            try {
                $value = $holds.GetData($form, $false)
                if ($null -eq $value) {
                    $notRead += 1
                } else {
                    $kept.SetData($form, $false, $value)
                    $forms += 1
                }
            } catch {
                $notRead += 1
            }
        }
    }
    return [pscustomobject]@{ Data = $kept; Forms = $forms; NotRead = $notRead }
}

# Puts back what Get-ClipboardHeld kept. A clipboard that held nothing is emptied again.
function Restore-ClipboardHeld {
    param([Parameter(Mandatory)]$Held)
    if ($Held.Forms -gt 0) {
        [System.Windows.Forms.Clipboard]::SetDataObject($Held.Data, $true)
    } else {
        [System.Windows.Forms.Clipboard]::Clear()
    }
}

# A whole number as the page writes it, with a comma between its thousands, on every machine.
function Get-CountSaid {
    param([Parameter(Mandatory)][long]$Count)
    return $Count.ToString("N0", [Globalization.CultureInfo]::InvariantCulture)
}

# The file of the first test server: a quarter of a gibibyte, at a quarter of a mebibyte a
# second. The download of it is at work for as long as this test runs, on any machine.
$fileSize = 268435456
$fileRate = 262144
# The file of the second: small enough to be fetched to its end in a moment.
$smallSize = 65536
# A rate as the status bar writes it.
$rateText = '^\d+(\.\d)? (B|KiB|MiB|GiB)/s$'
# The row of the download at work, as the list writes it: its name, its size, how far it is, its
# rate, the time it still takes, and its state.
$atWorkRow = '^from-the-test-server\.bin 256 MiB \d+ % \d+(\.\d)? (B|KiB|MiB)/s \d+:\d\d(:\d\d)? Fetching$'
# The first rows of the list of a hundred in its own order, the newest first.
$ownOrder = @(
    $atWorkRow,
    '^404 Failed$',
    '^report\.pdf 64\.0 KiB 100 % Completed$',
    '^notes\.txt 64\.0 KiB 100 % Completed$',
    '^holiday-096\.jpg Paused$',
    '^holiday-095\.jpg Paused$'
)
# And when the two complete ones have been removed.
$orderLeft = @(
    $atWorkRow,
    '^404 Failed$',
    '^holiday-096\.jpg Paused$',
    '^holiday-095\.jpg Paused$'
)
# The most rows of the list that may be in the document at a time. The window as the program
# opens it shows some twelve rows below the line of the commands, and the page keeps six more
# on each side of them.
$mostInDocument = 60
# How long the service of the engine may take to say that a download has reached a state.
$eventSeconds = [int][Math]::Ceiling((Get-Patient 30000) / 1000)
$searchField = "Search the downloads"

# Named before anything can fail, for what is said about a run that stopped early.
$server = $null
$small = $null
$service = $null
$program = $null
$window = $null
$longStarted = $false
try {
    # --- The test servers ----------------------------------------------------------------------
    $server = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$fileSize", "--rate-total", "$fileRate")
    $serves = $server.Info
    Add-Check $checks "the test server listens on the loopback interface and says what it serves" (
        "$($serves.address)" -match '^127\.0\.0\.1:\d+$' -and [long]$serves.size -eq $fileSize -and
        "$($serves.sha256)" -match '^[0-9a-f]{64}$') "$($serves.size) bytes at $($serves.address), at most $fileRate a second"
    # A second one, for the downloads that are at rest when the program starts: two small files
    # that are fetched to their end, an address it answers with "not found", and the addresses
    # of the downloads that are put on record paused. What it was asked is counted, and laid
    # beside what it was asked when the test is over.
    $small = Start-FaultServer -Path $programs.Server -Arguments @("--size", "$smallSize")
    $atRest = "http://$($small.Info.address)"

    # --- A list is put on record before the program starts -------------------------------------
    # The window cannot add a download yet. The engine's own service can, on the data folder the
    # program is about to use: what it leaves there is what the program's engine finds.
    $data = Join-Path $folders "data"
    $destination = Join-Path $folders "downloads"
    $null = New-Item -ItemType Directory -Force -Path $destination
    $service = Start-EngineService -Path $programs.Harness -DataDir $data
    $null = Send-ServiceHello -Service $service
    # To the servers of the script, whatever this machine is set to. The setting is on record.
    $null = Get-ServiceResult -Service $service -Method "settings.set" -Params @{ engine = @{ proxy = @{ kind = "none" } } }
    $null = Get-ServiceResult -Service $service -Method "events.subscribe" -Params @{ topics = @("downloads") }
    # Ninety-six that are paused from the start, the oldest of the list.
    $holidays = @(foreach ($number in 1..96) { "$atRest/files/holiday-{0:d3}.jpg" -f $number })
    $putPaused = Add-PausedDownloads -Service $service -Addresses $holidays -Folder $destination
    # Two that are fetched to their end.
    $fetchedWhole = 0
    foreach ($name in @("notes.txt", "report.pdf")) {
        $whole = Get-ServiceResult -Service $service -Method "downloads.add" -Params @{
            url     = "$atRest/files/$name"
            options = @{ folder = $destination }
        }
        $done = Wait-ServiceEvent -Service $service -Name "download.updated" -Id ([long]$whole.id) -State "completed" -TimeoutSeconds $eventSeconds
        if ($null -ne $done) {
            $fetchedWhole += 1
        }
    }
    # One the server answers with "not found".
    $refused = Get-ServiceResult -Service $service -Method "downloads.add" -Params @{
        url     = "$atRest/status/404"
        options = @{ folder = $destination }
    }
    $failed = Wait-ServiceEvent -Service $service -Name "download.updated" -Id ([long]$refused.id) -State "failed" -TimeoutSeconds $eventSeconds
    # And last, so that it is the newest, the one that is at work while this test runs.
    $added = Get-ServiceResult -Service $service -Method "downloads.add" -Params @{
        url     = $serves.url
        options = @{ folder = $destination; file_name = "from-the-test-server.bin" }
    }
    $id = [long]$added.id
    $fetched = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "downloading" -TimeoutSeconds $eventSeconds
    $counted = Get-ServiceResult -Service $service -Method "downloads.counts"
    $ended = Stop-EngineService -Service $service
    # The service has ended: what it said last is looked through, and nothing is waited for.
    $queued = Wait-ServiceEvent -Service $service -Name "download.updated" -Id $id -State "queued" -TimeoutSeconds 1
    $service = $null
    Add-Check $checks "a hundred downloads are on record before the program starts: ninety-six paused, two complete, one failed, and one at work" (
        $putPaused -eq 96 -and $fetchedWhole -eq 2 -and $null -ne $failed -and [long]$counted.all -eq 100 -and
        [long]$counted.paused -eq 96 -and [long]$counted.completed -eq 2 -and [long]$counted.failed -eq 1 -and
        [long]$counted.downloading -eq 1) "all $($counted.all); paused $($counted.paused); completed $($counted.completed); failed $($counted.failed); downloading $($counted.downloading)"
    Add-Check $checks "the engine's service fetched the newest of them for a moment and queued it again as it ended" (
        $null -ne $fetched -and $null -ne $queued -and $ended.ExitCode -eq 0) "number $id; the service ended with exit code $($ended.ExitCode)"
    # What the second server was asked so far. The program must not ask it anything.
    $askedAtRest = Get-ServerRequests -Server $small

    # --- Start ---------------------------------------------------------------------------------
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $program = Start-Program -Arguments @("--delivery-report", $deliveryReport)
    $window = Wait-MainWindow -ProcessId $program.Id
    Add-Check $checks "the program starts and shows its window" ($null -ne $window) "$($watch.ElapsedMilliseconds) ms"
    if ($null -eq $window) {
        throw "The program showed no window."
    }
    $status = Wait-EngineStatus -Window $window
    $said = "nothing"
    if ($status) {
        $said = "$status"
    }
    Add-Check $checks "the interface connects to the engine" ([bool]$status) "$said, $($watch.ElapsedMilliseconds) ms after the start"
    if (-not $status) {
        throw "The interface did not connect to the engine."
    }

    # --- The download at work, in the status bar -----------------------------------------------
    $atWork = Wait-StatusBarText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 15000
    Add-Check $checks "the status bar says that one download is at work: the engine took up what was on record, and the page had it counted" (
        [bool]$atWork) "$($watch.ElapsedMilliseconds) ms after the start"
    $rate = Wait-StatusBarText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    Add-Check $checks "beside it the status bar shows a rate, which the page can only have from the numbers the engine sends" (
        [bool]$rate) "$rate"

    # --- The list, as the window shows it at first ---------------------------------------------
    $shownFirst = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            Test-RowsFrom -Rows $shown -From 0 -Patterns $ownOrder
        })
    $rowsSaid = Get-ListRowCount -Window $window
    Add-Check $checks "the list says it has the hundred downloads that are on record" ($rowsSaid -eq 100) "rows it says it has: $rowsSaid"
    Add-Check $checks "it shows them the newest first: the one at work with its size, how far it is, its rate and the time it still takes; the failed one; the two complete ones; and the paused ones" (
        $shownFirst.Count -gt 0) (Get-RowsSaid -Window $window -Most 5)
    Add-Check $checks "of the hundred rows, those on screen and a few beside them are in the document, and no more" (
        $shownFirst.Count -ge 10 -and $shownFirst.Count -le $mostInDocument) "$($shownFirst.Count) rows in the document"
    $texts = Get-PageTexts -Window $window
    $groups = @("All 100", "At work 1", "Waiting 0", "Paused 96", "Waits for you 0", "Failed 1", "Completed 2")
    $groupsShown = @($groups | Where-Object { $texts -contains $_ })
    Add-Check $checks "the groups beside the list count the downloads as the engine does" (
        $groupsShown.Count -eq $groups.Count) "$($groupsShown -join '; ')"

    # --- Seen, minimised, and seen again -------------------------------------------------------
    # The moments are kept, and laid beside the program's delivery report when it has ended.
    $seenFrom = Get-UnixMilliseconds
    Start-Sleep -Milliseconds 3500
    $seenTo = Get-UnixMilliseconds
    # The list is given the keys, to see where they are when the window is back. The table has
    # the focus and names the row the keys are on, its first. It has them for as short a time as
    # this takes, a moment before the window goes away and a moment after it is back: on a
    # machine somebody works at, every key that person presses meanwhile goes to this window.
    # What has the keys now gets them back.
    $before = Get-HolderOfTheKeys
    $hadTheKeys = $false
    $keysGiven = $null
    try {
        (Get-ListGrid -Window $window).SetFocus()
        $hadTheKeys = [bool](Wait-Until -TimeoutMilliseconds 2000 -Condition { Test-RowHasTheKeys -Window $window -Position 0 })
        $keysGiven = Get-KeyboardFocus -Program $program
    } catch {
        # A system that lets no script move the keys says so here, and the checks below say
        # that they could not judge.
        Write-Host "  the keys could not be given to the list: $_"
    }
    $servedBefore = Get-ServedBytes -Server $server
    Set-WindowMinimized -Window $window
    $minimisedAt = Get-UnixMilliseconds
    # The page hears that it cannot be seen, and tells the engine to stop sending: a moment.
    Start-Sleep -Milliseconds (Get-Patient 1500)
    $stateAtFirst = Get-WindowVisualState -Window $window
    $unseenFrom = Get-UnixMilliseconds
    Start-Sleep -Milliseconds 4500
    $unseenTo = Get-UnixMilliseconds
    $stateAtLast = Get-WindowVisualState -Window $window
    $servedAfter = Get-ServedBytes -Server $server
    Set-WindowRestored -Window $window
    # The page was hidden and shown again by the program itself, and has read its list again.
    # Whoever works with the keys must find them where they were: on the row of the list, and
    # not on a window that passes none of them on. Where the system does not give the window
    # the keys back at all, because it lets no script bring a window to the front, there is
    # nothing to judge.
    $backOnTheRow = [bool](Wait-Until -TimeoutMilliseconds 3000 -Condition { Test-RowHasTheKeys -Window $window -Position 0 })
    $keys = Get-KeyboardFocus -Program $program
    $givenBack = Set-HolderOfTheKeys -Holder $before
    # What the checks below say of a minimised window holds only if it was one all that time:
    # a key or a click that was meant for another window can bring this one back.
    Add-Check $checks "the window is minimised, and stays so until this script brings it back" (
        $stateAtFirst -eq "Minimized" -and $stateAtLast -eq "Minimized") "a moment after: $stateAtFirst; before it is brought back: $stateAtLast"
    $expected = [long](($unseenTo - $minimisedAt) / 1000.0 * $fileRate)
    Add-Check $checks "the download goes on while the window is minimised" (
        ($servedAfter - $servedBefore) -ge ($expected / 2)) "$($servedAfter - $servedBefore) bytes in $($unseenTo - $minimisedAt) ms; at the rate of the server about $expected"
    # The table takes the focus and names the row the keys are on. A page that took the keys
    # and names no row has lost them for whoever listens to a screen reader. Where the keys
    # stayed with another program, because the system lets no script move them, nothing is
    # judged.
    $tookTheKeys = $null -ne $keysGiven -and $keysGiven.OfTheProgram
    $namedRow = "not judged: the keys stayed with another program"
    if ($tookTheKeys) {
        $namedRow = "the keys were on $($keysGiven.On), which the document calls '$($keysGiven.Id)'"
    }
    Add-Check $checks "given the keys, the list names the row they are on: its first" ($hadTheKeys -or -not $tookTheKeys) $namedRow
    $judged = $hadTheKeys -and $keys.OfTheProgram
    $verdict = "not judged: the keys are with another program"
    if ($judged) {
        $verdict = "the keys are on $($keys.On), which the document calls '$($keys.Id)'"
    } elseif (-not $hadTheKeys) {
        $verdict = "not judged: no row of the list had the keys before"
    }
    Add-Check $checks "brought back, the keys are where they were: on the row of the list that had them" (
        $backOnTheRow -or -not $judged) "$verdict; given back to what had them before: $givenBack"
    $rateAgain = Wait-StatusBarText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    $stillAtWork = Wait-StatusBarText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 5000
    $rowAgain = Wait-ListRow -Window $window -Position 0 -Pattern $atWorkRow -TimeoutMilliseconds 10000
    Add-Check $checks "brought back, the window shows the download at work and a rate again, in the status bar and in its row" (
        [bool]$rateAgain -and [bool]$stillAtWork -and [bool]$rowAgain) "$stillAtWork; $rateAgain; $rowAgain"
    $seenAgainFrom = Get-UnixMilliseconds
    Start-Sleep -Milliseconds 3500
    $seenAgainTo = Get-UnixMilliseconds

    # --- The list is scrolled ------------------------------------------------------------------
    # As a screen reader's scroll command does it. The rows that come on screen are read from
    # the engine if the page does not hold them, and the rows that go off it leave the document.
    $watch.Restart()
    Set-ListScroll -Window $window -Percent 100
    $lastRow = Wait-ListRow -Window $window -Position 99 -Pattern '^holiday-001\.jpg Paused$'
    $scrolledIn = $watch.ElapsedMilliseconds
    $atTheEnd = @(Get-ListRows -Window $window)
    $firstAtTheEnd = -1
    if ($atTheEnd.Count -gt 0) {
        $firstAtTheEnd = $atTheEnd[0].Position
    }
    Add-Check $checks "scrolled to its end, the list shows its last row, the oldest download, and its first rows are no longer in the document" (
        [bool]$lastRow -and $firstAtTheEnd -gt 0 -and $atTheEnd.Count -le $mostInDocument) "$lastRow, after $scrolledIn ms; $($atTheEnd.Count) rows in the document, from the place $firstAtTheEnd"
    Set-ListScroll -Window $window -Percent 0
    $backAtTheTop = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            Test-RowsFrom -Rows $shown -From 0 -Patterns $ownOrder
        })
    Add-Check $checks "scrolled back, it shows its first rows again" ($backAtTheTop.Count -gt 0) (Get-RowsSaid -Window $window -Most 2)

    # --- The list is sorted --------------------------------------------------------------------
    # The engine sorts, and the page orders nothing: the head of a column asks for the list
    # anew. What a head says of the sort is what a screen reader is told.
    $largestFirst = @(
        $atWorkRow,
        '^report\.pdf 64\.0 KiB 100 % Completed$',
        '^notes\.txt 64\.0 KiB 100 % Completed$',
        '^404 Failed$',
        '^holiday-096\.jpg Paused$'
    )
    Invoke-ListHead -Window $window -Column "size"
    $sortedDown = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            Test-RowsFrom -Rows $shown -From 0 -Patterns $largestFirst
        })
    $saidDown = Get-ListHeadSort -Window $window -Column "size"
    Add-Check $checks "the head of the column Size, pressed, has the list sorted by size, the largest first: the download at work, the two complete ones, and then those whose size nobody knows" (
        $sortedDown.Count -gt 0 -and $saidDown -eq "descending") "$(Get-RowsSaid -Window $window -Most 4); the head says: '$saidDown'"
    Invoke-ListHead -Window $window -Column "size"
    $sortedUp = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            Test-RowsFrom -Rows $shown -From 0 -Patterns @('^holiday-001\.jpg Paused$', '^holiday-002\.jpg Paused$', '^holiday-003\.jpg Paused$')
        })
    $saidUp = Get-ListHeadSort -Window $window -Column "size"
    Add-Check $checks "pressed again, it turns the list round: those whose size nobody knows first, the oldest of them at the top" (
        $sortedUp.Count -gt 0 -and $saidUp -eq "ascending") "$(Get-RowsSaid -Window $window -Most 3); the head says: '$saidUp'"
    Invoke-ListHead -Window $window -Column "size"
    $ownAgain = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            Test-RowsFrom -Rows $shown -From 0 -Patterns $ownOrder
        })
    $saidThen = @("name", "size", "state" | ForEach-Object { Get-ListHeadSort -Window $window -Column $_ })
    $headsSaid = @($saidThen | ForEach-Object { "'$_'" }) -join ", "
    Add-Check $checks "pressed a third time, it gives the list its own order back, the newest first, and no head says that the list is sorted by its column" (
        $ownAgain.Count -gt 0 -and @($saidThen | Where-Object { $_ -ne "" }).Count -eq 0) "$(Get-RowsSaid -Window $window -Most 2); the heads of Name, Size and State say: $headsSaid"

    # --- The list is searched ------------------------------------------------------------------
    # The engine looks, in the names and in the addresses. The page says how many it found.
    Set-PageFieldText -Window $window -Name $searchField -Text "holiday-09"
    $found = Wait-PageText -Window $window -Pattern '^7 found$'
    $foundRows = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            $shown.Count -eq 7 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns @('^holiday-096\.jpg Paused$')) -and
            (Test-RowsFrom -Rows $shown -From 6 -Patterns @('^holiday-090\.jpg Paused$'))
        })
    $rowsFound = Get-ListRowCount -Window $window
    Add-Check $checks "a text put into the search field has the engine look for it: the seven downloads with it in their addresses are shown, and the page says that seven were found" (
        [bool]$found -and $foundRows.Count -eq 7 -and $rowsFound -eq 7) "$found; rows the list says it has: $rowsFound; $(Get-RowsSaid -Window $window -Most 2)"
    Set-PageFieldText -Window $window -Name $searchField -Text "no such download"
    $noneFound = Wait-PageText -Window $window -Pattern '^0 found$'
    $saysNone = Wait-PageText -Window $window -Pattern '^No download here has .no such download. in its name or its address\.$' -TimeoutMilliseconds 5000
    $rowsOfNone = Get-ListRowCount -Window $window
    Add-Check $checks "a text that no download has leaves the list with its heads and no row, and the page says that none was found" (
        [bool]$noneFound -and [bool]$saysNone -and $rowsOfNone -eq 0 -and @(Get-ListRows -Window $window).Count -eq 0) "$noneFound; rows the list says it has: $rowsOfNone"
    Set-PageFieldText -Window $window -Name $searchField -Text ""
    $allAgain = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 100 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns $ownOrder)
        })
    $stillSaysFound = @(Get-PageTexts -Window $window | Where-Object { $_ -match ' found$' })
    Add-Check $checks "the field emptied, the list shows all hundred again, and the page no longer says how many were found" (
        $allAgain.Count -gt 0 -and $stillSaysFound.Count -eq 0) (Get-RowsSaid -Window $window -Most 2)

    # --- The list is shown by a group ----------------------------------------------------------
    Invoke-PageButtonLike -Window $window -Pattern '^Completed 2$'
    $ofTheGroup = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            $shown.Count -eq 2 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns @('^report\.pdf 64\.0 KiB 100 % Completed$', '^notes\.txt 64\.0 KiB 100 % Completed$'))
        })
    $rowsOfTheGroup = Get-ListRowCount -Window $window
    $called = "$((Get-ListGrid -Window $window).Current.Name)"
    Add-Check $checks "a group chosen beside the list shows the downloads of that group, here the two complete ones, and the table is called by the group" (
        $ofTheGroup.Count -eq 2 -and $rowsOfTheGroup -eq 2 -and $called -eq "Completed downloads") "the table is called '$called'; rows it says it has: $rowsOfTheGroup"
    Invoke-PageButtonLike -Window $window -Pattern '^All 100$'
    $ofAll = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 100 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns $ownOrder)
        })
    $calledThen = "$((Get-ListGrid -Window $window).Current.Name)"
    Add-Check $checks "the first group shows all hundred again" ($ofAll.Count -gt 0 -and $calledThen -eq "All downloads") "the table is called '$calledThen'"

    # --- The commands: the download at work is paused, resumed, stopped and started ------------
    # A row is selected as a screen reader selects it, and a command is pressed as it presses a
    # button. A command that is not offered is a button all the same, and says why to whoever
    # asks it. Each press can make the window take the keys for a moment, and what had them
    # before gets them back.
    $toolbar = "Commands for downloads"
    $noneSelected = "No download is selected, and the keys are on none."
    $offers = Wait-PageCommands -Window $window -Kind "ToolBar" -Name $toolbar -Expected @{
        Start  = $noneSelected
        Pause  = $noneSelected
        Resume = $noneSelected
        Stop   = $noneSelected
        Remove = $noneSelected
        More   = ""
    }
    Add-Check $checks "with nothing selected, no command above the list is offered, and each says why to whoever asks it" $offers.Held $offers.Said
    Select-ListRow -Window $window -Position 0
    $oneSelected = Wait-PageText -Window $window -Pattern '^1 selected$' -TimeoutMilliseconds 5000
    $offers = Wait-PageCommands -Window $window -Kind "ToolBar" -Name $toolbar -Expected @{
        Start  = "Start does nothing for a download that is at work."
        Pause  = ""
        Resume = "Resume does nothing for a download that is at work."
        Stop   = ""
        Remove = ""
    }
    Add-Check $checks "the row of the download at work, selected as a screen reader selects a row, says that it is selected; Pause, Stop and Remove are offered for it, and Start and Resume say why they are not" (
        (Test-ListRowSelected -Window $window -Position 0) -and [bool]$oneSelected -and $offers.Held) "$oneSelected; $($offers.Said)"

    $watch.Restart()
    Invoke-PageCommand -Window $window -Name "Pause"
    $pausedRow = Wait-ListRow -Window $window -Position 0 -Pattern '^from-the-test-server\.bin 256 MiB \d+ % Paused$' -TimeoutMilliseconds 15000
    $pausedIn = $watch.ElapsedMilliseconds
    $noneAtWork = Wait-StatusBarText -Window $window -Pattern '^0 at work, 0 waiting$' -TimeoutMilliseconds 10000
    $noRate = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        @(Get-StatusBarTexts -Window $window | Where-Object { $_ -match $rateText }).Count -eq 0
    }
    Add-Check $checks "Pause, pressed for it, pauses the download: its row says so, and the status bar says that none is at work and shows no rate" (
        [bool]$pausedRow -and [bool]$noneAtWork -and [bool]$noRate) "$pausedRow, $pausedIn ms after the press; $noneAtWork"
    $saidDone = Wait-PageText -Window $window -Pattern '^Pause: done for 1 download\.$' -TimeoutMilliseconds 5000
    $saidState = Wait-PageText -Window $window -Pattern '^from-the-test-server\.bin: Paused$' -TimeoutMilliseconds 5000
    Add-Check $checks "the page says both to whoever listens and does not look: what the command did, and the state the selected download has come to" (
        [bool]$saidDone -and [bool]$saidState) "'$saidDone'; '$saidState'"
    # What the server has handed over comes to rest a moment after the pause: the engine has
    # closed its connection. From then on a download that is paused asks for nothing.
    $servedPaused = Get-ServedBytes -Server $server
    for ($round = 0; $round -lt 20; $round++) {
        Start-Sleep -Milliseconds 300
        $servedNow = Get-ServedBytes -Server $server
        if ($servedNow -eq $servedPaused) {
            break
        }
        $servedPaused = $servedNow
    }
    $requestsPaused = Get-ServerRequests -Server $server
    Start-Sleep -Milliseconds 3000
    $servedLater = Get-ServedBytes -Server $server
    $requestsLater = Get-ServerRequests -Server $server
    Add-Check $checks "paused, the download asks its server for nothing: no request and not a byte more in three seconds" (
        $servedLater -eq $servedPaused -and $requestsLater -eq $requestsPaused) "served: $servedPaused bytes, and $servedLater three seconds later; requests: $requestsPaused, and $requestsLater later; a download at work would have had about $(3 * $fileRate) bytes more"
    $offers = Wait-PageCommands -Window $window -Kind "ToolBar" -Name $toolbar -Expected @{
        Start  = ""
        Pause  = "Pause does nothing for a download that is paused."
        Resume = ""
        Stop   = ""
        Remove = ""
    }
    Add-Check $checks "for the paused download Pause is no longer offered, and says why; Start, Resume, Stop and Remove are" $offers.Held $offers.Said

    $watch.Restart()
    Invoke-PageCommand -Window $window -Name "Resume"
    $resumedRow = Wait-ListRow -Window $window -Position 0 -Pattern $atWorkRow -TimeoutMilliseconds 20000
    $resumedIn = $watch.ElapsedMilliseconds
    $atWorkAgain = Wait-StatusBarText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 10000
    $servedMore = Wait-Until -TimeoutMilliseconds 10000 -IntervalMilliseconds 100 -Condition {
        (Get-ServedBytes -Server $server) -gt $servedLater
    }
    $requestsResumed = Get-ServerRequests -Server $server
    Add-Check $checks "Resume takes it up again: its row shows its numbers, the status bar says that one download is at work, and the server is asked again and hands over more" (
        [bool]$resumedRow -and [bool]$atWorkAgain -and [bool]$servedMore -and $requestsResumed -gt $requestsLater) "$resumedRow, $resumedIn ms after the press; $atWorkAgain; requests: $requestsLater while it was paused, $requestsResumed now"

    Invoke-PageCommand -Window $window -Name "Stop"
    $stoppedRow = Wait-ListRow -Window $window -Position 0 -Pattern '^from-the-test-server\.bin 256 MiB \d+ % Stopped$' -TimeoutMilliseconds 15000
    $noneAtWorkAgain = Wait-StatusBarText -Window $window -Pattern '^0 at work, 0 waiting$' -TimeoutMilliseconds 10000
    # A stopped download is counted with the paused ones: both rest until somebody starts them.
    $countedStopped = Wait-PageText -Window $window -Pattern '^Paused 97$' -TimeoutMilliseconds 5000
    Add-Check $checks "Stop stops it: its row says so, the status bar says that none is at work, and the group of the paused ones counts it" (
        [bool]$stoppedRow -and [bool]$noneAtWorkAgain -and [bool]$countedStopped) "$stoppedRow; $noneAtWorkAgain; $countedStopped"
    $offers = Wait-PageCommands -Window $window -Kind "ToolBar" -Name $toolbar -Expected @{
        Start  = ""
        Pause  = "Pause does nothing for a download that is stopped."
        Resume = "Resume does nothing for a download that is stopped. Start begins it again."
        Stop   = "Stop does nothing for a download that is stopped."
        Remove = ""
    }
    Add-Check $checks "for the stopped download Resume is not offered, and says that Start begins it again; Start is offered" $offers.Held $offers.Said

    $watch.Restart()
    Invoke-PageCommand -Window $window -Name "Start"
    $startedRow = Wait-ListRow -Window $window -Position 0 -Pattern $atWorkRow -TimeoutMilliseconds 20000
    $startedIn = $watch.ElapsedMilliseconds
    $atWorkOnceMore = Wait-StatusBarText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 10000
    $rateOnceMore = Wait-StatusBarText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    Add-Check $checks "Start begins it again: its row shows its numbers, and the status bar one download at work and a rate" (
        [bool]$startedRow -and [bool]$atWorkOnceMore -and [bool]$rateOnceMore) "$startedRow, $startedIn ms after the press; $atWorkOnceMore; $rateOnceMore"

    # --- The commands: a download is removed, without its file and with it ---------------------
    # Remove asks one question with two answers of their own: whether the record goes, which is
    # its button, and whether the file of a completed download is deleted with it, which is a
    # box. Nobody but the user ticks that box, and a tick is never kept for the next time.
    $notesFile = Join-Path $destination "notes.txt"
    $reportFile = Join-Path $destination "report.pdf"
    $bothThere = (Test-Path -LiteralPath $notesFile) -and (Test-Path -LiteralPath $reportFile)
    $question = "Remove notes.txt from the list?"
    $box = "Also delete the file of the completed download from the disk"
    Select-ListRow -Window $window -Position 3
    Invoke-PageCommand -Window $window -Name "Remove"
    $askedOfNotes = Wait-PageElement -Window $window -Name $question -Kind "Window" -TimeoutMilliseconds 5000
    $tickedAtFirst = Test-PageBoxTicked -Window $window -Name $box
    Set-PageBoxTicked -Window $window -Name $box
    $withTheFile = Wait-PageElement -Window $window -Name "Remove 1 download and delete 1 file" -Kind "Button" -TimeoutMilliseconds 5000
    Invoke-PageCommand -Window $window -Name "Cancel"
    $closed = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        $null -eq (Find-PageElement -Window $window -Name $question -Kind "Window")
    }
    # A removal that was sent all the same would be seen by now.
    Start-Sleep -Milliseconds 800
    $rowsAfterNo = Get-ListRowCount -Window $window
    Add-Check $checks "Remove asks first: the question names the download and has a box for deleting its file, which is empty; ticked, the answer yes says that a file goes too; answered with no, nothing is removed" (
        $bothThere -and $null -ne $askedOfNotes -and $tickedAtFirst -eq $false -and $null -ne $withTheFile -and [bool]$closed -and
        $rowsAfterNo -eq 100 -and (Test-Path -LiteralPath $notesFile)) "the box was ticked at first: $tickedAtFirst; rows the list says it has after the answer no: $rowsAfterNo"

    Invoke-PageCommand -Window $window -Name "Remove"
    $askedAgain = Wait-PageElement -Window $window -Name $question -Kind "Window" -TimeoutMilliseconds 5000
    $tickedAgain = Test-PageBoxTicked -Window $window -Name $box
    Invoke-PageCommand -Window $window -Name "Remove 1 download"
    $withoutNotes = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 99 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns @(
                    $atWorkRow, '^404 Failed$', '^report\.pdf 64\.0 KiB 100 % Completed$', '^holiday-096\.jpg Paused$'))
        })
    $allThen = Wait-PageText -Window $window -Pattern '^All 99$' -TimeoutMilliseconds 5000
    $completedThen = Wait-PageText -Window $window -Pattern '^Completed 1$' -TimeoutMilliseconds 5000
    $saidRemoved = Wait-PageText -Window $window -Pattern '^Remove: done for 1 download\.$' -TimeoutMilliseconds 5000
    Add-Check $checks "asked again, the box is empty again. Answered with yes and the box left empty, the download is taken off the list, the groups count one fewer, and its file stays where it is" (
        $null -ne $askedAgain -and $tickedAgain -eq $false -and $withoutNotes.Count -gt 0 -and [bool]$allThen -and [bool]$completedThen -and
        [bool]$saidRemoved -and (Test-Path -LiteralPath $notesFile) -and (Test-Path -LiteralPath $reportFile)) "the box was ticked when asked again: $tickedAgain; $allThen; $completedThen; '$saidRemoved'; notes.txt is on the disk: $(Test-Path -LiteralPath $notesFile)"

    $filesBefore = @(Get-ChildItem -LiteralPath $destination -File -Name | Sort-Object)
    Select-ListRow -Window $window -Position 2
    Invoke-PageCommand -Window $window -Name "Remove"
    $askedOfReport = Wait-PageElement -Window $window -Name "Remove report.pdf from the list?" -Kind "Window" -TimeoutMilliseconds 5000
    $tickedForReport = Test-PageBoxTicked -Window $window -Name $box
    Set-PageBoxTicked -Window $window -Name $box
    Invoke-PageCommand -Window $window -Name "Remove 1 download and delete 1 file"
    $withoutReport = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 98 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns $orderLeft)
        })
    $allLeft = Wait-PageText -Window $window -Pattern '^All 98$' -TimeoutMilliseconds 5000
    $completedLeft = Wait-PageText -Window $window -Pattern '^Completed 0$' -TimeoutMilliseconds 5000
    $fileGone = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        -not (Test-Path -LiteralPath $reportFile)
    }
    $filesAfter = @(Get-ChildItem -LiteralPath $destination -File -Name | Sort-Object)
    $filesGone = @($filesBefore | Where-Object { $filesAfter -notcontains $_ })
    Add-Check $checks "with the box ticked, the download is taken off the list and its file is deleted: that file, and no other" (
        $null -ne $askedOfReport -and $tickedForReport -eq $false -and $withoutReport.Count -gt 0 -and [bool]$allLeft -and
        [bool]$completedLeft -and [bool]$fileGone -and $filesGone.Count -eq 1 -and $filesGone[0] -eq "report.pdf" -and
        (Test-Path -LiteralPath $notesFile)) "$allLeft; $completedLeft; files that are gone from the folder of the downloads: $($filesGone -join ', '); files there now: $($filesAfter.Count)"

    # --- The commands that have no button of their own -----------------------------------------
    # The last button of the toolbar shows them as a menu. What was selected is gone with its
    # record, so a command is for the download the keys are on: the row that stands where the
    # removed one stood.
    $moreMenu = "More commands"
    Open-PageMenu -Window $window -Button "More" -Menu $moreMenu
    $saysOpen = Test-PageMenuOpen -Window $window -Button "More"
    $further = Wait-PageCommands -Window $window -Kind "Menu" -Name $moreMenu -Expected @{
        "Copy address"    = ""
        "Clear completed" = "No download is complete."
    }
    $wentAway = Close-PageMenu -Window $window -Button "More" -Menu $moreMenu
    Add-Check $checks "the last button of the toolbar opens a menu, as a screen reader opens one: Copy address is offered in it, and Clear completed says that no download is complete; told to close, the menu goes" (
        $saysOpen -and $further.Held -and $wentAway) "$($further.Said); the button said that its menu was open: $saysOpen; the menu went: $wentAway"

    if ($Clipboard) {
        # The page can write to the clipboard and cannot read it, and writes when the user asks
        # for an address and at no other time. The system WebView lets a page write while its
        # window has the keys, so the list is given them for as long as this takes, and what
        # had them before gets them back. What the clipboard held is put back as it was; if a
        # script cannot read all of it, and so could not put it back, the clipboard is left
        # alone and nothing is judged.
        $held = $null
        try {
            $held = Get-ClipboardHeld
        } catch {
            # A machine whose clipboard no script can read: there is nowhere to look afterwards.
            Write-Host "  the clipboard could not be read: $_"
        }
        if ($null -eq $held) {
            $copied = [pscustomobject]@{
                Holds = $true
                Said  = "not judged: a script cannot read the clipboard of this machine"
            }
        } elseif ($held.NotRead -gt 0) {
            $copied = [pscustomobject]@{
                Holds = $true
                Said  = "not judged: the clipboard holds something in $($held.NotRead) forms a script cannot read, and was left alone"
            }
        } else {
            Select-ListRow -Window $window -Position 0
            $copied = Invoke-HoldingTheKeys -Element (Get-ListGrid -Window $window) -Action {
                # The keys are with the page when the system says that they are on the row of
                # the list. What the row says of itself is not enough: it says so while another
                # program is in front as well.
                $onTheRow = Wait-Until -TimeoutMilliseconds 3000 -IntervalMilliseconds 100 -Condition {
                    $keysNow = Get-KeyboardFocus -Program $program
                    $keysNow.OfTheProgram -and $keysNow.Id -eq "downloads-row-0"
                }
                if (-not $onTheRow) {
                    [pscustomobject]@{
                        Holds = $true
                        Said  = "not judged: the system did not give the list the keys, and a page may write to the clipboard only while its window has them"
                    }
                    return
                }
                Open-PageMenu -Window $window -Button "More" -Menu $moreMenu
                try {
                    Invoke-PageMenuItem -Window $window -Name "Copy address"
                    $saidOfTheCopy = Wait-PageText -Window $window -Pattern '^(Copied 1 address to the clipboard\.|The address could not be copied\..*)$' -TimeoutMilliseconds 5000
                    $onTheClipboard = ""
                    if ([System.Windows.Forms.Clipboard]::ContainsText()) {
                        $onTheClipboard = [System.Windows.Forms.Clipboard]::GetText()
                    }
                } finally {
                    Restore-ClipboardHeld -Held $held
                }
                $isTheAddress = $onTheClipboard -ceq "$($serves.url)"
                $keysThen = Get-KeyboardFocus -Program $program
                if ("$saidOfTheCopy" -like "*Document is not focused*" -and -not $keysThen.OfTheProgram) {
                    # Somebody at the machine took the keys to another window meanwhile.
                    [pscustomobject]@{
                        Holds = $true
                        Said  = "not judged: the keys went to another program while the address was copied, and the page says that its window did not have them"
                    }
                    return
                }
                [pscustomobject]@{
                    Holds = "$saidOfTheCopy" -eq "Copied 1 address to the clipboard." -and $isTheAddress
                    Said  = "the page says: '$saidOfTheCopy'; the clipboard held the address of the download: $isTheAddress; what it held before, in $($held.Forms) forms, was put back"
                }
            }
        }
        Add-Check $checks "Copy address, chosen in that menu for the selected download, puts its address on the clipboard, and the page says so" $copied.Holds $copied.Said
    } else {
        Write-Host "  -Clipboard was not given: no address is copied, and the clipboard of this machine is left alone"
    }

    # --- Where the run keeps its files ---------------------------------------------------------
    Invoke-PageButton -Window $window -Name "Diagnostics"
    $reported = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Get-PageTexts -Window $window | Where-Object { $_ -like "*dlm.sqlite3" } | Select-Object -First 1
    }
    $texts = Get-PageTexts -Window $window
    $expected = @(
        (Join-Path $folders "data\dlm.sqlite3"),
        (Join-Path $folders "data"),
        (Join-Path $folders "logs"),
        (Join-Path $folders "cache")
    )
    $named = @($expected | Where-Object { $texts -contains $_ })
    Add-Check $checks "the engine names its database, its data, its log and its cache in the folder of this run" (
        $named.Count -eq $expected.Count) "$reported"
    $own = Get-ApplicationFolder
    $ofTheUser = @($texts | Where-Object { "$_".StartsWith($own, [StringComparison]::OrdinalIgnoreCase) })
    Add-Check $checks "it names nothing in the application's folder of the user" ($ofTheUser.Count -eq 0)

    # --- A setting is changed, and the page is loaded again ------------------------------------
    Open-Settings -Window $window
    $atDefaults = (Test-PageOptionSelected -Window $window -Name "Follow the system") -and
        (Test-PageOptionSelected -Window $window -Name "Keep running in the tray")
    Add-Check $checks "the settings of the window are at their defaults: nobody has changed one in this data folder" $atDefaults
    Select-PageOption -Window $window -Name "Dark"
    Add-Check $checks "a setting is changed through the window, and shown once the engine has confirmed it" (
        Test-PageOptionSelected -Window $window -Name "Dark")
    Close-Settings -Window $window

    # The page is on its second view, the diagnostics, and shows no list. A page that is loaded
    # again begins in its first, the list, so the view tells the page that was there from the
    # one that follows it.
    $onDiagnostics = @(Get-PageTexts -Window $window | Where-Object { $_ -like "*dlm.sqlite3" }).Count -gt 0 -and
        $null -eq (Get-ListGrid -Window $window)
    Add-Check $checks "before it is loaded again, the page shows its second view, and no list" $onDiagnostics
    $watch.Restart()
    $servedBeforeReload = Get-ServedBytes -Server $server
    Invoke-PageButton -Window $window -Name "Load the interface again"
    $again = Wait-Until -TimeoutMilliseconds 15000 -IntervalMilliseconds 100 -Condition {
        try {
            $now = Get-PageTexts -Window $window
            ($null -ne (Get-ListGrid -Window $window)) -and
            (@($now | Where-Object { $_ -like "Engine: connected*" }).Count -gt 0) -and
            (@($now | Where-Object { $_ -like "*dlm.sqlite3" }).Count -eq 0)
        } catch {
            # The page that is going away was being read. It is read again in a moment.
            $false
        }
    }
    Add-Check $checks "loaded again, the page begins in its first view, the list, and connects to the engine again" (
        [bool]$again) "$($watch.ElapsedMilliseconds) ms"
    if (-not $again) {
        throw "The page did not come back after it was loaded again."
    }
    $program.Refresh()
    Add-Check $checks "the program went on through it: the same process, and one of it" (
        -not $program.HasExited -and @(Get-RunningPrograms).Count -eq 1)

    # The new page holds nothing of the old one. What it shows of the settings it has read from
    # the engine, which went on while the page was away.
    Open-Settings -Window $window
    $readAnew = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        (Test-PageOptionSelected -Window $window -Name "Dark") -and
        (Test-PageOptionSelected -Window $window -Name "Keep running in the tray")
    }
    Add-Check $checks "the new page shows the setting that was changed: it has read it from the engine" ([bool]$readAnew)
    Close-Settings -Window $window
    # And the list, which the page before it had read: the new one reads it for itself.
    $listedAnew = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 98 -and (Test-RowsFrom -Rows $shown -From 0 -Patterns $orderLeft)
        })
    $selectedAnew = @(Get-PageTexts -Window $window | Where-Object { $_ -match ' selected$' })
    Add-Check $checks "the new page shows the list of the ninety-eight downloads that are left, in its own order, with the numbers of the one at work, and has none of them selected" (
        $listedAnew.Count -gt 0 -and $selectedAnew.Count -eq 0) (Get-RowsSaid -Window $window -Most 2)
    # And the download, which the page before it had followed: the new one follows it for itself.
    $countedAnew = Wait-StatusBarText -Window $window -Pattern '^1 at work, 0 waiting$' -TimeoutMilliseconds 10000
    $rateAnew = Wait-StatusBarText -Window $window -Pattern $rateText -TimeoutMilliseconds 10000
    $servedAfterReload = Get-ServedBytes -Server $server
    Add-Check $checks "its status bar says that the download is at work and shows its rate, and the download went on while the page was away" (
        [bool]$countedAnew -and [bool]$rateAnew -and $servedAfterReload -gt $servedBeforeReload) "$countedAnew; $rateAnew; $($servedAfterReload - $servedBeforeReload) bytes meanwhile"

    # --- Quit ----------------------------------------------------------------------------------
    $watch.Restart()
    $requestCode = Request-ProgramQuit
    $quitWithin = Get-Patient 10000
    $quit = $program.WaitForExit($quitWithin)
    Add-Check $checks "--quit ends the program within $($quitWithin / 1000) s, with exit code 0" (
        $quit -and $requestCode -eq 0 -and $program.ExitCode -eq 0) "$($watch.ElapsedMilliseconds) ms"
    $nothingLeft = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 200 -Condition {
        @(Get-RunningPrograms).Count -eq 0 -and @(Get-WebViewProcesses).Count -eq 0
    }
    Add-Check $checks "no process is left behind" ([bool]$nothingLeft)

    # --- What the program wrote down about the run ---------------------------------------------
    # The log is read when the program has ended: its last lines reach the file then.
    $logFile = Join-Path $folders "logs\dlm.log"
    $logLines = @()
    if (Test-Path -LiteralPath $logFile) {
        $logLines = @(Get-Content -LiteralPath $logFile)
    }
    $keptTo = @($logLines | Where-Object { $_ -like "*this run was given a folder*" })
    Add-Check $checks "the program's log is in the folder of this run, and says that the run was given one" (
        $keptTo.Count -eq 1) "lines in the log: $($logLines.Count)"
    # The first page of a window ends no session, for there is none. A page that is loaded over
    # another one ends that page's session, and the new page has to shake hands again.
    $loadedOver = @($logLines | Where-Object { $_ -like "*a page was loaded over another one*" })
    Add-Check $checks "it says once that a page was loaded over another one, whose session with the engine ended" (
        $loadedOver.Count -eq 1) "times it says so: $($loadedOver.Count)"
    # The system WebView does not hear by itself that its window was minimised: the program
    # tells its page, and says in its log that it did.
    $toldUnseen = @($logLines | Where-Object { $_ -like "*the window was minimised, and its page was told that nobody can see it*" })
    $toldSeen = @($logLines | Where-Object { $_ -like "*the window is back, and its page was told that it can be seen*" })
    Add-Check $checks "it says once that the window was minimised and its page told so, and once that the window was back" (
        $toldUnseen.Count -eq 1 -and $toldSeen.Count -eq 1) "minimised: $($toldUnseen.Count); back: $($toldSeen.Count)"

    # --- What was handed to the window ---------------------------------------------------------
    $written = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        Test-Path -LiteralPath $deliveryReport
    }
    Add-Check $checks "the program wrote its delivery report when it ended" ([bool]$written)
    if ($written) {
        $report = Get-Content -LiteralPath $deliveryReport -Raw | ConvertFrom-Json
        Add-Check $checks "the report says that the page asked for its events twice: once each time it was loaded" (
            [long]$report.subscriptions -eq 2) "times it asked: $($report.subscriptions)"
        $changed = Get-Delivered -Report $report -Name "settings.changed"
        Add-Check $checks "that the changed setting was handed to the window, once" (
            $changed.Delivered -eq 1 -and $changed.NotDelivered -eq 0) "handed over: $($changed.Delivered); not handed over: $($changed.NotDelivered)"
        $numbers = Get-Delivered -Report $report -Name "download.progress"
        Add-Check $checks "that the numbers of the download were handed to the window, and none of them could not be" (
            $numbers.Delivered -gt 0 -and $numbers.NotDelivered -eq 0) "handed over: $($numbers.Delivered); not handed over: $($numbers.NotDelivered)"
        $removals = Get-Delivered -Report $report -Name "download.removed"
        Add-Check $checks "that the two removals were handed to the window, each once" (
            $removals.Delivered -eq 2 -and $removals.NotDelivered -eq 0) "handed over: $($removals.Delivered); not handed over: $($removals.NotDelivered)"
        $ofTheDownloads = @("settings.changed", "download.progress", "download.updated", "download.removed")
        $others = @($report.events | Where-Object { $ofTheDownloads -notcontains $_.event } | ForEach-Object { $_.event })
        Add-Check $checks "and that nothing else was sent to the window but what happened to the downloads" ($others.Count -eq 0) "$($others -join ', ')"
        # Each event that was handed over has the second it was handed over in, by the clock of
        # the system.
        $from = [long][Math]::Floor([double]$report.process_started_unix_ms / 1000)
        $to = [long][Math]::Ceiling([double]$report.written_unix_ms / 1000)
        $seconds = @($report.seconds)
        $inTime = @($seconds | Where-Object { [long]$_.unix_s -ge $from -and [long]$_.unix_s -le $to })
        $inSeconds = 0
        foreach ($second in $seconds) {
            $inSeconds += [long]$second.delivered
        }
        $inAll = 0
        foreach ($row in @($report.events)) {
            $inAll += [long]$row.delivered
        }
        Add-Check $checks "every event that was handed over has its second, within the time the program ran" (
            $seconds.Count -ge 1 -and $inTime.Count -eq $seconds.Count -and $inSeconds -eq $inAll -and
            [long]$report.delivered_beyond_the_seconds -eq 0) "seconds with an event: $($seconds.Count); events: $inAll"

        # Those seconds, beside the moments at which the window was minimised and brought back.
        $whileSeen = Get-HandedOver -Report $report -From $seenFrom -To $seenTo -Name "download.progress"
        Add-Check $checks "while the window could be seen, the numbers were handed to it second after second" (
            $whileSeen.Seconds -ge 2 -and $whileSeen.Delivered -ge $whileSeen.Seconds) "$($whileSeen.Delivered) times in $($whileSeen.Seconds) whole seconds"
        $whileUnseen = Get-HandedOver -Report $report -From $unseenFrom -To $unseenTo
        Add-Check $checks "while it was minimised, nothing at all was handed to it: a page nobody sees follows no download and no numbers" (
            $whileUnseen.Seconds -ge 2 -and $whileUnseen.Delivered -eq 0) "$($whileUnseen.Delivered) events in $($whileUnseen.Seconds) whole seconds, from $($unseenFrom - $minimisedAt) ms after it was minimised"
        $seenAgain = Get-HandedOver -Report $report -From $seenAgainFrom -To $seenAgainTo -Name "download.progress"
        Add-Check $checks "brought back, it was handed the numbers second after second again" (
            $seenAgain.Seconds -ge 2 -and $seenAgain.Delivered -ge $seenAgain.Seconds) "$($seenAgain.Delivered) times in $($seenAgain.Seconds) whole seconds"
    }

    # --- What the program left on record -------------------------------------------------------
    $listed = Invoke-Harness -Path $programs.Harness -Arguments @("list", "--data-dir", $data, "--events", "json") -TimeoutSeconds 60
    $onRecord = @($listed.Output -split "`r?`n" | Where-Object { $_.StartsWith("{") } | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { (Get-JsonField $_ "event") -eq "download" })
    $left = @($onRecord | Where-Object { [long](Get-JsonField $_ "id") -eq $id }) | Select-Object -First 1
    Add-Check $checks "the program left the download on record as queued, with bytes it has fetched: the next start takes it up" (
        $listed.ExitCode -eq 0 -and (Get-JsonField $left "state") -eq "queued" -and
        [long](Get-JsonField $left "bytes") -gt 0 -and [long](Get-JsonField $left "bytes") -lt $fileSize) "state: $(Get-JsonField $left 'state'), bytes: $(Get-JsonField $left 'bytes')"
    $states = @($onRecord | Group-Object { "$(Get-JsonField $_ 'state')" } | Sort-Object Name | ForEach-Object { "$($_.Count) $($_.Name)" }) -join ", "
    Add-Check $checks "the two downloads that were removed are no longer on record, and the others are as they were: ninety-six paused, one failed" (
        $onRecord.Count -eq 98 -and $states -eq "1 failed, 96 paused, 1 queued") "on record: $states"

    # --- What the first test server saw --------------------------------------------------------
    $account = Stop-FaultServer -Server $server
    $server = $null
    $asked = "it gave no account"
    if ($null -ne $account) {
        $asked = "$($account.requests) requests on $($account.connections) connections"
    }
    Add-Check $checks "the test server was asked for the file of that download, and for nothing an engine must not ask" (
        $null -ne $account -and [long]$account.requests -ge 2 -and [long]$account.violations -eq 0) $asked

    # --- A second run of the program, on a long list -------------------------------------------
    # The list of a hundred fits into one window of rows as the page reads them. This one does
    # not: the page holds a part of it, and the document a part of that.
    $recordsSaid = Get-CountSaid $Records
    $longFolders = Join-Path $folders $longBelow
    $longData = Join-Path $longFolders "data"
    $longDestination = Join-Path $longFolders "downloads"
    $null = New-Item -ItemType Directory -Force -Path $longDestination
    $watch.Restart()
    $service = Start-EngineService -Path $programs.Harness -DataDir $longData
    $null = Send-ServiceHello -Service $service
    # Nothing of what the service says without being asked is wanted here: it is not asked for
    # its events, and answers each request with the thousand downloads it added.
    $putLong = 0
    for ($thousand = 0; $thousand -lt $Records / 1000; $thousand++) {
        $parts = @(foreach ($number in 0..999) { "$atRest/files/" + ($partName -f $thousand, $number) })
        $putLong += Add-PausedDownloads -Service $service -Addresses $parts -Folder $longDestination
    }
    $countedLong = Get-ServiceResult -Service $service -Method "downloads.counts"
    $endedLong = Stop-EngineService -Service $service
    $service = $null
    Add-Check $checks "$recordsSaid downloads are put on record for a second run of the program, all of them paused, a thousand with each request" (
        $putLong -eq $Records -and [long]$countedLong.all -eq $Records -and [long]$countedLong.paused -eq $Records -and
        $endedLong.ExitCode -eq 0) "added: $putLong; on record: $($countedLong.all), paused: $($countedLong.paused); $([Math]::Round($watch.Elapsed.TotalSeconds, 1)) s"

    Assert-ProgramNotRunning
    $watch.Restart()
    $longStarted = $true
    $program = Start-Program -Below $longBelow
    $window = Wait-MainWindow -ProcessId $program.Id
    if ($null -eq $window) {
        throw "The program showed no window on its second run."
    }
    $status = Wait-EngineStatus -Window $window
    if (-not $status) {
        throw "The interface did not connect to the engine on the second run of the program."
    }
    $newest = @(Wait-ListRows -Window $window -TimeoutMilliseconds 20000 -Holds {
            param($shown)
            $shown[0].Position -eq 0 -and (Test-PartRows -Rows $shown -Count $Records)
        })
    $shownAfter = $watch.ElapsedMilliseconds
    $rowsSaid = Get-ListRowCount -Window $window
    Add-Check $checks "the program starts on them, and its list says it has all $recordsSaid" (
        $rowsSaid -eq $Records) "rows it says it has: $rowsSaid; $status"
    Add-Check $checks "it shows the newest of them, each row at its place, and no more rows are in the document than for a list of a hundred" (
        $newest.Count -ge 10 -and $newest.Count -le $mostInDocument) "$(Get-RowsSaid -Window $window -Most 2); shown $shownAfter ms after the start"
    $texts = Get-PageTexts -Window $window
    $groups = @("All $recordsSaid", "At work 0", "Waiting 0", "Paused $recordsSaid", "Waits for you 0", "Failed 0", "Completed 0")
    $groupsShown = @($groups | Where-Object { $texts -contains $_ })
    $atRestSaid = Wait-StatusBarText -Window $window -Pattern '^0 at work, 0 waiting$' -TimeoutMilliseconds 5000
    $ratesSaid = @(Get-StatusBarTexts -Window $window | Where-Object { $_ -match $rateText })
    Add-Check $checks "the groups count them, and the status bar says that none is at work and shows no rate" (
        $groupsShown.Count -eq $groups.Count -and [bool]$atRestSaid -and $ratesSaid.Count -eq 0) "$($groupsShown -join '; '); $atRestSaid"

    # Scrolled to its end: the last row is the download that was added first.
    $watch.Restart()
    Set-ListScroll -Window $window -Percent 100
    $oldest = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            $shown[$shown.Count - 1].Position -eq $Records - 1 -and (Test-PartRows -Rows $shown -Count $Records)
        })
    Add-Check $checks "scrolled to its end, the long list shows its last rows, each at its place, down to the download that was added first" (
        $oldest.Count -gt 0 -and $oldest.Count -le $mostInDocument) "$(Get-RowsSaid -Window $window -Most 1); shown $($watch.ElapsedMilliseconds) ms after the scroll"
    # And to its middle, which neither the first window of rows nor the last one holds.
    $watch.Restart()
    Set-ListScroll -Window $window -Percent 50
    $middle = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            $shown[0].Position -gt $Records * 0.4 -and $shown[0].Position -lt $Records * 0.6 -and
            (Test-PartRows -Rows $shown -Count $Records)
        })
    Add-Check $checks "scrolled to its middle, it shows the rows that stand there, each at its place" (
        $middle.Count -gt 0 -and $middle.Count -le $mostInDocument) "$(Get-RowsSaid -Window $window -Most 1); shown $($watch.ElapsedMilliseconds) ms after the scroll"

    # Sorted. None of these downloads has the name of a file yet: a download is given one when
    # it starts, and until then the list calls it by the end of its address. The engine has
    # downloads without a name in the order they were added in, so sorted by name the oldest
    # stands first, and turned round the newest.
    $watch.Restart()
    Invoke-ListHead -Window $window -Column "name"
    $oldestFirst = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            $shown[0].Position -eq 0 -and (Test-PartRows -Rows $shown -Count $Records -OldestFirst)
        })
    $sortedIn = $watch.ElapsedMilliseconds
    $saidUp = Get-ListHeadSort -Window $window -Column "name"
    Add-Check $checks "sorted by the head of the column Name, the long list begins anew at its first row, in the order the engine has it in: the oldest first" (
        $oldestFirst.Count -gt 0 -and $saidUp -eq "ascending") "$(Get-RowsSaid -Window $window -Most 1); the head says: '$saidUp'; shown $sortedIn ms after the head was pressed"
    Invoke-ListHead -Window $window -Column "name"
    $newestFirst = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            $shown[0].Position -eq 0 -and (Get-ListHeadSort -Window $window -Column "name") -eq "descending" -and
            (Test-PartRows -Rows $shown -Count $Records)
        })
    Add-Check $checks "pressed again, the head turns the long list round" ($newestFirst.Count -gt 0) (Get-RowsSaid -Window $window -Most 1)
    Invoke-ListHead -Window $window -Column "name"
    $ownLong = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            $shown[0].Position -eq 0 -and (Get-ListHeadSort -Window $window -Column "name") -eq "" -and
            (Test-PartRows -Rows $shown -Count $Records)
        })
    Add-Check $checks "and pressed a third time, it gives the long list its own order back" ($ownLong.Count -gt 0) (Get-RowsSaid -Window $window -Most 1)

    # Searched: one of the thousands the downloads were added in, and then one download.
    $thousandSearched = [int][Math]::Floor(($Records / 1000 - 1) / 2.0)
    $newestOfThem = Get-PartName ($thousandSearched * 1000 + 999)
    $watch.Restart()
    Set-PageFieldText -Window $window -Name $searchField -Text ("part-{0:d3}-" -f $thousandSearched)
    $foundLong = Wait-PageText -Window $window -Pattern '^1,000 found$' -TimeoutMilliseconds 15000
    $foundIn = $watch.ElapsedMilliseconds
    $thousandRows = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 1000 -and $shown[0].Position -eq 0 -and $shown[0].Text -eq "$newestOfThem Paused"
        })
    Add-Check $checks "searched for the addresses of one thousand of them, the long list shows that thousand, and the page says that 1,000 were found" (
        [bool]$foundLong -and $thousandRows.Count -gt 0) "$foundLong, $foundIn ms after the text was put in; $(Get-RowsSaid -Window $window -Most 1)"
    $oneOfThem = Get-PartName ($thousandSearched * 1000 + 7)
    Set-PageFieldText -Window $window -Name $searchField -Text $oneOfThem
    $foundOne = Wait-PageText -Window $window -Pattern '^1 found$' -TimeoutMilliseconds 15000
    $oneRow = @(Wait-ListRows -Window $window -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 1 -and $shown.Count -eq 1 -and $shown[0].Text -eq "$oneOfThem Paused"
        })
    Add-Check $checks "searched for the address of one download, it shows that one" (
        [bool]$foundOne -and $oneRow.Count -eq 1) "$foundOne; $(Get-RowsSaid -Window $window -Most 1)"

    # --- A command for everything that is listed -----------------------------------------------
    # The list shows that thousand again. One button selects all of it as one thing, whatever
    # part of it the page holds, and a command for that says first how many downloads it is
    # for: the engine counts them, and is told the command for a part of the list at a time.
    Set-PageFieldText -Window $window -Name $searchField -Text ("part-{0:d3}-" -f $thousandSearched)
    $thousandAgain = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 1000 -and $shown[0].Position -eq 0 -and $shown[0].Text -eq "$newestOfThem Paused"
        })
    Invoke-PageCommand -Window $window -Name "Select all 1,000"
    $allSelected = Wait-PageText -Window $window -Pattern '^All 1,000 selected$' -TimeoutMilliseconds 5000
    $rowSaysSo = Wait-Until -TimeoutMilliseconds 3000 -IntervalMilliseconds 100 -Condition {
        Test-ListRowSelected -Window $window -Position 0
    }
    Add-Check $checks "a button above the list selects everything it shows, the thousand, and the rows say that they are selected" (
        $thousandAgain.Count -gt 0 -and [bool]$allSelected -and [bool]$rowSaysSo) "$allSelected"
    # Pause does nothing for a download that is paused. The engine is asked how many of the
    # thousand it would be for, and the page says that it is for none, and asks nothing.
    $pauseForNone = "Pause does nothing for any download that is listed here."
    Invoke-PageCommand -Window $window -Name "Pause"
    $saysNone = Wait-PageText -Window $window -Pattern ('^' + [regex]::Escape($pauseForNone) + '$') -TimeoutMilliseconds 10000
    # There is nothing to say yes to: the question has the one button that closes it.
    $noAnswerYes = $null -eq (Find-PageButtonLike -Window $window -Pattern '^Pause [\d,]+ downloads?$')
    Invoke-PageCommand -Window $window -Name "Close"
    $questionGone = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 100 -Condition {
        @(Get-PageTexts -Window $window | Where-Object { $_ -eq $pauseForNone }).Count -eq 0
    }
    Add-Check $checks "Pause, for everything that is selected, has the engine count what it would be for, and says that it does nothing for any of these paused downloads" (
        [bool]$saysNone -and $noAnswerYes -and [bool]$questionGone) "'$saysNone'"
    $watch.Restart()
    Invoke-PageCommand -Window $window -Name "Stop"
    $stopAsked = Wait-PageElement -Window $window -Name "Stop 1,000 downloads?" -Kind "Window" -TimeoutMilliseconds 10000
    Invoke-PageCommand -Window $window -Name "Stop 1,000 downloads"
    $stopSaid = Wait-PageText -Window $window -Pattern '^Stop: done for 1,000 downloads\.$' -TimeoutMilliseconds 30000
    $stoppedIn = $watch.ElapsedMilliseconds
    $stoppedRows = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq 1000 -and $shown[0].Position -eq 0 -and $shown[0].Text -eq "$newestOfThem Stopped" -and
            @($shown | Where-Object { $_.Text -notmatch ' Stopped$' }).Count -eq 0
        })
    $stillSelected = @(Get-PageTexts -Window $window | Where-Object { $_ -match ' selected$' })
    Add-Check $checks "Stop, for everything that is selected, says first how many downloads it is for, the thousand; answered with yes, it stops them all, and the page says so and has nothing selected any more" (
        $null -ne $stopAsked -and [bool]$stopSaid -and $stoppedRows.Count -gt 0 -and $stillSelected.Count -eq 0) "'$stopSaid', $stoppedIn ms after the command was pressed; $(Get-RowsSaid -Window $window -Most 1)"
    # Removed, all of them. None is complete, so the question has no box: there is no file of
    # a completed download to delete or to keep.
    Invoke-PageCommand -Window $window -Name "Select all 1,000"
    $allSelectedAgain = Wait-PageText -Window $window -Pattern '^All 1,000 selected$' -TimeoutMilliseconds 5000
    $watch.Restart()
    Invoke-PageCommand -Window $window -Name "Remove"
    $removeAsked = Wait-PageElement -Window $window -Name "Remove 1,000 downloads from the list?" -Kind "Window" -TimeoutMilliseconds 10000
    $boxes = @(Get-PageElements -Window $window | Where-Object { $_.Current.ControlType.ProgrammaticName -eq "ControlType.CheckBox" })
    Invoke-PageCommand -Window $window -Name "Remove 1,000 downloads"
    $removeSaid = Wait-PageText -Window $window -Pattern '^Remove: done for 1,000 downloads\.$' -TimeoutMilliseconds 30000
    $removedIn = $watch.ElapsedMilliseconds
    $noneLeft = Wait-PageText -Window $window -Pattern '^0 found$' -TimeoutMilliseconds 15000
    $leftSaid = Get-CountSaid ($Records - 1000)
    $countedLeft = Wait-PageText -Window $window -Pattern ('^All ' + [regex]::Escape($leftSaid) + '$') -TimeoutMilliseconds 15000
    $pausedLeft = Wait-PageText -Window $window -Pattern ('^Paused ' + [regex]::Escape($leftSaid) + '$') -TimeoutMilliseconds 5000
    Add-Check $checks "Remove, for everything that is selected, asks with no box where none of the downloads is complete; answered with yes, it takes the thousand off the list: the search finds none of them, and the groups count $leftSaid" (
        [bool]$allSelectedAgain -and $null -ne $removeAsked -and $boxes.Count -eq 0 -and [bool]$removeSaid -and [bool]$noneLeft -and
        [bool]$countedLeft -and [bool]$pausedLeft) "'$removeSaid', $removedIn ms after the command was pressed; $noneLeft; $countedLeft; $pausedLeft"

    # The thousand that was removed is not the newest, so the first rows are what they were.
    Set-PageFieldText -Window $window -Name $searchField -Text ""
    $longAgain = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq $Records - 1000 -and $shown[0].Position -eq 0 -and (Test-PartRows -Rows $shown -Count $Records)
        })
    Add-Check $checks "the field emptied, the long list shows the $leftSaid downloads that are left, the newest first as before" ($longAgain.Count -gt 0) "rows the list says it has: $(Get-ListRowCount -Window $window); $(Get-RowsSaid -Window $window -Most 1)"

    # Shown by a group that holds none of them.
    Invoke-PageButtonLike -Window $window -Pattern '^Completed 0$'
    $emptyGroup = Wait-PageText -Window $window -Pattern '^No download is in this group\.$'
    $rowsOfTheGroup = Get-ListRowCount -Window $window
    Add-Check $checks "a group that holds none of them shows the list with its heads and no row, and says that no download is in the group" (
        [bool]$emptyGroup -and $rowsOfTheGroup -eq 0 -and @(Get-ListRows -Window $window).Count -eq 0) "$emptyGroup; rows the list says it has: $rowsOfTheGroup"
    Invoke-PageButtonLike -Window $window -Pattern ('^All ' + [regex]::Escape($leftSaid) + '$')
    $allLong = @(Wait-ListRows -Window $window -TimeoutMilliseconds 15000 -Holds {
            param($shown)
            (Get-ListRowCount -Window $window) -eq $Records - 1000 -and (Test-PartRows -Rows $shown -Count $Records)
        })
    Add-Check $checks "and the first group shows all $leftSaid again" ($allLong.Count -gt 0) (Get-RowsSaid -Window $window -Most 1)

    # The second run ends.
    $watch.Restart()
    $requestCode = Request-ProgramQuit
    $quit = $program.WaitForExit($quitWithin)
    $nothingLeft = Wait-Until -TimeoutMilliseconds 5000 -IntervalMilliseconds 200 -Condition {
        @(Get-RunningPrograms).Count -eq 0 -and @(Get-WebViewProcesses).Count -eq 0
    }
    Add-Check $checks "--quit ends the second run within $($quitWithin / 1000) s, with exit code 0, and no process is left behind" (
        $quit -and $requestCode -eq 0 -and $program.ExitCode -eq 0 -and [bool]$nothingLeft) "$($watch.ElapsedMilliseconds) ms"
    Add-Check $checks "the database of the long list was closed cleanly: no write-ahead log remains" (
        (Test-Path -LiteralPath (Join-Path $longData "dlm.sqlite3")) -and -not (Test-Path -LiteralPath (Join-Path $longData "dlm.sqlite3-wal")))

    # --- What the second test server saw -------------------------------------------------------
    # The addresses of every download that was at rest when a run of the program began are its
    # own. A program that left them alone asked it nothing.
    $accountAtRest = Stop-FaultServer -Server $small
    $small = $null
    $askedThen = "it gave no account"
    if ($null -ne $accountAtRest) {
        $askedThen = "$($accountAtRest.requests) requests at the end"
    }
    Add-Check $checks "the server of the downloads at rest was asked nothing by the program: what is paused, complete or failed is left alone, in a list of a hundred and in one of $recordsSaid, and so is what is stopped or removed" (
        $null -ne $accountAtRest -and [long]$accountAtRest.requests -eq $askedAtRest -and
        [long]$accountAtRest.violations -eq 0) "$askedAtRest requests before the program started; $askedThen"

    # --- What the second run left on record ----------------------------------------------------
    # The engine's own service counts what is in the data folder of that run.
    $service = Start-EngineService -Path $programs.Harness -DataDir $longData
    $null = Send-ServiceHello -Service $service
    $onRecordLong = Get-ServiceResult -Service $service -Method "downloads.counts"
    $endedThen = Stop-EngineService -Service $service
    $service = $null
    Add-Check $checks "the thousand that was stopped and removed is no longer on record: the engine's service counts $leftSaid downloads there, all of them paused" (
        [long]$onRecordLong.all -eq $Records - 1000 -and [long]$onRecordLong.paused -eq $Records - 1000 -and
        [long]$onRecordLong.stopped -eq 0 -and $endedThen.ExitCode -eq 0) "on record: $($onRecordLong.all); paused: $($onRecordLong.paused); stopped: $($onRecordLong.stopped)"
} catch {
    Add-Check $checks "the test ran to its end" $false "$_"
    # Where the test stopped, the window may show why.
    $shown = $null
    if ($null -ne $program -and -not $program.HasExited) {
        $shown = Get-MainWindow -ProcessId $program.Id
    }
    Write-PageDiagnostics -Program $program -Window $shown
} finally {
    Stop-ProgramQuietly
    if ($null -ne $service) {
        Stop-EngineServiceByForce $service
    }
    if ($null -ne $server) {
        $null = Stop-FaultServer -Server $server
    }
    if ($null -ne $small) {
        $null = Stop-FaultServer -Server $small
    }
}

# Everything above ran on the folder of this test. The application's folder of the user must be
# what it was before: not made if it was not there, and no file in it written.
Add-OwnFolderCheck $checks $ownBefore

$exitCode = Complete-CheckList $checks "end-to-end test"
if ($exitCode -ne 0) {
    Write-ProgramLog -Since $startedAt
    if ($longStarted) {
        Write-ProgramLog -Since $startedAt -Below $longBelow
    }
    Write-Host "the folder of this run is kept: $(Hide-UserFolder $folders)"
} else {
    $null = Wait-WebViewEnded
    Remove-RunFolders
}
exit $exitCode
