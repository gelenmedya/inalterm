# Windows: intermittent heap corruption in background windows (0.2.4)

Seven observed exits of the **window process** with `0xC0000374` (`STATUS_HEAP_CORRUPTION`) on one machine. Two were captured in minidumps. The original memory error is still unknown. This is a diagnostic report, not a proposed fix.

## Environment and impact

- Windows x64, build 10.0.26300, inalterm 0.2.4 via the rustyfiles add-on (source tag `v0.2.4`, `e5163cbc`).
- PowerShell 7.7.1, typically two or three sessions. Background-only notification sounds enabled. No evidence yet that the shell count or audio matters.
- The window disappears without a dialog. In both captured cases, the window process exited first, followed by its PowerShell sessions (`0xC000013A`). In one earlier incident another inalterm window sharing the same session host kept running.
- Window lifetimes ranged from about 44 seconds to 64 minutes. These are **not** times since focus loss.

## What the dumps show

Both exceptions were captured at first chance in the UI process using the Windows debugging API and `MiniDumpWriteDump`, then inspected locally with CDB. Frames below are in caller-to-callee order, with intermediate frames omitted.

| Capture | Thread and detection path |
| --- | --- |
| A | Main window processing `WM_PAINT` (message `0x000F`, matching HWND). `inalterm+0x107ea94` → `inalterm+0xfa585d` → `inalterm+0xffceea` → `ntdll!RtlAllocateHeap` → `RtlpHpLfhSlotAllocateSlow` → heap error. |
| B | Windows thread-pool worker. `ntdll!RtlpHpGCTimerCallback` → `RtlpHpHeapCompact` → `RtlpHpLfhSubsegmentDelayFreeProcess` → heap error. The UI thread was waiting in `user32!GetMessageW`, not painting. |

These are two **detection sites**. Neither stack identifies the earlier operation that damaged the heap. We do not have matching application debug symbols. The two captures could have different underlying causes.

## Focus and timing

I noticed the failures when switching away or while the window was behind other windows or minimized, not when restoring it. Only B had a focus log. Relative to the last observed loss of foreground status:

| Time | Observation |
| --- | --- |
| −18.3 s | Window moved to the background. |
| −14.6 s | Window returned to the foreground. |
| 0 s | Window lost foreground status again. Three PowerShell sessions were open. |
| +75.25 s | Heap exception on the worker thread, with no observed return to foreground. |
| +75.65 s | Window process exited. The three shells exited within the next 110 ms. |

I remember minimizing the window. The sampler (roughly 100 ms intervals) recorded `background`, not `minimized`, so only loss of foreground status is confirmed. Other background intervals, including longer ones, completed without failure.

## Investigation so far

- Tracked exit codes, process order, resource snapshots and loaded modules. Excluded `inalterm.exe` from Windhawk, verified its modules were absent and still observed the crash.
- Configured per-executable Windows LocalDumps. No matching dump appeared, so the two captures above used a separate silent monitor. Earlier failures predate debugger attachment.
- Checked the activation and paint paths in the pinned `rf-gpui` revision `ce23f79b`. Activation changes request a refresh (`gpui/src/window.rs`, `on_active_status_change`). The Windows backend handles `SIZE_MINIMIZED` separately in `gpui_platform_windows/src/window/events.rs`. Neither path is established as the cause.
- Full PageHeap was not enabled for these captures. No confirmed reproducer, fix or source line yet.

## Suggested reproduction checks (not confirmed)

Use disposable sessions because a crash may close them. Open three PowerShell sessions in one window. Switch away for four seconds, return for about 15 seconds, then minimize for at least two minutes without restoring. Repeat with Alt+Tab instead of minimizing. Compare idle shells with a command that finishes in the background, and keep a foreground run as a control.

The most useful next evidence would be a stack closer to the original invalid access, or symbols matching the Windows release. Raw dumps and terminal data are intentionally omitted for privacy.
