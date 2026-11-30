<img src="docs/images/logo-preview.svg" width=400px alt="Opencamera logo"> <br><br>

OpenCamera turns your phone into a webcam for your computer. The desktop app installs a virtual camera, so video apps like Zoom, Teams, Meet or OBS can use your phone's camera as if it were a regular webcam. The phone's camera stream goes straight to your computer over your local Wi-Fi network, and phones on your network are the only ones that can reach it.

Connecting takes a few seconds and needs no app on the phone. Open OpenCamera on your computer, choose "Connect a Device" and scan the QR code with your phone's camera app. You don't need an app on your phone just a browser.

<table align="center">
  <tr>
    <td align="center" width="50%"><img src="docs/images/app-preview1.png" width="100%" alt="OpenCamera app preview 1"></td>
    <td align="center" width="50%"><img src="docs/images/app-preview2.png" width="100%" alt="OpenCamera app preview 2"></td>
  </tr>
</table>

## Download

| Platform | Installer | Link |
| --- | --- | --- |
| Windows | `.exe` | [Download](https://github.com/Panonim/opencamera/releases/latest/download/OpenCamera-windows.exe) |
| macOS | `.dmg` | [Download](https://github.com/Panonim/opencamera/releases/latest/download/OpenCamera-macos.dmg) |
| Linux | `.deb` or `.AppImage` | [.deb](https://github.com/Panonim/opencamera/releases/latest/download/OpenCamera-linux.deb) or [.AppImage](https://github.com/Panonim/opencamera/releases/latest/download/OpenCamera-linux.AppImage) |

## Build from source (Windows)

```powershell
npm install
npm run build:desktop
cargo build -p opencamera-vcam-win-source --release
New-Item -ItemType Directory -Force apps/desktop/src-tauri/resources | Out-Null
Copy-Item target/release/opencamera_vcam.dll apps/desktop/src-tauri/resources/
npx tauri build --no-bundle
```

The standalone executable is written to `target/release/OpenCamera.exe`. The virtual camera driver is bundled from the DLL above; the preview and virtual backgrounds work even before the driver is installed.

## Features

- No app on the phone: it streams from the phone's browser after a QR code scan
- Virtual camera driver installed from the app on Windows, macOS and Linux
- On-device virtual backgrounds: blur, solid color or a custom picture
- Frame rate adapts automatically to phone heat and battery level
- Live stream stats: dropped frames, packet loss and round trip time
- Single-use pairing codes that expire after 5 minutes

<br>
<p align="center"><img src="docs/images/locales.svg" width="500px" alt="Translation progress per language"></p>


<p align="center">
<a href="https://ko-fi.com/panonim" target="_blank" rel="noopener noreferrer">
  <img src="https://www.shieldcn.dev/badge/Ko--fi-sponsor-FF5E5B.svg?logo=kofi&variant=ghost&font=inter&labelTextColor=m" alt="Ko-fi">
</a>
<picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/github/last-commit/panonim/opencamera.svg?variant=secondary&amp;mode=dark"><img alt="Last commit" src="https://www.shieldcn.dev/github/last-commit/panonim/opencamera.svg?variant=secondary&amp;mode=light"></picture>
<picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/github/commits/panonim/opencamera.svg?variant=secondary&amp;mode=dark"><img alt="Commits" src="https://www.shieldcn.dev/github/commits/panonim/opencamera.svg?variant=secondary&amp;mode=light"></picture><br>
<picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/github/closed-issues/panonim/opencamera.svg?variant=secondary&amp;mode=dark"><img alt="Closed issues" src="https://www.shieldcn.dev/github/closed-issues/panonim/opencamera.svg?variant=secondary&amp;mode=light"></picture>
<picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/github/merged-prs/panonim/opencamera.svg?variant=secondary&amp;mode=dark"><img alt="Merged PRs" src="https://www.shieldcn.dev/github/merged-prs/panonim/opencamera.svg?variant=secondary&amp;mode=light"></picture>
<picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/github/license/panonim/opencamera.svg?variant=outline&amp;mode=dark"><img alt="License" src="https://www.shieldcn.dev/github/license/panonim/opencamera.svg?variant=outline&amp;mode=light"></picture>
</p>
