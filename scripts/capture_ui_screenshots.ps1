<#
.SYNOPSIS
    Captures headless Dark & Light theme UI screenshots of GerberKit across all app states.
.EXAMPLE
    .\scripts\capture_ui_screenshots.ps1 -OutDir .\ui_screenshots
.EXAMPLE
    .\scripts\capture_ui_screenshots.ps1 -Wsl -Filter import,settings -Theme dark
.EXAMPLE
    .\scripts\capture_ui_screenshots.ps1 -Wsl -WslSetup -Filter welcome -Theme dark
#>
param(
    [string]$OutDir = "ui_screenshots",
    [string]$Board = "",
    [string]$DiffNew = "",
    [ValidateSet("", "dark", "light")]
    [string]$Theme = "",
    [string]$Filter = "",
    [switch]$Wsl,
    [string]$WslDistro = "",
    [switch]$WslSetup,
    [switch]$Offline
)

$ErrorActionPreference = "Stop"

if ($Wsl) {
    if (-not $PSBoundParameters.ContainsKey("OutDir")) {
        $OutDir = "ui_screenshots/linux"
    }

    function Convert-ToWslPath([string]$PathValue) {
        if ([string]::IsNullOrWhiteSpace($PathValue)) {
            return ""
        }
        # Convert absolute Windows drive paths (e.g. C:\foo\bar) to /mnt/c/foo/bar;
        # leave relative paths relative to the repo root with forward slashes.
        if ($PathValue -match '^[A-Za-z]:[\\/]') {
            $drive = $PathValue.Substring(0, 1).ToLowerInvariant()
            $rest = $PathValue.Substring(2).Replace('\', '/')
            return "/mnt/$drive$rest"
        }
        return $PathValue.Replace('\', '/')
    }

    $wslOutDir = Convert-ToWslPath $OutDir
    $wslBoard = Convert-ToWslPath $Board
    $wslDiffNew = Convert-ToWslPath $DiffNew

    $wslArgs = @()
    if ($WslDistro -ne "") {
        $wslArgs += @("-d", $WslDistro)
    }
    $wslArgs += @("--", "bash", "scripts/capture_ui_screenshots.sh", "--out-dir", $wslOutDir)
    if ($wslBoard -ne "") {
        $wslArgs += @("--board", $wslBoard)
    }
    if ($wslDiffNew -ne "") {
        $wslArgs += @("--diff-new", $wslDiffNew)
    }
    if ($Theme -ne "") {
        $wslArgs += @("--theme", $Theme)
    }
    if ($Filter -ne "") {
        $wslArgs += @("--filter", $Filter)
    }
    if ($WslSetup) {
        $wslArgs += "--setup"
    }
    if ($Offline) {
        $wslArgs += "--offline"
    }

    Write-Host "Capturing GerberKit Linux UI screenshots via WSL into '$OutDir'..."
    & wsl @wslArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
    exit 0
}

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
