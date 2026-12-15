#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef BinaryDirectory
  #error BinaryDirectory is required
#endif
#ifndef LegacyLicenses
  #error LegacyLicenses is required
#endif

[Setup]
AppId={{59F30C9E-70D7-49BD-AE2D-41EBF5681BA7}
AppName=ForgeCrade
AppVersion={#AppVersion}
AppPublisher=ForgeCrade contributors
AppPublisherURL=https://github.com/SteoXX/forgecrade
DefaultDirName={localappdata}\Programs\ForgeCrade
DisableProgramGroupPage=yes
CloseApplications=no
RestartApplications=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.17763
OutputBaseFilename=forgecrade-{#AppVersion}-windows-x86_64
SetupIconFile=ForgeCrade.ico
UninstallDisplayIcon={app}\ForgeCrade.ico
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#BinaryDirectory}\forgecrade.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinaryDirectory}\forgecrade-preview.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinaryDirectory}\forgecrade-maintenance.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "ForgeCrade.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#LegacyLicenses}\*"; DestDir: "{app}\licenses\legacy"; Flags: ignoreversion recursesubdirs createallsubdirs
#ifdef DesktopLicenses
Source: "{#DesktopLicenses}\*"; DestDir: "{app}\licenses\desktop"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Icons]
Name: "{autoprograms}\ForgeCrade"; Filename: "{app}\forgecrade.exe"; IconFilename: "{app}\ForgeCrade.ico"; WorkingDir: "{app}"
