# End-to-end verification for Opakt aligned with Pakt 1.0 (XZ profiles, concurrency,
# STORE fallback and execution summaries) with real native dialogs and real engine I/O.
# Usage: pwsh -NoProfile -File tools/pakt-1-0-pack-e2e.ps1 [-AppPath ...] [-Port 9275]
[CmdletBinding()]
param(
    [int]$Port = 9275,
    [string]$AppPath = "",
    [string]$OutputJson = "",
    [string]$ShotDir = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\release\opakt-desktop.exe" }
if (-not $OutputJson) { $OutputJson = Join-Path $env:TEMP ("opakt-pakt10-e2e-" + [guid]::NewGuid().ToString("N") + ".json") }
if (-not $ShotDir) { $ShotDir = Join-Path $root "docs\screenshots" }
$e2eMjs = Join-Path $root "tools\pakt-1-0-pack-e2e.mjs"
$responderPs1 = Join-Path $root "tools\p0c-dialog-responder.ps1"

if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath (run npm run tauri build first)" }
if (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) {
    throw "An opakt-desktop process is already running; refusing to start another instance."
}
if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; refusing to reuse it."
}
New-Item -ItemType Directory -Force -Path $ShotDir | Out-Null

$workDir = Join-Path $env:TEMP ("opakt_pakt10_e2e_" + [guid]::NewGuid().ToString("N").Substring(0, 12))
$inputDir = Join-Path $workDir "inputs"
$extractDir = Join-Path $workDir "extract_out"
New-Item -ItemType Directory -Path $inputDir -Force | Out-Null
New-Item -ItemType Directory -Path $extractDir -Force | Out-Null

# 16 MiB compressible text and 4 MiB incompressible random binary.
$line = "Opakt Pakt 1.0 concurrency alignment corpus line with mixed English text and numbers 0123456789.`r`n"
$writer = [System.IO.StreamWriter]::new((Join-Path $inputDir "big_a.txt"), $false, [System.Text.UTF8Encoding]::new($false))
for ($i = 0; $i -lt 165000; $i++) { $writer.Write($line) }
$writer.Close()

$rng = [System.Random]::new(12345)
$binBytes = New-Object byte[] (4 * 1024 * 1024)
$rng.NextBytes($binBytes)
[System.IO.File]::WriteAllBytes((Join-Path $inputDir "random_b.bin"), $binBytes)

# Strict isolation of real user state (Tauri app_data_dir ignores APPDATA env on Windows).
$realCacheDir = Join-Path ([Environment]::GetFolderPath("ApplicationData")) "io.github.ashes68.opakt\changelog"
$realCacheFile = Join-Path $realCacheDir "changelog-cache-v1.json"
$realCacheBackup = Join-Path $workDir "real-cache-backup.json"
$hadRealCache = Test-Path -LiteralPath $realCacheFile

$baselinePids = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$oldArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$oldUdf = $env:WEBVIEW2_USER_DATA_FOLDER
$oldAppData = $env:APPDATA
$appProc = $null
$responderProc = $null
$exitCode = 1

try {
    if ($hadRealCache) { Move-Item -LiteralPath $realCacheFile -Destination $realCacheBackup -Force }
    New-Item -ItemType Directory -Force -Path (Join-Path $workDir "appdata") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $workDir "webview2") | Out-Null

    $env:APPDATA = Join-Path $workDir "appdata"
    $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $workDir "webview2"
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"

    $appProc = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru

    $responderArgs = @(
        "-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden",
        "-File", "`"$responderPs1`"",
        "-OwnerPid", "$($appProc.Id)", "-WorkDir", "`"$workDir`"", "-TimeoutSeconds", "220"
    )
    $responderProc = Start-Process -FilePath "powershell.exe" -ArgumentList $responderArgs -PassThru -WindowStyle Hidden

    $nodeOut = cmd /c "node `"$e2eMjs`" $Port `"$workDir`" `"$OutputJson`" `"$ShotDir`" 2>&1"
    $exitCode = $LASTEXITCODE
    $nodeOut | ForEach-Object { Write-Host $_ }
} catch {
    Write-Host "E2E exception: $($_.Exception.Message)"
    $exitCode = 1
} finally {
    if ($appProc -and -not $appProc.HasExited) {
        Stop-Process -Id $appProc.Id -Force -ErrorAction SilentlyContinue
    }
    if ($responderProc -and -not $responderProc.HasExited) {
        Stop-Process -Id $responderProc.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 1000
    $remaining = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | Where-Object { $baselinePids -notcontains $_.Id -and ($_.CommandLine -eq $null -or $_.Path -eq $null) })
    foreach ($p in @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($workDir) })) {
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
    }

    # Restore real cache to exact original state.
    if (Test-Path -LiteralPath $realCacheFile) { Remove-Item -LiteralPath $realCacheFile -Force -ErrorAction SilentlyContinue }
    if ($hadRealCache -and (Test-Path -LiteralPath $realCacheBackup)) {
        Move-Item -LiteralPath $realCacheBackup -Destination $realCacheFile -Force -ErrorAction SilentlyContinue
    }

    if ($null -eq $oldArgs) { Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldArgs }
    if ($null -eq $oldUdf) { Remove-Item Env:WEBVIEW2_USER_DATA_FOLDER -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_USER_DATA_FOLDER = $oldUdf }
    if ($null -eq $oldAppData) { Remove-Item Env:APPDATA -ErrorAction SilentlyContinue } else { $env:APPDATA = $oldAppData }

    if ($exitCode -eq 0 -and (Test-Path -LiteralPath $workDir)) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    } elseif (Test-Path -LiteralPath $workDir) {
        Write-Host "Kept diagnostic workspace: $workDir"
    }
}

exit $exitCode
