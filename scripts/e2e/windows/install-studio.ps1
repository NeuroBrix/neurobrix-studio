# Install the Studio NSIS installer silently for the current user and check
# that the installed program is built for the leg's architecture.
param(
  [Parameter(Mandatory)] [string]$Installer,
  [Parameter(Mandatory)] [string]$OutDir
)
. "$PSScriptRoot/common.ps1"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$log = Join-Path $OutDir 'install-studio.log'

Write-Step 'Install Studio (NSIS /S, current user)'
Assert-True (Test-Path $Installer) "Installer not found: $Installer"
"installer: $Installer ($((Get-Item $Installer).Length) bytes)" | Tee-Object -FilePath $log | Out-Host
$process = Start-Process -FilePath $Installer -ArgumentList '/S' -PassThru -Wait
"installer exit code: $($process.ExitCode)" | Tee-Object -FilePath $log -Append | Out-Host
Assert-True ($process.ExitCode -eq 0) "The installer exited with code $($process.ExitCode)."

$installDir = Join-Path $env:LOCALAPPDATA 'NeuroBrix Studio'
$exe = Get-ChildItem -Path $installDir -Filter '*.exe' -File -ErrorAction SilentlyContinue |
  Where-Object { $_.Name -notmatch '^uninstall' } | Select-Object -First 1
Assert-True ($null -ne $exe) "No Studio program under $installDir (per-user install expected)."
"installed program: $($exe.FullName), PE machine 0x$('{0:X4}' -f (Get-PeMachine $exe.FullName))" | Tee-Object -FilePath $log -Append | Out-Host
Assert-LegMachine $exe.FullName 'The installed program' | Out-Null

$uninstall = Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' |
  Where-Object { (Get-ItemProperty $_.PSPath).DisplayName -like 'NeuroBrix Studio*' }
Assert-True ($null -ne $uninstall) 'No per-user uninstall entry for NeuroBrix Studio.'
"uninstall entry: $($uninstall.PSChildName)" | Tee-Object -FilePath $log -Append | Out-Host
Set-Output 'STUDIO_EXE' $exe.FullName
End-Step
