# QEMU scheduler dispatch baseline (2026-12-03)

Kernel: FLX release, x86_64 UEFI, LTO enabled, one codegen unit.
Runtime: QEMU/OVMF, 512 MiB guest, PIT 100 Hz, scheduler quantum 5 ticks, boot task plus kernel workers, default QEMU emulation settings.

The metric starts in the Rust PIT scheduler hook and ends after scheduler selection, task-context lookup, and FXSAVE state copy. It excludes assembly interrupt entry, FXSAVE on entry, register restore, and IRETQ. Units are guest-visible TSC ticks, not hardware cycles or nanoseconds.

| Run | Switch samples | Min | Average | Max |
|---:|---:|---:|---:|---:|
| 1 | 32 | 5,984 | 52,480 | 831,594 |
| 2 | 32 | 5,072 | 58,705 | 745,906 |
| 3 | 32 | 6,952 | 60,040 | 816,228 |
| Combined | 96 | 5,072 | 57,075 average of run averages | 831,594 |

The max/average spread is large, which indicates substantial host/emulator scheduling noise. Compare repeated runs under the same host and QEMU settings before attributing changes to kernel code.

## Context lookup experiment (same QEMU protocol)

A compact dense map of active TaskIds to context slots replaced probing the 64 stack-bearing contexts. Three post-change release runs, each with 32 switches:

| Run | Min | Average | Max |
|---:|---:|---:|---:|
| 1 | 5,554 | 61,193 | 1,050,052 |
| 2 | 5,638 | 56,063 | 729,574 |
| 3 | 5,434 | 49,670 | 665,398 |
| Median | 5,554 | 56,063 | 729,574 |

For reference, the original lookup's three-run medians were 5,984 / 58,705 / 816,228 ticks (min/average/max). The compact map is slightly better on these medians, but the average gain is small relative to run-to-run spread. The intermediate implementation that scanned all 64 compact-map entries regressed to a 69,346-tick median average; tracking active length and keeping entries dense removed that regression. Keep the result provisional until measured on hardware or under a controlled emulator host.

## Dynamic task stacks (2026-12-03)

The 64 embedded 16 KiB stacks were replaced with 16 KiB page-aligned heap allocations on task creation. Reaping scrubs and frees a stack only after switching away; stack allocation/preparation and scrubbing/freeing occur outside the scheduler's interrupt-disabled critical section. QEMU observed worker exit, reaping, slot reuse, and replacement-worker startup.

The kernel BSS shrank from 0x21b688 to 0x11b368 bytes in the latest release image (1,049,376 bytes). Three release QEMU runs with the same 32-switch protocol measured:

| Run | Min | Average | Max |
|---:|---:|---:|---:|
| 1 | 5,046 | 55,613 | 1,082,176 |
| 2 | 5,270 | 58,697 | 769,252 |
| 3 | 9,736 | 65,000 | 1,265,723 |
| Median | 5,270 | 58,697 | 1,082,176 |

The dispatch average is effectively unchanged from the original lookup baseline's 58,705 median; no speedup is claimed. The main measured win is lower BSS and reclaimable heap-backed stacks.

## Guarded frame-backed task stacks

Each task now reserves five consecutive virtual pages in a shared kernel-half pool: the lowest page is left unmapped, and the four pages above it map independently allocated physical frames. Creation verifies the guard is absent and all four translations match their owned frames. Reaping scrubs the stack, unmaps the pages, returns the frames, then releases the context slot. This also removes the 64-byte software sentinel scan from every context switch.

Three release QEMU samples after the switch-path scan was removed, each with 32 switches:

| Run | Min | Average | Max |
|---:|---:|---:|---:|
| 1 | 7,580 | 89,864 | 1,826,968 |
| 2 | 6,496 | 92,650 | 1,998,638 |
| 3 | 7,676 | 107,140 | 2,371,792 |
| Median | 7,580 | 92,650 | 1,998,638 |

These runs were taken while several other QEMU instances remained active, so host contention makes them unsuitable for a before/after speed claim. The large and rising max values confirm the measurement noise. Keep the guard for fault containment and memory ownership; repeat the benchmark with one idle host/QEMU instance before evaluating dispatch performance.

## Runnable bitmap A/B (single QEMU instance per run)

The round-robin selector now chooses from a 64-bit runnable set using a mask and `trailing_zeros`, avoiding the bounded array walk. `--scheduler-linear` keeps the previous array scan as a release-build reference; both variants maintain identical task state and bitmap bookkeeping. Each VM was run alone and stopped after 32 dispatch samples.

| Selector | Run 1 avg | Run 2 avg | Run 3 avg | Median avg | Median min | Median max |
|---|---:|---:|---:|---:|---:|---:|
| Bitmap (default) | 48,929 | 72,074 | 87,405 | 72,074 | 5,728 | 1,710,738 |
| Linear (`--scheduler-linear`) | 88,148 | 87,615 | 66,950 | 87,615 | 6,406 | 1,642,322 |

The bitmap set's median average is nominally 17.7% lower, while the median maxima remain around 1.6–1.7 million ticks. The groups were measured sequentially rather than interleaved and the per-run spread is large, so this is evidence to keep investigating, not a confirmed performance gain. The bitmap still gives bounded constant-time selection at the full 64-task capacity. Units remain guest TSC ticks, not physical CPU cycles.

These selector samples predate the later TaskId-sorted binary context-map lookup. They are retained as a selector-only experiment; the current combined bitmap + binary-lookup path needs its own fresh baseline before a whole-dispatch speed comparison.

## Combined bitmap + binary context lookup

After sorting the active context map by monotonically increasing TaskId and changing switch-time lookup to binary search, three isolated default release runs (32 dispatches each) measured:

| Run | Min | Average | Max |
|---:|---:|---:|---:|
| 1 | 10,740 | 107,086 | 2,279,007 |
| 2 | 11,112 | 70,722 | 1,665,672 |
| 3 | 10,314 | 72,264 | 1,761,358 |
| Median | 10,740 | 72,264 | 1,761,358 |

This combined result is close to the selector-only bitmap median average (72,074), so the current QEMU samples do not show a measurable gain from binary context lookup. Maxima remain highly variable; keep the simpler bounded lookup and collect a longer, interleaved profile before making a speed claim.

## Interrupt-disabled scheduler lock path

The PIT and task-exit handlers enter through interrupt gates, so local maskable interrupts are already disabled. Their scheduler lock acquisition now uses `lock_with_interrupts_disabled`, which skips the generic lock's flags read and redundant `cli` while retaining the atomic acquire/release. Its unsafe contract requires IF to remain clear through guard drop; debug builds assert the entry condition.

Three release QEMU samples of the updated path, 32 switches each:

| Run | Min | Average | Max |
|---:|---:|---:|---:|
| 1 | 8,600 | 119,816 | 2,801,914 |
| 2 | 5,132 | 52,582 | 1,067,532 |
| 3 | 5,958 | 43,725 | 883,090 |
| Median | 5,958 | 52,582 | 1,067,532 |

The median average is nominally 27.3% below the earlier combined-path median, but these runs were not interleaved and the first sample is a large outlier. This does not establish a gain; collect paired generic-lock/fast-lock runs under a controlled host before claiming one. The debug Ring 3 smoke also passed with the IF-clear assertions active.

