param(
    [Parameter(Mandatory)][string]$Version,
    [string]$PreviousPackage,
    [string]$PythonExecutable = 'python',
    [string]$OutputDir = "$PSScriptRoot/../src-gpui/target/distribution",
    [ValidateSet('CorpoManager','CorpoManagerTest')][string]$Id = 'CorpoManager',
    [switch]$PackagesOnly
)
$ErrorActionPreference = 'Stop'
$full = Get-Item "$OutputDir/$Id-$Version-full.nupkg"
$setup = Get-Item "$OutputDir/$Id-win-Setup.exe"
$bridge = Get-Item "$OutputDir/CorpoManager-$Version-windows-x64-setup.exe"
if ($bridge.Length -gt 256MB) { throw 'Migration incompatible avec le client historique' }
if ($PreviousPackage) {
    $delta = Get-Item "$OutputDir/$Id-$Version-delta.nupkg"
    $patched = Join-Path $PSScriptRoot "../src-gpui/target/patched-$([guid]::NewGuid()).nupkg"
    & vpk delta patch --base $PreviousPackage --patch $delta.FullName --output $patched
    if ($LASTEXITCODE -ne 0) { throw 'Reconstruction impossible' }
    $expected = & $PythonExecutable "$PSScriptRoot/inventory.py" $full.FullName
    if ($LASTEXITCODE -ne 0) { throw 'Lecture du paquet complet impossible' }
    $actual = & $PythonExecutable "$PSScriptRoot/inventory.py" $patched
    if ($LASTEXITCODE -ne 0) { throw 'Lecture du paquet reconstruit impossible' }
    if ($expected -cne $actual) { throw 'Inventaire du delta incorrect' }
    Write-Output "Paquet complet $($full.Length) octets, delta $($delta.Length) octets"
}
if ($PackagesOnly) { return }
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:CORPO_TEST_RUNNER -ne 'github-hosted') {
    throw 'Installation de test réservée au runner Windows éphémère. Utiliser -PackagesOnly en local.'
}
$installed = Join-Path $env:RUNNER_TEMP 'Corpo OCR smoke'
$process = Start-Process $setup.FullName -ArgumentList @('--silent','--installto',"`"$installed`"") -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Échec de l’installation $($process.ExitCode)" }
$current = Join-Path $installed 'current'
$ocr = Join-Path $installed 'ocr-cache/runtime'
Get-Item "$current/ocr.zip","$current/corpo-restart.exe" -ErrorAction Stop
# The restart window must survive replacement of current/ and close on the
# first-frame signal, even when it runs with a different working directory.
$waitDir = New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP "restart-$([guid]::NewGuid())")
Copy-Item "$current/corpo-restart.exe" $waitDir.FullName
$markerId = [guid]::NewGuid().ToString()
$marker = New-Item -ItemType File -Path (Join-Path $waitDir.FullName $markerId)
try {
    $wait = Start-Process "$($waitDir.FullName)/corpo-restart.exe" -ArgumentList $markerId,$Version,'51d8e6' -WindowStyle Hidden -PassThru
    if ($wait.WaitForExit(500)) { throw 'Fermeture prématurée de la fenêtre de mise à jour' }
} finally {
    Remove-Item -LiteralPath $marker.FullName -ErrorAction SilentlyContinue
}
if (!$wait.WaitForExit(5000) -or $wait.ExitCode -ne 0) { throw 'Fenêtre de mise à jour bloquée' }
if (Test-Path "$current/ocr") { throw 'OCR décompressé dans le répertoire remplacé par Velopack' }
$process = Start-Process "$current/corpo-manager.exe" -ArgumentList '--corpo-prepare-ocr' -WindowStyle Hidden -PassThru
if (!$process.WaitForExit(60000) -or $process.ExitCode -ne 0) { throw 'Échec de la préparation OCR' }
Get-Item "$installed/Update.exe","$current/corpo-manager.exe","$current/sq.version","$ocr/_internal/assets/phenix_3_notes.wav" -ErrorAction Stop
if (@(Get-ChildItem "$current/assets/intro*.mp4").Count -lt 1) { throw 'Vidéos absentes' }
if (@(Get-ChildItem "$ocr/_internal/rapidocr_onnxruntime/models/*.onnx").Count -lt 3) { throw 'Modèles OCR absents' }
$process = Start-Process "$ocr/MineraiOCR.exe" -ArgumentList '--help' -WindowStyle Hidden -PassThru
if (!$process.WaitForExit(30000) -or $process.ExitCode -ne 0) { throw 'Échec du lancement OCR' }
