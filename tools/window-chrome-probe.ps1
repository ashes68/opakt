# Long-lived Win32 probe server for window-chrome-smoke.mjs.
# Reads one JSON command per stdin line and writes one JSON result line per stdout line.
# Keeps C# interop compiled once for fast repeated assertions without touching user settings.
[CmdletBinding()]
param([Parameter(Mandatory = $true)][int]$ProcessId)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$src = @"
using System;
using System.Runtime.InteropServices;

public static class NativeChrome {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X; public int Y; }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc enumProc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hWnd, System.Text.StringBuilder lpClassName, int nMaxCount);
    [DllImport("user32.dll")] public static extern IntPtr GetWindowLongPtr(IntPtr hWnd, int nIndex);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT lpPoint);
    [DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint uiAction, uint uiParam, out RECT pvParam, uint fWinIni);
    [DllImport("gdi32.dll")] public static extern IntPtr CreateRectRgn(int x1, int y1, int x2, int y2);
    [DllImport("user32.dll")] public static extern int GetWindowRgn(IntPtr hWnd, IntPtr hRgn);
    [DllImport("gdi32.dll")] public static extern bool PtInRegion(IntPtr hRgn, int x, int y);
    [DllImport("gdi32.dll")] public static extern bool DeleteObject(IntPtr hObject);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT lpPoint);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, IntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@

Add-Type -TypeDefinition $src -ReferencedAssemblies System.Drawing
[void][NativeChrome]::SetProcessDPIAware()

$script:Hwnd = [IntPtr]::Zero
$script:ProcessId = $ProcessId

function Resolve-MainHwnd {
    $script:foundHwnd = [IntPtr]::Zero
    $script:consoleHwnd = [IntPtr]::Zero
    $targetPid = [uint32]$script:ProcessId
    $cb = [NativeChrome+EnumWindowsProc]{
        param([IntPtr]$hWnd, [IntPtr]$lParam)
        $wpid = [uint32]0
        [void][NativeChrome]::GetWindowThreadProcessId($hWnd, [ref]$wpid)
        if ($wpid -eq $targetPid) {
            $sb = New-Object System.Text.StringBuilder 256
            [void][NativeChrome]::GetClassNameW($hWnd, $sb, 256)
            $cn = $sb.ToString()
            if ($cn -eq "ConsoleWindowClass") {
                $script:consoleHwnd = $hWnd
            } elseif ([NativeChrome]::IsWindowVisible($hWnd)) {
                $script:foundHwnd = $hWnd
                return $false
            }
        }
        return $true
    }
    [void][NativeChrome]::EnumWindows($cb, [IntPtr]::Zero)
    if ($script:foundHwnd -ne [IntPtr]::Zero) {
        $script:Hwnd = $script:foundHwnd
        return $true
    }
    return $false
}

