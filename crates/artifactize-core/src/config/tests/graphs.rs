//! A graph is an `artf!` that makes several Artifacts: what a call names, places, hides and
//! links, and what a plugin that ships one may see.

use super::*;
use crate::scope::RelationKind;

/// A project's own graph, with an input that has an eval of its own.
const CHARACTER: &str = r#"
artf! character(who) = {
  outputs = [rig]

  input sheet : files = {
    path = "sheet.png"
    description = "A character sheet with front and side views."
    eval views : who = { title = "Shows a side view", instruction = "Check @{artf self}." }
  }

  artf mesh : files = {
    eval matches : who = {
      title = "Matches the sheet"
      instruction = "Compare @{artf self} with @{artf sheet} by @{artf rules}."
    }
  }

  artf rig : files = {
    tip rigging = "tips/rigging.md"
    eval bends : runtime(command = "check", args = ["@{path mesh/body.obj}"]) = {
      title = "The joints bend"
      deps = [mesh]
    }
  }
}
"#;

fn project(calls: &str) -> Project {
    Project::new(&[
        ("profiles.artfprofiles", PROFILES),
        ("character.artf", CHARACTER),
        ("shared.artf", SHARED),
        ("calls.artf", calls),
    ])
}

fn path(config: &RepoConfig, artifact: &str) -> String {
    config.artifacts[&name(artifact)].written_path()
}

fn deps(config: &RepoConfig, eval: &str) -> Vec<String> {
    let eval = config
        .evals
        .iter()
        .find(|found| found.id.as_str() == eval)
        .unwrap();
    eval.deps.iter().map(ToString::to_string).collect()
}

#[test]
fn each_call_makes_its_own_artifacts_in_its_own_folder() {
    let config = project(
        r#"artf hero = character!(who = reviewer)
artf enemy = character!(who = reviewer, path = "cast/enemy/", sheet = "art/enemy.png", mesh = "models/enemy/")
"#,
    )
    .read();
    let paths = ["hero", "hero-sheet", "hero-mesh", "hero-rig"].map(|name| path(&config, name));
    assert_eq!(
        paths,
        ["hero/", "hero/sheet.png", "hero/mesh/", "hero/rig/"]
    );
    let paths = ["enemy", "enemy-sheet", "enemy-mesh", "enemy-rig"].map(|name| path(&config, name));
    assert_eq!(
        paths,
        [
            "cast/enemy/",
            "art/enemy.png",
            "models/enemy/",
            "cast/enemy/rig/"
        ]
    );
    // The names inside a graph are that call's Artifacts, beside the project's own.
    assert_eq!(
        deps(&config, "enemy-mesh/matches"),
        ["enemy-sheet", "rules"]
    );
    assert_eq!(deps(&config, "hero-rig/bends"), ["hero-mesh"]);
    // The call is the whole of what it makes, so selecting it selects them all.
    let hero = crate::project::selection::Selection::Artifact {
        artifact_id: name("hero"),
    };
    let selected: Vec<_> = hero
        .resolve(&config)
        .unwrap()
        .evals
        .iter()
        .map(|eval| eval.id.to_string())
        .collect();
    assert_eq!(
        selected,
        ["hero-mesh/matches", "hero-rig/bends", "hero-sheet/views"]
    );
}

#[test]
fn only_outputs_are_named_from_outside_a_call() {
    let scene = |uses: &str| {
        project(&format!(
            r#"artf hero = character!(who = reviewer)
artf scene : files = {{
  path = "docs/"
  eval holds : reviewer = {{ title = "Holds", instruction = "Check @{{artf self}} with @{{artf {uses}}}." }}
}}
"#
        ))
    };
    assert_eq!(deps(&scene("hero-rig").read(), "scene/holds"), ["hero-rig"]);
    let error = scene("hero-mesh").error();
    assert!(
        error.contains("`hero-mesh` is inside `hero`, whose outputs are `hero-rig`."),
        "{error}"
    );
}

#[test]
fn a_linked_input_keeps_its_name_and_waits_for_the_content_it_takes() {
    let config = project(
        r#"
artf! concept(who) = {
  outputs = [front]
  artf front : files = {
    path = "front.png"
    eval drawn : who = { title = "Drawn", instruction = "Check @{artf self}." }
  }
  artf notes : files = {
    eval kept : who = { title = "Kept", instruction = "Check @{artf self}." }
  }
}
artf idea = concept!(who = reviewer)
artf hero = character!(who = reviewer, sheet = idea-front)
"#,
    )
    .read();
    assert_eq!(path(&config, "hero-sheet"), "idea/front.png");
    // The key names the input alone, so relinking the same content keeps results.
    assert_eq!(deps(&config, "hero-mesh/matches"), ["hero-sheet", "rules"]);
    assert!(config.relations.iter().any(|relation| {
        relation.kind == RelationKind::Link
            && relation.source == "idea-front"
            && relation.target == "hero-sheet"
    }));
    let graph = crate::graph::Graph::new(&config).unwrap();
    let red = BTreeMap::from([
        (
            "idea-front/drawn".parse().unwrap(),
            crate::graph::Evidence::Current(crate::runtime::Verdict::Red),
        ),
        (
            "idea-notes/kept".parse().unwrap(),
            crate::graph::Evidence::Current(crate::runtime::Verdict::Red),
        ),
    ]);
    let blocked: Vec<_> = graph
        .evaluate(&red)
        .evals
        .iter()
        .filter(|(_, eval)| !eval.causes.is_empty())
        .map(|(id, _)| id.to_string())
        .collect();
    // `idea-notes` holds nothing back: no eval of `hero` reads it.
    assert_eq!(
        blocked,
        ["hero-mesh/matches", "hero-rig/bends", "hero-sheet/views"]
    );
}

