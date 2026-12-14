# ConPTY (vendored)

Windows Terminal's ConPTY: `conpty.dll` and the `OpenConsole.exe` it starts, for x64 and arm64. `build.rs` copies the
target architecture's two files next to the built exe; `tyrus-term` loads `conpty.dll` from the exe's folder and falls
back to the inbox ConPTY (kernel32) when it is missing.

- Package: Microsoft.Windows.Console.ConPTY **1.25.261109001** (latest stable on nuget.org on 2026-12-13)
- URL: https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty/1.25.261109001/microsoft.windows.console.conpty.1.25.261109001.nupkg
- Package SHA-256: `3d77f535df848e44225c2a8912ac844fecb23f3057732b639f3034b587496f09`
- Licence: MIT (Microsoft Corporation), see `LICENSE` (from https://github.com/microsoft/terminal)

| File | From the package | SHA-256 |
|---|---|---|
| `x64/conpty.dll` | `runtimes/win-x64/native/conpty.dll` | `e971856f89748dc3b458125e9afdd79b5e9574a7c937676116d3cbbd3b71f492` |
| `x64/OpenConsole.exe` | `build/native/runtimes/x64/OpenConsole.exe` | `b17e48b07ef153b420f0a6e178bacd31fb4c3390e21ae746586213fc0719a775` |
| `arm64/conpty.dll` | `runtimes/win-arm64/native/conpty.dll` | `3608cef830a1c4fbbf3981594ad3f64ebe2df6db98fe43a48a4ca7d2875d8959` |
| `arm64/OpenConsole.exe` | `build/native/runtimes/arm64/OpenConsole.exe` | `c04334f450b5731930b63a28ac4da8a058367242dbcf2fb9b323ea25e5a23252` |

To update: download the new `.nupkg` from the flat container URL above (with the new version), unzip it, copy the four
files, and update this table.
