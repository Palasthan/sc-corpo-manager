param(
    [ValidateSet('debug', 'release')]
    [string]$Configuration = 'debug',
    [switch]$Test,
    [string]$PythonExecutable = 'python'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$source = Join-Path $root 'minerai-ocr'
$target = Join-Path $root 'src-gpui/target'
$work = Join-Path $target 'ocr-build'
$dist = Join-Path $target $Configuration
$lock = Join-Path $source 'requirements-build.lock'
$spec = Join-Path $source 'MineraiOCR.spec'

# Hash the inputs, including their names so a deletion or rename rebuilds the bundle.
$inputs = @(
    Get-Item -LiteralPath $PSCommandPath, $lock, $spec, (Join-Path $source 'main.py')
    Get-ChildItem -Path (Join-Path $source 'src/*.py') -File
    Get-ChildItem -LiteralPath (Join-Path $source 'assets') -File -Recurse
)
$fingerprint = ($inputs | Sort-Object FullName | ForEach-Object {
    $_.FullName.Substring($root.Length) + '=' + (Get-FileHash -LiteralPath $_.FullName).Hash
}) -join [Environment]::NewLine
$stamp = Join-Path $work "$Configuration.inputs"
$upToDate = (Test-Path -LiteralPath (Join-Path $dist 'ocr/MineraiOCR.exe') -PathType Leaf) -and
    (Test-Path -LiteralPath (Join-Path $dist 'ocr/_internal') -PathType Container) -and
    (Test-Path -LiteralPath $stamp) -and ([IO.File]::ReadAllText($stamp) -ceq $fingerprint)
if ($upToDate -and !$Test) { return }

$lockHash = (Get-FileHash -LiteralPath $lock).Hash.Substring(0, 12)
$venv = Join-Path $work "venv-312-$lockHash"
$python = Join-Path $venv 'Scripts/python.exe'
$ready = Join-Path $venv 'packages.ready'
if (!(Test-Path -LiteralPath $ready) -or !(Test-Path -LiteralPath $python)) {
    & $PythonExecutable -c "import sys, struct; sys.exit(0 if sys.version_info[:2] == (3, 12) and struct.calcsize('P') == 8 else 1)"
    if ($LASTEXITCODE -ne 0) { throw 'Python 3.12 x64 est requis pour compiler Minerai OCR.' }
    & $PythonExecutable -m venv $venv
    if ($LASTEXITCODE -ne 0) { throw "Creation de l'environnement Python OCR impossible." }
    & $python -m pip --disable-pip-version-check install --only-binary=:all: -r $lock
    if ($LASTEXITCODE -ne 0) { throw 'Installation des dependances OCR impossible.' }
    [IO.File]::WriteAllText($ready, $lockHash)
}

Push-Location -LiteralPath $source
try {
    if ($Test) {
        & $python -m unittest discover -s test
        if ($LASTEXITCODE -ne 0) { throw 'Les tests de Minerai OCR ont echoue.' }
    }
    if (!$upToDate) {
        & $python -m PyInstaller --noconfirm --clean --distpath $dist --workpath (Join-Path $work $Configuration) $spec
        if ($LASTEXITCODE -ne 0) { throw 'Compilation de Minerai OCR impossible.' }
        if (!(Test-Path -LiteralPath (Join-Path $dist 'ocr/MineraiOCR.exe') -PathType Leaf)) {
            throw 'Le paquet OCR est incomplet.'
        }
        [IO.File]::WriteAllText($stamp, $fingerprint)
    }
}
finally {
    Pop-Location
}
