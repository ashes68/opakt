# Opakt Settings / About / File Association / Single-Instance Open smoke launcher.
# Usage: pwsh -NoProfile -File tools/settings-about-smoke.ps1 [-Port 9241]
#
# Safety:
# - Refuses to run if another opakt-desktop.exe is already running (avoids touching user sessions
#   and avoids colliding on the global single-instance mutex).
# - Exports and restores touched HKCU registry keys (all 14 supported extensions, Opakt.Archive, Applications\opakt-desktop.exe,
#   Software\Opakt, RegisteredApplications value) in `finally`, then notifies Shell association change.
# - Backups and restores real settings.json and changelog cache files in the user profile, and removes
#   any temporary helper source before exiting.

param(
    [int]$Port = 9241
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$AppPath = Join-Path $root "target\debug\opakt-desktop.exe"
if (-not (Test-Path -LiteralPath $AppPath)) {
    throw "Debug binary not found: $AppPath (run cargo build --offline -p opakt-desktop first)"
}

$existingOpakt = @(Get-CimInstance Win32_Process -Filter "Name='opakt-desktop.exe'" -ErrorAction SilentlyContinue)
if ($existingOpakt.Count -gt 0) {
    throw "Found $($existingOpakt.Count) running opakt-desktop.exe instance(s). Please close them first so the single-instance mutex is free."
}

# Check that debugging ports are free.
foreach ($p in @($Port, ($Port + 1))) {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $p)
    try {
        $listener.Start()
        $listener.Stop()
    } catch {
        throw "Port $p is already in use. Choose a different -Port."
    }
}

$oldAppData = $env:APPDATA
$oldRealAppData = $env:OPAKT_REAL_APPDATA
$oldSmokeTmp = $env:OPAKT_SMOKE_TMP
$oldUserDataFolder = $env:WEBVIEW2_USER_DATA_FOLDER
$oldAdditionalArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS

$tmpRoot = Join-Path $env:TEMP ("opakt-sa-smoke-" + [guid]::NewGuid().ToString("N"))
$regBackupDir = Join-Path $tmpRoot "reg-backup"
New-Item -ItemType Directory -Path (Join-Path $tmpRoot "appdata") -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $tmpRoot "webview2") -Force | Out-Null
New-Item -ItemType Directory -Path $regBackupDir -Force | Out-Null

$realAppDataDir = $oldAppData
$realCacheDir = Join-Path $realAppDataDir "io.github.ashes68.opakt"
$realSettingsFile = Join-Path $realCacheDir "settings.json"
$hadRealSettingsFile = Test-Path -LiteralPath $realSettingsFile
$backupSettingsBytes = if ($hadRealSettingsFile) { [System.IO.File]::ReadAllBytes($realSettingsFile) } else { $null }

$realCacheFile = Join-Path $realCacheDir "changelog\changelog-cache-v1.json"
$hadRealCacheFile = Test-Path -LiteralPath $realCacheFile
$backupCacheBytes = if ($hadRealCacheFile) { [System.IO.File]::ReadAllBytes($realCacheFile) } else { $null }

# Registry backup helper (reg.exe export is locale-independent and preserves exact binary values).
function Backup-RegKey([string]$subKey, [string]$fileName) {
    $psPath = "HKCU:\" + $subKey
    $existed = Test-Path -LiteralPath $psPath
    $regPath = "HKCU\" + $subKey
    $outFile = Join-Path $regBackupDir $fileName
    if ($existed) {
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        & reg.exe export $regPath $outFile /y *> $null
        $ErrorActionPreference = $prevEap
    }
    return [pscustomobject]@{ Existed = $existed; File = $outFile; SubKey = $subKey }
}

