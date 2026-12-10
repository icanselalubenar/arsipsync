; Skrip Installer Windows Inno Setup 6 untuk ArsipSync (Fase 4)
; Menghasilkan installer ringan (<= 15 MB) untuk Windows 10 (1809+) dan Windows 11 64-bit.
; Uninstaller memanggil `--unregister-sync-root` terlebih dahulu agar file lokal TIDAK hilang.

[Setup]
AppId={{8D7C2A9B-5F31-4E6B-A8D1-94F2A3E01B20}
AppName=ArsipSync
AppVersion=1.0.0
AppPublisher=Asosiasi (Staf IT)
DefaultDirName={localappdata}\Programs\ArsipSync
DefaultGroupName=ArsipSync
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=Output
OutputBaseFilename=ArsipSync-Setup-1.0.0
SetupIconFile=windows\arsipsync.ico
UninstallDisplayIcon={app}\arsipsync.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "..\target\release\arsipsync-client.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "windows\arsipsync.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\ArsipSync"; Filename: "{app}\arsipsync-client.exe"; IconFilename: "{app}\arsipsync.ico"
Name: "{userdesktop}\ArsipSync"; Filename: "{app}\arsipsync-client.exe"; IconFilename: "{app}\arsipsync.ico"
Name: "{group}\Uninstall ArsipSync"; Filename: "{uninstallexe}"

[Registry]
; Mulai otomatis saat login Windows (FR-U5)
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "ArsipSync"; ValueData: """{app}\arsipsync-client.exe"" run"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\arsipsync-client.exe"; Parameters: "run"; Description: "Jalankan ArsipSync sekarang"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Batalkan pendaftaran sync root cfapi dengan aman sebelum uninstall (Bagian 9)
Filename: "{app}\arsipsync-client.exe"; Parameters: "unregister-sync-root"; Flags: runhidden
