[CmdletBinding()]
param(
    [int]$Port = 9227,
    [string]$AppPath = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
$scriptMjs = Join-Path $root "tools\p0b-capture-desktop-shots.mjs"
$shotDir = Join-Path $root "docs\screenshots"

if (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) {
    throw "An opakt-desktop process is already running."
}

$baselinePids = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$oldArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$process = $null

try {
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
    $out = cmd /c "node `"$scriptMjs`" $Port `"$shotDir`" 2>&1"
    $code = $LASTEXITCODE
    $out
} finally {
    if ($process -and -not $process.HasExited) {
        try { Stop-Process -Id $process.Id -ErrorAction SilentlyContinue } catch {}
        for ($i = 0; $i -lt 20; $i++) {
            if ($process.HasExited) { break }
            Start-Sleep -Milliseconds 250
        }
        if (-not $process.HasExited) {
            try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch {}
        }
    }
    Start-Sleep -Milliseconds 800
    $remaining = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | Where-Object { $baselinePids -notcontains $_.Id })
    foreach ($p in $remaining) {
        try { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } catch {}
    }
    if ($null -eq $oldArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldArgs
    }
}

if ($code -ne 0) { exit $code } else { exit 0 }