$regTargets = @(
    (Backup-RegKey "Software\Classes\.pakt" "pakt.reg"),
    (Backup-RegKey "Software\Classes\.zip" "zip.reg"),
    (Backup-RegKey "Software\Classes\.7z" "sevenz.reg"),
    (Backup-RegKey "Software\Classes\.rar" "rar.reg"),
    (Backup-RegKey "Software\Classes\.tar" "tar.reg"),
    (Backup-RegKey "Software\Classes\.tar.gz" "tar_gz.reg"),
    (Backup-RegKey "Software\Classes\.tgz" "tgz.reg"),
    (Backup-RegKey "Software\Classes\.tar.xz" "tar_xz.reg"),
    (Backup-RegKey "Software\Classes\.txz" "txz.reg"),
    (Backup-RegKey "Software\Classes\.tar.zst" "tar_zst.reg"),
    (Backup-RegKey "Software\Classes\.tzst" "tzst.reg"),
    (Backup-RegKey "Software\Classes\.tar.bz2" "tar_bz2.reg"),
    (Backup-RegKey "Software\Classes\.tbz2" "tbz2.reg"),
    (Backup-RegKey "Software\Classes\.tbz" "tbz.reg"),
    (Backup-RegKey "Software\Classes\Opakt.Archive" "progid.reg"),
    (Backup-RegKey "Software\Classes\Applications\opakt-desktop.exe" "app-exe.reg"),
    (Backup-RegKey "Software\Opakt" "opakt-sw.reg")
)
$hadRegisteredAppValue = $null -ne (Get-ItemProperty -LiteralPath "HKCU:\Software\Classes\RegisteredApplications" -Name "Opakt" -ErrorAction SilentlyContinue)

# C# helper to notify Shell association change after registry restore.
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class OpaktShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(uint wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@

# Track Vite dev server (debug exe loads http://localhost:1420).
$viteStarted = $false
$viteProc = $null
$portInUse = $false
try {
    $client = [System.Net.Sockets.TcpClient]::new("127.0.0.1", 1420)
    $client.Close()
    $portInUse = $true
} catch {
    $portInUse = $false
}
if (-not $portInUse) {
    $viteStarted = $true
    $vitePath = Join-Path $root "apps\desktop\node_modules\vite\bin\vite.js"
    if (-not (Test-Path -LiteralPath $vitePath)) { throw "Vite not found at $vitePath; run npm ci in apps/desktop first." }
    $viteProc = Start-Process -FilePath "node" -ArgumentList @($vitePath, "--port", "1420", "--strictPort") -WorkingDirectory (Join-Path $root "apps\desktop") -PassThru -WindowStyle Hidden
    $ready = $false
    for ($i = 0; $i -lt 50; $i++) {
        if (Get-NetTCPConnection -LocalPort 1420 -State Listen -ErrorAction SilentlyContinue) { $ready = $true; break }
        Start-Sleep -Milliseconds 300
    }
    if (-not $ready) { throw "Vite dev server did not become ready on port 1420" }
}

$fixtureDir = Join-Path $env:TEMP "opakt-sa-fixtures"
$firstPakt = Join-Path $fixtureDir "first-smoke.pakt"
$secondPakt = Join-Path $fixtureDir "second-smoke.pakt"
$exampleRelPath = "crates/opakt-bridge/examples/__opakt_sa_smoke_gen.rs"
$exampleFullPath = Join-Path $root $exampleRelPath
$exampleDirCreated = -not (Test-Path -LiteralPath (Split-Path $exampleFullPath -Parent))

function Stop-SmokeProcess($proc, [string]$label) {
    if ($null -eq $proc) { return }
    try { $proc.Refresh() } catch { return }
    if ($proc.HasExited) { return }
    try { $null = $proc.CloseMainWindow() } catch {}
    for ($i = 0; $i -lt 24; $i++) {
        if ($proc.HasExited) { break }
        Start-Sleep -Milliseconds 250
    }
    if (-not $proc.HasExited) {
        Write-Output "[$label] graceful close timed out, forcing termination"
        try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
        Start-Sleep -Milliseconds 800
    }
}

function Stop-SmokeWebViews {
    $webViews = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($tmpRoot) })
    foreach ($wv in $webViews) {
        try { Stop-Process -Id $wv.ProcessId -Force -ErrorAction SilentlyContinue } catch {}
    }
}

