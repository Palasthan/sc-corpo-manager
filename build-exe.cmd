@echo off
setlocal EnableExtensions DisableDelayedExpansion
pushd "%~dp0" || exit /b 1

where /q npm.cmd
if errorlevel 1 call :findJetBrainsNode
where /q npm.cmd
if errorlevel 1 (
    echo Node.js et npm sont introuvables. Installe Node.js puis relance ce fichier.
    goto :failed
)

call :configurePortableTools
where /q cargo.exe
if errorlevel 1 (
    echo Cargo est introuvable. Installe Rust avec rustup puis relance ce fichier.
    goto :failed
)

if not exist "node_modules\.bin\tauri.cmd" (
    call npm.cmd ci
    if errorlevel 1 goto :failed
)

if /i "%~1"=="dev" goto :dev

call npm.cmd run tauri build -- --bundles nsis
if errorlevel 1 goto :failed

echo.
echo Installateur disponible dans "%CD%\src-tauri\target\release\bundle\nsis".
popd
exit /b 0

:dev
node.exe scripts\dev.mjs
if "%errorlevel%"=="130" (
    popd
    exit /b 130
)
if errorlevel 1 goto :failed
popd
exit /b 0

:failed
echo.
echo La commande Tauri a echoue.
popd
pause
exit /b 1

:findJetBrainsNode
for /d %%I in ("%LOCALAPPDATA%\JetBrains\IntelliJIdea*") do (
    for /d %%N in ("%%~fI\acp-agents\.runtimes\node\*") do (
        if exist "%%~fN\npm.cmd" (
            set "PATH=%%~fN;%PATH%"
            exit /b 0
        )
    )
)
exit /b 1

:configurePortableTools
rem Use the local build toolchain when it is available.
set "BUILD_TOOLS=%LOCALAPPDATA%\CorpoManagerBuildTools"
if not exist "%BUILD_TOOLS%\cargo\bin\cargo.exe" exit /b 0
if not exist "%BUILD_TOOLS%\sdk\sdk\lib\um\x86_64\kernel32.lib" exit /b 0

set "VC_BIN="
set "SDK_BIN="
for /d %%V in ("%BUILD_TOOLS%\vc-bin\Contents\VC\Tools\MSVC\*") do (
    if exist "%%~fV\bin\Hostx64\x64\link.exe" set "VC_BIN=%%~fV\bin\Hostx64\x64"
)
for /d %%S in ("%BUILD_TOOLS%\sdk-bin\bin\*") do (
    if exist "%%~fS\x64\rc.exe" set "SDK_BIN=%%~fS\x64"
)
if not defined VC_BIN exit /b 0
if not defined SDK_BIN exit /b 0

set "CARGO_HOME=%BUILD_TOOLS%\cargo"
set "RUSTUP_HOME=%BUILD_TOOLS%\rustup"
set "PATH=%CARGO_HOME%\bin;%VC_BIN%;%SDK_BIN%;%PATH%"
set "LIB=%BUILD_TOOLS%\sdk\crt\lib\x86_64;%BUILD_TOOLS%\sdk\sdk\lib\ucrt\x86_64;%BUILD_TOOLS%\sdk\sdk\lib\um\x86_64"
set "INCLUDE=%BUILD_TOOLS%\sdk\crt\include;%BUILD_TOOLS%\sdk\sdk\include\ucrt;%BUILD_TOOLS%\sdk\sdk\include\shared;%BUILD_TOOLS%\sdk\sdk\include\um;%BUILD_TOOLS%\sdk\sdk\include\winrt"
set "CC=%VC_BIN%\cl.exe"
set "CXX=%CC%"
set "AR=%VC_BIN%\lib.exe"
set "RC=%SDK_BIN%\rc.exe"
set "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=%VC_BIN%\link.exe"
exit /b 0