#[test]
fn a_call_reports_what_does_not_fit_the_graph() {
    for (calls, expected) in [
        (
            "artf hero = character!()",
            "`character!` needs the argument `who`",
        ),
        (
            "artf hero = character!(who = reviewer, sheet = \"art/\")",
            "`sheet` is a file.",
        ),
        (
            "artf hero = character!(who = reviewer, mesh = rules)",
            "only an input takes another Artifact",
        ),
        (
            "artf hero = character!(who = reviewer, sheet = rules)",
            "`hero-sheet` is a file, and `rules` is a folder",
        ),
        (
            "artf hero = character!(who = reviewer, sheet = hero-rig)",
            "takes its content from outside `hero`",
        ),
        (
            "artf hero = character!(who = reviewer, texture = \"x/\")",
            "`character!` has no parameter `texture`; its parameters, inputs and Artifacts are `who`, `mesh`, `rig`, `sheet`.",
        ),
        (
            "artf hero = character!(who = reviewer)\nartf hero-rig = { path = \"docs/\", basis = true }",
            "Artifact names must differ ignoring case: `hero-rig`.",
        ),
        (
            "artf a = character!(who = reviewer, sheet = b-out)\nartf! pass() = { outputs = [out]\n input out : files = { path = \"o.png\", description = \"One.\" } }\nartf b = pass!(out = c-out)\nartf c = pass!(out = b-out)",
            "takes its content from itself",
        ),
        (
            "artf! g(mesh) = { artf mesh : files = {} }",
            "`mesh` is given twice in this graph",
        ),
        (
            "artf! g() = { input a : files = {} }\nartf x = g!()",
            "Input `a` needs a `description`",
        ),
        (
            "artf! g() = { artf inner = character!(who = reviewer) }\nartf x = g!()",
            "`character!` makes a graph of Artifacts, which only the project calls",
        ),
        (
            "artf x : files = { path = \"docs/\", artf y : files = {} }",
            "makes a graph: declare the graph as `artf! NAME(…)",
        ),
    ] {
        let error = project(calls).error();
        assert!(error.contains(expected), "{calls}\n{error}");
    }
}

#[test]
fn a_missing_input_says_what_belongs_there() {
    let project = project("artf hero = character!(who = reviewer)");
    let notes = crate::inspect::config_check(project.0.path())
        .unwrap()
        .notes;
    let note = notes
        .iter()
        .find(|note| note.contains("hero-sheet"))
        .unwrap();
    assert!(
        note.ends_with("It needs: A character sheet with front and side views."),
        "{note}"
    );
}