function Stop-OtherOpaktProcessesByPath {
    # Remove only leftover processes launched from THIS debug binary path (never touch installed builds).
    $leftover = @(Get-CimInstance Win32_Process -Filter "Name='opakt-desktop.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.ExecutablePath -and ([string]::Equals($_.ExecutablePath, $AppPath, [StringComparison]::OrdinalIgnoreCase)) })
    foreach ($p in $leftover) {
        try { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue } catch {}
    }
}

$exitCode = 1
$process = $null
$pPhase2Main = $null
$pSecond = $null

try {
    # Generate fresh real .pakt fixtures via temporary bridge example (deleted in finally).
    if (Test-Path -LiteralPath $fixtureDir) { Remove-Item -LiteralPath $fixtureDir -Recurse -Force }
    New-Item -ItemType Directory -Path (Split-Path $exampleFullPath -Parent) -Force | Out-Null
    $genSource = @'
use opakt_bridge::{OpaktService, PackOptionsDto};
use std::path::PathBuf;

fn main() {
    let out_dir = PathBuf::from(std::env::args().nth(1).expect("output dir required"));
    std::fs::create_dir_all(&out_dir).expect("create output dir");
    let service = OpaktService::new();

    let src_a = out_dir.join("src_alpha");
    std::fs::create_dir_all(&src_a).unwrap();
    std::fs::write(src_a.join("alpha-hello.txt"), b"Hello from first archive (alpha)\n").unwrap();
    let s1 = service.register_pack_source(src_a).unwrap();
    let o1 = service.register_pack_output(out_dir.join("first-smoke.pakt")).unwrap();
    service
        .pack_archive_controlled(&[s1.source_id], &o1.output_id, false, None, &PackOptionsDto::default(), |_| {})
        .unwrap();

    let src_b = out_dir.join("src_beta");
    std::fs::create_dir_all(&src_b).unwrap();
    std::fs::write(src_b.join("beta-world.txt"), b"Hello from second archive (beta)\n").unwrap();
    let s2 = service.register_pack_source(src_b).unwrap();
    let o2 = service.register_pack_output(out_dir.join("second-smoke.pakt")).unwrap();
    service
        .pack_archive_controlled(&[s2.source_id], &o2.output_id, false, None, &PackOptionsDto::default(), |_| {})
        .unwrap();
    println!("fixtures ready");
}
'@
    [System.IO.File]::WriteAllText($exampleFullPath, $genSource, (New-Object System.Text.UTF8Encoding($false)))
    Push-Location $root
    try {
        & cargo run --offline -q -p opakt-bridge --example __opakt_sa_smoke_gen -- $fixtureDir
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $firstPakt) -or -not (Test-Path -LiteralPath $secondPakt)) {
            throw "Failed to build test .pakt fixtures via cargo example"
        }
    } finally {
        Pop-Location
        if (Test-Path -LiteralPath $exampleFullPath) { Remove-Item -LiteralPath $exampleFullPath -Force }
        if ($exampleDirCreated -and (Test-Path -LiteralPath (Split-Path $exampleFullPath -Parent))) {
            Remove-Item -LiteralPath (Split-Path $exampleFullPath -Parent) -Force -ErrorAction SilentlyContinue
        }
    }

    $env:APPDATA = Join-Path $tmpRoot "appdata"
    $env:OPAKT_SMOKE_TMP = $tmpRoot
    $env:OPAKT_REAL_APPDATA = $realAppDataDir
    $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $tmpRoot "webview2"

    # ---------------- Phase 1: UI smoke in isolated WebView2 instance ----------------
    Write-Output "=== Phase 1: Settings / About / Association / Network UI smoke on port $Port ==="
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port --disable-gpu --force-color-profile=srgb"
    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
    Push-Location $root
    try {
        & node (Join-Path $root "tools\settings-about-smoke.mjs") $Port
        $phase1Exit = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    if ($phase1Exit -ne 0) {
        throw "Phase 1 smoke failed with exit code $phase1Exit"
    }

    # Close Phase 1 instance cleanly so the single-instance mutex is released before Phase 2.
    Stop-SmokeProcess $process "Phase1"
    Stop-SmokeWebViews
    Start-Sleep -Seconds 2
    $process = $null

    # ---------------- Phase 2: command-line .pakt open + second-instance WM_COPYDATA forwarding ----------------
    $Port2 = $Port + 1
    Write-Output "=== Phase 2: Startup .pakt argument + single-instance forwarding on port $Port2 ==="
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port2 --disable-gpu --force-color-profile=srgb"
    # Note: second instance also inherits these env vars; it forwards before creating any window.
    $pPhase2Main = Start-Process -FilePath $AppPath -ArgumentList "`"$firstPakt`"" -WorkingDirectory $root -PassThru

    Push-Location $root
    try {
        & node (Join-Path $root "tools\settings-about-smoke.mjs") $Port2 watch "first-smoke.pakt" "alpha-hello.txt"
        if ($LASTEXITCODE -ne 0) { throw "Startup argument auto-open failed" }
        Write-Output "  PASS  命令行携带 first-smoke.pakt 启动首实例后自动打开该归档并列出 alpha-hello.txt"
    } finally {
        Pop-Location
    }

    # Launch a SECOND process with a different .pakt (simulates double-click in Explorer).
    $pSecond = Start-Process -FilePath $AppPath -ArgumentList "`"$secondPakt`"" -WorkingDirectory $root -PassThru
    $secondExitedInTime = $false
    for ($i = 0; $i -lt 24; $i++) {
        $pSecond.Refresh()
        if ($pSecond.HasExited) { $secondExitedInTime = $true; break }
        Start-Sleep -Milliseconds 250
    }
    $secondExitCode = if ($secondExitedInTime) { $pSecond.ExitCode } else { -999 }
    Write-Output "Second process exited in time: $secondExitedInTime (ExitCode=$secondExitCode)"
    if (-not ($secondExitedInTime -and $secondExitCode -eq 0)) {
        throw "Second instance did not exit cleanly within 6 seconds (mutex/forward failed?)"
    }
    Write-Output "  PASS  第二进程命中单实例互斥体，转发后自行退出（未创建第二个窗口）"

    Push-Location $root
    try {
        & node (Join-Path $root "tools\settings-about-smoke.mjs") $Port2 watch "second-smoke.pakt" "beta-world.txt"
        if ($LASTEXITCODE -ne 0) { throw "WM_COPYDATA forwarding to primary window failed" }
        Write-Output "  PASS  首实例窗口收到 WM_COPYDATA 消息并自动切换打开 second-smoke.pakt（beta-world.txt）"
    } finally {
        Pop-Location
    }

    $exitCode = 0
    Write-Output "`nALL SETTINGS / ABOUT / FILE-ASSOC / SINGLE-INSTANCE SMOKE PASSED"
} catch {
    Write-Output ("SMOKE ERROR: " + $_.Exception.Message)
    $exitCode = 1
} finally {
    Stop-SmokeProcess $process "Phase1"
    Stop-SmokeProcess $pPhase2Main "Phase2Main"
    Stop-SmokeProcess $pSecond "Phase2Second"
    Stop-SmokeWebViews
    Stop-OtherOpaktProcessesByPath
    Start-Sleep -Milliseconds 500

    # Remove temporary example source if still present.
    if (Test-Path -LiteralPath $exampleFullPath) {
        Remove-Item -LiteralPath $exampleFullPath -Force -ErrorAction SilentlyContinue
    }
    if ($exampleDirCreated -and (Test-Path -LiteralPath (Split-Path $exampleFullPath -Parent))) {
        Remove-Item -LiteralPath (Split-Path $exampleFullPath -Parent) -Force -ErrorAction SilentlyContinue
    }

    # Restore registry keys to exact pre-test state (retry once after handles fully close).
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    Start-Sleep -Milliseconds 1000
    for ($pass = 0; $pass -lt 2; $pass++) {
        foreach ($target in $regTargets) {
            $psPath = "HKCU:\" + $target.SubKey
            $regPath = "HKCU\" + $target.SubKey
            if ($pass -eq 0 -or -not $target.Existed) {
                if (Test-Path -LiteralPath $psPath) {
                    & reg.exe delete $regPath /f *> $null
                }
            }
            if ($pass -eq 0 -and $target.Existed -and (Test-Path -LiteralPath $target.File)) {
                & reg.exe import $target.File *> $null
            }
        }
        if ($pass -eq 0) { Start-Sleep -Milliseconds 600 }
    }
    if (-not $hadRegisteredAppValue) {
        Remove-ItemProperty -LiteralPath "HKCU:\Software\Classes\RegisteredApplications" -Name "Opakt" -ErrorAction SilentlyContinue
    }
    [OpaktShellNotify]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)

    # Restore user-profile files to exact pre-test state.
    try {
        if ($hadRealSettingsFile -and $null -ne $backupSettingsBytes) {
            New-Item -ItemType Directory -Force -Path $realCacheDir | Out-Null
            [System.IO.File]::WriteAllBytes($realSettingsFile, $backupSettingsBytes)
        } elseif (-not $hadRealSettingsFile -and (Test-Path -LiteralPath $realSettingsFile)) {
            Remove-Item -LiteralPath $realSettingsFile -Force -ErrorAction SilentlyContinue
        }
        if ($hadRealCacheFile -and $null -ne $backupCacheBytes) {
            New-Item -ItemType Directory -Force -Path (Split-Path $realCacheFile -Parent) | Out-Null
            [System.IO.File]::WriteAllBytes($realCacheFile, $backupCacheBytes)
        } elseif (-not $hadRealCacheFile -and (Test-Path -LiteralPath $realCacheFile)) {
            Remove-Item -LiteralPath $realCacheFile -Force -ErrorAction SilentlyContinue
        }
        if ($hadRealSettingsFile -or $hadRealCacheFile -eq $false) {
            # Leave directory if non-empty (e.g. bundled cache); remove only if completely empty.
            $dirItems = @(Get-ChildItem -LiteralPath $realCacheDir -Force -ErrorAction SilentlyContinue)
            if ($dirItems.Count -eq 0) {
                Remove-Item -LiteralPath $realCacheDir -Force -ErrorAction SilentlyContinue
            }
        }
        if (Test-Path -LiteralPath $fixtureDir) {
            Remove-Item -LiteralPath $fixtureDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $tmpRoot) {
            Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    } catch {}

    if ($viteStarted -and $viteProc -and -not $viteProc.HasExited) {
        try { Stop-Process -Id $viteProc.Id -Force -ErrorAction SilentlyContinue } catch {}
    }

    $ErrorActionPreference = $prevEap
    if ($null -eq $oldAdditionalArgs) { Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldAdditionalArgs }
    if ($null -eq $oldUserDataFolder) { Remove-Item Env:WEBVIEW2_USER_DATA_FOLDER -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_USER_DATA_FOLDER = $oldUserDataFolder }
    if ($null -eq $oldAppData) { Remove-Item Env:APPDATA -ErrorAction SilentlyContinue } else { $env:APPDATA = $oldAppData }
    if ($null -eq $oldSmokeTmp) { Remove-Item Env:OPAKT_SMOKE_TMP -ErrorAction SilentlyContinue } else { $env:OPAKT_SMOKE_TMP = $oldSmokeTmp }
    if ($null -eq $oldRealAppData) { Remove-Item Env:OPAKT_REAL_APPDATA -ErrorAction SilentlyContinue } else { $env:OPAKT_REAL_APPDATA = $oldRealAppData }
}

exit $exitCode
