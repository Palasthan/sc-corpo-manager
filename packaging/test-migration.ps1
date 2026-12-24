param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][ValidateSet('0.8.0','1.2.4')][string]$LegacyVersion
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:CORPO_TEST_RUNNER -ne 'github-hosted') {
    throw 'Test réservé au runner Windows éphémère'
}
$legacy = "CorpoManager-$LegacyVersion-windows-x64-setup.exe"
gh release download "v$LegacyVersion" --pattern $legacy --pattern 'corpo-manager-update.*' --dir baseline
if ($LASTEXITCODE) { throw 'Ancien paquet absent' }
$env:GH_TOKEN = $null
node packaging/verify-base.mjs "v$LegacyVersion" baseline $legacy
if ($LASTEXITCODE) { throw 'Ancien paquet invalide' }
# Verify the exact manifest consumed by an old client before running the bridge.
$bridgeName = "CorpoManager-$Version-windows-x64-setup.exe"
node packaging/verify-base.mjs "v$Version" dist $bridgeName
if ($LASTEXITCODE) { throw 'Passerelle incompatible avec les anciennes versions' }
node packaging/verify-base.mjs "v$Version" dist "CorpoManager-$Version-full.nupkg"
if ($LASTEXITCODE) { throw 'Paquet Velopack invalide' }
$install = Start-Process "baseline/$legacy" -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -WindowStyle Hidden -Wait -PassThru
$previous = "$env:LOCALAPPDATA\Programs\Corpo Manager\corpo-manager.exe"
if ($install.ExitCode -ne 0 -or !(Test-Path $previous)) { throw 'Installation Inno impossible' }
$settings = "$env:LOCALAPPDATA\CorpoManagerGPUI"
New-Item $settings -ItemType Directory -Force | Out-Null
Set-Content "$settings/preferences.json" '{"download_updates":false,"install_on_exit":false}' -Encoding utf8
$bridge = "dist/$bridgeName"
function Invoke-MigrationProbe {
    $proc = Start-Process $bridge -ArgumentList '--offline','/SILENT',"/CORPOUPDATEPID=$($install.Id)" -WindowStyle Hidden -PassThru
    if (!$proc.WaitForExit(120000)) { throw 'Délai de migration dépassé' }
    return $proc.ExitCode
}
$capture = [Threading.Mutex]::new($false, 'Local\CorpoManagerMineraiOCR')
try {
    if ((Invoke-MigrationProbe) -eq 0 -or !(Test-Path $previous)) { throw 'Capture OCR ignorée' }
} finally { $capture.Dispose() }
if ((Invoke-MigrationProbe) -ne 0) { throw 'Échec de la migration' }
if (Test-Path $previous) { throw 'Installation Inno toujours présente' }
$root = Join-Path $env:LOCALAPPDATA 'CorpoManager'
Get-Item "$root/current/corpo-manager.exe", "$root/Update.exe", "$root/current/sq.version"
$shortcut = Join-Path $env:APPDATA 'Microsoft/Windows/Start Menu/Programs/Corpo Manager.lnk'
$target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
if (!(Test-Path -LiteralPath $target -PathType Leaf) -or !( $target.StartsWith("$root\", [StringComparison]::OrdinalIgnoreCase))) {
    throw 'Le raccourci du menu Démarrer ne pointe pas vers Velopack'
}
if ((Get-Content "$settings/preferences.json" -Raw | ConvertFrom-Json).download_updates -ne $false) { throw 'Préférences perdues' }
