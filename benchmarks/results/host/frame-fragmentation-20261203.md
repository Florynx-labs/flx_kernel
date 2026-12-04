# Frame allocation fragmentation baseline (2026-12-03)

Host-only release benchmark of the current working tree. Each run contains 5 warm-up batches and 30 measured batches of 512 allocate/free operations. The fragmented pool starts with 4,096 allocated frames and frees every other frame before measurement. The allocator is backed by a 32 MiB host buffer and uses the harness's `std::Mutex`; these are not kernel spinlock or QEMU timings.

Environment: Windows, x86_64-pc-windows-msvc, Rust 1.99.1, Intel64 Family 6 Model 142 Stepping 12. Worktree was dirty; benchmark commit field is `working-tree`. Three independent process runs were collected sequentially on the same host.

The table reports the median across the three per-run distribution statistics:

| Workload | Median batch | p95 batch | p99 batch | Median of per-run minima | Median of per-run maxima |
|---|---:|---:|---:|---:|---:|
| Contiguous frame pool | 19.0 µs | 22.5 µs | 26.3 µs | 17.3 µs | 26.3 µs |
| Alternating free frames | 17.4 µs | 17.5 µs | 19.6 µs | 16.0 µs | 19.6 µs |

The fragmented workload does not show a cost increase at this small pool size. This does not establish behavior at larger physical-memory sizes or under kernel locking. No allocator optimization is accepted from this baseline alone; use paired runs with the same host load before claiming a speedup.

Raw samples: [run 1](working-tree-memory-20261203-run1.csv), [run 2](working-tree-memory-20261203-run2.csv), [run 3](working-tree-memory-20261203-run3.csv).
