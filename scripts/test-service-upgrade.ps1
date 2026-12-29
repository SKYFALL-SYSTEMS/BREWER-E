# Run only on a disposable Windows host from an elevated PowerShell.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Previous,
    [Parameter(Mandatory)][string]$PreviousVersion,
    [string]$Candidate = "target/release/brewer-daemon.exe",
    [string]$Version = "0.12.0-rc.1",
    [Parameter(Mandatory)][switch]$DisposableHost
)
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (!$DisposableHost -or !([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Use an elevated disposable Windows host.'
}
if ((Get-CimInstance Win32_Service -Filter "Name='BrewerEDaemon'") -or
    (Get-Process -Name brewer-daemon,BREWER-E -ErrorAction SilentlyContinue)) {
    throw 'Existing BREWER-E installation or process detected. Aborting.'
}
$old = (Resolve-Path -LiteralPath $Previous).Path
$new = (Resolve-Path -LiteralPath $Candidate).Path
if ($old -eq $new) { throw 'Use separate installation paths.' }
if ($PreviousVersion -eq '0.11.0' -and (Get-FileHash -LiteralPath $old).Hash -ne '788F77AB060178F9EA87383991E02EBCB1407D11C7F21AC2BB0A8AE1DE397338') {
    throw 'Unexpected 0.11.0 binary.'
}
$data = (New-Item -ItemType Directory -Path (Join-Path $env:TEMP "Brewer test $([guid]::NewGuid())")).FullName
$marker = Join-Path $data "marker"
Set-Content -LiteralPath $marker -Value "preserved"

function Read-BrewerVersion {
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'systems.skyfall.brewer-e.daemon.v1', [IO.Pipes.PipeDirection]::InOut)
    try {
        $pipe.Connect(3000)
        $payload = [Text.Encoding]::UTF8.GetBytes('{"op":"ping"}')
        $writer = [IO.BinaryWriter]::new($pipe)
        $writer.Write([int]$payload.Length)
        $writer.Write($payload)
        $writer.Flush()
        $reader = [IO.BinaryReader]::new($pipe)
        $length = $reader.ReadInt32()
        if ($length -lt 1 -or $length -gt 4096) { throw 'Invalid IPC response size' }
        $reply = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($length)) | ConvertFrom-Json
        if ($reply.kind -ne 'pong') { throw 'No pong from service' }
        return $reply.version
    } finally { $pipe.Dispose() }
}

function Install-BrewerTestService([string]$Path, [string]$Expected) {
    & $Path --install --owner-sid $identity.User.Value --data-dir $data
    if ($LASTEXITCODE) { throw "Install failed for $Expected" }
    $controller = Get-Service BrewerEDaemon
    try { $controller.WaitForStatus('Running', [TimeSpan]::FromSeconds(15)) }
    finally { $controller.Dispose() }
    $svc = Get-CimInstance Win32_Service -Filter "Name='BrewerEDaemon'"
    if (!$svc.PathName.Contains($data) -or !$svc.PathName.Contains($identity.User.Value) -or
        (Get-Process -Id $svc.ProcessId).Path -ne $Path -or (Read-BrewerVersion) -ne $Expected) {
        throw "Unexpected service identity, data directory or version for $Expected"
    }
    Write-Host "Verified $Expected, PID $($svc.ProcessId)"
    return $svc.ProcessId
}

try {
    $first = Install-BrewerTestService $old $PreviousVersion
    $second = Install-BrewerTestService $new $Version
    if ($first -eq $second -or (Get-Content -LiteralPath $marker) -ne 'preserved') {
        throw 'Service process or data migration failed'
    }
} finally {
    $current = Get-CimInstance Win32_Service -Filter "Name='BrewerEDaemon'"
    if ($current -and $current.PathName.Contains($data)) {
        & $new --uninstall
        if ($LASTEXITCODE) { throw 'Uninstall failed' }
        for ($i = 0; $i -lt 40 -and (Get-Service BrewerEDaemon -ErrorAction SilentlyContinue); $i++) {
            Start-Sleep -Milliseconds 250
        }
        if (Get-Service BrewerEDaemon -ErrorAction SilentlyContinue) { throw 'Service still registered' }
    }
}
