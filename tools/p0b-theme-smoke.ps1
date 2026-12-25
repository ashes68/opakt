[CmdletBinding()]
param(
    [int]$Port = 9226,
    [string]$AppPath = "",
    [string]$OutputJson = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
if (-not $OutputJson) { $OutputJson = Join-Path $root "p0b-theme-smoke.json" }
$scriptMjs = Join-Path $root "tools\p0b-theme-smoke.mjs"
$shotDir = Join-Path $root "docs\screenshots"

if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath" }
if (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) {
    throw "An opakt-desktop process is already running; refusing to start another instance."
}
if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; refusing to reuse it."
}

$baselinePids = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$oldArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$process = $null
$raw = ""
$exitCode = 1

try {
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
    $nodeOut = cmd /c "node `"$scriptMjs`" $Port `"$shotDir`" $($process.Id) 2>&1"
    $exitCode = $LASTEXITCODE
    $raw = ($nodeOut | ForEach-Object { "$_" }) -join "`n"
} catch {
    $raw = $_.Exception.Message
    $exitCode = 1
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

$parsed = try { $raw | ConvertFrom-Json } catch { [ordered]@{ ok = $false; raw = $raw } }
$out = [ordered]@{
    ok = ($exitCode -eq 0 -and $parsed.ok)
    exitCode = $exitCode
    cleanup = [ordered]@{ opaktStillRunning = [bool](Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) }
    result = $parsed
}
Set-Content -LiteralPath $OutputJson -Value ($out | ConvertTo-Json -Depth 10) -Encoding utf8
Write-Output "themeSmoke ok=$($out.ok) exit=$exitCode"
if (-not $out.ok) { $raw }
if ($out.ok) { exit 0 } else { exit 1 }