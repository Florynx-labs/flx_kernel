# Bitmap scan experiment — 2026-12-03

This was a host-only experiment with the release `flx-mm-tests` harness on Windows,
Rust 1.99.1, x86_64. Each sample performs 512 frame allocations followed by 512 frees;
the harness uses `std::Mutex`, so these are not kernel spinlock or QEMU timings.

| Revision | Frame batch median | p95 | p99 |
|---|---:|---:|---:|
| Before candidate | 15.3 µs | 15.4 µs | 15.6 µs |
| Two-range bitmap scan candidate | 16.7 µs | 18.3 µs | 18.5 µs |

The candidate did not improve the measured median and was removed. The sample sets were
collected on the same host but in separate runs with a dirty worktree, so this is a
directional rejection rather than a statistically controlled kernel performance claim.

Raw samples and environment records:

- [Before candidate CSV](working-tree-20261203.csv)
- [Before candidate summary](working-tree-20261203.summary.txt)
- [Candidate CSV](bitmap-scan-20261203.csv)
- [Candidate summary](bitmap-scan-20261203.summary.txt)
