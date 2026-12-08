param(
    [string]$PythonExecutable = 'python'
)

$ErrorActionPreference = 'Stop'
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

$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (!$iscc) { $iscc = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe' }
if (!(Test-Path -LiteralPath $iscc -PathType Leaf)) { throw 'Compilateur Inno Setup 6 introuvable.' }

New-Item -ItemType Directory -Force -Path $output | Out-Null
$bootstrapper = Join-Path $output 'MicrosoftEdgeWebview2Setup.exe'
Invoke-WebRequest -UseBasicParsing -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $bootstrapper
$signature = Get-AuthenticodeSignature -FilePath $bootstrapper
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(?:^|, )CN=Microsoft Corporation(?:,|$)') {
    throw 'La signature du bootstrapper WebView2 est invalide.'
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
& $iscc "/DAppVersion=$version" "/DPackageDir=$output" (Join-Path $PSScriptRoot 'corpo-manager.iss')
if ($LASTEXITCODE -ne 0) { throw 'Impossible de compiler le paquet Windows.' }
$installer = Get-Item -LiteralPath (Join-Path $output "CorpoManager-$version-windows-x64-setup.exe")
if ($installer.Length -gt 256MB) { throw 'Le paquet depasse les 256 Mio acceptes par la mise a jour.' }
