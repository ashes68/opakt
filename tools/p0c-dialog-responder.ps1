# Test-only helper: answers native #32770 file/folder dialogs owned by Opakt via
# Win32 messages (WM_SETTEXT on the filename Edit control + async BM_CLICK on buttons)
# and auto-confirms "Yes" on "Confirm Save As" prompts so we can verify Opakt still
# refuses to overwrite (E_PATH). Never blocks on modal loops; never touches other
# processes' windows. Resets per-batch tracking once all dialogs close so reused
# HWND numbers never get mistaken for already-handled windows.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][int]$OwnerPid,
    [Parameter(Mandatory = $true)][string]$WorkDir,
    [int]$TimeoutSeconds = 180
)

$ErrorActionPreference = "SilentlyContinue"

Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class OpaktWin32Dialogs {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumChildWindows(IntPtr hWndParent, EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [DllImport("user32.dll")]
    public static extern int GetDlgCtrlID(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr SendMessage(IntPtr hWnd, uint Msg, IntPtr wParam, string lParam);

    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    const uint WM_SETTEXT = 0x000C;
    const uint BM_CLICK = 0x00F5;
    const uint WM_NEXTDLGCTL = 0x0028;

    public static List<IntPtr> FindDialogs(uint ownerPid) {
        var result = new List<IntPtr>();
        EnumWindows(delegate(IntPtr hWnd, IntPtr lParam) {
            uint pid;
            GetWindowThreadProcessId(hWnd, out pid);
            if (pid == ownerPid && IsWindowVisible(hWnd)) {
                var cls = new StringBuilder(64);
                GetClassName(hWnd, cls, cls.Capacity);
                if (cls.ToString() == "#32770") {
                    result.Add(hWnd);
                }
            }
            return true;
        }, IntPtr.Zero);
        return result;
    }

    public static IntPtr FindFileNameEdit(IntPtr hDlg) {
        IntPtr preferred = IntPtr.Zero;
        IntPtr firstEdit = IntPtr.Zero;
        EnumChildWindows(hDlg, delegate(IntPtr hWnd, IntPtr lParam) {
            var cls = new StringBuilder(64);
            GetClassName(hWnd, cls, cls.Capacity);
            if (cls.ToString() == "Edit") {
                if (firstEdit == IntPtr.Zero) firstEdit = hWnd;
                if (GetDlgCtrlID(hWnd) == 1148 || GetDlgCtrlID(hWnd) == 1152 || GetDlgCtrlID(hWnd) == 1001) {
                    preferred = hWnd;
                }
            }
            return true;
        }, IntPtr.Zero);
        return preferred != IntPtr.Zero ? preferred : firstEdit;
    }

    public static IntPtr FindButtonById(IntPtr hDlg, int id) {
        IntPtr found = IntPtr.Zero;
        EnumChildWindows(hDlg, delegate(IntPtr hWnd, IntPtr lParam) {
            if (GetDlgCtrlID(hWnd) == id) {
                var cls = new StringBuilder(64);
                GetClassName(hWnd, cls, cls.Capacity);
                if (cls.ToString() == "Button") found = hWnd;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr FindButtonByTextContains(IntPtr hDlg, string needle, string excludeNeedle) {
        IntPtr found = IntPtr.Zero;
        EnumChildWindows(hDlg, delegate(IntPtr hWnd, IntPtr lParam) {
            var cls = new StringBuilder(64);
            GetClassName(hWnd, cls, cls.Capacity);
            if (cls.ToString() == "Button") {
                var txt = new StringBuilder(256);
                GetWindowText(hWnd, txt, txt.Capacity);
                string s = txt.ToString();
                if (s.Contains(needle) && (string.IsNullOrEmpty(excludeNeedle) || !s.Contains(excludeNeedle))) {
                    found = hWnd;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static bool ClickYesByText(IntPtr hDlg) {
        IntPtr btn = FindButtonByTextContains(hDlg, "Yes", "No");
        if (btn == IntPtr.Zero) {
            string zhYes = char.ConvertFromUtf32(0x662F);
            string zhNo = char.ConvertFromUtf32(0x5426);
            btn = FindButtonByTextContains(hDlg, zhYes, zhNo);
        }
        if (btn != IntPtr.Zero) {
            PostMessage(btn, BM_CLICK, IntPtr.Zero, IntPtr.Zero);
            return true;
        }
        return false;
    }

    public static string FillAndPostOk(IntPtr hDlg, string path) {
        IntPtr hEdit = FindFileNameEdit(hDlg);
        string editId = hEdit.ToInt64().ToString();
        if (hEdit != IntPtr.Zero && !string.IsNullOrEmpty(path)) {
            SendMessage(hEdit, WM_SETTEXT, IntPtr.Zero, path);
            // Queue focus move away from the filename Edit BEFORE the OK click so
            // ComboBoxEx commits the typed path into its shell-item state first.
            PostMessage(hDlg, WM_NEXTDLGCTL, IntPtr.Zero, IntPtr.Zero);
        }
        IntPtr hBtn = FindButtonById(hDlg, 1);
        if (hBtn != IntPtr.Zero) {
            PostMessage(hBtn, BM_CLICK, IntPtr.Zero, IntPtr.Zero);
        }
        return editId + "/" + hBtn.ToInt64().ToString();
    }

    public static void PostOkOnly(IntPtr hDlg) {
        IntPtr ok = FindButtonById(hDlg, 1);
        if (ok != IntPtr.Zero) PostMessage(ok, BM_CLICK, IntPtr.Zero, IntPtr.Zero);
    }

    public static string TitleOf(IntPtr hWnd) {
        var sb = new StringBuilder(256);
        GetWindowText(hWnd, sb, sb.Capacity);
        return sb.ToString();
    }
}
"@

$inputFile = Join-Path $WorkDir "next_dialog_input.txt"
$logFile = Join-Path $WorkDir "dialogs_handled.jsonl"
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
$handled = @{}
$retries = @{}
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)

function Write-Log($obj) {
    $line = $obj | ConvertTo-Json -Compress
    [System.IO.File]::AppendAllText($logFile, $line + "`r`n", $utf8NoBom)
}

while ((Get-Date) -lt $deadline) {
    if (-not (Get-Process -Id $OwnerPid -ErrorAction SilentlyContinue)) {
        break
    }
    $dialogs = [OpaktWin32Dialogs]::FindDialogs([uint32]$OwnerPid)

    # Once all dialogs belonging to Opakt close, start a fresh tracking batch.
    if ($dialogs.Count -eq 0) {
        $handled.Clear()
        $retries.Clear()
        Start-Sleep -Milliseconds 120
        continue
    }

    $nowTicks = (Get-Date).Ticks
    foreach ($h in $dialogs) {
        $key = $h.ToInt64().ToString()
        if ($handled.ContainsKey($key)) { continue }

        $title = [OpaktWin32Dialogs]::TitleOf($h)
        $zhConfirm = [string][char]0x786e + [string][char]0x8ba4
        if ($title.StartsWith($zhConfirm) -or $title.Contains("Confirm Save As")) {
            if ([OpaktWin32Dialogs]::ClickYesByText($h)) {
                $handled[$key] = $nowTicks
                Write-Log ([ordered]@{
                    at = (Get-Date).ToUniversalTime().ToString("o")
                    hwnd = $key
                    title = $title
                    kind = "confirm-save-as-yes-clicked"
                })
                continue
            }
        }

        if ([OpaktWin32Dialogs]::FindFileNameEdit($h) -eq [IntPtr]::Zero) {
            if ([OpaktWin32Dialogs]::ClickYesByText($h)) {
                $handled[$key] = $nowTicks
                Write-Log ([ordered]@{
                    at = (Get-Date).ToUniversalTime().ToString("o")
                    hwnd = $key
                    title = $title
                    kind = "generic-confirm-yes"
                })
                continue
            }
        }

        if (-not (Test-Path -LiteralPath $inputFile)) { continue }
        $content = ""
        try { $content = [System.IO.File]::ReadAllText($inputFile).Trim() } catch { continue }
        if ([string]::IsNullOrWhiteSpace($content)) { continue }

        $handled[$key] = $nowTicks
        [void][OpaktWin32Dialogs]::SetForegroundWindow($h)
        $ids = [OpaktWin32Dialogs]::FillAndPostOk($h, $content)
        Remove-Item -LiteralPath $inputFile -Force -ErrorAction SilentlyContinue

        Write-Log ([ordered]@{
            at = (Get-Date).ToUniversalTime().ToString("o")
            hwnd = $key
            title = $title
            kind = "fill-path-and-post-ok"
            input = $content
            ids = $ids
        })
    }

    foreach ($h in $dialogs) {
        $key = $h.ToInt64().ToString()
        if ($handled.ContainsKey($key)) {
            $lastTicks = [long]$handled[$key]
            $ageSeconds = ([TimeSpan]::new($nowTicks - $lastTicks)).TotalSeconds
            if ($ageSeconds -gt 1.2) {
                $attempts = 0
                if ($retries.ContainsKey($key)) { $attempts = [int]$retries[$key] }
                if ($attempts -lt 5) {
                    $retries[$key] = $attempts + 1
                    $handled[$key] = $nowTicks
                    [OpaktWin32Dialogs]::PostOkOnly($h)
                    Write-Log ([ordered]@{
                        at = (Get-Date).ToUniversalTime().ToString("o")
                        hwnd = $key
                        title = [OpaktWin32Dialogs]::TitleOf($h)
                        kind = "retry-ok"
                        attempt = $attempts + 1
                    })
                }
            }
        }
    }
    Start-Sleep -Milliseconds 120
}
