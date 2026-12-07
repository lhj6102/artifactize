# Spec: Foundation

The base both stacks build on. Everything depends on it, so it holds only what both stacks
need.

Packages: `foundation` is `artifactize-foundation`; `provider` is `artifactize-provider`.

## Boundary

- **FND-DEPENDS**: `foundation` depends on no other workspace crate.

## Guarantees: foundation

- **FND-NO-DOMAIN**: `foundation` knows no LLM, ACP, `.artf`, Chat or Verify concept.
- **FND-SPAWN**: a spawn runs the executable the caller resolved, in the working directory and with the environment the caller gave, and nothing else. An ordinary spawn does not require that the executable or its path be protected from other users.
- **FND-PROBE**: the isolation probe gives a working directory that is empty, private to the current user and outside every workspace, and removes it afterwards. As with FND-PRIVATE, another operating-system user who can rename entries in its ancestor directories is outside this guarantee.
- **FND-PRIVATE**: a private file or directory is readable and writable only by the current operating-system user, on every supported system. Protecting its ancestor directories from other operating-system users is not part of this guarantee.
- **FND-PATHS**: one path names one place: two spellings of the same location normalize to the same value on every supported system.

## Review invariants

- **FND-ADMISSION**: `foundation` holds only operating-system primitives that both stacks use: resolving and spawning executables, binding verified images, the isolation probe, private files and directories, and path normalization. A primitive only one stack uses lives in that stack.
- **FND-SPAWN-IDENTITY**: when a caller verifies an executable before spawning it (for consent or by digest), then between that verification and the spawn neither another operating-system user nor a change to the verified file's content can put a different file in its place, subject to the exceptions below. On every platform, a process of the same user that replaces the path is outside the guarantee. So is a descriptor another user opened for writing while the file was still writable to them. On macOS only, content changes made by a hostile process running as the same operating-system user are also outside the guarantee: the staged pathname is non-writable from publication and its binding is checked before exec, but it has no kernel-enforced content seal. This macOS exception does not change protection against other operating-system users and does not apply on Linux or Windows.
