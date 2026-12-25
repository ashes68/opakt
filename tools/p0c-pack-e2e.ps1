# End-to-end "New Archive" test with real native dialogs and real pakt-engine I/O.
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File tools\p0c-pack-e2e.ps1 [-AppPath ...]
[CmdletBinding()]
param(
    [int]$Port = 9248,
    [string]$AppPath = "",
    [string]$OutputJson = "",
    [string]$ShotDir = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\release\opakt-desktop.exe" }
if (-not $OutputJson) { $OutputJson = Join-Path $root "p0c-pack-e2e.json" }
$e2eMjs = Join-Path $root "tools\p0c-pack-e2e.mjs"
$responderPs1 = Join-Path $root "tools\p0c-dialog-responder.ps1"

if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath" }
if (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) {
    throw "An opakt-desktop process is already running; refusing to start another instance."
}
if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; refusing to reuse it."
}

$workDir = Join-Path $env:TEMP ("opakt_pack_e2e_" + [guid]::NewGuid().ToString("N").Substring(0, 12))
$inputDir = Join-Path $workDir "inputs"
$folderDir = Join-Path $inputDir "empty_subdir"
$extractDir = Join-Path $workDir "extract_out"
New-Item -ItemType Directory -Path $folderDir -Force | Out-Null
New-Item -ItemType Directory -Path $extractDir -Force | Out-Null

$zhChars = [char[]](0x6df7, 0x5408, 0x6587, 0x672c, 0x4e0e, 0x6570, 0x636e, 0x538b, 0x7f29, 0x9a8c, 0x8bc1)
$zh = -join ($zhChars | ForEach-Object { [string]$_ })
$line = "Pakt archive end-to-end verification payload: " + $zh + " / ASCII sample data." + [Environment]::NewLine
$writer = [System.IO.StreamWriter]::new((Join-Path $inputDir "source_a.txt"), $false, [System.Text.UTF8Encoding]::new($false))
for ($i = 0; $i -lt 1400; $i++) { $writer.Write($line) }
$writer.Close()

$rng = [System.Random]::new(42)
$binBytes = New-Object byte[] 49152
$rng.NextBytes($binBytes)
[System.IO.File]::WriteAllBytes((Join-Path $inputDir "source_b.bin"), $binBytes)

$baselinePids = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$oldArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$appProc = $null
$responderProc = $null
$exitCode = 1
$effectiveShotDir = if ($ShotDir) { $ShotDir } else { $workDir }

try {
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $appProc = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru

    $responderArgs = @(
        "-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden",
        "-File", "`"$responderPs1`"",
        "-OwnerPid", "$($appProc.Id)", "-WorkDir", "`"$workDir`"", "-TimeoutSeconds", "240"
    )
    $responderProc = Start-Process -FilePath "powershell.exe" -ArgumentList $responderArgs -PassThru -WindowStyle Hidden

    $nodeOut = cmd /c "node `"$e2eMjs`" $Port `"$workDir`" `"$OutputJson`" `"$effectiveShotDir`" 2>&1"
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
    $remaining = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | Where-Object { $baselinePids -notcontains $_.Id })
    foreach ($p in $remaining) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    if ($null -eq $oldArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldArgs
    }
    if ($exitCode -eq 0 -and (Test-Path -LiteralPath $workDir)) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    } elseif (Test-Path -LiteralPath $workDir) {
        Write-Host "Kept diagnostic workspace: $workDir"
    }
}

exit $exitCode
