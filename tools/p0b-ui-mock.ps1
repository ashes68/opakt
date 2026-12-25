[CmdletBinding()]
param(
    [int]$Port = 9223,
    [string]$AppPath = "",
    [string]$OutputLog = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
if (-not $OutputLog) { $OutputLog = Join-Path $root "p0b-ui-mock.log" }
$uiMock = Join-Path $root "tools\p0b-ui-mock.mjs"

if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath" }
if (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) {
    throw "An opakt-desktop process is already running; refusing to start another instance."
}
if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; refusing to reuse it."
}

$baselineWebViewPids = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$oldAdditionalArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$process = $null
$exitCode = 1
$output = $null

try {
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
    $nodeOutput = & node $uiMock $Port 2>&1
    $exitCode = $LASTEXITCODE
    $output = ($nodeOutput | ForEach-Object { "$_" }) -join "`n"
} catch {
    $output = $_.Exception.Message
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
    $remainingNew = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | Where-Object { $baselineWebViewPids -notcontains $_.Id })
    foreach ($proc in $remainingNew) {
        try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
    }
    if ($null -eq $oldAdditionalArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldAdditionalArgs
    }
    if ($output) { Set-Content -LiteralPath $OutputLog -Value $output -Encoding utf8 }
    Write-Output $output
}

exit $exitCode