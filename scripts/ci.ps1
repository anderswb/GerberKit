<#
.SYNOPSIS
    Runs GerberKit's 4-check workspace CI gate with minimal output.
.DESCRIPTION
    Auto-resolves cargo (%USERPROFILE%\.cargo\bin\cargo.exe fallback) and
    MSVC vcvars64.bat if link.exe is missing, runs fmt, clippy, doc, and test,
    and prints one PASS/FAIL line per step (showing output only on failure,
    unless -VerboseOutput is passed).
.EXAMPLE
    .\scripts\ci.ps1
    .\scripts\ci.ps1 -VerboseOutput
#>
param(
    [switch]$VerboseOutput
)

$ErrorActionPreference = "Stop"

function Resolve-CargoPath {
    $cmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $fallback = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
    if (Test-Path $fallback) {
        $cargoDir = Split-Path -Parent $fallback
        $env:PATH = "$cargoDir;$env:PATH"
        return $fallback
    }
    throw "cargo executable not found on PATH or at '$fallback'."
}

function Import-MsvcEnvironment {
    $linkCmd = Get-Command link.exe -ErrorAction SilentlyContinue
    if ($linkCmd -and ($linkCmd.Source -notmatch '\\Git\\')) {
        return
    }
    $candidates = @(
        "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat"
    )
    $vcvars = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $vcvars) {
        Write-Warning "MSVC link.exe not found and no VS 2022 vcvars64.bat located; proceeding anyway."
        return
    }
    $envLines = & cmd.exe /c "`"$vcvars`" >nul && set"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to run vcvars64.bat ('$vcvars'), exit code $LASTEXITCODE."
    }
    foreach ($line in $envLines) {
        $eq = $line.IndexOf("=")
        if ($eq -gt 0) {
            $name = $line.Substring(0, $eq)
            $value = $line.Substring($eq + 1)
            [System.Environment]::SetEnvironmentVariable($name, $value, "Process")
        }
    }
}

function Invoke-CiStep {
    param(
        [string]$Name,
        [string]$CargoExe,
        [string[]]$Arguments,
        [string]$RustDocFlags = $null
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $prevRustDocFlags = $env:RUSTDOCFLAGS
    $hadRustDocFlags = Test-Path Env:RUSTDOCFLAGS
    $prevEap = $ErrorActionPreference
    $output = @()
    $exitCode = 1
    try {
        if ($null -ne $RustDocFlags) {
            $env:RUSTDOCFLAGS = $RustDocFlags
        }
        $ErrorActionPreference = "Continue"
        $raw = & $CargoExe @Arguments 2>&1
        $exitCode = $LASTEXITCODE
        if ($null -ne $raw) {
            $output = @($raw | ForEach-Object { "$_" })
        }
    }
    finally {
        $ErrorActionPreference = $prevEap
        if ($hadRustDocFlags) {
            $env:RUSTDOCFLAGS = $prevRustDocFlags
        }
        else {
            Remove-Item Env:RUSTDOCFLAGS -ErrorAction SilentlyContinue
        }
        $sw.Stop()
    }

    $elapsed = "{0:F1}s" -f $sw.Elapsed.TotalSeconds
    if ($exitCode -eq 0) {
        Write-Host "[PASS] $Name ($elapsed)"
        if ($VerboseOutput -and $output.Count -gt 0) {
            $output | ForEach-Object { Write-Host $_ }
        }
        return $true
    }
    else {
        Write-Host "[FAIL] $Name ($elapsed, exit $exitCode)"
        if ($output.Count -gt 0) {
            $output | ForEach-Object { Write-Host $_ }
        }
        return $false
    }
}

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $cargoExe = Resolve-CargoPath
    Import-MsvcEnvironment

    $steps = @(
        @{
            Name = "fmt"
            Args = @("fmt", "--all", "--", "--check")
            RustDocFlags = $null
        },
        @{
            Name = "clippy"
            Args = @("clippy", "--workspace", "--all-targets", "--offline", "--message-format=short", "--", "-D", "warnings")
            RustDocFlags = $null
        },
        @{
            Name = "doc"
            Args = @("doc", "--workspace", "--no-deps", "--offline")
            RustDocFlags = "-D warnings"
        },
        @{
            Name = "test"
            Args = @("test", "--workspace", "--offline", "--", "-q")
            RustDocFlags = $null
        }
    )

    $passed = 0
    $failed = 0
    foreach ($step in $steps) {
        $ok = Invoke-CiStep -Name $step.Name -CargoExe $cargoExe -Arguments $step.Args -RustDocFlags $step.RustDocFlags
        if ($ok) {
            $passed++
        }
        else {
            $failed++
        }
    }

    Write-Host "CI summary: $passed passed, $failed failed."
    if ($failed -gt 0) {
        exit 1
    }
    exit 0
}
finally {
    Pop-Location
}
