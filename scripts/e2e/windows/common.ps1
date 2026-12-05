# Shared helpers for the Windows end-to-end run (ARM64 and x64 legs). Dot-source it.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Step([string]$Message) {
  Write-Host "::group::$Message"
}

function End-Step {
  Write-Host '::endgroup::'
}

function Fail([string]$Message) {
  Write-Host "::error::$Message"
  throw $Message
}

function Assert-True([bool]$Condition, [string]$Message) {
  if (-not $Condition) { Fail $Message }
}

# Run a program, tee its output to a log, return its exit code.
function Invoke-Logged([string]$Log, [string]$Program, [string[]]$Arguments) {
  Write-Host "> $Program $($Arguments -join ' ')"
  $previous = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  & $Program @Arguments 2>&1 | ForEach-Object { "$_" } | Tee-Object -FilePath $Log -Append | Out-Host
  $code = $LASTEXITCODE
  $ErrorActionPreference = $previous
  "exit code: $code" | Tee-Object -FilePath $Log -Append | Out-Host
  return $code
}

# The imported container's own manifest must carry the expected container version
# (read with `neurobrix inspect --json`, never from the hub's record).
function Assert-ContainerVersion([string]$Log, [string]$Neurobrix, [string]$Model) {
  $previous = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  $record = & $Neurobrix inspect $Model --json 2>$null
  $code = $LASTEXITCODE
  $ErrorActionPreference = $previous
  "inspect $Model --json (exit $code): $record" | Tee-Object -FilePath $Log -Append | Out-Host
  Assert-True ($code -eq 0) "neurobrix inspect $Model --json failed (exit $code)."
  $found = ($record | ConvertFrom-Json).nbx_container_version
  Assert-True ($found -eq $env:CONTAINER_VERSION) "$Model imported as container version '$found', expected '$env:CONTAINER_VERSION'."
}

function Set-Output([string]$Name, [string]$Value) {
  "$Name=$Value" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding utf8
  Set-Item -Path "env:$Name" -Value $Value
}

# The PE machine field of an executable: 0xAA64 is ARM64, 0x8664 is x64.
function Get-PeMachine([string]$Path) {
  $bytes = [System.IO.File]::ReadAllBytes($Path)
  $peOffset = [System.BitConverter]::ToInt32($bytes, 0x3C)
  return [System.BitConverter]::ToUInt16($bytes, $peOffset + 4)
}

# The leg's architecture, from the job matrix: name, PE machine and wheel platform tag. No default: a leg names it.
function Get-Leg {
  foreach ($name in 'NBX_E2E_ARCH', 'NBX_E2E_PE_MACHINE', 'NBX_E2E_WHEEL_TAG', 'NBX_E2E_RUNNER') {
    if (-not (Get-Item "env:$name" -ErrorAction SilentlyContinue)) { throw "$name is not set: the job matrix names the leg." }
  }
  [pscustomobject]@{ Arch = $env:NBX_E2E_ARCH; Machine = [Convert]::ToUInt16($env:NBX_E2E_PE_MACHINE, 16); WheelTag = $env:NBX_E2E_WHEEL_TAG; Runner = $env:NBX_E2E_RUNNER }
}

# Fail unless the executable is built for the leg's architecture.
function Assert-LegMachine([string]$Path, [string]$What) {
  $leg = Get-Leg
  $machine = Get-PeMachine $Path
  Assert-True ($machine -eq $leg.Machine) "$What is not $($leg.Arch) (PE machine 0x$('{0:X4}' -f $machine), expected 0x$('{0:X4}' -f $leg.Machine))."
  return $machine
}

# Start `neurobrix serve --http` in the background; returns the process.
function Start-Serve([string]$Neurobrix, [string]$Model, [int]$Port, [string]$Log) {
  $process = Start-Process -FilePath $Neurobrix `
    -ArgumentList @('serve', '--model', $Model, '--http', '--http-port', "$Port") `
    -RedirectStandardOutput $Log -RedirectStandardError "$Log.err" -PassThru -NoNewWindow
  return $process
}

function Stop-Serve([string]$Neurobrix, $Process, [int]$Port, [string]$Log) {
  # The daemon writes its own log in the engine home; keep it beside this step's.
  $daemonLog = Join-Path $env:USERPROFILE '.neurobrix\daemon.log'
  if (Test-Path $daemonLog) { Copy-Item $daemonLog "$Log.daemon.log" -Force }
  Invoke-Logged $Log $Neurobrix @('stop') | Out-Null
  if ($Process -and -not $Process.HasExited) {
    Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
  }
}

# Wait until the OpenAI endpoint answers /v1/models. `neurobrix serve` hands the
# server to a background process and returns, so only a failed start (a
# non-zero exit) or the timeout ends the wait early.
function Wait-Serve($Process, [int]$Port, [int]$TimeoutSeconds) {
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  while ((Get-Date) -lt $deadline) {
    if ($Process.HasExited -and $Process.ExitCode -ne 0) { return $false }
    try {
      Invoke-RestMethod -Uri "http://127.0.0.1:$Port/v1/models" -TimeoutSec 5 | Out-Null
      return $true
    } catch {
      Start-Sleep -Seconds 5
    }
  }
  return $false
}

# POST a chat completion; returns @{ Status; Body } without throwing on 4xx/5xx.
function Invoke-Chat([int]$Port, [string]$Model, [string]$Prompt, [int]$MaxTokens, [hashtable]$Headers = @{}, [hashtable]$ResponseFormat = $null) {
  $payload = @{
    model = $Model
    messages = @(@{ role = 'user'; content = $Prompt })
    max_tokens = $MaxTokens
    temperature = 0
  }
  if ($null -ne $ResponseFormat) {
    $payload['response_format'] = $ResponseFormat
  }
  $body = $payload | ConvertTo-Json -Depth 10
  $response = Invoke-WebRequest -Uri "http://127.0.0.1:$Port/v1/chat/completions" -Method Post `
    -ContentType 'application/json' -Body $body -Headers $Headers -SkipHttpErrorCheck -TimeoutSec 1800
  return @{ Status = [int]$response.StatusCode; Body = [string]$response.Content }
}
