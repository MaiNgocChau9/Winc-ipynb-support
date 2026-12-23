param(
  [int]$X = 0,
  [int]$Y = 0,
  [int]$W = 400,
  [int]$H = 200,
  [string]$Out = "D:\Linux\WinC\crop.png"
)
Add-Type -AssemblyName System.Drawing
$src = [System.Drawing.Image]::FromFile("D:\Linux\WinC\shot.png")
$bmp = New-Object System.Drawing.Bitmap $W, $H
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.DrawImage($src, (New-Object System.Drawing.Rectangle 0, 0, $W, $H), (New-Object System.Drawing.Rectangle $X, $Y, $W, $H), [System.Drawing.GraphicsUnit]::Pixel)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose(); $src.Dispose()
Write-Output "cropped $Out"
