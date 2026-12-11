[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Install','Start','Stop','Uninstall','Status')][string]$Action,
    [string]$ConfigSource
)
$ErrorActionPreference = 'Stop'
# The service setup recorded for a side-by-side installation (rust/core/src/host_service.rs).
# ClueLight: its own record, services and profile (rust/core/session/src/cluelight_identity.rs),
# never stock Rubylight's services.
$name = (Get-ItemProperty 'HKLM:\SOFTWARE\Clue\ClueLight' -Name ServiceName -ErrorAction SilentlyContinue).ServiceName
if ($name -ne 'ClueLightBeside') {
    # A lost record: Rubylight's own service still says what it is.
    $own = Get-CimInstance Win32_Service -Filter "Name='ClueLightBeside'"
    $name = if ($own.PathName -like '*\butterpollo-service.exe*') { 'ClueLightBeside' } else { 'ClueLight' }
}
$executable = Join-Path $PSScriptRoot 'butterpollo-service.exe'
$config = Join-Path $env:PROGRAMDATA 'ClueLight\config'
$service = Get-CimInstance Win32_Service -Filter "Name='$name'"
if ($Action -eq 'Status') {
    if ($service) { $service | Select-Object Name, State, PathName } else { Write-Output 'Rust service is not installed' }
    return
}
$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Service management requires an administrator PowerShell' }
if ($service) {
    $expected = '"' + [IO.Path]::GetFullPath($executable) + '"'
    if (!$service.PathName.StartsWith($expected, [StringComparison]::OrdinalIgnoreCase)) {
        throw "$name belongs to another installation ($($service.PathName)). This script will not replace or stop it."
    }
}
switch ($Action) {
    'Install' {
        if (!(Test-Path -LiteralPath $executable) -or !(Test-Path -LiteralPath (Join-Path $PSScriptRoot 'butterpollo.exe'))) { throw 'Run this script from the extracted Rust distribution' }
        if ($ConfigSource) {
            $source = (Resolve-Path -LiteralPath $ConfigSource).ProviderPath
            if (!(Test-Path -LiteralPath (Join-Path $source 'sunshine.conf'))) { throw '-ConfigSource must contain sunshine.conf' }
            if ((Test-Path -LiteralPath $config) -and (Get-ChildItem -LiteralPath $config -Force | Select-Object -First 1)) { throw 'Rust config directory already contains data; import to a separate empty directory first' }
            & (Join-Path $PSScriptRoot 'butterpollo.exe') --config-dir $config --import-config $source
            if ($LASTEXITCODE -ne 0) { throw "Profile import failed ($LASTEXITCODE); the service has not been installed" }
        }
        if (!$service) {
            New-Service -Name $name -BinaryPathName ('"' + $executable + '"') -DisplayName 'Butterpollo Rust' -StartupType Automatic -Description 'Rust Moonlight streaming host' | Out-Null
        }
        Write-Output "Installed Rust service. Configuration: $config. Run service.ps1 -Action Start to start it."
    }
    'Start' { if (!$service) { throw 'Rust service is not installed' }; Start-Service -Name $name }
    'Stop' { if ($service) { Stop-Service -Name $name; (Get-Service -Name $name).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30)) } }
    'Uninstall' {
        if ($service) {
            Stop-Service -Name $name
            (Get-Service -Name $name).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
            & sc.exe delete $name
            if ($LASTEXITCODE -ne 0) { throw "Service removal failed ($LASTEXITCODE)" }
        }
        Write-Output 'Rust service removed. Configuration files retained.'
    }
}
