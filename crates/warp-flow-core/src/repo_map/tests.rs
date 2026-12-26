use super::*;

use crate::graph::Workflow;
use crate::test_support::TempDir;

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(path, text).expect("write");
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

fn git_repo() -> TempDir {
    let dir = TempDir::new();
    git(dir.path(), &["init", "-q"]);
    dir
}

fn commit_all(root: &Path) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "snapshot", "--no-gpg-sign"]);
}

fn settings(mode: RepoMapMode, command: Option<&str>) -> RepoMapSettings {
    RepoMapSettings {
        mode,
        command: command.map(str::to_owned),
        ..RepoMapSettings::default()
    }
}

fn rust_project(root: &Path) {
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        root,
        "src/lib.rs",
        "pub struct Engine;\nstruct Hidden;\npub fn start() {}\nfn helper() {}\npub mod graph;\n",
    );
}

#[test]
fn workflow_reads_repo_map_cmd_and_the_repo_map_table() {
    let workflow = Workflow::parse(
        "schema = 3\nname = \"x\"\nrevision = 1\nrepo_map_cmd = \"echo hi\"\n\n[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n",
    )
    .expect("shorthand parses");
    assert_eq!(workflow.repo_map_cmd.as_deref(), Some("echo hi"));
    workflow.validate().expect("valid");
    let resolved = RepoMapSettings::from_workflow(&workflow);
    assert_eq!(resolved.command.as_deref(), Some("echo hi"));
    assert!(resolved.enabled);

    let workflow = Workflow::parse(
        "schema = 3\nname = \"x\"\nrevision = 1\n\n[repo_map]\nmode = \"manifest\"\nmax_bytes = 4096\ntimeout_secs = 5\n\n[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n",
    )
    .expect("table parses");
    workflow.validate().expect("valid");
    let resolved = RepoMapSettings::from_workflow(&workflow);
    assert_eq!(resolved.mode, RepoMapMode::Manifest);
    assert_eq!(resolved.max_bytes, 4096);
    assert_eq!(resolved.timeout, Duration::from_secs(5));

    let plain = Workflow::parse(
        "schema = 3\nname = \"x\"\nrevision = 1\n\n[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n",
    )
    .expect("plain parses");
    let text = toml::to_string_pretty(&plain).expect("serializes");
    assert!(
        !text.contains("repo_map"),
        "defaults are not written: {text}"
    );
}

#[test]
fn conflicting_or_missing_repo_map_settings_are_refused() {
    let step = "\n[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n";
    let conflict = Workflow::parse(&format!(
        "schema = 3\nname = \"x\"\nrevision = 1\nrepo_map_cmd = \"a\"\n[repo_map]\ncommand = \"b\"\n{step}"
    ))
    .expect("parses");
    assert!(conflict.validate().is_err());
    let missing = Workflow::parse(&format!(
        "schema = 3\nname = \"x\"\nrevision = 1\n[repo_map]\nmode = \"command\"\n{step}"
    ))
    .expect("parses");
    assert!(missing.validate().is_err());
    let off = Workflow::parse(&format!(
        "schema = 3\nname = \"x\"\nrevision = 1\n[repo_map]\nenabled = false\n{step}"
    ))
    .expect("parses");
    assert!(!RepoMapSettings::from_workflow(&off).enabled);
}

#[cfg(unix)]
#[test]
fn repo_map_cmd_runs_once_then_hits_the_cache_until_the_tree_changes() {
    let dir = git_repo();
    let root = dir.path();
    rust_project(root);
    commit_all(root);
    let counter = TempDir::new();
    let count_file = counter.path().join("count");
    let command = format!(
        "echo run >> '{}'; echo 'custom map line'",
        count_file.display()
    );
    let settings = settings(RepoMapMode::Auto, Some(&command));

    let first = build_with(root, &settings, None).expect("map");
    assert_eq!(first.strategy, Strategy::Command);
    assert!(!first.cached);
    assert!(first.text.contains("custom map line"), "{}", first.text);
    let cache = first.cache_path.clone().expect("cached on disk");
    assert!(cache.starts_with(root.join(".git")), "{}", cache.display());

    let second = build_with(root, &settings, None).expect("map");
    assert!(second.cached, "second build reads the cache");
    assert_eq!(second.strategy, Strategy::Command);
    assert_eq!(second.text, first.text);
    let runs = fs::read_to_string(&count_file).expect("counter");
    assert_eq!(runs.lines().count(), 1, "the command ran once");

    // An uncommitted edit invalidates the cache.
    write(root, "src/lib.rs", "pub fn changed() {}\n");
    let third = build_with(root, &settings, None).expect("map");
    assert!(!third.cached, "a dirty edit rebuilds");
    // A commit invalidates it again.
    commit_all(root);
    let fourth = build_with(root, &settings, None).expect("map");
    assert!(!fourth.cached, "a new HEAD rebuilds");
    let fifth = build_with(root, &settings, None).expect("map");
    assert!(fifth.cached);
    let runs = fs::read_to_string(&count_file).expect("counter");
    assert_eq!(runs.lines().count(), 3);

    // The cache never shows up in the working tree.
    let status = git_output(root, &["status", "--porcelain"]).expect("status");
    assert!(status.is_empty(), "{}", String::from_utf8_lossy(&status));
}

