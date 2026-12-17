@echo off
chcp 65001 >nul
title EncoreTube - compilation
cd /d "%~dp0"
set "CARGO=%USERPROFILE%\.cargo\bin\cargo.exe"
set "RUSTUP=%USERPROFILE%\.cargo\bin\rustup.exe"
set "OUT=%~dp0EncoreTube"

echo === 1/4 Rust ===
if not exist "%CARGO%" winget install -e --id Rustlang.Rustup --accept-package-agreements --accept-source-agreements
if exist "%RUSTUP%" "%RUSTUP%" default stable
if not exist "%CARGO%" goto :norust

echo.
echo === 2/4 Outils de compilation C++ (MSVC) ===
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VSPATH="
if exist "%VSWHERE%" for /f "usebackq delims=" %%i in (`"%VSWHERE%" -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSPATH=%%i"
if not defined VSPATH goto :installvs
echo Deja installes : "%VSPATH%"
goto :vsok
:installvs
echo Installation des Build Tools, plusieurs Go. Windows va demander une autorisation...
winget install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-package-agreements --accept-source-agreements --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
:vsok

echo.
echo === 3/4 Compilation ===
tasklist /fi "imagename eq encoretube.exe" | find /i "encoretube.exe" >nul && goto :running
tasklist /fi "imagename eq ytm-lite.exe" | find /i "ytm-lite.exe" >nul && goto :running
"%CARGO%" build --release
if errorlevel 1 goto :buildfail

echo.
echo === 4/4 Dossier de l'appli ===
rem Ancien nom (YTM Lite) : on reprend son dossier tel quel, avec reglages, connexion et cache
if not exist "%OUT%" if exist "%~dp0YTM-Lite" ren "%~dp0YTM-Lite" "EncoreTube"
if exist "%OUT%\ytm-lite.exe" del /q "%OUT%\ytm-lite.exe"
if exist "%OUT%\ytm-lite.log" ren "%OUT%\ytm-lite.log" "encoretube.log"
if not exist "%OUT%" mkdir "%OUT%"
copy /y "target\release\encoretube.exe" "%OUT%\encoretube.exe" >nul
copy /y "README.md" "%OUT%\README.md" >nul
copy /y "LICENSE" "%OUT%\LICENSE" >nul
echo.
echo [OK] Appli prete dans : %OUT%
echo yt-dlp et Deno sont telecharges par l'appli au besoin.
goto :fin

:running
echo [ERREUR] EncoreTube est ouvert : quitte-le (clic droit sur l'icone pres de l'horloge, Quitter) puis relance ce script.
goto :fin
:norust
echo [ERREUR] Rust introuvable apres installation. Ferme cette fenetre et relance le script.
goto :fin
:buildfail
echo [ERREUR] La compilation a echoue : envoie la capture de cette fenetre.
:fin
echo.
pause
