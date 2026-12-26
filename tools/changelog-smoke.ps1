[CmdletBinding()]
param(
    [int]$Port = 9237,
    [string]$AppPath = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath (run cargo build -p opakt-desktop first)" }

if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; pass a different -Port."
}

$tmpRoot = Join-Path $env:TEMP ("opakt-cl-smoke-" + [guid]::NewGuid().ToString("N").Substring(0, 10))
$isolatedAppData = Join-Path $tmpRoot "appdata"
$isolatedWebView = Join-Path $tmpRoot "webview2"
New-Item -ItemType Directory -Force -Path $isolatedAppData | Out-Null
New-Item -ItemType Directory -Force -Path $isolatedWebView | Out-Null

# Track real on-disk cache file so a sync test never leaves residue in a user's real profile.
$realCacheDir = Join-Path $env:APPDATA "io.github.ashes68.opakt\changelog"
$realCacheFile = Join-Path $realCacheDir "changelog-cache-v1.json"
$hadRealCacheDir = Test-Path -LiteralPath $realCacheDir
$hadRealCacheFile = Test-Path -LiteralPath $realCacheFile
$backupBytes = $null
if ($hadRealCacheFile) { $backupBytes = [System.IO.File]::ReadAllBytes($realCacheFile) }

$oldAdditionalArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$oldUserDataFolder = $env:WEBVIEW2_USER_DATA_FOLDER
$oldAppData = $env:APPDATA
$oldSmokeTmp = $env:OPAKT_SMOKE_TMP
$oldRealAppData = $env:OPAKT_REAL_APPDATA

$process = $null
$viteProc = $null
$viteStarted = $false
$exitCode = 1

try {
    # A plain `cargo build` (dev profile) embeds devUrl (http://localhost:1420) in Tauri 2.
    # Provide Vite only when port 1420 is not already served; never stop a user-owned server.
    $devServerAlreadyUp = $null -ne (Get-NetTCPConnection -LocalPort 1420 -State Listen -ErrorAction SilentlyContinue)
    if (-not $devServerAlreadyUp) {
        $viteBin = Join-Path $root "apps\desktop\node_modules\vite\bin\vite.js"
        if (-not (Test-Path -LiteralPath $viteBin)) { throw "Vite not found at $viteBin; run npm ci in apps/desktop first." }
        $viteProc = Start-Process -FilePath "node" -ArgumentList @($viteBin, "--port", "1420", "--strictPort") -WorkingDirectory (Join-Path $root "apps\desktop") -PassThru -WindowStyle Hidden
        $viteStarted = $true
        $ready = $false
        for ($i = 0; $i -lt 50; $i++) {
            if (Get-NetTCPConnection -LocalPort 1420 -State Listen -ErrorAction SilentlyContinue) { $ready = $true; break }
            Start-Sleep -Milliseconds 300
        }
        if (-not $ready) { throw "Vite dev server did not become ready on port 1420" }
    }
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $env:WEBVIEW2_USER_DATA_FOLDER = $isolatedWebView
    $env:APPDATA = $isolatedAppData
    $env:OPAKT_SMOKE_TMP = $tmpRoot
    $env:OPAKT_REAL_APPDATA = $oldAppData

    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
    & node (Join-Path $root "tools\changelog-smoke.mjs") $Port
    $exitCode = $LASTEXITCODE
} catch {
    Write-Output $_.Exception.Message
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
    Start-Sleep -Milliseconds 600
    if ($viteStarted -and $viteProc -and -not $viteProc.HasExited) {
        try { Stop-Process -Id $viteProc.Id -Force -ErrorAction SilentlyContinue } catch {}
    }
    # Only terminate WebView2 processes belonging to this isolated smoke user-data folder.
    $webViews = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($tmpRoot) })
    foreach ($wv in $webViews) {
        try { Stop-Process -Id $wv.ProcessId -Force -ErrorAction SilentlyContinue } catch {}
    }

    # Restore exact pre-test cache state.
    try {
        if ($hadRealCacheFile -and $null -ne $backupBytes) {
            New-Item -ItemType Directory -Force -Path $realCacheDir | Out-Null
            [System.IO.File]::WriteAllBytes($realCacheFile, $backupBytes)
        } elseif (-not $hadRealCacheFile -and (Test-Path -LiteralPath $realCacheFile)) {
            Remove-Item -LiteralPath $realCacheFile -Force -ErrorAction SilentlyContinue
        }
        if (-not $hadRealCacheDir -and (Test-Path -LiteralPath $realCacheDir)) {
            $remaining = @(Get-ChildItem -LiteralPath $realCacheDir -Force -ErrorAction SilentlyContinue)
            if ($remaining.Count -eq 0) {
                Remove-Item -LiteralPath $realCacheDir -Force -ErrorAction SilentlyContinue
            }
        }
        if (Test-Path -LiteralPath $tmpRoot) {
            Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    } catch {}

    if ($null -eq $oldAdditionalArgs) { Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldAdditionalArgs }
    if ($null -eq $oldUserDataFolder) { Remove-Item Env:WEBVIEW2_USER_DATA_FOLDER -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_USER_DATA_FOLDER = $oldUserDataFolder }
    if ($null -eq $oldAppData) { Remove-Item Env:APPDATA -ErrorAction SilentlyContinue } else { $env:APPDATA = $oldAppData }
    if ($null -eq $oldSmokeTmp) { Remove-Item Env:OPAKT_SMOKE_TMP -ErrorAction SilentlyContinue } else { $env:OPAKT_SMOKE_TMP = $oldSmokeTmp }
    if ($null -eq $oldRealAppData) { Remove-Item Env:OPAKT_REAL_APPDATA -ErrorAction SilentlyContinue } else { $env:OPAKT_REAL_APPDATA = $oldRealAppData }
}

exit $exitCode