function Get-WindowInfo {
    $r = New-Object NativeChrome+RECT
    [void][NativeChrome]::GetWindowRect($script:Hwnd, [ref]$r)
    $clsNow = New-Object System.Text.StringBuilder 256
    [void][NativeChrome]::GetClassNameW($script:Hwnd, $clsNow, 256)
    $wa = New-Object NativeChrome+RECT
    [void][NativeChrome]::SystemParametersInfo(0x0030, 0, [ref]$wa, 0)
    $style = [NativeChrome]::GetWindowLongPtr($script:Hwnd, -16).ToInt64()
    $hRgn = [NativeChrome]::CreateRectRgn(0, 0, 0, 0)
    $rgnType = [NativeChrome]::GetWindowRgn($script:Hwnd, $hRgn)
    $w = $r.Right - $r.Left
    $h = $r.Bottom - $r.Top
    $cr = New-Object NativeChrome+RECT
    [void][NativeChrome]::GetClientRect($script:Hwnd, [ref]$cr)
    $origin = New-Object NativeChrome+POINT
    $origin.X = 0; $origin.Y = 0
    [void][NativeChrome]::ClientToScreen($script:Hwnd, [ref]$origin)
    $topOffset = $origin.Y - $r.Top
    $cls = New-Object System.Text.StringBuilder 256
    [void][NativeChrome]::GetClassNameW($script:Hwnd, $cls, 256)
    $pidOut = [uint32]0
    [void][NativeChrome]::GetWindowThreadProcessId($script:Hwnd, [ref]$pidOut)
    $cornerInside = $false
    $topMidInside = $false
    if ($rgnType -ne 0) {
        $cornerInside = [NativeChrome]::PtInRegion($hRgn, 0, 0)
        $topMidInside = [NativeChrome]::PtInRegion($hRgn, [int]($w / 2), 0)
    } else {
        $cornerInside = $true
        $topMidInside = $true
    }
    [void][NativeChrome]::DeleteObject($hRgn)
    return [ordered]@{
        left = $r.Left; top = $r.Top; right = $r.Right; bottom = $r.Bottom
        clientLeft = $origin.X; clientTop = $origin.Y
        clientRight = $origin.X + ($cr.Right - $cr.Left)
        clientBottom = $origin.Y + ($cr.Bottom - $cr.Top)
        className = $clsNow.ToString()
        ownerPid = [int]$pidOut
        width = $w; height = $h
        workLeft = $wa.Left; workTop = $wa.Top; workRight = $wa.Right; workBottom = $wa.Bottom
        styleHex = ("0x{0:X8}" -f $style)
        topNonClientHeight = $topOffset
        hasCaption = (($style -band 0x00C00000) -ne 0)
        hasThickFrame = (($style -band 0x00040000) -ne 0)
        isZoomed = [NativeChrome]::IsZoomed($script:Hwnd)
        isIconic = [NativeChrome]::IsIconic($script:Hwnd)
        dpi = [int][NativeChrome]::GetDpiForWindow($script:Hwnd)
        rgnType = $rgnType
        cornerInside = $cornerInside
        topMidInside = $topMidInside
    }
}

function Invoke-MouseClickAt([int]$x, [int]$y, [int]$times) {
    [void][NativeChrome]::SetCursorPos($x, $y)
    Start-Sleep -Milliseconds 60
    for ($i = 0; $i -lt $times; $i++) {
        [NativeChrome]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 30
        [NativeChrome]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 60
    }
}