#[cfg(unix)]
#[test]
fn a_failing_repo_map_cmd_falls_back_to_the_manifest_adapter() {
    let dir = git_repo();
    let root = dir.path();
    rust_project(root);
    let settings = settings(RepoMapMode::Auto, Some("echo boom >&2; exit 3"));
    let map = build_with(root, &settings, None).expect("map");
    assert_eq!(map.strategy, Strategy::Manifest(vec![Ecosystem::Rust]));
    assert!(
        map.fell_back_from
            .iter()
            .any(|reason| reason.contains("repo_map_cmd"))
    );
    assert!(map.text.contains("pub struct Engine"), "{}", map.text);
}

#[test]
fn the_output_is_bounded_by_max_bytes() {
    let dir = TempDir::new();
    rust_project(dir.path());
    let mut settings = settings(RepoMapMode::Manifest, None);
    settings.max_bytes = 512;
    for index in 0..200 {
        write(
            dir.path(),
            &format!("src/m{index}.rs"),
            "pub fn a_rather_long_function_name_for_the_cap() {}\n",
        );
    }
    let map = build_with(dir.path(), &settings, None).expect("map");
    assert!(map.text.len() <= 512, "{} bytes", map.text.len());
    assert!(map.text.contains("truncated"), "{}", map.text);
}

#[test]
fn the_language_agnostic_extractor_outlines_every_language() {
    let dir = TempDir::new();
    let root = dir.path();
    rust_project(root);
    write(
        root,
        "web/app.ts",
        "export function boot() {}\nclass Hidden {}\nexport interface Props {}\n",
    );
    write(
        root,
        "py/app.py",
        "class Service:\n    pass\ndef run():\n    pass\n",
    );
    write(
        root,
        "srv/main.go",
        "package main\n\nfunc Serve() {}\ntype Server struct{}\n",
    );
    let map = build_with(root, &settings(RepoMapMode::Ctags, None), None).expect("map");
    // Without universal-ctags the built-in outline stands in for it.
    let ctags =
        find_on_path("ctags").filter(|path| is_universal_ctags(path, Duration::from_secs(5)));
    if ctags.is_none() {
        assert_eq!(map.strategy, Strategy::Outline);
    }
    for needle in [
        "pub struct Engine",
        "fn helper",
        "export function boot",
        "class Service",
        "def run",
        "func Serve",
        "type Server struct",
    ] {
        assert!(map.text.contains(needle), "missing {needle}: {}", map.text);
    }
}

#[cfg(unix)]
#[test]
fn universal_ctags_json_output_becomes_the_same_map_shape() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let root = dir.path();
    rust_project(root);
    let tools = TempDir::new();
    let fake = tools.path().join("ctags");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Universal Ctags 6.1.0'; exit 0; fi\ncat >/dev/null\necho '{\"_type\": \"tag\", \"name\": \"Engine\", \"path\": \"src/lib.rs\", \"kind\": \"struct\", \"line\": 1}'\n",
    )
    .expect("fake ctags");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod");
    let map = build_with(root, &settings(RepoMapMode::Ctags, None), Some(&fake)).expect("map");
    assert_eq!(map.strategy, Strategy::Ctags);
    assert!(map.text.contains("## src/lib.rs"), "{}", map.text);
    assert!(map.text.contains("- struct Engine :1"), "{}", map.text);

    // auto prefers ctags when it is installed and no command is configured.
    let auto = build_with(root, &settings(RepoMapMode::Auto, None), Some(&fake)).expect("map");
    assert_eq!(auto.strategy, Strategy::Ctags);
}

