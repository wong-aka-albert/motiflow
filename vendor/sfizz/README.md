# sfizz (vendored runtime)

- Version: **1.2.3** (win64 release)
- Source: <https://github.com/sfztools/sfizz/releases/tag/1.2.3>
- License: **BSD-2-Clause** (see `LICENSE`)
- Runtime: `bin/sfizz.dll`
- Headers: `include/sfizz.h`, `include/sfizz_message.h`
- SHA-256: `aa4bfa4ad9a57cfbb3c832a50be14bfe5aeaf7a36ffcdf0178547abe8719e653`

`motiflow-sfizz` loads this DLL dynamically. For a packaged app, copy
`bin/sfizz.dll` next to `motiflow.exe` (or set `MOTIFLOW_SFIZZ_DLL`).

The DLL is the official release build; only `sfizz.dll` is vendored, not the
VST3/CLAP/standalone binaries or the sample content.

The DLL statically links several third-party libraries. Their notices and full
license texts are in `THIRD-PARTY.md` and `licenses/`; `package-portable.ps1`
copies them into the portable package. Faust-generated DSP code is distributed
under sfizz's BSD-2-Clause by the upstream LGPL exception.
