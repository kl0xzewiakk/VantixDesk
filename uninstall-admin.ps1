# Part of the uninstaller that needs administrator rights: removes the task that starts
# PeerDesk as administrator, and its copy in Program Files unless another user needs it.
$dir = Join-Path $env:ProgramFiles 'PeerDesk'
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$session = (Get-Process -Id $PID).SessionId
Get-Process peerdesk -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session } | Stop-Process -Force
Get-ScheduledTask "PeerDesk $me" -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
Start-Sleep 1
if (-not (Get-ScheduledTask 'PeerDesk S-*' -ErrorAction SilentlyContinue)) {
    foreach ($f in 'peerdesk.exe', 'peerdesk.old.exe', 'peerdesk.new.exe', 'uninstall-admin.ps1') {
        Remove-Item -LiteralPath (Join-Path $dir $f) -Force -ErrorAction SilentlyContinue
    }
    if (-not (Get-ChildItem $dir -Force -ErrorAction SilentlyContinue)) { Remove-Item -LiteralPath $dir -ErrorAction SilentlyContinue }
}
