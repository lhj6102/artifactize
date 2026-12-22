# Shared Evaluation Graphs

An **evaluation graph** you worked out once can be reused like a function. You give it an input Artifact, such as a character sheet, and it makes the Artifacts to build from it, each with its evals and its tips. The work is done when the whole graph is `GREEN`. Keep a graph in your own `.artf` files to use it several times in one project, or ship it in a [plugin](viewer-plugins.md#install-a-plugin) so that others can install it.

artifactize doesn't build the Artifacts. You or your coding agent make them, and the graph says what to make, how to do it well and whether it is good enough.

## Declare a graph {#declare-a-graph}

A graph is an `artf!` macro that declares Artifacts of its own:

```rust
// .artifactize/character.artf
artf checks = { path = "tools/checks/", basis = true }

artf! character(reviewer) = {
  outputs = [rig]

  input sheet : files = {
    path = "sheet.png"
    description = "A character sheet with front and side views of one character."
  }

  artf mesh : files = {
    path = "mesh/"

    eval matches-sheet : reviewer = {
      title = "The mesh matches the sheet"
      instruction = "Compare @{artf self} with @{artf sheet}. Each visible difference is an issue."
    }
  }

  artf rig : files = {
    path = "rig/"
    tip rigging = "docs/skills/rigging/"

    eval joints : runtime(command = "python3", args = ["@{path checks/rig.py}", "@{path mesh}", "@{path self}"]) = {
      title = "Every joint is inside the mesh"
    }
  }
}
```

- **`input`** is what the caller provides. Its `description` says what belongs there; `config check` repeats it while the file or folder is missing, and Arti asks you for it. An input can have evals of its own, for example to reject a sheet without a side view.
- **`artf`** is an Artifact to make. Inside the graph its name means this call's Artifact everywhere: in slots, `parts` and `deps`. Any other name, such as `checks`, is the project's.
- **`outputs`** lists the Artifacts that the rest of the project may name. The others stay inside.
- **Parameters** work as in any [macro](../reference/declarations.md#macros). Take the Agent profile as one, as `reviewer` does here, so that each project chooses who reviews.

## Call it {#call-a-graph}

```rust
artf hero = character!(reviewer = reviewer)
artf enemy = character!(
  reviewer = reviewer,
  path = "cast/enemy/",
  sheet = "art/enemy-sheet.png",
)
```

Every call makes its own Artifacts, named `CALL-NAME`: `hero-sheet`, `hero-mesh`, `hero-rig`, and `hero` itself, the whole they are parts of. `artifactize verify hero` therefore covers all of them, and `hero` is done when every one is `GREEN`.

Paths inside a graph are relative to the call's folder, which is `hero/` unless the call gives `path`. An argument named after an input or an Artifact places that one, relative to the project root.

`artifactize config expand hero-rig` prints one Artifact of a call with everything filled in. A Run treats the Artifacts of a call like any others: each eval waits only for the inputs it names, and a sign-off inside the graph is asked for like any other.

### Connect two graphs {#link-graphs}

An input can take its content from another Artifact, such as an output of another call:

```rust
artf idea = concept!(reviewer = reviewer)
artf hero = character!(reviewer = reviewer, sheet = idea-front)
```

`hero-sheet` keeps its name and its own evals and reads the files of `idea-front`. Evals that read `hero-sheet` also wait for the evals of `idea-front`. Both must be the same kind, a file or a folder.

## Tips {#tips}

A **tip** tells whoever makes an Artifact how to do it well. `tip NAME = "PATH"` names a text file, or a folder with a `SKILL.md`, so an existing agent skill works as it is. Any Artifact can have tips, in a graph or not.

```sh
artifactize config tips             # which Artifacts have tips, and when to read each
artifactize config tips hero-rig    # the text, and what the graph's names are here
```

A tip can speak of `mesh` and `rig`; the command lists that they are `hero-mesh` and `hero-rig` in this call, with their paths. Coding agents with the [plugin](../agent-plugin/plugin.md) read an Artifact's tips before they make or change it.

Tips are advice, not criteria. Reviewers never see them, and editing one makes no result stale. Put what must hold into an eval.

## Ship a graph in a plugin {#ship-a-graph}

A plugin can carry graphs along with a toolset, or without one:

```text
studio/
├── plugin.toml          namespace = "studio", title = "Character Studio"
├── character.artf       artf! character(…), artf rules and artf checks
├── rules/, checks/      what its evals read and run
├── skills/rigging/      a tip
└── plugins/turntable/   a complete plugin that only studio uses
```

```rust
artf rules : files = { path = "rules/", basis = true }
```

After `artifactize plugin add PATH/TO/studio`, a project calls it by its full name: `artf hero = studio.character!(reviewer = reviewer)`.

- **Its names stay its own.** Inside a plugin, `rules` always means the plugin's Artifact and a toolset the plugin's or a built-in one, never something in the project with the same name. A plugin can't name a project's profile, so take it as a parameter.
- **Shared material** is a `basis` Artifact, with a path in the package. All calls read the same one, shown as `studio-rules`. Changing a file in it, for example with a new version of the plugin, reviews again what reads it.
- **Plugins it needs** go in `plugins/NAMESPACE/` inside the package, such as a viewer for its outputs. The project doesn't see them.
- **`plugin add` checks the package** and refuses one that names something it doesn't ship. It also records the Git repository and commit it was added from, which `plugin list` shows.

An installed graph is a copy in your repository: edit it as you like.

Before you share a graph:

1. Move what is true only of your first piece, such as a character's hair colour, out of the evals and into the input.
2. Keep a Human eval where taste decides. Where a Human eval only applied expertise, turn it into an Agent eval with the criteria written out, or compare with references you ship.
3. Install the package in a fresh project, call it on your original work and run `verify` until it is `GREEN`.

The [translate example](https://github.com/lhj6102/artifactize/tree/main/examples/plugins/translate) is a complete package: a document to translate goes in, a glossary and a translation come out.
