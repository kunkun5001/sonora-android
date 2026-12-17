# Sonora for iOS (bring-up spike)

Unsigned-IPA build for sideloading with AltStore/SideStore, which re-signs
the app with the installer's own Apple ID. No developer account or
certificate is needed on the build side.

Layout, mirroring `android/`:

- `gpui_platform_ios/` — vendored iOS GPUI backend (see its README for
  provenance and the pre-vendor review).
- `sonora_ios/` — the entry point binary: provider registration, root view,
  system-browser sign-in opener, and an in-app log overlay (top-right "log"
  button; the same lines are appended to `Documents/sonora-ios.log`).
- `app/Info.plist` — bundle metadata, including the `audio` background mode
  and the scene delegate class the vendored backend registers.

The iOS workflow (`.github/workflows/ios.yml`, pasted through the GitHub web
UI like `android.yml`) checks this repository out as the `sonora-src`
sibling of a sonorahq/gpui clone, injects both crates into the gpui
workspace, builds `sonora_ios` for `aarch64-apple-ios` on a macOS runner,
and packages the executable plus `Info.plist` as `Payload/Sonora.app` inside
`sonora-unsigned.ipa`. No Xcode project is involved; the Rust binary is the
app executable, the same shape as upstream GPUI's iOS example.

Note: GitHub's hosted macOS arm64 runners are capacity-constrained and a
queued job can be cancelled before any step runs; re-triggering the
workflow (or pushing again) is the remedy, not a code change. Pinning
`runs-on` to a fixed image label is the other reported workaround.

Spike scope: launch and portrait UI. Not yet wired: AVAudioSession and
background playback, lock-screen controls, WebView sign-in (system browser
for now; the OAuth loopback redirect across the Safari round-trip is
unverified), document picking for local files, and Keychain storage for
the vault key.
