# Sonora for iOS (bring-up spike)

Unsigned-IPA build for sideloading with AltStore/SideStore, which re-signs
the app with the installer's own Apple ID. No developer account or
certificate is needed on the build side.

Layout, mirroring `android/`:

- `gpui_platform_ios/` — vendored iOS GPUI backend (see its README for
  provenance and the pre-vendor review).
- `sonora_ios/` — the entry point binary: provider registration, root view,
  system-browser sign-in opener, and an in-app log overlay (the "log"
  button under the header's right end; the same lines are appended to
  `Documents/sonora-ios.log`).
- `app/Info.plist` — bundle metadata, including the `audio` background mode
  and the scene delegate class the vendored backend registers.

The iOS workflow (`.github/workflows/ios.yml`, pasted through the GitHub web
UI like `android.yml`) checks this repository out as the `sonora-src`
sibling of a sonorahq/gpui clone, injects both crates into the gpui
workspace, builds `sonora_ios` for `aarch64-apple-ios` on a macOS runner,
and packages the executable plus `Info.plist` as `Payload/Sonora.app` inside
`sonora-unsigned.ipa`. The bundle's icon files are generated into it at
package time by `scripts/generate-icons.py --ios Payload/Sonora.app` (the
Sonora mark edge to edge, no badge), which `Info.plist` lists under
`CFBundleIcons`. No Xcode project is involved; the Rust binary is the
app executable, the same shape as upstream GPUI's iOS example.

Note: GitHub's hosted macOS arm64 runners are capacity-constrained and a
queued job can be cancelled before any step runs; re-triggering the
workflow (or pushing again) is the remedy, not a code change. Pinning
`runs-on` to a fixed image label is the other reported workaround.

Scope: launch and portrait UI, safe-area layout, edge-swipe back, long-press
menus, the system keyboard, AVAudioSession background playback with
lock-screen controls through the shared remote path, and cookie sign-ins in
a WKWebView sheet. OAuth pages still open in the system browser, and the
loopback redirect across the Safari round-trip is unverified. Not yet wired:
document picking for local files and Keychain storage for the vault key.

Background playback covers leaving the app (home gesture, app switch,
screen lock): the `audio` background mode plus the playback-category
AVAudioSession keep the process running. Swiping Sonora away in the app
switcher is a force quit, which ends the process outright; iOS gives no
app a way to keep playing through that, Spotify included. To keep
listening, leave Sonora in the switcher instead of swiping it away.
