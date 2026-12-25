[CmdletBinding()]
param(
    [int]$Port = 9223,
    [string]$AppPath = "",
    [int]$SteadySeconds = 3,
    [int]$MaxAppWorkingSetMB = 700,
    [int]$MinFreeCommitMB = 3000,
    [string]$OutputJson = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $AppPath) { $AppPath = Join-Path $root "target\debug\opakt-desktop.exe" }
if (-not $OutputJson) { $OutputJson = Join-Path $root "p0b-runtime-smoke.json" }
$cdpCheck = Join-Path $root "tools\p0a-cdp-check.mjs"

function Get-MemorySnapshot {
    $os = Get-CimInstance Win32_OperatingSystem
    [ordered]@{
        freePhysicalMB = [math]::Round($os.FreePhysicalMemory / 1024, 1)
        commitLimitMB  = [math]::Round($os.TotalVirtualMemorySize / 1024, 1)
        freeCommitMB   = [math]::Round($os.FreeVirtualMemory / 1024, 1)
        usedCommitMB   = [math]::Round(($os.TotalVirtualMemorySize - $os.FreeVirtualMemory) / 1024, 1)
    }
}

function Get-OpaktProcessInfo([int]$ProcessId) {
    $process = Get-Process -Id $ProcessId -ErrorAction Stop
    $process.Refresh()
    [ordered]@{
        pid = $process.Id
        responding = $process.Responding
        mainWindowTitle = $process.MainWindowTitle
        workingSetMB = [math]::Round($process.WorkingSet64 / 1MB, 1)
        peakWorkingSetMB = [math]::Round($process.PeakWorkingSet64 / 1MB, 1)
        privateMB = [math]::Round($process.PrivateMemorySize64 / 1MB, 1)
        handleCount = $process.HandleCount
        threadCount = $process.Threads.Count
    }
}

function Get-WebView2Snapshot([int[]]$ExcludedPids) {
    $rows = @()
    $processes = Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue
    foreach ($item in $processes) {
        if ($ExcludedPids -contains [int]$item.ProcessId) { continue }
        $proc = Get-Process -Id $item.ProcessId -ErrorAction SilentlyContinue
        if (-not $proc) { continue }
        $mentionsOpakt = ($item.CommandLine -match "dev\.opakt\.desktop|opakt-desktop|EBWebView")
        $version = $null
        if ($proc.Path -and (Test-Path -LiteralPath $proc.Path)) {
            $version = (Get-Item -LiteralPath $proc.Path).VersionInfo.FileVersion
        }
        $rows += [pscustomobject]@{
            pid = [int]$item.ProcessId
            path = $proc.Path
            version = $version
            workingSetMB = [math]::Round($proc.WorkingSet64 / 1MB, 1)
            privateMB = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
            mentionsOpakt = [bool]$mentionsOpakt
            commandLine = $item.CommandLine
        }
    }
    return $rows
}

if (Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue) {
    throw "An opakt-desktop process is already running; refusing to start another instance."
}
if (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue) {
    throw "Port $Port is already listening; refusing to reuse it."
}
if (-not (Test-Path -LiteralPath $AppPath)) {
    throw "App binary not found: $AppPath"
}

