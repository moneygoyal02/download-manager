<#
.SYNOPSIS
    Shows, and on request removes, what the development build has stored on this machine.

.DESCRIPTION
    Everything the program writes is in one folder below the local application data folder, named
    after the identifier in tauri.conf.json: its database, its logs and its cache, which includes
    the system WebView's own folder. Since step 11 of Phase 5A the program holds the download
    engine, and the folder also holds what the engine keeps: the snapshots of the database, the
    file that carries the lock of the data folder, the key of stored sign-ins once one is stored,
    sealed by Windows for the user, and the partial file of a download whose own folder is
    synchronised by a cloud client, until that download is complete. A completed file is never
    kept there.

    Without arguments the script only lists that folder and the size of each part. With -Remove it
    deletes the folder. It refuses while the program is running, and it never touches anything
    outside that one folder.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\clean-dev-data.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\clean-dev-data.ps1 -Remove
#>
[CmdletBinding()]
param(
    [switch]$Remove
)

. (Join-Path $PSScriptRoot "common.ps1")

$identifier = (Get-ShellConfiguration).identifier
$folder = Get-ApplicationFolder

# The folder must be exactly <local application data>\<identifier>, and the identifier must look
# like one. Anything else is a mistake in the configuration, and nothing is removed.
$expectedParent = [IO.Path]::GetFullPath($env:LOCALAPPDATA).TrimEnd("\")
$actualParent = [IO.Path]::GetFullPath((Split-Path -Parent $folder)).TrimEnd("\")
if ($identifier -notmatch '^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$' -or $actualParent -ne $expectedParent) {
    throw "Refusing to work on '$folder': it is not the application's folder below the local application data folder."
}

if (-not (Test-Path -LiteralPath $folder)) {
    Write-Host "Nothing is stored: $folder does not exist."
    exit 0
}

function Get-FolderSize {
    param([Parameter(Mandatory)][string]$Path)
    $measured = Get-ChildItem -LiteralPath $Path -Recurse -Force -File -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum
    return [pscustomobject]@{ Files = $measured.Count; Bytes = [long]$measured.Sum }
}

Write-Host $folder
foreach ($part in @(Get-ChildItem -LiteralPath $folder -Force)) {
    if ($part.PSIsContainer) {
        $size = Get-FolderSize -Path $part.FullName
        Write-Host ("  {0,-12} {1,7} files {2,10:N1} MB" -f $part.Name, $size.Files, ($size.Bytes / 1MB))
    } else {
        Write-Host ("  {0,-12} {1,7} file  {2,10:N1} MB" -f $part.Name, 1, ($part.Length / 1MB))
    }
}
$total = Get-FolderSize -Path $folder
Write-Host ("  {0,-12} {1,7} files {2,10:N1} MB" -f "total", $total.Files, ($total.Bytes / 1MB))

if (-not $Remove) {
    Write-Host "Nothing was removed. Run again with -Remove to delete this folder."
    exit 0
}

Assert-ProgramNotRunning
if (@(Get-WebViewProcesses).Count -gt 0) {
    throw "The system WebView is still using this folder. Wait a moment and try again."
}
Remove-Item -LiteralPath $folder -Recurse -Force
Write-Host "Removed $folder"
