@echo off
setlocal
set "GNU_BIN=%USERPROFILE%\.rustup\toolchains\stable-x86_64-pc-windows-gnu\bin"
set "RUSTC=%GNU_BIN%\rustc.exe"
set "RUSTDOC=%GNU_BIN%\rustdoc.exe"
set "TARGET_DIR=%LOCALAPPDATA%\rustplug-target-gnu"

if "%~1"=="--build" (
    "%GNU_BIN%\cargo.exe" build --offline -p rustplug --features native-ble --target x86_64-pc-windows-gnu --target-dir "%TARGET_DIR%" || exit /b 1
    copy /Y "%TARGET_DIR%\x86_64-pc-windows-gnu\debug\rustplug.exe" "%~dp0rustplug.exe" >nul
)

start "" "%~dp0rustplug.exe"
