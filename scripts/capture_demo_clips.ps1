<#
.SYNOPSIS
    Records headless scripted MP4 + GIF demo clips of GerberKit workflows.
.EXAMPLE
    .\scripts\capture_demo_clips.ps1
    .\scripts\capture_demo_clips.ps1 -Filter "realistic,drc" -Fps 24
#>
param(
    [string]$SiteDir = "site/assets/demos",
    [string]$GifDir = "demo_clips_gif",
    [string]$Board = "reference/samples/packages/TI_ALLEGRO_GERBER_NCDRILL_IPC356_LAUNCHXL-CC1352P_SWRC349.zip",
    [string]$DiffNew = "reference/samples/packages/TI_ALLEGRO_GERBER_NCDRILL_IPC356_LAUNCHXL-CC1352P_SWRC350.zip",
    [ValidateSet("dark", "light")]
    [string]$Theme = "dark",
    [string]$Filter = "",
    [int]$Fps = 24
)

$ErrorActionPreference = "Stop"
$argsList = @(
    "run", "-p", "pcb-ui", "--offline", "--",
    "--capture-demos", $SiteDir,
    "--mp4-dir", $SiteDir,
    "--gif-dir", $GifDir,
    "--theme", $Theme,
    "--fps", $Fps.ToString()
)
if ($Board -ne "" -and (Test-Path $Board)) {
    $argsList += @("--board", $Board)
}
if ($DiffNew -ne "" -and (Test-Path $DiffNew)) {
    $argsList += @("--diff-new", $DiffNew)
}
if ($Filter -ne "") {
    $argsList += @("--filter", $Filter)
}

Write-Host "Recording GerberKit demo clips (MP4 -> '$SiteDir', GIF -> '$GifDir')..."
& cargo @argsList
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
Write-Host "Done! MP4 clips written to '$SiteDir' and GIF clips written to '$GifDir'."
