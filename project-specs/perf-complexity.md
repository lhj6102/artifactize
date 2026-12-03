# Performance complexity

Measure the operation people ask for, not the size of the project around it.

- **W**: declared Artifacts, with a fixed number of declarations and relations per Artifact. Adding unrelated Artifacts must not increase declaration work after the caller has sites for the scope. A workspace check and the first graph shape load deliberately read workspace declarations. A fresh CLI has no such index: `.artf` bindings and macros can be named in any definition file, and composition can depend on targets declared in another file. Cold CLI status and Run admission discover the workspace once when there is no declaration index. Once a graph is open or a Run has recorded its declaration scope, rereading unrelated declarations is not permitted on the normal path. For repeated admission, select one Artifact whose parts nest every other Artifact, admit it once, and measure the bytes the state adds to hold a second, identical admission's saved definitions (`definition-bytes`).
- **S**: the requested Artifacts and the transitive declarations needed for the operation, including parts, eval inputs and referenced language symbols. An unchanged recorded site is the scoped-read case; a missing or moved site may require discovery.
- **F**: unique content files hashed by Artifactize's built-in fingerprint in the operation's scope. Count declaration reads separately and vary F without adding Artifacts. Count a file more than once if the built-in hasher reads it more than once during one scan. An opaque fingerprint command is a separate cost. Artifactize can bound and parallelize these invocations; it cannot share file reads inside arbitrary programs.
- **R**: saved Runs. Replay planning for the same admitted Run against more unrelated history, without changing the workspace, selected Run, or its declarations. Measure the bytes stored for that Run after planning, not the size of the whole store.
- **Q**: saved requests across all Runs, all matching the Review query. Read one Review page from the start, or count every match, against more saved requests. For `request list`, read the default page of newest requests with no filter, with a fixed repository, and with a fixed Run. Grow history by admitting newer Runs in another repository; the filtered results must stay the same. Measure SQLite VM steps (`sql-steps`), not the requests returned.
- **H**: Artifacts in the Run holding a Human request, one eval per Artifact. Use H = 32, 64, 128 and 256. Act on the same eval with the same declaration scope, tool and draft inputs across samples. Keep the workspace and total saved request count fixed; put the remaining requests in a separate Run. Measure the desktop's review jobs and draft edits after the reviewed Run has ended with its Human request still answerable. Count SQLite VM steps for the action and reads of whole saved Run definitions (`run-definition-reads`), not reads of the request's own recorded Human scope.
- **N**: repeated actions against the same visible scope, including repeated clicks or completed Runs. They must not accumulate live heap bytes (`retained-bytes`) after the operation returns and its transient results are dropped. Measure the change from before the loop for N = 1, 2, 4 and 8.

The table below is input to the benchmark. `order` is the maximum log–log slope before tolerance. `max` is a direct limit; `min` is a direct floor. Vary one axis per series, holding the others fixed. Use W = 1,000, 2,000, 4,000 and 8,000 for the workspace series. For per-call counters use work, not latency, as the primary result. Floor a zero sample to one only when fitting a slope. An `order` of zero permits constant work; a `max` of zero with no tolerance forbids even one occurrence. Count each read of a declaration file outside the fixture's required declarations and symbol files as an `unrelated-declaration-reads` occurrence, even when no workspace discovery took place. Measure ownership and release of memory at the operation boundary, not the peak itself as if it were retained. Do not average a failing operation with a cheaper one.

## Synthetic growth and limits

