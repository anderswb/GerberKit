<#
.SYNOPSIS
    Captures headless Dark & Light theme UI screenshots of GerberKit across all app states.
.EXAMPLE
    .\scripts\capture_ui_screenshots.ps1 -OutDir .\ui_screenshots
#>
param(
    [string]$OutDir = "ui_screenshots",
    [string]$Board = "",
    [string]$DiffNew = "",
    [ValidateSet("", "dark", "light")]
    [string]$Theme = "",
    [string]$Filter = ""
)

$ErrorActionPreference = "Stop"
$argsList = @("run", "-p", "pcb-ui", "--offline", "--", "--capture-ui", $OutDir)
if ($Board -ne "") {
    $argsList += @("--board", $Board)
}
if ($DiffNew -ne "") {
    $argsList += @("--diff-new", $DiffNew)
}
if ($Theme -ne "") {
    $argsList += @("--theme", $Theme)
}
if ($Filter -ne "") {
    $argsList += @("--filter", $Filter)
}

Write-Host "Capturing GerberKit UI screenshots into '$OutDir'..."
& cargo @argsList
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
Write-Host "Done! Open '$OutDir\index.html' (or '$OutDir\README.md') to browse screenshots under '$OutDir\dark' and '$OutDir\light'."
