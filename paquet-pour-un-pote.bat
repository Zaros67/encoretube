@echo off
chcp 65001 >nul
title EncoreTube - paquet pour un pote
cd /d "%~dp0"
if not exist "target\release\encoretube.exe" (
  echo [ERREUR] Compile d'abord avec installer-et-compiler.bat
  goto :fin
)
set "TMPD=%TEMP%\encoretube-paquet\EncoreTube"
if exist "%TEMP%\encoretube-paquet" rmdir /s /q "%TEMP%\encoretube-paquet"
mkdir "%TMPD%"
rem Seulement les fichiers publics : jamais cookies.txt, config.json, state.json, webview
copy /y "target\release\encoretube.exe" "%TMPD%\" >nul
copy /y "A-LIRE.txt" "%TMPD%\" >nul
copy /y "README.md" "%TMPD%\" >nul
copy /y "LICENSE" "%TMPD%\" >nul
powershell -NoProfile -Command "Compress-Archive -Path '%TEMP%\encoretube-paquet\EncoreTube' -DestinationPath '%~dp0EncoreTube-pour-un-pote.zip' -Force"
rmdir /s /q "%TEMP%\encoretube-paquet"
echo.
echo [OK] Fichier pret : %~dp0EncoreTube-pour-un-pote.zip
echo Il ne contient ni tes cookies, ni ta config, ni ta session.
:fin
echo.
pause
