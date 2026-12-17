; Installateur Windows d'EncoreTube (Inno Setup 6)
; Compilé par GitHub Actions : iscc /DAppVersion=1.2.3 installer\encoretube.iss
; L'appli range ses réglages à côté de l'exe : installation dans le profil
; de l'utilisateur (pas de droits administrateur, mise à jour auto possible).

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6E9F3C1A-2B7D-4E58-9A41-E0C7B3D52F18}
AppName=EncoreTube
AppVersion={#AppVersion}
AppVerName=EncoreTube {#AppVersion}
AppPublisher=Zaros
AppPublisherURL=https://github.com/Zaros67/encoretube
VersionInfoVersion={#AppVersion}
VersionInfoDescription=Installateur d'EncoreTube
DefaultDirName={localappdata}\Programs\EncoreTube
DefaultGroupName=EncoreTube
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=EncoreTube-Setup-x64
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\encoretube.exe
UninstallDisplayName=EncoreTube
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=force
RestartApplications=no

[Languages]
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
fr.DeleteData=Supprimer aussi tes réglages, ta connexion Google et le cache d'EncoreTube ?%n%n(Choisis Non si tu comptes le réinstaller.)
en.DeleteData=Also delete your EncoreTube settings, Google sign-in and cache?%n%n(Choose No if you plan to reinstall it.)

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\encoretube.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\EncoreTube"; Filename: "{app}\encoretube.exe"
Name: "{autodesktop}\EncoreTube"; Filename: "{app}\encoretube.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\encoretube.exe"; Description: "{cm:LaunchProgram,EncoreTube}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\encoretube.old.exe"
Type: files; Name: "{app}\encoretube.new.exe"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    // Retire le lancement avec Windows s'il était activé
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'EncoreTube');
  if CurUninstallStep = usPostUninstall then
    if (not UninstallSilent) and
       (MsgBox(ExpandConstant('{cm:DeleteData}'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
      DelTree(ExpandConstant('{app}'), True, True, True);
end;
