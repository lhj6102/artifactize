# Performance complexity

Measure the operation people ask for, not the size of the project around it.

- **W**: declared Artifacts, with a fixed number of declarations and relations per Artifact. Adding unrelated Artifacts must not increase declaration work after the caller has sites for the scope. A workspace check and the first graph shape load deliberately read workspace declarations. A fresh CLI has no such index: `.artf` bindings and macros can be named in any definition file, and composition can depend on targets declared in another file. Cold CLI status and Run admission may discover the workspace once. Once a graph is open or a Run has recorded its declaration scope, rereading unrelated declarations is not permitted on the normal path.
- **S**: the requested Artifacts and the transitive declarations needed for the operation, including parts, eval inputs and referenced language symbols. An unchanged recorded site is the scoped-read case; a missing or moved site may require discovery.
- **F**: unique content files hashed by Artifactize's built-in fingerprint in the operation's scope. Count declaration reads separately and vary F without adding Artifacts. Count a file more than once if the built-in hasher reads it more than once during one scan. An opaque fingerprint command is a separate cost: the reference trace showed thousands of subprocesses from the workspace's 17,229 script declarations. Artifactize can bound and parallelize these invocations; it cannot share file reads inside arbitrary programs. The reference wall-time and CPU limits still measure the complete mixed workload, not just its built-in fingerprints.
- **R**: saved Runs. Add unrelated Runs without changing the current project or the selected Run. This is not a budget for compressing the Run store; it prevents the cost of a scoped operation from growing with accumulated history.
- **N**: repeated actions against the same visible scope, including repeated clicks or completed Runs. They must not accumulate anonymous resident memory.

The tables below are inputs to the benchmark. `order` is the maximum log–log slope before tolerance. `max` is a direct limit; `min` is a direct floor. Vary one axis per series, holding the others fixed. Use W = 1,000, 2,000, 4,000 and 8,000 for the workspace series. For per-call counters use work, not latency, as the primary result. For a slope, floor a zero sample to one; a zero limit is a separate hard guard so a constant full read cannot pass as O(1). Measure ownership and release of memory at the operation boundary, not the peak itself as if it were retained. Do not average a failing operation with a cheaper one.

## Synthetic growth and limits

| operation | metric | axis | check | bound | tolerance | forbidden |
| --- | --- | --- | --- | ---: | ---: | --- |
| config-check | declaration-reads | W | order | 1 | 0.15 | quadratic declaration work |
| config-check | allocated-bytes | W | order | 1 | 0.25 | quadratic allocation |
| cold-status | workspace-reads | W | max | 1 | 0 | rediscovering the workspace during the same request |
| cold-admission | workspace-reads | W | max | 1 | 0 | rediscovering the workspace during admission |
| scoped-status | declaration-reads | W | order | 0 | 0.15 | reading unrelated declarations |
| scoped-status | workspace-reads | W | max | 0 | 0 | even one workspace read after sites are known |
| scoped-status | declaration-reads | S | order | 1 | 0.15 | repeated traversal of the scope |
| scoped-status | content-reads | F | order | 1 | 0.15 | superlinear work as unique content grows |
| scoped-status | content-reads | S | order | 0 | 0.15 | re-reading the same files for each additional eval |
| scoped-plan | declaration-reads | W | order | 0 | 0.15 | reading unrelated declarations |
| scoped-plan | workspace-reads | W | max | 0 | 0 | even one workspace read after Run admission |
| scoped-plan | declaration-reads | S | order | 1 | 0.15 | repeated traversal of the scope |
| scoped-plan | stored-bytes | R | order | 0 | 0.15 | storing a copy of earlier Runs |
| full-status | content-reads | F | order | 1 | 0.15 | eval count multiplied by files in scope |
| full-status | reads-per-file | F | max | 1 | 0 | hashing the same unchanged file twice |
| human-open | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-claim | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-tool | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-submit | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| detail-tools | declaration-reads | W | order | 0 | 0.15 | expanding unrelated Artifacts |
| detail-source | declaration-reads | W | order | 0 | 0.15 | expanding unrelated Artifacts |
| detail-tools | declared-workspace-reads | W | max | 0 | 0 | reading the workspace after its sites are known |
| detail-source | declared-workspace-reads | W | max | 0 | 0 | reading the workspace after its sites are known |
| graph-open | content-reads | W | max | 0 | 0 | fingerprinting just to draw the shape |
| graph-run-finished | workspace-scans | W | max | 0 | 0 | scanning Current whenever a Run finishes |

## Reference-machine budgets

These apply on the Linux reference host, against lostbuilds-rs (about 18,000 Artifacts, 17,000 evals, 37,000 `.artf` files, 24 available CPUs). Use an isolated test state and a candidate built from the tree under test. Read the candidate desktop's anonymous RSS at graph baseline, during actions, and after it settles. Exercise repeated node clicks and, during an hour-long Verify soak, a Run finishing, Human claim/submit, a worktree appearing/changing, and an explicit Current scan. Report peak and retained delta separately. Measure each Human operation outside the tool's own runtime. A warm page cache is allowed; skipping hashing using previous saved status is not.

| operation | metric | axis | check | bound | tolerance | forbidden |
| --- | --- | --- | --- | ---: | ---: | --- |
| config-check | wall-seconds | reference | max | 10 | 0 | unbounded declaration expansion |
| human-open | wall-seconds | reference | max | 0.8 | 0 | perceivable workspace-sized delay |
| human-claim | wall-seconds | reference | max | 0.8 | 0 | perceivable workspace-sized delay |
| human-tool | wall-seconds | reference | max | 0.8 | 0 | perceivable workspace-sized delay outside the tool |
| human-submit | wall-seconds | reference | max | 0.8 | 0 | perceivable workspace-sized delay |
| graph-node | wall-seconds | reference | max | 0.8 | 0 | workspace-sized work on a click |
| graph-node | retained-bytes | reference | max | 67108864 | 0 | retaining pages from node reads |
| full-status | wall-seconds | reference | max | 119 | 0 | slower than the previous two-minute reference |
| full-status | parallel-speedup | reference | min | 4 | 0 | largely serial file work |
| desktop-soak | retained-bytes | N | order | 0 | 0.2 | accumulating pages from finished operations |
| desktop-soak | wall-seconds | reference | min | 3600 | 0 | stopping before a full hour of observation |
| desktop-soak | retained-bytes | reference | max | 268435456 | 0 | multi-GiB idle plateaus after operations settle |
| desktop-soak | idle-cores | reference | max | 0.05 | 0 | repeating work while the view is idle |

The reference Runtime eval is in `harness/performance-reference`, a separate workspace so that a normal project sweep does not require the reference checkout or run the soak. On the reference host, set `PERF_REFERENCE_REPO` to that checkout and run `artifactize --repo harness/performance-reference verify reference --wait`. The desktop harness builds its own optimized candidate, uses isolated state, and runs UI mutations on a fixture copy.
