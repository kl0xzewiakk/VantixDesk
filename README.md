# PeerDesk

Remote desktop you run yourself. See and control another Windows PC, send files, share copied text, hear its sound and chat. There are no accounts, licence keys, session limits or paid tiers.

## Features

- Live screen up to 60 fps, with screen switching, sound and full screen
- Mouse and keyboard control, including shortcuts such as Alt+Tab in full screen
- Copy on one PC and paste on the other, both ways: text, formatted text and images
- File transfer both ways, chat
- Installed copies update themselves from GitHub releases
- 9-digit addresses, a list of recent computers
- Optional access password for computers with nobody in front of them
- A bar on the controlled PC, always visible, with a Disconnect button
- Permissions that can be switched off during a session

## Try it

You need [Node.js](https://nodejs.org) 22 or newer.

```
npm install
npm start
```

`npm run dist` builds an installer into `dist/`. It is not code-signed, so Windows SmartScreen warns the first time. If the build stops with "could not open file", move the project to a shorter path such as `C:\dev\peerdesk`.

### On your home or office network

1. On the first computer, choose **Run the server here**. Allow PeerDesk through the Windows firewall when asked. The window then shows an address such as `192.168.1.20`.
2. On every other computer, choose **I already have a server** and enter that address.
3. Type the 9-digit address of the computer you want to control and press **Connect**.
4. Check that both screens show the same 6-digit code, then accept on the other computer.

### Over the internet

Put the small server on a machine that everyone can reach:

```
docker build -t peerdesk-server -f server/Dockerfile .
docker run -d --restart unless-stopped -p 21900:21900 -v peerdesk:/data peerdesk-server
```

Put it behind a reverse proxy with HTTPS, set `TRUST_PROXY=1`, and enter `wss://your-domain` in the app.

Most connections then run directly between the two computers. Some mobile and company networks block that. For those, run a TURN relay such as [coturn](https://github.com/coturn/coturn) with `use-auth-secret`, and tell the server about it.

| Variable | Meaning |
| --- | --- |
| `PORT`, `HOST` | Where to listen (default: 21900 on all interfaces) |
| `DATA_FILE` | Where registered addresses are kept |
| `TURN_URLS`, `TURN_SECRET` | Relay addresses (comma-separated) and coturn's `static-auth-secret` |
| `STUN_URLS` | Default is Google's public STUN server. Set it to your own, or leave it empty for local networks only |
| `TRUST_PROXY=1` | Read the caller's IP from `X-Forwarded-For`. Only behind a proxy |
| `TLS_CERT`, `TLS_KEY` | Certificate files, to serve `wss://` without a proxy |

## Releases and automatic updates

Change `"version"` in `package.json` on the `main` branch, for example from `0.2.0` to `0.2.1`. The [release workflow](.github/workflows/release.yml) then runs the tests, builds the installer and publishes it as a release. Pushes that don't change the version publish nothing.

Installed copies check for a new release at start and every hour. They download it, then install it and restart once nobody is connected and the window is not in use. This can be turned off in Settings.

- The repository must be **public**. Other PCs can't download releases from a private one.
- Install from the repository's Releases page. An installer built by hand doesn't know where to look for updates.
- Whoever can push to this repository can run code on every PC that has PeerDesk. Protect the GitHub account with two-factor authentication.

## Security

- Screen, input, files, clipboard and chat travel over WebRTC, encrypted between the two computers. The server passes only set-up messages. A TURN relay passes only encrypted data.
- Nothing is shared until someone accepts, or the access password is correct.
- The 6-digit code comes from both ends' encryption keys. If it matches, nobody is sitting in between, including the server. Compare it by phone, not in the chat.
- The access password is never sent. The viewer proves that it knows it, and the controlled PC proves it back. Five wrong tries block that caller for 10 minutes. A malicious server could try to guess a weak password offline, so use a long one.
- Password-derived keys and device tokens are stored in your Windows user profile. Other programs running as you can read them.
- This project has had no independent security audit.

**Remote access scams are common. Never let someone connect because they called you.**

## Limits

- Only Windows PCs can be controlled. The code can run on macOS and Linux as a viewer, but this is untested.
- Windows hides administrator (UAC) prompts and the sign-in screen from normal programs, so those can't be seen or controlled. Ctrl+Alt+Del can't be sent either. To control programs that run as administrator, start PeerDesk as administrator.
- PeerDesk runs after a user signs in to Windows. It is not a system service.
- Copied files are not pasted across. Drag them onto the picture or use **Send file**. Zip folders first.
- Both PCs need the same generation of PeerDesk; 0.1 can't connect to 0.2.

## Development

```
npm test              # unit tests
npm run test:e2e      # these three run two real copies of the app on this PC
npm run test:typing   # and briefly use its mouse, keyboard and clipboard
npm run test:quality
```

| Path | What is there |
| --- | --- |
| `server/` | Rendezvous server; also runs inside the app |
| `src/main/` | Windows, settings, authentication, mouse and keyboard injection |
| `src/renderer/host.js` | The controlled side of a session |
| `src/renderer/viewer.js` | The controlling side of a session |

PeerDesk is an independent project and is not connected to AnyDesk.

## Licence

[MIT](LICENSE): use, change and share it for free, commercially too.
