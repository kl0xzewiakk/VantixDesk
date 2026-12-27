<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.png">
  <img src="assets/logo-light.png" alt="Vantix" width="360">
</picture>

# VantixDesk

Remote desktop for Windows. No accounts, no licence keys, no session limits. One native program written in Rust.

## Install

Open PowerShell, paste this and press Enter:

```powershell
irm https://vantixfps.pl/desk | iex
```

That address leads to the installer here on GitHub. The long form does the same: `irm https://github.com/kl0xzewiakk/VantixDesk/releases/latest/download/install.ps1 | iex`

It installs for the current user and opens VantixDesk. VantixDesk asks to run as administrator, so that a remote mouse also works in Task Manager and similar windows. If you say no, everything else still works. To be asked only once, turn on **Run as administrator** in Settings. Remove it under Settings > Apps. The program isn't code-signed, so Windows or an antivirus program may warn about it.

## Use

1. Both people open VantixDesk. Each computer has a 10-digit address.
2. Type the other computer's address and press **Connect**.
3. The other person checks your address, and accepts. You can only watch, unless they turn on "Use my mouse and keyboard".

From a terminal: `& "$env:LOCALAPPDATA\Programs\VantixDesk\vantixdesk.exe" connect 1234567890`

| What | How |
| --- | --- |
| Picture | Full resolution, up to 60 fps, H.264 on the graphics card where there is one |
| Keyboard | Including the Windows key, Alt+Tab and AltGr. Full screen: Ctrl+Alt+Enter. Next or previous screen of the other PC: Ctrl+Alt+Right / Left |
| Copy and paste | Text, formatted text, pictures and files up to 500 MB, both ways |
| Files | Drop them on the picture, or press the paper clip (**Send file**). Zip folders first |
| Also | Several screens, sound, chat, access password for your own PCs, start with Windows |

If the connection drops, the session window reconnects by itself for up to an hour, without asking again. While the other computer is overloaded, for example by a benchmark, the picture may pause but the session stays.

To let a computer in without accepting every time, turn on **Always accept this computer** when it connects. It gets the permissions that are on at that moment. The list is in Settings. Turn on "Start with Windows" there too, if it should work after a restart.

Your address stays the same when you close and reopen VantixDesk. Computers you connected to are listed under Recent; one click calls them again.

The access password also only allows watching. For your own PCs, turn on mouse and keyboard for it in Settings.

## Limits

- Windows 10 and 11, 64-bit.
- During an administrator (UAC) prompt or on the lock screen the picture pauses and can't be controlled. Programs running as administrator, Task Manager for example, ignore remote input unless VantixDesk runs as administrator there. Files can't be dropped on a session window that runs as administrator; use **Send file**. Ctrl+Alt+Del can't be sent.
- VantixDesk runs after someone signs in to Windows. It is not a system service.
- "Run as administrator, without asking each time" uses a scheduled task and a copy in Program Files, where other programs can't tamper with it.
- Both computers need internet access to find each other, even in the same network.
- VantixDesk was called PeerDesk until version 0.4. Both can connect to each other. Settings are still kept in `%APPDATA%\PeerDesk`.

## Privacy and safety

- Everything between the two computers is encrypted end to end ([iroh](https://www.iroh.computer), QUIC with TLS 1.3).
- An address is derived from the computer's cryptographic key and is checked on connecting, so another computer can't simply claim it. With 10 digits, finding a second key for one address takes enormous computing effort, but is not impossible.
- VantixDesk uses the public servers run by n0, the makers of iroh, to find computers and help them connect. These see IP addresses and public keys. When no direct connection is possible they pass on the data, which they can't read. They come without a service guarantee.
- A purple bar is shown on the controlled computer for the whole session, with a Disconnect button.
- Computers on the "always accept" list are recognised by their cryptographic key, not by name. Whoever uses such a computer can connect at any time, so keep the list short.
- Five wrong access passwords block that caller for 10 minutes.
- This project has had no independent security audit.

**Remote access scams are common. Never let someone connect because they called you.**

## Release a new version

Raise `version` in `Cargo.toml` and push to `main`. The [workflow](.github/workflows/release.yml) builds it and publishes a release. Installed copies look for a new version every hour and install it when nobody is using them.

The repository has to be **public** for the installer and updates to work. Whoever can push to it can run software on every computer that has VantixDesk, so protect the GitHub account with two-factor authentication.

## Build and test

Needs [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```powershell
cargo build --release
cargo test --features testing
```

The tests run two copies against each other and need a desktop and internet. For an endurance test, set `$env:VANTIXDESK_SOAK = 60` (minutes).

| File | Contents |
| --- | --- |
| `host.rs` | Controlled side: requests, permissions, sending the picture |
| `client.rs`, `viewer.rs` | Controlling side: connection and window |
| `net.rs` | Addresses, lookup, messages |
| `capture.rs`, `codec.rs`, `audio.rs` | Screen, H.264, sound |
| `input.rs`, `clip.rs`, `files.rs` | Mouse and keyboard, clipboard, files |
| `update.rs`, `install.ps1` | Updates and installer |

VantixDesk is an independent project and is not connected to AnyDesk. [MIT licence](LICENSE). The app’s font is [Archivo](https://github.com/Omnibus-Type/Archivo), under the [SIL Open Font License](assets/Archivo-OFL.txt).