while ($null -ne ($line = [Console]::ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    try {
        $cmd = $line | ConvertFrom-Json
        $result = $null
        switch ($cmd.action) {
            "resolveHwnd" {
                $found = $false
                for ($i = 0; $i -lt 80; $i++) {
                    if (Resolve-MainHwnd) { $found = $true; break }
                    Start-Sleep -Milliseconds 200
                }
                if (-not $found) { throw "Could not find non-console main window for PID $ProcessId" }
                if ($script:consoleHwnd -ne [IntPtr]::Zero) {
                    # Hide debug console window so it never blocks screenshots or steals focus.
                    [void][NativeChrome]::ShowWindow($script:consoleHwnd, 0)
                }
                Start-Sleep -Milliseconds 300
                $result = Get-WindowInfo
            }
            "info" {
                $result = Get-WindowInfo
            }
            "restore" {
                # SC_RESTORE via WM_SYSCOMMAND mirrors clicking the taskbar icon and keeps
                # tao's MINIMIZED/MAXIMIZED flags in sync (WM_SYSCOMMAND handler updates them).
                [void][NativeChrome]::SendMessageW($script:Hwnd, 0x0112, [IntPtr]0xF120, [IntPtr]::Zero)
                [void][NativeChrome]::ShowWindow($script:Hwnd, 9)
                [void][NativeChrome]::SetForegroundWindow($script:Hwnd)
                Start-Sleep -Milliseconds 350
                $result = Get-WindowInfo
            }
            "externalMaximize" {
                # OS-level maximize (Win+Up / Aero Snap equivalent), not via our Tauri command.
                [void][NativeChrome]::ShowWindow($script:Hwnd, 3)
                Start-Sleep -Milliseconds 400
                $result = Get-WindowInfo
            }
            "bringFront" {
                [void][NativeChrome]::SetForegroundWindow($script:Hwnd)
                Start-Sleep -Milliseconds 200
                $result = @{ ok = $true }
            }
            "moveWindow" {
                # 0x0041 = SWP_SHOWWINDOW (0x0040) | SWP_NOSIZE (0x0001); never omit SWP_NOSIZE when cx=cy=0.
                [void][NativeChrome]::SetWindowPos($script:Hwnd, [IntPtr]::Zero, [int]($cmd.x), [int]($cmd.y), 0, 0, 0x0041)
                Start-Sleep -Milliseconds 300
                $result = Get-WindowInfo
            }
            "realClick" {
                Invoke-MouseClickAt ([int]($cmd.sx)) ([int]($cmd.sy)) 1
                Start-Sleep -Milliseconds 300
                $result = @{ ok = $true }
            }
            "realDoubleClick" {
                Invoke-MouseClickAt ([int]($cmd.sx)) ([int]($cmd.sy)) 2
                $result = Get-WindowInfo
            }
            "realDrag" {
                $orig = New-Object NativeChrome+POINT
                [void][NativeChrome]::GetCursorPos([ref]$orig)
                try {
                    $sx = [int]($cmd.sx); $sy = [int]($cmd.sy)
                    $ex = $sx + [int]($cmd.dx); $ey = $sy + [int]($cmd.dy)
                    [void][NativeChrome]::SetCursorPos($sx, $sy)
                    Start-Sleep -Milliseconds 150
                    [NativeChrome]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
                    Start-Sleep -Milliseconds 200
                    for ($i = 1; $i -le 12; $i++) {
                        $nx = $sx + [int][Math]::Round(($ex - $sx) * $i / 12.0)
                        $ny = $sy + [int][Math]::Round(($ey - $sy) * $i / 12.0)
                        [void][NativeChrome]::SetCursorPos($nx, $ny)
                        Start-Sleep -Milliseconds 30
                    }
                    Start-Sleep -Milliseconds 120
                    [NativeChrome]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
                    Start-Sleep -Milliseconds 350
                } finally {
                    [void][NativeChrome]::SetCursorPos($orig.X, $orig.Y)
                }
                $result = Get-WindowInfo
            }
            "screenshot" {
                $pad = 24
                if ($null -ne $cmd.pad) { $pad = [int]($cmd.pad) }
                $info = Get-WindowInfo
                $bx = $info.left - $pad
                $by = $info.top - $pad
                $bw = $info.width + (2 * $pad)
                $bh = $info.height + (2 * $pad)
                $bmp = [System.Drawing.Bitmap]::new($bw, $bh)
                $g = [System.Drawing.Graphics]::FromImage($bmp)
                try {
                    $g.CopyFromScreen($bx, $by, 0, 0, [System.Drawing.Size]::new($bw, $bh))
                } finally {
                    $g.Dispose()
                }
                $bmp.Save([string]$cmd.path, [System.Drawing.Imaging.ImageFormat]::Png)

                if ($cmd.zoomPath) {
                    # 8x nearest-neighbor magnify of top-left 64x64 physical px (including desktop margin) to inspect corner arc.
                    $srcSize = 64
                    $dstSize = $srcSize * 8
                    $zoom = [System.Drawing.Bitmap]::new($dstSize, $dstSize)
                    $zg = [System.Drawing.Graphics]::FromImage($zoom)
                    try {
                        $zg.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
                        $zg.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
                        $dstRect = [System.Drawing.Rectangle]::new(0, 0, $dstSize, $dstSize)
                        $srcRect = [System.Drawing.Rectangle]::new(($pad - 8), ($pad - 8), $srcSize, $srcSize)
                        $zg.DrawImage($bmp, $dstRect, $srcRect, [System.Drawing.GraphicsUnit]::Pixel)
                    } finally {
                        $zg.Dispose()
                    }
                    $zoom.Save([string]$cmd.zoomPath, [System.Drawing.Imaging.ImageFormat]::Png)
                    $zoom.Dispose()
                }
                $bmp.Dispose()
                $result = @{ ok = $true; path = [string]$cmd.path }
            }
            default {
                throw "Unknown probe action: $($cmd.action)"
            }
        }
        Write-Output ([ordered]@{ id = $cmd.id; ok = $true; result = $result } | ConvertTo-Json -Depth 5 -Compress)
    } catch {
        $detail = $_.Exception.Message + " @ " + $_.InvocationInfo.Line.Trim()
        Write-Output ([ordered]@{ id = $cmd.id; ok = $false; error = $detail } | ConvertTo-Json -Compress)
    }
}
