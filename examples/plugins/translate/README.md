# A graph others can call

This plugin ships a whole evaluation graph: what a good translation of a document is, the
checks and rules that decide it, and how to make one. A project supplies the document and gets
the Artifacts and their evals.

```text
translate/
├── plugin.toml              the namespace, `translate`
├── translate.artf           the graph `document` and the material it ships
├── rules/                   what the Agent review reads
├── checks/check.py          what the runtime evals run
└── tips/translating/        a skill for whoever writes the translation
```

## Use it

From your project, with `python3` on your PATH:

```sh
artifactize plugin add PATH/TO/artifactize/examples/plugins/translate
```

Call the graph in a file under `.artifactize/`. `reviewer` is one of your own profiles: the
plugin never chooses who evaluates.

```rust
artf backup-ko = translate.document!(
  reviewer = reviewer,
  path = "docs/ko/backup/",
  source = "docs/backup.md",
)
```

The call makes `backup-ko` out of three Artifacts:

| Artifact | Path | What it is |
|---|---|---|
| `backup-ko-source` | `docs/backup.md` | the input, given by the call |
| `backup-ko-glossary` | `docs/ko/backup/glossary.txt` | an output |
| `backup-ko-translation` | `docs/ko/backup/translation.md` | an output |

```sh
artifactize config symbols                      # what each graph needs and gives
artifactize config tips backup-ko-translation   # how to make it, with these names
artifactize verify backup-ko                    # all of it
```

Call it again for the next document. To translate from a translation, give an output as the
input: `source = backup-ko-translation`.

## What to look at in `translate.artf`

- **`input source`** is what a caller provides. Its `description` is what a person is asked for.
- **`outputs`** are the Artifacts the project's own declarations may name. Any other stays
  inside the graph; its results still count for the call.
- **`rules` and `checks`** are basis Artifacts of the plugin. Every call reads the same ones,
  and changing a file in them reviews again what read it.
- **`tip translating`** is a skill folder as it is. Evaluators never see it, and editing it
  reviews nothing again.
- **Paths** inside the graph are relative to the call's folder, `NAME/` unless the call gives
  `path`. A call may place any Artifact elsewhere: `glossary = "docs/ko/glossary.txt"`.
