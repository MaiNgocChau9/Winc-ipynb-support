$ErrorActionPreference = 'Continue'
$log = 'D:\Linux\WinC\vs-install.log'
"=== START $(Get-Date -Format o) ===" | Out-File -FilePath $log -Append -Encoding utf8

$override = '--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --installPath D:\Linux\WinC\vs'
"RUN: winget install Microsoft.VisualStudio.2022.BuildTools --override `"$override`"" | Out-File -FilePath $log -Append -Encoding utf8

& winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --source winget --accept-package-agreements --accept-source-agreements --override $override *>> $log
$code = $LASTEXITCODE
"EXIT1=$code" | Out-File -FilePath $log -Append -Encoding utf8

# 检查安装结果
$vswhere = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
if (Test-Path $vswhere) {
    & $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath *>> $log
}
"=== DONE $(Get-Date -Format o) ===" | Out-File -FilePath $log -Append -Encoding utf8
"EXIT=$code" | Out-File -FilePath 'D:\Linux\WinC\vs-install.done' -Encoding utf8
