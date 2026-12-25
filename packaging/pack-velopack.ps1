param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$OutputDir,
    [string]$PreviousPackage,
    [ValidateSet('CorpoManager','CorpoManagerTest')][string]$Id = 'CorpoManager',
    [string]$PythonExecutable = 'python'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$release = Join-Path $root 'src-gpui/target/release'
$work = Join-Path $root "src-gpui/target/pack-$([guid]::NewGuid())"
$stage = Join-Path $work 'stage'
$out = Join-Path $work 'packages'
New-Item -ItemType Directory -Path "$stage/assets",$out -Force | Out-Null
Copy-Item "$release/corpo-manager.exe" $stage
Copy-Item "$release/corpo-restart.exe" $stage
Copy-Item "$root/src-gpui/assets/intro*.mp4" "$stage/assets"
if (!(Test-Path "$release/ocr/MineraiOCR.exe") -or !(Test-Path "$stage/assets/intro*.mp4")) { throw 'Ressources manquantes' }
& $PythonExecutable "$PSScriptRoot/bundle-ocr.py" "$release/ocr" "$stage/ocr.zip"
if ($LASTEXITCODE -ne 0) { throw 'Création du paquet OCR impossible' }
if ($PreviousPackage) {
    $base = Get-Item -LiteralPath $PreviousPackage
    if ($base.Name -notmatch "^$Id-(\d+\.\d+\.\d+)-full\.nupkg$") { throw 'Paquet précédent invalide' }
    $previous = $Matches[1]
    if ([version]$previous -ge [version]$Version) { throw 'Version antérieure attendue' }
    Copy-Item $base.FullName $out
}
$title = if ($Id -eq 'CorpoManager') { 'Corpo Manager' } else { 'Corpo Manager Test' }
& vpk pack --packId $Id --packTitle $title --packVersion $Version --channel win --runtime win-x64 --packDir $stage --outputDir $out --mainExe corpo-manager.exe --icon "$root/src-gpui/assets/corpo-manager.ico" --framework webview2 --shortcuts StartMenuRoot --noPortable
if ($LASTEXITCODE -ne 0) { throw 'Échec de vpk pack' }
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
$assets = @((Get-Content "$out/releases.win.json" -Raw | ConvertFrom-Json).Assets | Where-Object Version -eq $Version)
if (!($assets | Where-Object Type -eq Full)) { throw 'Paquet complet absent' }
if ($PreviousPackage -and !($assets | Where-Object Type -eq Delta)) { throw 'Delta absent' }
foreach ($asset in $assets) { Copy-Item (Join-Path $out $asset.FileName) $OutputDir }
Copy-Item "$out/$Id-win-Setup.exe" $OutputDir
Copy-Item "$release/corpo-migrate.exe" "$OutputDir/CorpoManager-$Version-windows-x64-setup.exe"
$feed = @{ Assets = $assets; Base = $previous } | ConvertTo-Json -Depth 6
[IO.File]::WriteAllText((Join-Path (Resolve-Path $OutputDir).Path 'releases.win.json'), $feed, [Text.UTF8Encoding]::new($false))
if ((Resolve-Path $work).Path -eq [IO.Path]::GetFullPath($work) -and (Split-Path $work -Leaf) -match '^pack-[0-9a-f-]{36}$') {
    Remove-Item -Recurse -Force -LiteralPath $work
}