#[test]
fn manifest_detection_recognises_rust_typescript_python_and_go() {
    let rust = TempDir::new();
    rust_project(rust.path());
    assert_eq!(detect_ecosystems(rust.path()), vec![Ecosystem::Rust]);
    let map = build_with(rust.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert_eq!(map.strategy, Strategy::Manifest(vec![Ecosystem::Rust]));
    assert!(map.text.contains("crate demo"), "{}", map.text);
    assert!(map.text.contains("pub struct Engine"), "{}", map.text);
    assert!(map.text.contains("pub fn start"), "{}", map.text);
    assert!(!map.text.contains("fn helper"), "public only: {}", map.text);

    let ts = TempDir::new();
    write(
        ts.path(),
        "package.json",
        "{\"name\": \"web\", \"scripts\": {\"build\": \"tsc\"}}\n",
    );
    write(ts.path(), "tsconfig.json", "{}\n");
    write(
        ts.path(),
        "src/index.ts",
        "export class App {}\nexport const VERSION = 1;\nfunction internal() {}\n",
    );
    assert_eq!(detect_ecosystems(ts.path()), vec![Ecosystem::TypeScript]);
    let map = build_with(ts.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert!(map.text.contains("package web"), "{}", map.text);
    assert!(map.text.contains("export class App"), "{}", map.text);
    assert!(map.text.contains("export const VERSION"), "{}", map.text);
    assert!(!map.text.contains("internal"), "{}", map.text);

    let py = TempDir::new();
    write(py.path(), "pyproject.toml", "[project]\nname = \"tool\"\n");
    write(
        py.path(),
        "tool/main.py",
        "class Runner:\n    def method(self):\n        pass\n\ndef main():\n    pass\n\ndef _private():\n    pass\n",
    );
    assert_eq!(detect_ecosystems(py.path()), vec![Ecosystem::Python]);
    let map = build_with(py.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert!(map.text.contains("class Runner"), "{}", map.text);
    assert!(map.text.contains("def main"), "{}", map.text);
    assert!(!map.text.contains("_private"), "{}", map.text);
    assert!(
        !map.text.contains("def method"),
        "top level only: {}",
        map.text
    );

    let go = TempDir::new();
    write(go.path(), "go.mod", "module example.com/svc\n\ngo 1.22\n");
    write(
        go.path(),
        "main.go",
        "package main\n\nfunc Handle() {}\nfunc helper() {}\ntype Config struct{}\n",
    );
    assert_eq!(detect_ecosystems(go.path()), vec![Ecosystem::Go]);
    let map = build_with(go.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert!(map.text.contains("module example.com/svc"), "{}", map.text);
    assert!(map.text.contains("func Handle"), "{}", map.text);
    assert!(map.text.contains("type Config struct"), "{}", map.text);
    assert!(
        !map.text.contains("func helper"),
        "exported only: {}",
        map.text
    );
}

#[test]
fn manifest_detection_recognises_net_and_outlines_public_csharp() {
    let dir = TempDir::new();
    let root = dir.path();
    write(
        root,
        "Demo.sln",
        "Microsoft Visual Studio Solution File, Format Version 12.00\n",
    );
    write(
        root,
        "src/App/App.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net10.0</TargetFramework>\n    <Nullable>enable</Nullable>\n  </PropertyGroup>\n</Project>\n",
    );
    write(
        root,
        "src/App/Service.cs",
        "namespace App;\n\n\
         public class Service\n\
         {\n\
             private int _count;\n\
             public string Name { get; set; }\n\
             public int Count => _count;\n\
             public async Task<int> RunAsync(string id)\n\
             {\n\
                 if (id is null) { return 0; }\n\
                 return 1;\n\
             }\n\
             private void Hidden() { }\n\
             internal class HiddenType { }\n\
         }\n",
    );
    write(
        root,
        "src/App/Models.cs",
        "namespace App.Models;\n\n\
         public record Item(int Id, string Name);\n\
         public record struct Point(int X, int Y);\n\
         public interface IStore { }\n\
         public enum State { Ready, Done }\n\
         public delegate void Changed(string value);\n",
    );
    assert_eq!(detect_ecosystems(root), vec![Ecosystem::DotNet]);
    let map = build_with(root, &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert_eq!(map.strategy, Strategy::Manifest(vec![Ecosystem::DotNet]));
    for needle in [
        "solution Demo.sln",
        "project src/App/App.csproj (net10.0)",
        "namespace App;",
        "public class Service",
        "public string Name",
        "public int Count",
        "public async Task<int> RunAsync",
        "public record Item",
        "public record struct Point",
        "public interface IStore",
        "public enum State",
        "public delegate void Changed",
    ] {
        assert!(
            map.text.contains(needle),
            "missing `{needle}`:\n{}",
            map.text
        );
    }
    for omitted in [
        "private void Hidden",
        "internal class HiddenType",
        "private int _count",
    ] {
        assert!(
            !map.text.contains(omitted),
            "`{omitted}` must not be in the public outline:\n{}",
            map.text
        );
    }

    // The same detection also finds a project below `src/` with no root
    // solution or global.json.
    let nested = TempDir::new();
    write(
        nested.path(),
        "src/Only/Only.csproj",
        "<Project><PropertyGroup><TargetFrameworks>net10.0;net8.0</TargetFrameworks></PropertyGroup></Project>\n",
    );
    write(
        nested.path(),
        "src/Only/Program.cs",
        "public static class Program { }\n",
    );
    assert_eq!(detect_ecosystems(nested.path()), vec![Ecosystem::DotNet]);
    let map = build_with(nested.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert!(
        map.text
            .contains("project src/Only/Only.csproj (net10.0, net8.0)"),
        "{}",
        map.text
    );
}

#[test]
fn a_cached_dotnet_manifest_strategy_reads_back() {
    assert_eq!(
        parse_cached("Symbol map of the repository (strategy: manifest: dotnet, rust).\n"),
        Some((
            Strategy::Manifest(vec![Ecosystem::DotNet, Ecosystem::Rust]),
            Vec::new()
        ))
    );
}

#[test]
fn a_polyglot_repo_lists_every_detected_ecosystem_and_a_bare_repo_gets_a_file_tree() {
    let dir = TempDir::new();
    rust_project(dir.path());
    write(dir.path(), "ui/package.json", "{}\n");
    write(dir.path(), "ui/app.js", "export function render() {}\n");
    let map = build_with(dir.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert_eq!(
        map.strategy,
        Strategy::Manifest(vec![Ecosystem::Rust, Ecosystem::TypeScript])
    );

    let bare = TempDir::new();
    write(bare.path(), "notes/readme.txt", "hello\n");
    write(bare.path(), "script.sh", "echo hi\n");
    let map = build_with(bare.path(), &settings(RepoMapMode::Manifest, None), None).expect("map");
    assert_eq!(map.strategy, Strategy::Manifest(Vec::new()));
    assert!(map.text.contains("notes/readme.txt"), "{}", map.text);
}

#[test]
fn a_disabled_map_builds_nothing_and_only_analyze_receives_it() {
    let dir = TempDir::new();
    rust_project(dir.path());
    let mut off = settings(RepoMapMode::Manifest, None);
    off.enabled = false;
    assert!(build_with(dir.path(), &off, None).is_none());

    let workflow = Workflow::parse(
        "schema = 3\nname = \"x\"\nrevision = 1\n\n[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("parses");
    assert!(is_analyze_step(&workflow.steps[0]));
    assert!(!is_analyze_step(&workflow.steps[1]));
    let section = prompt_section(dir.path(), &workflow).expect("section");
    assert!(section.contains("<repo-map>"), "{section}");
    assert!(section.contains("pub struct Engine"), "{section}");
}

#[test]
fn the_analyze_prompt_carries_the_map_and_the_code_prompt_does_not() {
    use crate::harness::{FakeHarness, Scripted};
    use crate::run::{Runner, RunnerConfig};

    let dir = TempDir::new();
    let root = dir.path();
    rust_project(root);
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    let mut harness = FakeHarness::new();
    for step in ["analyze", "code"] {
        harness.script(
            step,
            Scripted::Done {
                files: Vec::new(),
                text: "ok".to_owned(),
            },
        );
    }
    let workflow = Workflow::parse(
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("parses");
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = root.to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    runner.run().expect("run");
    let calls = runner.harness().calls();
    let analyze = calls
        .iter()
        .find(|call| call.step.id == "analyze")
        .expect("analyze ran");
    assert!(analyze.prompt.contains("<repo-map>"), "{}", analyze.prompt);
    assert!(
        analyze.prompt.contains("pub struct Engine"),
        "{}",
        analyze.prompt
    );
    for call in calls.iter().filter(|call| call.step.id != "analyze") {
        assert!(
            !call.prompt.contains("<repo-map>"),
            "{} got the map",
            call.step.id
        );
    }
}
