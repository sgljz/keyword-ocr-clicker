@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

set "PY=python"
set "WINDRES=windres"

if not defined DEPEND goto :depend_ready
for %%I in ("%DEPEND%") do set "DEPEND=%%~fI"
set "RUSTUP_HOME=%DEPEND%\rustup"
set "CARGO_HOME=%DEPEND%\cargo"
if not defined CARGO_TARGET_DIR set "CARGO_TARGET_DIR=%DEPEND%\build\keyword_ocr_clicker"
set "PATH=%DEPEND%\cargo\bin;%DEPEND%\tools\msys2-binutils\mingw64\bin;%PATH%"
set "WINDRES=%DEPEND%\tools\msys2-binutils\mingw64\bin\windres.exe"
:depend_ready

where cargo.exe >nul 2>nul
if errorlevel 1 (
  echo [ERROR] cargo not found. Install Rust ^(stable, x86_64-pc-windows-gnu^) or set DEPEND to a toolchain root.
  exit /b 1
)

echo [*] Checking embedded assets (onnxruntime.dll + PP-OCR models)...
"%PY%" "tools\fetch_assets.py"
if errorlevel 1 ( echo [ERROR] assets check failed & exit /b 1 )

echo [*] Generating icon.ico...
"%PY%" "tools\make_icon.py"
if errorlevel 1 ( echo [ERROR] icon generation failed & exit /b 1 )

echo [*] Compiling icon resource...
if not exist "%CARGO_TARGET_DIR%" mkdir "%CARGO_TARGET_DIR%"
"%WINDRES%" -i "tools\icon.rc" -o "%CARGO_TARGET_DIR%\icon.o" -O coff --preprocessor="%PY%" --preprocessor-arg="%CD%\tools\preprocess.py"
if errorlevel 1 ( echo [ERROR] windres failed & exit /b 1 )
set "RUSTFLAGS=-C link-arg=%CARGO_TARGET_DIR%\icon.o"

echo [*] Building release exe...
cargo build --release
if errorlevel 1 ( echo [ERROR] cargo build failed & exit /b 1 )

echo [*] Installing Chinese-named exe...
set "PKG=关键词识别自动点击-v1.2.0"
set "EXE=关键词识别自动点击.exe"
if not exist "%PKG%" mkdir "%PKG%"
if exist "%PKG%\KeywordClicker.ini" del /Q "%PKG%\KeywordClicker.ini"
copy /Y "%CARGO_TARGET_DIR%\release\keyword_ocr_clicker.exe" "%EXE%" >nul
if errorlevel 1 ( echo [ERROR] copy failed & exit /b 1 )
copy /Y "%CARGO_TARGET_DIR%\release\keyword_ocr_clicker.exe" "%PKG%\%EXE%" >nul
if errorlevel 1 ( echo [ERROR] copy failed & exit /b 1 )

echo [OK] %PKG%\%EXE%
endlocal
