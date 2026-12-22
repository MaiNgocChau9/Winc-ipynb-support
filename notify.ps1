param(
  [string]$Title = "WinC",
  [string]$Message = "Test xong. Quay lại nhé."
)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
try {
  [System.Media.SystemSounds]::Exclamation.Play()
  [console]::Beep(880, 200)
  Start-Sleep -Milliseconds 150
  [console]::Beep(1175, 300)
} catch {}
$icon = New-Object System.Windows.Forms.NotifyIcon
$icon.Icon = [System.Drawing.SystemIcons]::Information
$icon.Visible = $true
$icon.ShowBalloonTip(15000, $Title, $Message, [System.Windows.Forms.ToolTipIcon]::Info)
Start-Sleep -Seconds 6
$icon.Dispose()
