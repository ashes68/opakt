[CmdletBinding()]
param(
    [string]$AppPath = "",
    [string]$OutputJson = "",
    [switch]$AllowExisting
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
if (-not $OutputJson) { $OutputJson = Join-Path $root "p0b-adaptive-smoke.json" }
$scriptMjs = Join-Path $root "tools\p0b-adaptive-smoke.mjs"
$shotDir = Join-Path $root "docs\screenshots"

if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath" }

function Invoke-OneMode {
    param(
        [int]$Port,
        [bool]$DisableGpu,
        [string]$ModeName
    )
    if (-not $AllowExisting -and (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue)) {
        throw "An opakt-desktop process is already running; refusing to start another instance."
    }
    if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
        throw "Port $Port is already listening; refusing to reuse it."
    }

    $udfPath = Join-Path $env:TEMP ("opakt-adaptive-udf-" + $ModeName + "-" + $Port)
    if (Test-Path -LiteralPath $udfPath) { Remove-Item -LiteralPath $udfPath -Recurse -Force -ErrorAction SilentlyContinue }
    $oldArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
    $oldUdf = $env:WEBVIEW2_USER_DATA_FOLDER
    $process = $null
    $raw = ""
    $exitCode = 1
    try {
        $env:WEBVIEW2_USER_DATA_FOLDER = $udfPath
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = if ($DisableGpu) { "--remote-debugging-port=$Port --disable-gpu" } else { "--remote-debugging-port=$Port" }
        $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
        $nodeOut = & node $scriptMjs $Port $shotDir $ModeName 2>&1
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
        # Only stop WebView2 processes belonging to THIS test's dedicated user data folder.
        $testWv = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($udfPath) })
        foreach ($p in $testWv) {
            try { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue } catch {}
        }
        if ($null -eq $oldArgs) {
            Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
        } else {
            $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldArgs
        }
        if ($null -eq $oldUdf) {
            Remove-Item Env:WEBVIEW2_USER_DATA_FOLDER -ErrorAction SilentlyContinue
        } else {
            $env:WEBVIEW2_USER_DATA_FOLDER = $oldUdf
        }
        Start-Sleep -Milliseconds 500
        Remove-Item -LiteralPath $udfPath -Recurse -Force -ErrorAction SilentlyContinue
    }
    [ordered]@{
        mode = $ModeName
        disableGpuFlag = $DisableGpu
        exitCode = $exitCode
        result = $(try { $raw | ConvertFrom-Json } catch { [ordered]@{ ok = $false; raw = $raw } })
    }
}

$responsive = Invoke-OneMode -Port 9224 -DisableGpu $false -ModeName "responsive"
$lite = Invoke-OneMode -Port 9225 -DisableGpu $true -ModeName "lite"

$summary = [ordered]@{
    ok = ($responsive.exitCode -eq 0 -and $lite.exitCode -eq 0 -and $responsive.result.ok -and $lite.result.ok)
    checkedAt = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
    responsive = $responsive
    softwareRender = $lite
    cleanup = [ordered]@{
        opaktStillRunning = [bool](Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue)
    }
}

$json = $summary | ConvertTo-Json -Depth 12
Set-Content -LiteralPath $OutputJson -Value $json -Encoding utf8
Write-Output "adaptive ok=$($summary.ok) responsiveExit=$($responsive.exitCode) liteExit=$($lite.exitCode)"
if ($responsive.exitCode -ne 0) { $responsive.result | ConvertTo-Json -Depth 8 }
if ($lite.exitCode -ne 0) { $lite.result | ConvertTo-Json -Depth 8 }
if ($summary.ok) { exit 0 } else { exit 1 }