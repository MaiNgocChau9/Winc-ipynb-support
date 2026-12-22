param([switch]$Max)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WFocus {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
"@
$p = Get-Process winc -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $p) { throw "winc not running" }
$h = $p.MainWindowHandle
if ($Max) { [WFocus]::ShowWindow($h, 3) | Out-Null }
[WFocus]::ShowWindow($h, 5) | Out-Null
[WFocus]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 300
$fg = [WFocus]::GetForegroundWindow()
Write-Output ("winc hwnd={0} foreground={1}" -f $h, ($fg -eq $h))
