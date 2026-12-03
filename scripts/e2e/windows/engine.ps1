# Install the engine under test with standard pip from a wheel directory
# (PIP_FIND_LINKS), run its setup, and record its version.
param(
  [Parameter(Mandatory)] [string]$Wheels,
  [Parameter(Mandatory)] [string]$Venv,
  [Parameter(Mandatory)] [string]$OutDir
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'engine.log'

Write-Step 'Engine: pip install from the wheel directory, then neurobrix setup'
$env:PIP_FIND_LINKS = $Wheels
$wheel = Get-ChildItem -Path $Wheels -Filter 'neurobrix-*.whl' | Select-Object -First 1
Assert-True ($null -ne $wheel) "No neurobrix wheel in $Wheels."
Assert-True ((Invoke-Logged $log 'python' @('-m', 'venv', $Venv)) -eq 0) 'Could not create the engine environment.'
$python = Join-Path $Venv 'Scripts\python.exe'
$neurobrix = Join-Path $Venv 'Scripts\neurobrix.exe'
$code = Invoke-Logged $log $python @('-m', 'pip', 'install', '--disable-pip-version-check', $wheel.FullName)
Assert-True ($code -eq 0) 'pip could not install the engine.'
Assert-True ((Invoke-Logged $log $neurobrix @('setup', '-y')) -eq 0) 'neurobrix setup failed.'
$infoFile = Join-Path $OutDir 'engine-info.json'
& $neurobrix info --json | Out-File -FilePath $infoFile -Encoding utf8
Get-Content $infoFile | Out-Host
$version = (Get-Content $infoFile -Raw | ConvertFrom-Json).engine
$expected = ($wheel.Name -split '-')[1]
"engine version: $version (wheel $expected)" | Tee-Object -FilePath $log -Append | Out-Host
Assert-True ($version -eq $expected) "The installed engine is $version, not the wheel under test ($expected)."
Set-Output 'NBX_E2E_NEUROBRIX' $neurobrix
Set-Output 'NBX_E2E_PYTHON' $python
Set-Output 'NBX_E2E_ENGINE_VERSION' $version
End-Step
