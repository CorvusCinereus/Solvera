param([ValidateRange(1,65535)][int]$Port, [string]$BindHost, [string]$CreateUser = '', [switch]$Test)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$env:PYTHONUTF8 = '1'
$runtime = Join-Path $PSScriptRoot '.venv\Scripts\python.exe'
if (-not (Test-Path -LiteralPath $runtime)) {
    if (Get-Command py -ErrorAction SilentlyContinue) { & py -3.12 -m venv .venv }
    else { & python -m venv .venv }
    if ($LASTEXITCODE -ne 0) { throw 'Python 3.12+ environment creation failed.' }
}
& $runtime -c 'import sys; sys.exit(0 if sys.version_info >= (3,12) else 1)'
if ($LASTEXITCODE -ne 0) { throw 'Python 3.12 or newer is required.' }
& $runtime -c 'import fastapi, uvicorn, httpx, pydantic, dotenv, yaml, tzdata'
if ($LASTEXITCODE -ne 0) {
    & $runtime -m pip install -r requirements.txt
    if ($LASTEXITCODE -ne 0) { throw 'Dependency installation failed.' }
}
if (-not (Test-Path -LiteralPath '.env')) { Copy-Item -LiteralPath '.env.example' -Destination '.env' }
$memoryEngine = & $runtime -c 'import json,os; from dotenv import load_dotenv; load_dotenv(''.env''); print(json.dumps({''mode'':os.getenv(''MEMORY_GATE_MODE'',''bge''),''provider'':os.getenv(''MODEL_PROVIDER'',''openai'')}))'
if ($LASTEXITCODE -ne 0) { throw 'Could not read memory configuration.' }
$memoryEngine = $memoryEngine | ConvertFrom-Json
if (-not $Test -and $memoryEngine.mode -eq 'bge' -and $memoryEngine.provider -ne 'mock') {
    & $runtime -c 'import fastembed, numpy'
    if ($LASTEXITCODE -ne 0) {
        & $runtime -m pip install -r requirements-memory.txt
        if ($LASTEXITCODE -ne 0) {
            Write-Warning 'BGE dependencies unavailable; using explicit keyword fallback for this process.'
            $env:MEMORY_GATE_MODE = 'keyword'
        }
    }
}
$bindConfigJson = & $runtime -c 'import json, os; from dotenv import load_dotenv; load_dotenv(''.env''); print(json.dumps({''host'':os.getenv(''SERVER_HOST'') or ''127.0.0.1'', ''port'':os.getenv(''SERVER_PORT'') or ''8000''}))'
if ($LASTEXITCODE -ne 0) { throw 'Could not read server bind settings.' }
$bindConfig = $bindConfigJson | ConvertFrom-Json
if (-not $PSBoundParameters.ContainsKey('BindHost')) { $BindHost = [string]$bindConfig.host }
if ([Uri]::CheckHostName($BindHost) -eq [UriHostNameType]::Unknown) { throw 'SERVER_HOST must be a valid IP address or host name.' }
if (-not $PSBoundParameters.ContainsKey('Port')) {
    $parsedPort = 0
    if ((-not [int]::TryParse([string]$bindConfig.port, [ref]$parsedPort)) -or $parsedPort -lt 1 -or $parsedPort -gt 65535) {
        throw 'SERVER_PORT must be an integer from 1 to 65535.'
    }
    $Port = $parsedPort
}
if ($CreateUser) {
    & $runtime -m solvera_server create-user $CreateUser
    if ($LASTEXITCODE -ne 0) { throw 'User creation failed.' }
}
if ($Test) { & $runtime -X utf8 -B -m unittest discover -s tests -v; exit $LASTEXITCODE }
Write-Host "Agent HTTP service: $BindHost port $Port"
& $runtime -m uvicorn solvera_server.api:create_app --factory --host $BindHost --port $Port --workers 1 --timeout-graceful-shutdown 10
exit $LASTEXITCODE
