param(
    [Parameter(Mandatory)]
    [ValidatePattern('^0x[0-9a-fA-F]+$')]
    [string[]] $Address,

    [ValidateSet('decompile', 'xrefs')]
    [string] $Operation = 'decompile'
)

$ErrorActionPreference = 'Stop'
$workspace = (Resolve-Path (Join-Path $PSScriptRoot '../../../../..')).Path
$layout = Get-Content -LiteralPath (Join-Path $workspace 'WORKSPACE.json') -Raw | ConvertFrom-Json
$rea = Join-Path $workspace "$($layout.repos.rea_fork)/scripts/rea.mjs"
$executable = Join-Path (Split-Path $workspace) 'Warframe/Warframe.x64.exe'
$digest = (Get-FileHash -LiteralPath $executable).Hash.ToLowerInvariant()
$database = Join-Path $workspace "$($layout.work.ida_projects)/$digest/Warframe.x64.exe.i64"
$logs = Join-Path $workspace 'work/native-analysis/logs'
$bridge = Join-Path $env:LOCALAPPDATA 'Renovice/rea-ida-attached'
$config = Join-Path $bridge 'ida-mcp.json'

foreach ($required in @($rea, $database, $config)) {
    if (!(Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Missing REA/IDA input $required"
    }
}

$listener = Get-NetTCPConnection -LocalPort 13337 -State Listen -ErrorAction SilentlyContinue
if (!$listener) {
    $ida = Join-Path $env:ProgramFiles 'IDA Professional 9.3/ida.exe'
    $startup = Join-Path $PSScriptRoot 'start-rea-bridge.idc'
    $log = Join-Path $logs "ida-attached-$($digest.Substring(0, 12)).log"
    $arguments = '-A -Opdb:off "-S' + $startup + '" "-L' + $log + '" "' + $database + '"'
    $previousIdaUser = $env:IDAUSR
    $previousQtShim = $env:IDAPYTHON_USE_PYQT5_SHIM
    try {
        $env:IDAUSR = Join-Path $bridge 'ida-user'
        $env:IDAPYTHON_USE_PYQT5_SHIM = '1'
        $idaProcess = Start-Process -FilePath $ida -ArgumentList $arguments -WorkingDirectory $workspace -WindowStyle Hidden -PassThru
    } finally {
        $env:IDAUSR = $previousIdaUser
        $env:IDAPYTHON_USE_PYQT5_SHIM = $previousQtShim
    }
    $deadline = (Get-Date).AddSeconds(30)
    do {
        if ($idaProcess.HasExited) { throw "IDA exited before opening its bridge. See $log." }
        $listener = Get-NetTCPConnection -LocalPort 13337 -State Listen -ErrorAction SilentlyContinue |
            Where-Object OwningProcess -EQ $idaProcess.Id
        if (!$listener) { Start-Sleep -Milliseconds 250 }
    } until ($listener -or (Get-Date) -ge $deadline)
    if (!$listener) { throw "IDA did not open its bridge within 30 seconds. See $log." }
}

$previousConfig = $env:REA_IDA_MCP_CONFIG
try {
    $env:REA_IDA_MCP_CONFIG = $config
    foreach ($item in $Address) {
        # REA compares the attached database identity to the executable input.
        & node $rea $Operation $executable $item --provider ida --format json
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
} finally {
    $env:REA_IDA_MCP_CONFIG = $previousConfig
}
