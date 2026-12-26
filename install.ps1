# PeerDesk installer. Installs for the current user only. PeerDesk itself then asks to run as administrator.
#
#   irm https://github.com/OWNER/peerdesk/releases/latest/download/install.ps1 | iex
#
# To remove it: Settings > Apps > PeerDesk > Uninstall.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # the progress bar makes downloads many times slower
    $base = 'https://github.com/OWNER/peerdesk/releases/latest/download'   # filled in by the release workflow
    if ($env:PEERDESK_INSTALL_FROM) { $base = $env:PEERDESK_INSTALL_FROM }  # for tests
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\PeerDesk'
    if ($env:PEERDESK_INSTALL_TO) { $dir = $env:PEERDESK_INSTALL_TO }
    $exe = Join-Path $dir 'peerdesk.exe'
    $new = Join-Path $dir 'peerdesk.download.exe'

    if (-not [Environment]::Is64BitOperatingSystem) { throw 'PeerDesk needs 64-bit Windows 10 or 11.' }
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    Write-Host 'Downloading PeerDesk...'
    New-Item -ItemType Directory -Force $dir | Out-Null
    $raw = (Invoke-WebRequest "$base/latest.json" -UseBasicParsing).Content
    if ($raw -is [byte[]]) { $raw = [Text.Encoding]::UTF8.GetString($raw) }
    $latest = $raw | ConvertFrom-Json
    Invoke-WebRequest "$base/peerdesk.exe" -OutFile $new -UseBasicParsing
    if ((Get-FileHash $new -Algorithm SHA256).Hash -ne $latest.sha256) {
        Remove-Item $new
        throw 'The download is damaged. Please run the command again.'
    }

    # Replace a copy that may be running.
    Get-Process peerdesk -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } | Stop-Process -Force
    for ($i = 0; ; $i++) {
        try { Move-Item $new $exe -Force; break }
        catch { if ($i -ge 20) { throw }; Start-Sleep -Milliseconds 250 }
    }

    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerDesk'
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'PeerDesk.lnk'
    if (-not $env:PEERDESK_INSTALL_TO) {
        $s = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
        $s.TargetPath = $exe
        $s.WorkingDirectory = $dir
        $s.Description = 'Remote desktop'
        $s.Save()

        # Settings and received files are kept.
        @"
Get-Process peerdesk -ErrorAction SilentlyContinue | Where-Object { `$_.Path -eq '$($exe -replace "'", "''")' } | Stop-Process -Force
Start-Sleep 1
Remove-Item -LiteralPath '$($link -replace "'", "''")' -Force -ErrorAction SilentlyContinue
Remove-ItemProperty '$run' PeerDesk -ErrorAction SilentlyContinue
Remove-Item '$key' -Recurse -ErrorAction SilentlyContinue
foreach (`$f in 'peerdesk.exe', 'peerdesk.old.exe', 'peerdesk.new.exe', 'peerdesk.download.exe', 'uninstall.ps1') {
    Remove-Item -LiteralPath (Join-Path '$($dir -replace "'", "''")' `$f) -Force -ErrorAction SilentlyContinue
}
"@ | Set-Content (Join-Path $dir 'uninstall.ps1') -Encoding UTF8
        New-Item $key -Force | Out-Null
        $values = @{
            DisplayName     = 'PeerDesk'
            DisplayIcon     = $exe
            Publisher       = 'PeerDesk contributors'
            InstallLocation = $dir
            UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$dir\uninstall.ps1`""
        }
        foreach ($v in $values.GetEnumerator()) { Set-ItemProperty $key $v.Key $v.Value }
        foreach ($v in 'NoModify', 'NoRepair') { Set-ItemProperty $key $v 1 -Type DWord }
    }

    Start-Process $exe
    Write-Host "PeerDesk $($latest.version) is installed and open. You can find it in the Start menu." -ForegroundColor Green
}
