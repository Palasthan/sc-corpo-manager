param(
    [string]$PythonExecutable = 'python',
    [string]$PreviousPackage
)

$ErrorActionPreference = 'Stop'
if ($env:CORPO_PACK_ID -and $env:CORPO_PACK_ID -cne 'CorpoManager') {
    throw 'Identifiant de test interdit pour une publication.'
}
$root = Split-Path -Parent $PSScriptRoot
$output = Join-Path $root 'src-gpui/target/distribution'
$manifest = Get-Content (Join-Path $root 'src-gpui/Cargo.toml') -Raw
$versionPattern = '(?m)^version\s*=\s*"((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))"\s*$'
if ($manifest -notmatch $versionPattern) { throw 'Version Cargo stable introuvable.' }
$version = $Matches[1]
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne "v$version") {
    throw "Le tag doit correspondre à la version Cargo v$version."
}
if ($env:CORPO_UPDATE_PUBLIC_KEY -cnotmatch '^[0-9a-f]{64}$') {
    throw 'CORPO_UPDATE_PUBLIC_KEY doit contenir la clé publique Ed25519 en hexadécimal.'
}

$originalFlags = $env:CARGO_ENCODED_RUSTFLAGS
# Link the Visual C++ runtime into the application for standard-user installs.
$env:CARGO_ENCODED_RUSTFLAGS = @('-C', 'target-feature=+crt-static') -join [char]31
try {
    & (Join-Path $PSScriptRoot 'build-ocr.ps1') -Configuration release -PythonExecutable $PythonExecutable
    & (Join-Path $root 'build-exe.cmd') release-rust-only
    if ($LASTEXITCODE -ne 0) { throw 'Échec de la compilation de Corpo Manager.' }
}
finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $originalFlags
}
& (Join-Path $PSScriptRoot 'pack-velopack.ps1') -Version $version -OutputDir $output -PreviousPackage $PreviousPackage -PythonExecutable $PythonExecutable
