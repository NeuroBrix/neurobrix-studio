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
$installTargets = @($wheel.FullName)
$grammarWheel = Get-ChildItem -Path $Wheels -Filter 'nbxgrammar-*.whl' | Select-Object -First 1
if ($null -ne $grammarWheel) { $installTargets += $grammarWheel.FullName }
Assert-True ((Invoke-Logged $log 'python' @('-m', 'venv', $Venv)) -eq 0) 'Could not create the engine environment.'
$python = Join-Path $Venv 'Scripts\python.exe'
$neurobrix = Join-Path $Venv 'Scripts\neurobrix.exe'
$code = Invoke-Logged $log $python (@('-m', 'pip', 'install', '--disable-pip-version-check') + $installTargets)
Assert-True ($code -eq 0) 'pip could not install the engine.'
Assert-True ((Invoke-Logged $log $neurobrix @('setup', '-y')) -eq 0) 'neurobrix setup failed.'
$infoFile = Join-Path $OutDir 'engine-info.json'
& $neurobrix info --json | Out-File -FilePath $infoFile -Encoding utf8
Get-Content $infoFile | Out-Host
$version = (Get-Content $infoFile -Raw | ConvertFrom-Json).engine
$expected = ($wheel.Name -split '-')[1]
"engine version: $version (wheel $expected)" | Tee-Object -FilePath $log -Append | Out-Host
Assert-True ($version -eq $expected) "The installed engine is $version, not the wheel under test ($expected)."
$previousPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$grammarProbe = (& $python -c "import importlib.metadata as m, nbxgrammar; print(m.version('nbxgrammar') + '|' + (getattr(nbxgrammar, '__file__', '') or ''))" 2>&1) -join "`n"
$grammarCode = $LASTEXITCODE
$ErrorActionPreference = $previousPref
Assert-True ($grammarCode -eq 0) "Could not import nbxgrammar in the engine venv: $grammarProbe"
$grammarParts = $grammarProbe.Trim() -split '\|', 2
$grammarVersion = $grammarParts[0].Trim()
$grammarPath = if ($grammarParts.Count -gt 1) { $grammarParts[1].Trim() } else { '' }
if ($null -ne $grammarWheel) {
  $expectedGrammar = ($grammarWheel.Name -split '-')[1]
  "nbxgrammar version: $grammarVersion (wheel $($grammarWheel.Name), path $grammarPath)" | Tee-Object -FilePath $log -Append | Out-Host
  Assert-True ($grammarVersion -eq $expectedGrammar) "The installed nbxgrammar is $grammarVersion, not the wheel under test ($expectedGrammar)."
} else {
  "nbxgrammar version: $grammarVersion (index, path $grammarPath)" | Tee-Object -FilePath $log -Append | Out-Host
}
Set-Output 'NBX_E2E_NEUROBRIX' $neurobrix
Set-Output 'NBX_E2E_PYTHON' $python
Set-Output 'NBX_E2E_ENGINE_VERSION' $version
Set-Output 'NBX_E2E_NBXGRAMMAR_VERSION' $grammarVersion
End-Step
