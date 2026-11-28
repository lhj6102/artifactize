# Spec: evaluation graph

How every domain of this workspace is declared under `.artifactize/`, so that the cost of a
change follows what changed and a RED blocks only what depends on it. Tracking issue: #510.

A spec states what others can rely on. Whatever a spec does not state is the builder's choice.
This spec itself is proven against the definitions under `.artifactize/`.

## Domains

| Domain | Crates | Spec |
| :--- | :--- | :--- |
| Base | `foundation`, `provider` | [foundation-provider.md](foundation-provider.md) |
| Verify | `verify-harness`, `artifactize-engine`, `artifactize-cli`, `artifactize-mcp`, the agent plugin | [verify-engine/](verify-engine/) |
| ACP | `acp` | [acp-adapter.md](acp-adapter.md) |
| Chat | `chat-daemon`, `chat-cli` | [chat-daemon/](chat-daemon/) |
| Desktop | the desktop app | [desktop-shell.md](desktop-shell.md) |

Crate names in these specs name roles. The published package names are the builder's choice.

## Specs

- **EG-SPEC-CONTENT**: a spec states what a consumer outside the domain can rely on and what the domain may depend on. It holds no Rust signatures, internal types, storage layouts or wire encodings.
- **EG-SPEC-SECTIONS**: a spec sorts its clauses by how each is proven. **Boundary** clauses are proven by the deterministic check (EG-BOUNDARY). **Guarantees** are proven by contract tests. **Review invariants** are the few that no test from outside can prove, and are proven by review of the implementation.
- **EG-SPEC-SIGNOFF**: each spec file carries one Human eval: the owner approves it. A domain's contract tests, implementation and internal tests need no person.
- **EG-SEAM-FILES**: a domain with more than one consumer seam keeps its spec as a folder with one file per seam. An eval outside the domain names only the seam files it consumes.

## The layers of a domain

- **EG-WHICH-DOMAINS**: these layers apply to the Base, Verify, ACP and Chat. The desktop app keeps its own shape (journeys, design, code, end-to-end tests), with [desktop-shell.md](desktop-shell.md) as one more owner-approved input.
- **EG-SIBLINGS**: a domain is declared as its spec, one contract-tests Artifact, and for each crate an implementation Artifact and an internal-tests Artifact. These are siblings over disjoint files; none is a part of another.
- **EG-CONTRACT-TESTS**: contract tests drive a domain only through the seams its spec declares: the API another domain links, a binary's command line, standard streams and RPC, and the files and processes it leaves.
- **EG-COVERAGE**: one Agent eval judges the contract tests against the domain's spec and reads no implementation. Every Guarantee has a test that would fail if the Guarantee were broken, and every assertion traces to a clause. An assertion without a clause is an issue.
- **EG-CONTRACT-PASS**: a runtime eval on each implementation Artifact runs the contract tests against the built code. This eval, not the coverage eval, is what a consumer's evals depend on.
- **EG-INTERNAL-TESTS**: unit, regression and performance tests are internal tests. Their crate's runtime evals run them, no eval outside the crate names them, and the builder adds, changes and deletes them freely.
- **EG-IMPL-FINGERPRINT**: an implementation Artifact's fingerprint covers production code only. Editing a test changes no implementation fingerprint.
- **EG-IMPL-REVIEW**: the Agent evals that read an implementation are the shared checklists (code, platform) and one eval for the Review invariants of its spec. No other Agent eval reads implementation code.
- **EG-BOUNDARY**: one deterministic runtime eval proves every spec's Boundary clauses: each crate depends only on the workspace crates its spec allows (third-party crates are the builder's choice), and what a domain exposes to other domains is what its spec declares.

## Evals outside a domain

- **EG-DOWNSTREAM**: an Agent eval outside a domain that needs to know the domain names its seam files, and its contract tests where it needs concrete behaviour. It names an implementation crate only when the text it judges describes behaviour that no seam file states, and then only the crate that is that surface.
- **EG-BINARIES**: a runtime eval that builds or runs a domain's binaries names the implementation it builds with. End-to-end and packaging evals are the only ones that bind binaries of both stacks.
- **EG-DESKTOP-SEAMS**: the Agent evals of the desktop app's backend and interface name [verify-engine/library.md](verify-engine/library.md), [verify-engine/mcp.md](verify-engine/mcp.md) and [chat-daemon/client.md](chat-daemon/client.md), never either stack's implementation.
- **EG-STACKS-APART**: no eval of the Verify stack, the documentation, the skills or the media names an Artifact of ACP or Chat, and no eval of ACP or Chat names an Artifact of the Verify stack. Only the desktop app's evals name both.

## Reviewer roles

- **EG-ROLES**: `.artfprofiles` declares two reviewer roles, strict and standard. Both follow `REVIEW_TIER`: `cheap` for fast, repeated verifies while the work still changes, `heavy` for the large final review.
- **EG-ROLE-USE**: the strict role reviews the Base and Verify domains, every coverage eval, and the Review-invariant evals of ACP and Chat. Everything else uses the standard role. Which models a role runs is tuning and is not specified.

## What the shape achieves

- **EG-REFACTOR-FREE**: a change to implementation code only re-runs the evals of its own crate and the runtime evals that build with it. It re-runs no coverage eval, and no Agent eval outside its domain except one that names the crate under EG-DOWNSTREAM.
- **EG-TEST-EDIT-FREE**: a change to internal tests only re-runs the runtime evals of its crate and no Agent eval of the implementation.
- **EG-CHAT-APART**: a change or a RED in ACP or Chat re-runs and blocks nothing in the Verify stack, the documentation, the skills or the media. A change or a RED in the Verify stack does the same for ACP and Chat.
- **EG-SPEC-EDIT**: editing a spec file asks for its sign-off again and re-runs only the evals that name that file.