| operation | metric | axis | check | bound | tolerance | forbidden |
| --- | --- | --- | --- | ---: | ---: | --- |
| config-check | declaration-reads | W | order | 1 | 0.15 | quadratic declaration work |
| config-check | allocated-bytes | W | order | 1 | 0.25 | quadratic allocation |
| cold-status | workspace-reads | W | max | 1 | 0 | rediscovering the workspace during the same request |
| cold-status | workspace-reads | W | min | 1 | 0 | skipping discovery with an already populated index |
| cold-admission | workspace-reads | W | max | 1 | 0 | rediscovering the workspace during admission |
| cold-admission | workspace-reads | W | min | 1 | 0 | skipping discovery with an already populated index |
| scoped-status | declaration-reads | W | order | 0 | 0.15 | declaration work growing with unrelated Artifacts |
| scoped-status | unrelated-declaration-reads | W | max | 0 | 0 | reading even one unrelated declaration file |
| scoped-status | workspace-reads | W | max | 0 | 0 | even one workspace read after sites are known |
| scoped-status | declaration-reads | S | order | 1 | 0.15 | repeated traversal of the scope |
| scoped-status | content-reads | F | order | 1 | 0.15 | superlinear work as unique content grows |
| scoped-status | content-reads | S | order | 0 | 0.15 | re-reading the same files for each additional eval |
| scoped-plan | declaration-reads | W | order | 0 | 0.15 | declaration work growing with unrelated Artifacts |
| scoped-plan | unrelated-declaration-reads | W | max | 0 | 0 | reading even one unrelated declaration file |
| scoped-plan | workspace-reads | W | max | 0 | 0 | even one workspace read after Run admission |
| scoped-plan | declaration-reads | S | order | 1 | 0.15 | repeated traversal of the scope |
| scoped-plan | stored-bytes | R | order | 0 | 0.15 | storing a copy of earlier Runs |
| repeat-admission | definition-bytes | W | order | 0 | 0.15 | storing another copy of unchanged declarations for each Run |
| full-status | content-reads | F | order | 1 | 0.15 | eval count multiplied by files in scope |
| full-status | reads-per-file | F | max | 1 | 0 | hashing the same unchanged file twice |
| human-open | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-claim | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-tool | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-submit | workspace-reads | W | max | 0 | 0 | falling back with unchanged recorded sites |
| human-claim | allocated-bytes | H | order | 0 | 0.15 | allocating in proportion to unrelated requests or definitions |
| human-claim | sql-steps | H | order | 0 | 0.15 | scanning other requests to claim this one |
| human-claim | run-definition-reads | H | max | 0 | 0 | reading the whole Run's definitions to claim one request |
| human-choose-red | allocated-bytes | H | order | 0 | 0.15 | allocating in proportion to unrelated requests or definitions |
| human-choose-red | sql-steps | H | order | 0 | 0.15 | scanning other requests to edit this draft |
| human-choose-red | run-definition-reads | H | max | 0 | 0 | reading the whole Run's definitions to edit one draft |
| human-choose-green | allocated-bytes | H | order | 0 | 0.15 | allocating in proportion to unrelated requests or definitions |
| human-choose-green | sql-steps | H | order | 0 | 0.15 | scanning other requests to edit this draft |
| human-choose-green | run-definition-reads | H | max | 0 | 0 | reading the whole Run's definitions to edit one draft |
| human-tool | allocated-bytes | H | order | 0 | 0.15 | allocating in proportion to unrelated requests or definitions |
| human-tool | sql-steps | H | order | 0 | 0.15 | scanning other requests to run this tool |
| human-tool | run-definition-reads | H | max | 0 | 0 | reading the whole Run's definitions to run one request's tool |
| human-release | allocated-bytes | H | order | 0 | 0.15 | allocating in proportion to unrelated requests or definitions |
| human-release | sql-steps | H | order | 0 | 0.15 | scanning other requests to release this claim |
| human-release | run-definition-reads | H | max | 0 | 0 | reading the whole Run's definitions to release one claim |
| human-submit | allocated-bytes | H | order | 0 | 0.15 | allocating in proportion to unrelated requests or definitions |
| human-submit | sql-steps | H | order | 0 | 0.15 | scanning other requests to submit this review |
| human-submit | run-definition-reads | H | max | 0 | 0 | reading the whole Run's definitions to submit one review |
| detail-tools | declaration-reads | W | order | 0 | 0.15 | declaration work growing with unrelated Artifacts |
| detail-tools | unrelated-declaration-reads | W | max | 0 | 0 | reading even one unrelated declaration file |
| detail-source | declaration-reads | W | order | 0 | 0.15 | declaration work growing with unrelated Artifacts |
| detail-source | unrelated-declaration-reads | W | max | 0 | 0 | reading even one unrelated declaration file |
| detail-tools | declared-workspace-reads | W | max | 0 | 0 | reading the workspace after its sites are known |
| detail-source | declared-workspace-reads | W | max | 0 | 0 | reading the workspace after its sites are known |
| review-page | sql-steps | Q | order | 0 | 0.15 | sorting or stepping past every saved request to read one page |
| review-count | sql-steps | Q | order | 1 | 0.15 | stepping again past earlier requests for each later batch |
| request-list | sql-steps | Q | order | 0 | 0.15 | scanning or sorting older requests to list the newest page |
| request-list | allocated-bytes | Q | order | 0 | 0.15 | materializing older requests to list the newest page |
| request-list | run-definition-reads | Q | max | 0 | 0 | reading saved Run definitions to list requests |
| request-list-repo | sql-steps | Q | order | 0 | 0.15 | scanning newer requests from other repositories to find this repository's page |
| request-list-repo | allocated-bytes | Q | order | 0 | 0.15 | materializing other repositories' requests |
| request-list-repo | run-definition-reads | Q | max | 0 | 0 | reading saved Run definitions to list requests |
| request-list-run | sql-steps | Q | order | 0 | 0.15 | scanning other Runs for this Run's requests |
| request-list-run | allocated-bytes | Q | order | 0 | 0.15 | materializing other Runs' requests |
| request-list-run | run-definition-reads | Q | max | 0 | 0 | reading saved Run definitions to list requests |
| graph-open | content-reads | W | max | 0 | 0 | fingerprinting just to draw the shape |
| graph-run-finished | workspace-scans | W | max | 0 | 0 | scanning Current whenever a Run finishes |
| detail-open | retained-bytes | N | order | 0 | 0.2 | retaining more heap after each definition, Tools and Source read |
| scope-check | retained-bytes | N | order | 0 | 0.2 | accumulating heap across checks of the same scope |
| graph-run-finished | retained-bytes | N | order | 0 | 0.2 | holding on to prior evidence as finished Runs update Current |
