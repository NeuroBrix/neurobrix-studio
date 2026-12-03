# Install nibux from its wheel directory and get one answer from a served model.
# nibux always declares its tools, so the model's chat template must declare a
# tool-call format (the server refuses tools otherwise, by name, with 409).
param(
  [Parameter(Mandatory)] [string]$Wheels,
  [Parameter(Mandatory)] [string]$Model,
  [Parameter(Mandatory)] [int]$Port,
  [Parameter(Mandatory)] [string]$OutDir
)
. "$PSScriptRoot/common.ps1"
$log = Join-Path $OutDir 'nibux.log'

Write-Step 'Install nibux'
$env:PIP_FIND_LINKS = "$Wheels $env:NBX_E2E_ENGINE_WHEELS"
$wheel = Get-ChildItem -Path $Wheels -Filter 'nbx_code-*-win_arm64.whl' | Select-Object -First 1
Assert-True ($null -ne $wheel) "No win_arm64 nbx_code wheel in $Wheels."
$code = Invoke-Logged $log $env:NBX_E2E_PYTHON @('-m', 'pip', 'install', '--disable-pip-version-check', $wheel.FullName)
Assert-True ($code -eq 0) 'pip could not install nibux.'
$nibux = Join-Path (Split-Path $env:NBX_E2E_PYTHON) 'nibux.exe'
Assert-True ((Invoke-Logged $log $nibux @('--version')) -eq 0) 'nibux --version failed.'
$machine = Get-PeMachine $nibux
Assert-True ($machine -eq 0xAA64) "nibux is not ARM64 (PE machine 0x$('{0:X4}' -f $machine))."
Set-Output 'NBX_E2E_NIBUX' $nibux
End-Step

Write-Step "Import and serve $Model"
$neurobrix = $env:NBX_E2E_NEUROBRIX
Assert-True ((Invoke-Logged $log $neurobrix @('import', $Model, '--accept-license')) -eq 0) "Could not import $Model."
$serveLog = Join-Path $OutDir 'serve-nibux.log'
$server = Start-Serve $neurobrix $Model $Port $serveLog
End-Step

try {
Write-Step 'nibux exec: one answer'
Assert-True (Wait-Serve $server $Port 1800) 'The server did not become ready.'
$project = Join-Path $env:RUNNER_TEMP 'nibux-project'
New-Item -ItemType Directory -Force -Path $project | Out-Null
Push-Location $project
$result = Join-Path $OutDir 'nibux-exec.json'
$code = Invoke-Logged $result $nibux @('exec', 'Reply with one short sentence that says hello. Do not run any command.',
  '--base-url', "http://127.0.0.1:$Port/v1", '--model', $Model, '--output-format', 'json',
  '--tools', 'minimal', '--max-tokens', '256', '--max-turns', '2', '--context-tokens', '4096')
Pop-Location
$line = Get-Content $result | Where-Object { $_ -match '^\{' } | Select-Object -Last 1
Assert-True ($null -ne $line) "nibux exec wrote no JSON result (exit code $code)."
$outcome = $line | ConvertFrom-Json
"nibux result: $line" | Tee-Object -FilePath $log -Append | Out-Host
$why = if ($outcome.PSObject.Properties['why']) { $outcome.why } else { '' }
Assert-True ($code -eq 0) "nibux exec exited with code $code ($($outcome.outcome)): $why"
$answer = if ($outcome.PSObject.Properties['answer']) { [string]$outcome.answer } else { '' }
Assert-True ($answer.Trim().Length -gt 0) 'nibux exec answered with an empty text.'
End-Step
} finally {
  Stop-Serve $neurobrix $server $Port $serveLog
}
