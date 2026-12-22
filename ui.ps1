param(
  [Parameter(Mandatory=$true)][string]$Action,
  [int]$X = 0,
  [int]$Y = 0,
  [int]$X2 = 0,
  [int]$Y2 = 0,
  [int]$Count = 1,
  [int]$Delta = 0
)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Ui {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
}
"@
function Move-To([int]$mx, [int]$my) { [Ui]::SetCursorPos($mx, $my) | Out-Null; Start-Sleep -Milliseconds 40 }
function Press() { [Ui]::mouse_event(2,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 30; [Ui]::mouse_event(4,0,0,0,[UIntPtr]::Zero) }
switch ($Action) {
  'click' { Move-To $X $Y; for ($i=0; $i -lt $Count; $i++) { Press; Start-Sleep -Milliseconds 80 } }
  'altclick' {
    Move-To $X $Y
    [Ui]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40
    Press
    Start-Sleep -Milliseconds 40; [Ui]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
  }
  'dclick' { Move-To $X $Y; Press; Start-Sleep -Milliseconds 90; Press }
  'drag' {
    Move-To $X $Y
    [Ui]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
    Start-Sleep -Milliseconds 50
    $steps = 12
    for ($i=1; $i -le $steps; $i++) {
      $mx = [int]($X + ($X2 - $X) * $i / $steps)
      $my = [int]($Y + ($Y2 - $Y) * $i / $steps)
      [Ui]::SetCursorPos($mx, $my) | Out-Null
      Start-Sleep -Milliseconds 25
    }
    [Ui]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
  }
  'scroll' { Move-To $X $Y; [Ui]::mouse_event(0x0800, 0, 0, $Delta, [UIntPtr]::Zero) }
  'key' { [Ui]::keybd_event([byte]$X, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40; [Ui]::keybd_event([byte]$X, 0, 2, [UIntPtr]::Zero) }
}
Start-Sleep -Milliseconds 250
