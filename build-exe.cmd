@echo off
setlocal EnableExtensions DisableDelayedExpansion
pushd "%~dp0" || exit /b 1

call :configurePortableTools
where /q cargo.exe
if errorlevel 1 (
    echo Cargo est introuvable. Installe Rust avec rustup puis relance ce fichier.
    popd
    exit /b 1
)

if /i "%~1"=="dev" goto :dev
if /i "%~1"=="gpui" goto :dev
if /i "%~1"=="release-rust-only" goto :releaseRust
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0packaging\build-ocr.ps1" -Configuration release
if errorlevel 1 goto :ocrFailed

:releaseRust
cargo build --release --locked --manifest-path src-gpui\Cargo.toml
set "RESULT=%errorlevel%"
if "%RESULT%"=="0" echo Executable : "%CD%\src-gpui\target\release\corpo-manager.exe"
popd
exit /b %RESULT%

:dev
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0packaging\build-ocr.ps1" -Configuration debug
if errorlevel 1 goto :ocrFailed
cargo run --locked --manifest-path src-gpui\Cargo.toml
set "RESULT=%errorlevel%"
popd
exit /b %RESULT%

:ocrFailed
popd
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
if not defined GPUI_FXC_PATH if exist "%SDK_BIN%\fxc.exe" set "GPUI_FXC_PATH=%SDK_BIN%\fxc.exe"
set "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=%VC_BIN%\link.exe"
exit /b 0