$baselineMemory = Get-MemorySnapshot
$baselineWebViewPids = @(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$oldAdditionalArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$startedAt = Get-Date
$process = $null
$cdpReady = $false
$nodeExit = $null
$cdpRaw = $null
$metrics = [ordered]@{}
$errorMessage = $null
$timeToCdpMs = $null

try {
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $process = Start-Process -FilePath $AppPath -WorkingDirectory $root -PassThru
    $deadline = (Get-Date).AddSeconds(25)
    while ((Get-Date) -lt $deadline) {
        if ($process.HasExited) {
            throw "opakt-desktop exited before CDP became ready (exit code $($process.ExitCode))."
        }
        $mem = Get-MemorySnapshot
        $appInfo = Get-OpaktProcessInfo $process.Id
        if ($appInfo.workingSetMB -gt $MaxAppWorkingSetMB) {
            throw "Memory guard: opakt-desktop working set $($appInfo.workingSetMB) MB exceeded $MaxAppWorkingSetMB MB."
        }
        if ($mem.freeCommitMB -lt $MinFreeCommitMB) {
            throw "Memory guard: system free commit $($mem.freeCommitMB) MB fell below $MinFreeCommitMB MB."
        }
        try {
            $null = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/json/version" -TimeoutSec 1
            $cdpReady = $true
            $timeToCdpMs = [math]::Round(((Get-Date) - $startedAt).TotalMilliseconds)
            break
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }
    if (-not $cdpReady) {
        throw "Timed out waiting for WebView2 CDP on port $Port."
    }

    Start-Sleep -Seconds $SteadySeconds
    $memAtSteady = Get-MemorySnapshot
    $appAtSteady = Get-OpaktProcessInfo $process.Id
    if ($appAtSteady.workingSetMB -gt $MaxAppWorkingSetMB) {
        throw "Memory guard: steady-state working set $($appAtSteady.workingSetMB) MB exceeded $MaxAppWorkingSetMB MB."
    }
    if ($memAtSteady.freeCommitMB -lt $MinFreeCommitMB) {
        throw "Memory guard: steady-state system free commit $($memAtSteady.freeCommitMB) MB fell below $MinFreeCommitMB MB."
    }
    $webviews = @(Get-WebView2Snapshot -ExcludedPids $baselineWebViewPids)
    $opaktWebviews = @($webviews | Where-Object { $_.mentionsOpakt })
    $webviewRuntimeVersions = @($webviews | Where-Object { $_.version } | Select-Object -ExpandProperty version -Unique)

    $nodeOutput = & node $cdpCheck $Port 2>&1
    $nodeExit = $LASTEXITCODE
    $cdpRaw = ($nodeOutput | ForEach-Object { "$_" }) -join "`n"

    $metrics = [ordered]@{
        ok = ($nodeExit -eq 0)
        startedAt = $startedAt.ToString("yyyy-MM-dd HH:mm:ss")
        finishedAt = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
        appPath = $AppPath
        appVersion = (Get-Item -LiteralPath $AppPath).VersionInfo.FileVersion
        appSizeBytes = (Get-Item -LiteralPath $AppPath).Length
        appModified = (Get-Item -LiteralPath $AppPath).LastWriteTime.ToString("yyyy-MM-dd HH:mm:ss")
        port = $Port
        timeToCdpMs = $timeToCdpMs
        steadySeconds = $SteadySeconds
        baselineMemory = $baselineMemory
        steadyMemory = $memAtSteady
        opaktProcess = $appAtSteady
        webview2NewProcessCount = @($webviews).Count
        webview2OpaktProcessCount = $opaktWebviews.Count
        webview2OpaktTotalWorkingSetMB = [math]::Round((($opaktWebviews | Measure-Object -Property workingSetMB -Sum).Sum), 1)
        webview2OpaktTotalPrivateMB = [math]::Round((($opaktWebviews | Measure-Object -Property privateMB -Sum).Sum), 1)
        webview2ObservedVersions = $webviewRuntimeVersions
        webview2Processes = $webviews
        cdpCheck = if ($cdpRaw) { $cdpRaw | ConvertFrom-Json -ErrorAction SilentlyContinue } else { $null }
        cdpExitCode = $nodeExit
    }
} catch {
    $errorMessage = $_.Exception.Message
    $metrics = [ordered]@{
        ok = $false
        startedAt = $startedAt.ToString("yyyy-MM-dd HH:mm:ss")
        finishedAt = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
        appPath = $AppPath
        port = $Port
        timeToCdpMs = $timeToCdpMs
        error = $errorMessage
        cdpExitCode = $nodeExit
    }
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
    $metrics["cleanup"] = [ordered]@{
        opaktStillRunning = [bool](Get-Process -Name "opakt-desktop" -ErrorAction SilentlyContinue)
        newWebView2Remaining = [math]::Round((@(Get-Process -Name "msedgewebview2" -ErrorAction SilentlyContinue | Where-Object { $baselineWebViewPids -notcontains $_.Id }) | Measure-Object).Count, 0)
        memoryAfter = Get-MemorySnapshot
    }
    $json = $metrics | ConvertTo-Json -Depth 8
    Set-Content -LiteralPath $OutputJson -Value $json -Encoding utf8
    Write-Output $json
}

if ($errorMessage) { exit 1 }
if ($nodeExit -ne 0) { exit 2 }