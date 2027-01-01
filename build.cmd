@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

set "DEPEND=E:\Code\workbuddy\WorkbuddyDepend"
set "RUSTUP_HOME=%DEPEND%\rustup"
set "CARGO_HOME=%DEPEND%\cargo"
set "CARGO_TARGET_DIR=%DEPEND%\build\gfq_v2_rust"
set "PATH=%DEPEND%\cargo\bin;%DEPEND%\tools\msys2-binutils\mingw64\bin;%PATH%"
set "PY=%USERPROFILE%\.workbuddy\binaries\python\versions\3.13.12\python.exe"
if not exist "%PY%" set "PY=python"
set "WINDRES=%DEPEND%\tools\msys2-binutils\mingw64\bin\windres.exe"

if not exist "%CARGO_HOME%\bin\cargo.exe" (
  echo [ERROR] Rust toolchain not found
  exit /b 1
)

echo [*] Checking embedded assets (onnxruntime.dll + PP-OCR models)...
"%PY%" "tools\fetch_assets.py"
if errorlevel 1 ( echo [ERROR] assets check failed & exit /b 1 )

echo [*] Generating icon.ico...
"%PY%" "tools\make_icon.py"
if errorlevel 1 ( echo [ERROR] icon generation failed & exit /b 1 )

echo [*] Compiling icon resource...
"%WINDRES%" -i "tools\icon.rc" -o "%CARGO_TARGET_DIR%\icon.o" -O coff --preprocessor="%PY%" --preprocessor-arg="%CD%\tools\preprocess.py"
if errorlevel 1 ( echo [ERROR] windres failed & exit /b 1 )
set "RUSTFLAGS=-C link-arg=%CARGO_TARGET_DIR%\icon.o"

echo [*] Building release exe...
cargo build --release
if errorlevel 1 ( echo [ERROR] cargo build failed & exit /b 1 )

echo [*] Installing Chinese-named exe...
set "PKG=攻防自动排队-聊天窗口获取官方公告版-Rust-v1.1.0"
set "EXE=攻防自动排队-聊天窗口获取官方公告版-Rust.exe"
if not exist "%PKG%" mkdir "%PKG%"
if exist "%PKG%\GfQueueHelperV2.ini" del /Q "%PKG%\GfQueueHelperV2.ini"
if exist "攻防自动排队助手-OCR版.exe" del /Q "攻防自动排队助手-OCR版.exe"
if exist "%PKG%\攻防自动排队助手-OCR版.exe" del /Q "%PKG%\攻防自动排队助手-OCR版.exe"
copy /Y "%CARGO_TARGET_DIR%\release\gf_queue_helper_v2_rust.exe" "%EXE%" >nul
if errorlevel 1 ( echo [ERROR] copy failed & exit /b 1 )
copy /Y "%CARGO_TARGET_DIR%\release\gf_queue_helper_v2_rust.exe" "%PKG%\%EXE%" >nul
if errorlevel 1 ( echo [ERROR] copy failed & exit /b 1 )

echo [OK] %PKG%\%EXE%
endlocal
