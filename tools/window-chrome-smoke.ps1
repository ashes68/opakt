[CmdletBinding()]
param(
    [int]$Port = 9239,
    [string]$AppPath = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath (run cargo build -p opakt-desktop first)" }

if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; pass a different -Port."
}

$tmpRoot = Join-Path $env:TEMP ("opakt-wc-smoke-" + [guid]::NewGuid().ToString("N").Substring(0, 10))
$isolatedAppData = Join-Path $tmpRoot "appdata"
$isolatedWebView = Join-Path $tmpRoot "webview2"
$closeSignal = Join-Path $tmpRoot "close-signal.txt"
New-Item -ItemType Directory -Force -Path $isolatedAppData | Out-Null
New-Item -ItemType Directory -Force -Path $isolatedWebView | Out-Null

$oldAdditionalArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$oldUserDataFolder = $env:WEBVIEW2_USER_DATA_FOLDER
$oldAppData = $env:APPDATA
$oldCloseSignal = $env:OPAKT_CLOSE_SIGNAL

$process = $null
$viteProc = $null
$viteStarted = $false
$exitCode = 1

try {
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
    $env:OPAKT_CLOSE_SIGNAL = $closeSignal

    $stderrFile = Join-Path $tmpRoot "stderr.log"
    $stdoutFile = Join-Path $tmpRoot "stdout.log"
    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru -RedirectStandardError $stderrFile -RedirectStandardOutput $stdoutFile
    Start-Sleep -Milliseconds 1000
    if ($process.HasExited) { throw "App exited prematurely with code $($process.ExitCode)" }

    & node (Join-Path $root "tools\window-chrome-smoke.mjs") $Port $process.Id
    $nodeExit = $LASTEXITCODE
    if (Test-Path -LiteralPath $stderrFile) {
        $stderrText = Get-Content -LiteralPath $stderrFile -Raw
        if ($stderrText -match 'window-chrome') { Write-Output "STDERR: $stderrText" }
    }
    if ($nodeExit -ne 0) { throw "window-chrome-smoke.mjs failed with exit code $nodeExit" }

    # Verify process-level graceful exit after clicking custom close button.
    if (-not (Test-Path -LiteralPath $closeSignal)) { throw "Close click signal file was not written" }
    $exited = $process.WaitForExit(5000)
    if (-not $exited) { throw "App process did not exit within 5s after clicking custom close button" }
    Write-Output "  PASS  点击自绘「关闭」按钮后应用进程在 5 秒内优雅退出"

    $webviewsGone = $false
    for ($i = 0; $i -lt 20; $i++) {
        $webViews = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -and $_.CommandLine.Contains($tmpRoot) })
        if ($webViews.Count -eq 0) { $webviewsGone = $true; break }
        Start-Sleep -Milliseconds 250
    }
    if (-not $webviewsGone) { throw "Orphan WebView2 processes remained after close button exit" }
    Write-Output "  PASS  关闭后该实例的 WebView2 子进程全部退出、无残留"
    $exitCode = 0
} catch {
    Write-Output "WINDOW CHROME SMOKE ERROR: $($_.Exception.Message)"
    $exitCode = 1
} finally {
    if ($process -and -not $process.HasExited) {
        try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch {}
    }
    Start-Sleep -Milliseconds 500
    if ($viteStarted -and $viteProc -and -not $viteProc.HasExited) {
        try { Stop-Process -Id $viteProc.Id -Force -ErrorAction SilentlyContinue } catch {}
    }
    $webViews = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($tmpRoot) })
    foreach ($wv in $webViews) {
        try { Stop-Process -Id $wv.ProcessId -Force -ErrorAction SilentlyContinue } catch {}
    }
    try {
        if (Test-Path -LiteralPath $tmpRoot) {
            Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    } catch {}

    if ($null -eq $oldAdditionalArgs) { Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldAdditionalArgs }
    if ($null -eq $oldUserDataFolder) { Remove-Item Env:WEBVIEW2_USER_DATA_FOLDER -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_USER_DATA_FOLDER = $oldUserDataFolder }
    if ($null -eq $oldAppData) { Remove-Item Env:APPDATA -ErrorAction SilentlyContinue } else { $env:APPDATA = $oldAppData }
    if ($null -eq $oldCloseSignal) { Remove-Item Env:OPAKT_CLOSE_SIGNAL -ErrorAction SilentlyContinue } else { $env:OPAKT_CLOSE_SIGNAL = $oldCloseSignal }
}

exit $exitCode
