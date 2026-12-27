# Part of the uninstaller that needs administrator rights: removes the task that starts
# VantixDesk as administrator, and its copy in Program Files unless another user needs it.
$dir = Join-Path $env:ProgramFiles 'VantixDesk'
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$session = (Get-Process -Id $PID).SessionId
Get-Process vantixdesk, peerdesk -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session } | Stop-Process -Force
Get-ScheduledTask "VantixDesk $me" -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
Start-Sleep 1
if (-not (Get-ScheduledTask 'VantixDesk S-*' -ErrorAction SilentlyContinue)) {
    foreach ($f in 'vantixdesk.exe', 'vantixdesk.old.exe', 'vantixdesk.new.exe', 'uninstall-admin.ps1') {
        Remove-Item -LiteralPath (Join-Path $dir $f) -Force -ErrorAction SilentlyContinue
    }
    if (-not (Get-ChildItem $dir -Force -ErrorAction SilentlyContinue)) { Remove-Item -LiteralPath $dir -ErrorAction SilentlyContinue }
}
