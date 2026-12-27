# VantixDesk installer. Installs for the current user only. VantixDesk itself then asks to run as administrator.
#
#   irm https://github.com/OWNER/vantixdesk/releases/latest/download/install.ps1 | iex
#
# To remove it: Settings > Apps > VantixDesk > Uninstall.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # the progress bar makes downloads many times slower
    $base = 'https://github.com/OWNER/vantixdesk/releases/latest/download'   # filled in by the release workflow
    if ($env:VANTIXDESK_INSTALL_FROM) { $base = $env:VANTIXDESK_INSTALL_FROM }  # for tests
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\VantixDesk'
    if ($env:VANTIXDESK_INSTALL_TO) { $dir = $env:VANTIXDESK_INSTALL_TO }
    $exe = Join-Path $dir 'vantixdesk.exe'
    $new = Join-Path $dir 'vantixdesk.download.exe'
    $before = Join-Path $env:LOCALAPPDATA 'Programs\PeerDesk\peerdesk.exe'   # its name until version 0.4

    if (-not [Environment]::Is64BitOperatingSystem) { throw 'VantixDesk needs 64-bit Windows 10 or 11.' }
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    Write-Host 'Downloading VantixDesk...'
    New-Item -ItemType Directory -Force $dir | Out-Null
    $raw = (Invoke-WebRequest "$base/latest.json" -UseBasicParsing).Content
    if ($raw -is [byte[]]) { $raw = [Text.Encoding]::UTF8.GetString($raw) }
    $latest = $raw | ConvertFrom-Json
    Invoke-WebRequest "$base/vantixdesk.exe" -OutFile $new -UseBasicParsing
    if ((Get-FileHash $new -Algorithm SHA256).Hash -ne $latest.sha256) {
        Remove-Item $new
        throw 'The download is damaged. Please run the command again.'
    }

    # Replace a copy that may be running.
    Get-Process vantixdesk, peerdesk -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe -or (-not $env:VANTIXDESK_INSTALL_TO -and $_.Path -eq $before) } | Stop-Process -Force -ErrorAction SilentlyContinue
    if (-not $env:VANTIXDESK_INSTALL_TO) {
        Start-Sleep -Milliseconds 500
        $session = (Get-Process -Id $PID).SessionId
        if (Get-Process vantixdesk, peerdesk -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session }) {
            # It runs as administrator, so only an administrator can close it. The copy
            # in Program Files, if there is one, is replaced at the same time.
            $code = @"
`$ErrorActionPreference = 'Stop'
Get-Process vantixdesk, peerdesk -ErrorAction SilentlyContinue | Where-Object { `$_.SessionId -eq $session } | Stop-Process -Force
Start-Sleep 1
`$to = Join-Path `$env:ProgramFiles 'VantixDesk\vantixdesk.exe'
if (Test-Path `$to) {
    `$tmp = Join-Path `$env:ProgramFiles 'VantixDesk\vantixdesk.new.exe'
    Copy-Item -LiteralPath '$($new -replace "'", "''")' `$tmp -Force
    if ((Get-FileHash `$tmp -Algorithm SHA256).Hash -eq '$($latest.sha256 -replace '[^0-9a-fA-F]', '')') { Move-Item `$tmp `$to -Force } else { Remove-Item `$tmp }
}
"@
            Write-Host 'VantixDesk is running as administrator. Please click Yes, so it can be closed and updated.'
            try { Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList '-NoProfile', '-EncodedCommand', ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($code))) }
            catch { throw 'VantixDesk is still running. Quit it with its icon next to the clock, then run the command again.' }
        }
    }
    for ($i = 0; ; $i++) {
        try { Move-Item $new $exe -Force; break }
        catch { if ($i -ge 20) { throw }; Start-Sleep -Milliseconds 250 }
    }

    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\VantixDesk'
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'VantixDesk.lnk'
    if (-not $env:VANTIXDESK_INSTALL_TO) {
        $s = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
        $s.TargetPath = $exe
        $s.WorkingDirectory = $dir
        $s.Description = 'Remote desktop'
        $s.Save()

        # Settings and received files are kept.
        @"
`$a = Join-Path `$env:ProgramFiles 'VantixDesk\uninstall-admin.ps1'
if (Test-Path `$a) { Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File ``"`$a``"" }
Get-Process vantixdesk, peerdesk -ErrorAction SilentlyContinue | Where-Object { `$_.Path -eq '$($exe -replace "'", "''")' } | Stop-Process -Force
Start-Sleep 1
Remove-Item -LiteralPath '$($link -replace "'", "''")' -Force -ErrorAction SilentlyContinue
Remove-ItemProperty '$run' VantixDesk -ErrorAction SilentlyContinue
Remove-Item '$key' -Recurse -ErrorAction SilentlyContinue
foreach (`$f in 'vantixdesk.exe', 'vantixdesk.old.exe', 'vantixdesk.new.exe', 'vantixdesk.download.exe', 'uninstall.ps1') {
    Remove-Item -LiteralPath (Join-Path '$($dir -replace "'", "''")' `$f) -Force -ErrorAction SilentlyContinue
}
"@ | Set-Content (Join-Path $dir 'uninstall.ps1') -Encoding UTF8
        New-Item $key -Force | Out-Null
        $values = @{
            DisplayName     = 'VantixDesk'
            DisplayIcon     = $exe
            Publisher       = 'VantixDesk contributors'
            InstallLocation = $dir
            UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$dir\uninstall.ps1`""
        }
        foreach ($v in $values.GetEnumerator()) { Set-ItemProperty $key $v.Key $v.Value }
        foreach ($v in 'NoModify', 'NoRepair') { Set-ItemProperty $key $v 1 -Type DWord }
    }

    if (-not $env:VANTIXDESK_INSTALL_TO) {
        # Remove the program under its old name. Address, settings and lists stay.
        if (Get-ItemProperty $run PeerDesk -ErrorAction SilentlyContinue) {
            Remove-ItemProperty $run PeerDesk
            Set-ItemProperty $run VantixDesk "`"$exe`" --hidden"
        }
        Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerDesk' -Recurse -ErrorAction SilentlyContinue
        Remove-Item (Join-Path ([Environment]::GetFolderPath('Programs')) 'PeerDesk.lnk') -Force -ErrorAction SilentlyContinue
        $old = Split-Path $before
        foreach ($f in 'peerdesk.exe', 'peerdesk.old.exe', 'peerdesk.new.exe', 'peerdesk.download.exe', 'vantixdesk.old.exe', 'vantixdesk.new.exe', 'uninstall.ps1') {
            Remove-Item -LiteralPath (Join-Path $old $f) -Force -ErrorAction SilentlyContinue
        }
        if ((Test-Path $old) -and -not (Get-ChildItem $old -Force)) { Remove-Item -LiteralPath $old }
    }

    Start-Process $exe
    Write-Host "VantixDesk $($latest.version) is installed and open. You can find it in the Start menu." -ForegroundColor Green
}