#[test]
fn renaming_a_call_renames_what_it_makes() {
    let project = project(
        r#"artf hero = character!(who = reviewer)
artf scene : files = { path = "docs/", parts = [hero-rig], basis = true }
"#,
    );
    let error = rename::rename(project.0.path(), &name("hero-rig"), &name("bones"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("rename the call"), "{error}");
    rename::rename(project.0.path(), &name("hero"), &name("villain")).unwrap();
    let config = project.read();
    assert!(
        config.artifacts[&name("scene")]
            .parts
            .contains("villain-rig")
    );
}

#[test]
fn a_partial_read_finds_the_artifacts_of_a_call() {
    let project = project("artf hero = character!(who = reviewer)");
    let index = SiteIndex::read(project.0.path()).unwrap();
    let expansion = expand::indexed(project.0.path(), &index, &name("hero-mesh")).unwrap();
    assert_eq!(expansion.macro_name.as_deref(), Some("character!"));
    assert!(expansion.expanded.contains("@{artf hero-sheet}"));
}

#[test]
fn tips_reach_the_builder_with_the_names_of_its_call() {
    let project = project("artf hero = character!(who = reviewer)");
    let write = |text: &str| {
        fs::create_dir_all(project.0.path().join("tips")).unwrap();
        fs::write(project.0.path().join("tips/rigging.md"), text).unwrap();
    };
    write(
        "---\nname: rigging\ndescription: >\n  Read before\n  placing joints.\n---\nStart at the hip.\n",
    );
    let listed = tips::read(project.0.path(), None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].tips[0].description.as_deref(),
        Some("Read before placing joints.")
    );
    assert_eq!(listed[0].tips[0].text, None);
    let rig = &tips::read(project.0.path(), Some(&name("hero-rig"))).unwrap()[0];
    assert!(
        rig.tips[0]
            .text
            .as_ref()
            .unwrap()
            .ends_with("Start at the hip.\n")
    );
    let names: Vec<_> = rig
        .names
        .iter()
        .map(|named| {
            (
                named.name.as_str(),
                named.artifact.as_str(),
                named.path.as_str(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("mesh", "hero-mesh", "hero/mesh/"),
            ("rig", "hero-rig", "hero/rig/"),
            ("sheet", "hero-sheet", "hero/sheet.png")
        ]
    );
}

/// A plugin that ships a graph, its rules, a skill and a viewer of its own.
struct Package(tempfile::TempDir);

impl Package {
    fn new(graph: &str) -> Self {
        let package = Self(crate::test_os::tempdir());
        package.write(
            "plugin.toml",
            "namespace = \"studio\"\ntitle = \"Studio\"\n",
        );
        package.write("graph.artf", graph);
        package.write("rules/anatomy.md", "Two arms.\n");
        package.write("tips/rigging/SKILL.md", "Start at the hip.\n");
        package.write(
            "plugins/turntable/plugin.toml",
            "namespace = \"turntable\"\ntitle = \"Turntable\"\nviewer = { entry = \"view.html\" }\n",
        );
        package.write("plugins/turntable/view.html", "<h1>Turn</h1>");
        package.write(
            "plugins/turntable/turntable.artf",
            "tool turntable = { human view = viewer(description = \"Turn @{artf self}.\") }\n",
        );
        package
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.0.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

const STUDIO: &str = r#"
artf rules : files = { path = "rules/", basis = true }

artf! character(who) = {
  outputs = [rig]
  input sheet : files = { path = "sheet.png", description = "A character sheet." }
  artf rig : files & turntable = {
    tip rigging = "tips/rigging/"
    eval sound : who = { title = "Sound", instruction = "Check @{artf self} by @{artf rules} and @{artf sheet}." }
  }
}
"#;

#[test]
fn an_installed_plugin_brings_its_graph_and_what_the_graph_reads() {
    let project = Project::new(&[("profiles.artfprofiles", PROFILES), ("shared.artf", SHARED)]);
    let package = Package::new(STUDIO);
    let info = plugins::add(project.0.path(), package.0.path()).unwrap();
    assert!(!info.viewer);
    // Installing adds nothing to the project; a call adds what it uses.
    assert_eq!(project.read().artifacts.len(), 1);
    project.write(
        "calls.artf",
        "artf hero = studio.character!(who = reviewer)\n",
    );
    let config = project.read();
    // `rules` is the plugin's own, though the project declares one too.
    assert_eq!(
        deps(&config, "hero-rig/sound"),
        ["hero-sheet", "studio-rules"]
    );
    let rules = &config.artifacts[&name("studio-rules")];
    assert_eq!(rules.written_path(), ".artifactize/plugins/studio/rules/");
    assert!(matches!(
        rules.fingerprint,
        Some(Fingerprint::Artifactsum { .. })
    ));
    let tips = &tips::read(project.0.path(), Some(&name("hero-rig"))).unwrap()[0];
    assert_eq!(tips.tips[0].text.as_deref(), Some("Start at the hip.\n"));
    fs::create_dir_all(project.0.path().join("hero/rig")).unwrap();
    // The enclosed viewer opens, and only the plugin's files may compose it.
    crate::viewer::Session::from_config(
        &config,
        &name("hero-rig"),
        &"turntable.view".parse().unwrap(),
    )
    .unwrap();
    project.write(
        "page.artf",
        "artf page : turntable = { path = \"docs/\", basis = true }\n",
    );
    let error = project.error();
    assert!(error.contains("Unknown toolset `turntable`"), "{error}");
    project.write("page.artf", "artf page = character!(who = reviewer)\n");
    let error = project.error();
    assert!(error.contains("`studio.character!(…)`"), "{error}");
    project.write(
        "page.artf",
        "artf page : files = { path = \"docs/\", parts = [studio-rules] }\n",
    );
    let error = project.error();
    assert!(error.contains("Unknown Artifact `studio-rules`"), "{error}");
}

#[test]
fn a_plugin_is_refused_for_what_would_fail_in_the_project_that_calls_it() {
    let project = Project::new(&[("profiles.artfprofiles", PROFILES), ("shared.artf", SHARED)]);
    for (from, to, expected) in [
        (
            "@{artf rules}",
            "@{artf criteria}",
            "Plugin `studio` ships no Artifact `criteria`",
        ),
        (
            "eval sound : who",
            "eval sound : reviewer",
            "take the profile `reviewer` as a parameter",
        ),
        ("tips/rigging/", "tips/painting/", "does not ship it"),
        (
            "path = \"rules/\"",
            "path = \"criteria/\"",
            "does not ship it",
        ),
        (
            "files & turntable",
            "files & html",
            "Unknown toolset `html`",
        ),
        (
            "basis = true",
            "tags = []",
            "declare it with `basis = true`",
        ),
    ] {
        assert!(STUDIO.contains(from));
        let package = Package::new(&STUDIO.replace(from, to));
        let error = plugins::add(project.0.path(), package.0.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{to}\n{error}");
    }
}
