# Licensing

`gpui_android` and its Android scaffolding are licensed **GPL-3.0-or-later**, as declared by
`Cargo.toml`. You may redistribute and modify them under GNU GPL version 3 or, at your option,
any later version. They are provided without warranty; see `COPYING` for the complete terms.

The linked Sonora GPUI fork remains under its existing **Apache-2.0** licence. Its licence and
Zed attribution notice have been copied **verbatim**, not relicensed:

| File | Source |
|---|---|
| `COPYING` | `sonora-src/COPYING` — GNU GPL version 3 |
| `LICENSE-APACHE` | `gpui-fork/LICENSE` — Apache version 2.0 |
| `NOTICE` | `gpui-fork/NOTICE` — Zed attribution and fork notice |

Copies are also present in `android/app/src/main/assets/legal/` for normal Android asset
packaging. This has not yet been verified in a built APK. Preserve them and expose legal
notices in the eventual app's About/Licences UI.

Backend/integration changes on 2026-11-15 are described in `STATUS.md` and the plan's §4.
Existing fork licence deletions were not repaired or otherwise changed by this work.

Before distributing a binary, provide the corresponding source/build instructions required
by the GPL and audit the full Android dependency set for additional licences/notices. These
three files are not a complete third-party dependency notice report.
