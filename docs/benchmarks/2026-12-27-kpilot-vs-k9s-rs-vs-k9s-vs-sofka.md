# kpilot vs k9s-rs vs k9s vs sofka (2026-12-27, v0.58.0)

Same harness, method, options and cluster setup as
[2026-12-16](2026-12-16-k9s-rs-vs-k9s-vs-sofka.md) (and the earlier runs it links), with a fourth
tool. The method follows sofka's published
[docs/benchmark-k9s.md](https://github.com/nklmilojevic/sofka/blob/main/docs/benchmark-k9s.md),
re-implemented in [`scripts/bench-tui.py`](../../scripts/bench-tui.py); no code is shared. The raw
data is in [`2026-12-27-kpilot-vs-k9s-rs-vs-k9s-vs-sofka.json`](2026-12-27-kpilot-vs-k9s-rs-vs-k9s-vs-sofka.json).

**About the names.** kpilot was called k9s-rs until v0.51.1, so "k9s-rs" in the reports up to
2026-12-16 is kpilot. Here **k9s-rs** is the separate project now at
[charalamposlamprou/k9s-rs](https://github.com/charalamposlamprou/k9s-rs), v0.8.27.

Since v0.51.1 kpilot got its new look, the sidebar with the cluster's custom resources, and a watch
that notices new CRDs while it runs. The question: did any of that cost startup, memory or
responsiveness?

## Results

There were 1533 pods and 10 trials per tool. Each cell is the median with the p95 in brackets.
Lower is better.

| Metric | kpilot | k9s-rs | k9s | sofka |
|---|---:|---:|---:|---:|
| Startup to ready (ms) | **113** (p95 125) | 119 (p95 130) | 784 (p95 1087) | 121 (p95 164) |
| RSS after ready (MiB) | **48.1** (p95 50.5) | 49.2 (p95 51.2) | 155.1 (p95 159.2) | 64.2 (p95 66.5) |
| Idle CPU over 10 s (%) | **0.3** (p95 0.3) | 0.4 (p95 0.5) | 5.8 (p95 6.0) | **0.3** (p95 0.3) |
| Filter apply (ms) | **18** (p95 20) | 21 (p95 24) | 129 (p95 136) | 36 (p95 40) |
| Filter clear (ms) | **13** (p95 13) | **13** (p95 14) | 67 (p95 70) | 29 (p95 30) |
| Open StatefulSets (ms) | **21** (p95 22) | 24 (p95 26) | 398 (p95 403) | 42 (p95 44) |
| `--version` (ms, 100 runs) | 4 (p95 4) | 5 (p95 5) | 32 (p95 33) | 5 (p95 5) |
| `--help` (ms, 100 runs) | 4 (p95 4) | 5 (p95 5) | 32 (p95 33) | 5 (p95 5) |

No scenario timed out for any tool. Startup ranged from 98 to 127 ms for kpilot, 111 to 133 ms for
k9s-rs, 106 to 170 ms for sofka and 643 to 1295 ms for k9s.

- **k9s-rs is nearly level with kpilot.** kpilot's median is lower or equal in every row, but the
  ranges overlap in all six scenarios and the timing gaps are 0 to 6 ms, near the 5 ms this method
  can tell apart. Read it as a tie on speed, not a win.
- **sofka** is within 8 ms on startup and level on idle CPU. It takes about twice as long to filter
  and to switch views, and uses 16 MiB more memory.
- **k9s** is well behind on every metric: about 7× on startup and filtering, 19× on opening
  StatefulSets, and three times the memory.

## Compared with the earlier runs (kpilot medians)

| Metric | 12-06 (v0.14.1) | 12-13 (v0.47.0) | 12-16 (v0.51.1) | 12-27 (v0.58.0) |
|---|---:|---:|---:|---:|
| Startup | 134 ms | 125 ms | 116 ms | 113 ms |
| RSS | 45.9 MiB | 46.6 MiB | 47.8 MiB | 48.1 MiB |
| Filter apply / clear | 16 / 10 ms | 20 / 11 ms | 17 / 12 ms | 18 / 13 ms |
| Open StatefulSets | 22 ms | 22 ms | 22 ms | 21 ms |

Timings are flat: every change since 12-16 is 3 ms or less.

Memory, which the last report asked to keep an eye on, rose 0.3 MiB (sofka: unchanged). That is
within the spread of one run (45.3 to 50.8 MiB), but it has risen a little in each of these runs:
2.2 MiB in all since v0.14.1.

Idle CPU reads 0.3 % where it was 0.2 % (sofka 0.3 % both times). That is one step of the rounding,
and the ranges are the same (0.2 to 0.3 %).

k9s's filter took 129 ms against 92 ms on 12-16, with the same k9s version. Nothing here explains
it; it is a reminder to compare within a run.

## kpilot by itself

These run without a cluster or a terminal, on release builds of the same source.

**5,000 pods** (`cargo test --release --test perf -- --ignored --nocapture`), the median of three runs:

| Step | Time | Budget |
|---|---:|---:|
| Project 5k pods into rows (feed task) | 7.9 ms | 400 ms |
| Apply a 5k-row snapshot | 0.40 ms | 30 ms |
| Apply 5k rows of live changes | 0.37 ms | 30 ms |
| Draw a frame, 200×60 | 0.23 ms | 16 ms |
| Filter keystrokes `/app-01` over 5k rows | 0.95 ms | 112 ms |
| Sort 5k rows by STATUS | 0.41 ms | 16 ms |
| Move the cursor 1000 rows | 0.20 ms | 16 ms |
| Pulses: apply 5k pods and 1k events | 0.27 ms | 30 ms |
| Pulses: draw a frame, 200×60 | 0.42 ms | 4 ms |

The Pulses test failed at first: it looked for `Pods 5000` on screen, and the redesign had moved the
number. These tests are ignored by default, so CI didn't notice. The check is fixed in the same
change as this report; its timings were never over budget.

**Criterion** (`cargo bench --bench table`), the middle estimate:

| Benchmark | 5k rows | 50k rows |
|---|---:|---:|
| Project | 6.79 ms | 72.4 ms |
| Sort by name | 0.97 ms | 18.5 ms |
| Sort by age | 0.95 ms | 19.1 ms |
| Filter, regex | 0.99 ms | 12.3 ms |
| Filter, fuzzy | 0.51 ms | 9.6 ms |
| Apply 1k updates | 0.80 ms | – |

## Environment

- **Machine:** Apple M4, 24 GiB, macOS 26.7.3, on battery. A second, idle kind cluster was running.
- **Cluster:** kind v0.29.0 with Kubernetes v1.33.1 (`kpilot-dev`) and metrics-server, created with
  `scripts/dev-cluster.sh up`, `seed` and `load 1500`, plus 6 StatefulSets in `infra`
  (`bench-sts` with 5 replicas, `bench-sts-1` to `bench-sts-5` with 1 each, image
  `registry.k8s.io/pause:3.9`), as on 12-16. 1533 pods; ready threshold 1456.
- **Tools:** kpilot 0.58.0, k9s-rs 0.8.27, k9s 0.51.0 and sofka 0.28.6, from Homebrew.

## Method and caveats

As in the [2026-12-06 report](2026-12-06-k9s-rs-vs-k9s-vs-sofka.md#method): a 180×50 pty per
launch, a scrubbed environment and empty XDG directories; every tool read-only, all namespaces,
on the pods view; tool order alternating each round; screen-parse time included; a local
cluster, so almost no network latency. Ten trials is a small sample, and startup drifts by 10 to
20 ms between sessions, so compare within a run.

The harness, and this report, are by kpilot's author, who also publishes k9s-rs.

## Conclusion

kpilot v0.58.0 is as fast as v0.51.1: the new look, the custom resources and the CRD watch cost no
measurable time, and at most 0.3 MiB of memory. It is ahead of k9s throughout, ahead of sofka on
memory, filtering and switching views, and about level with k9s-rs.
