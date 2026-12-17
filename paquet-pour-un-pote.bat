@echo off
chcp 65001 >nul
title YTM Lite - paquet pour un pote
cd /d "%~dp0"
if not exist "target\release\ytm-lite.exe" (
  echo [ERREUR] Compile d'abord avec installer-et-compiler.bat
  goto :fin
)
set "TMPD=%TEMP%\ytm-lite-paquet\YTM-Lite"
if exist "%TEMP%\ytm-lite-paquet" rmdir /s /q "%TEMP%\ytm-lite-paquet"
mkdir "%TMPD%"
rem Seulement les fichiers publics : jamais cookies.txt, config.json, state.json, webview
copy /y "target\release\ytm-lite.exe" "%TMPD%\" >nul
copy /y "A-LIRE.txt" "%TMPD%\" >nul
copy /y "README.md" "%TMPD%\" >nul
copy /y "LICENSE" "%TMPD%\" >nul
powershell -NoProfile -Command "Compress-Archive -Path '%TEMP%\ytm-lite-paquet\YTM-Lite' -DestinationPath '%~dp0YTM-Lite-pour-un-pote.zip' -Force"
rmdir /s /q "%TEMP%\ytm-lite-paquet"
echo.
echo [OK] Fichier pret : %~dp0YTM-Lite-pour-un-pote.zip
echo Il ne contient ni tes cookies, ni ta config, ni ta session.
:fin
echo.
pause
