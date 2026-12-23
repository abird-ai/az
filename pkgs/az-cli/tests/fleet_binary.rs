use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use age::secrecy::ExposeSecret;
use az_cli::fleet::forced_command::{ARGUMENT_PREFIX, encode_arguments};
use az_cli::fleet::maintenance::REQUIRED_PROGRAMS;

#[path = "../src/test_support.rs"]
mod test_support;
use test_support::write_executable;

fn executable(path: &std::path::Path, contents: &str) {
    write_executable(path, contents).unwrap();
}

fn fixture_repository(path: &std::path::Path) {
    fs::write(path.join("flake.nix"), "{}\n").unwrap();
    fs::create_dir(path.join(".git")).unwrap();
}

#[test]
fn both_binary_surfaces_report_the_native_fleet_version() {
    for (program, arguments) in [
        (env!("CARGO_BIN_EXE_nixbot"), vec!["version"]),
        (env!("CARGO_BIN_EXE_az"), vec!["fleet", "version"]),
    ] {
        let output = Command::new(program).args(arguments).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "2026.07.23\n");
    }
}

#[test]
fn deploy_help_exposes_recovery_without_resuming_or_loading_defaults() {
    let root = tempfile::tempdir().unwrap();
    for args in [
        vec!["deploy", "--help"],
        vec!["help", "deploy"],
        vec![
            "deploy",
            "--resume",
            "app:0123456789abcdef0123456789abcdef",
            "-h",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_az"))
            .current_dir(root.path())
            .env_clear()
            .env("NIXBOT_STATE_LOCK_TIMEOUT", "invalid")
            .arg("fleet")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        for expected in [
            "Usage: az fleet deploy",
            "--resume <HOST:ATTEMPT>",
            "--host ",
        ] {
            assert!(help.contains(expected), "{help}");
        }
    }
}

fn inspect_graph(root: &Path, args: &[&str]) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_az"))
        .current_dir(root)
        .env_clear()
        .env("PATH", "/absent")
        .env("NIXBOT_STATE_LOCK_TIMEOUT", "invalid")
        .env("AZ_CONFIG", "/absent")
        .env("AZ_NIX", root.join("nix"))
        .env("AZ_TOFU", root.join("tofu"))
        .args(["--json", "fleet"])
        .args(args)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("expected one JSON report: {output:?}"));
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["ok"], output.status.success(), "{report}");
    report
}

#[test]
fn standalone_graph_selects_dependencies_before_ordering_without_host_defaults() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| inspect_graph(root.path(), args);
    fs::write(
        root.path().join("az.toml"),
        r#"
version = 1
roots = ["production/worker"]

[stacks.platform.targets.edge]
type = "terraform"
directory = "tf/edge"
requires = ["dns"]

[stacks.platform.targets.dns]
type = "terraform"
directory = "tf/dns"
outputs.address = "string"

[stacks.production]
roots = ["worker", "www"]

[stacks.production.targets.www]
type = "nixos"
configuration = "api"
connection.host = { from = "platform/dns", output = "address" }

[stacks.production.targets.bundle]
type = "artifact"
builder = "nix"
package = "worker"
outputs.bundle_path = "path"

[stacks.production.targets.worker]
type = "terraform"
categories = ["custom", "edge"]
resources = ["api"]
services = ["endpoint"]
provider = "edge-account"
directory = "worker"
requires = ["platform/edge", "bundle"]
after = ["www"]
inputs.code = { from = "bundle", output = "bundle_path", type = "path" }
"#,
    )
    .unwrap();

    let targets = run(&["targets"]);
    assert_eq!(
        targets["result"]["targets"][3]["categories"],
        serde_json::json!(["custom", "edge"])
    );
    assert_eq!(
        run(&["stacks"])["result"]["stacks"]["production"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let branch = run(&["graph"]);
    assert_eq!(branch, run(&["graph", "--target", "production/worker"]));
    assert_eq!(branch, run(&["graph", "--resource", "production/api"]));
    assert_eq!(branch, run(&["graph", "--service", "production/endpoint"]));
    assert_eq!(run(&["graph", "--service", "endpoint"])["ok"], false);
    assert_eq!(
        run(&["graph", "--resource", "production/endpoint"])["ok"],
        false
    );
    assert_eq!(
        run(&[
            "graph",
            "--resource",
            "production/api",
            "--allow",
            "apply:production/api"
        ])["ok"],
        false
    );
    let bindings = run(&["bindings"]);
    let service = &bindings["result"]["bindings"][1];
    assert_eq!(service["id"], "production/endpoint");
    assert_eq!(service["target"], "production/worker");
    assert_eq!(service["provider"], "edge-account");
    assert_eq!(service["operation"], "apply");
    let nodes = branch["result"]["targets"]
        .as_array()
        .unwrap_or_else(|| panic!("{branch}"));
    assert_eq!(
        nodes
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "platform/dns",
            "production/bundle",
            "platform/edge",
            "production/worker"
        ]
    );
    assert_eq!(nodes[0]["selection"], "check_only");
    assert_eq!(nodes[1]["selection"], "dependency");
    assert_eq!(nodes[2]["selection"], "check_only");
    assert_eq!(nodes[3]["selection"], "root");
    assert_eq!(nodes[3]["after"], serde_json::json!([]));
    assert_eq!(nodes[3]["inputs"]["code"]["from"], "production/bundle");
    assert_eq!(nodes[0]["authority"], "imported");
    assert_eq!(nodes[3]["authority"], "not_granted");
    for denied in [
        "apply:platform/edge",
        "apply:platform/dns",
        "apply:production/bundle",
        "activate:production/www",
        "apply:*",
    ] {
        assert_eq!(run(&["graph", "--allow", denied])["ok"], false, "{denied}");
    }
    let scoped = run(&[
        "graph",
        "--target",
        "production/worker",
        "--target",
        "platform/edge",
        "--allow",
        "apply:platform/edge",
        "--allow",
        "build:production/bundle",
    ]);
    let scoped = &scoped["result"]["targets"];
    assert_eq!(scoped[0]["authority"], "not_granted");
    assert_eq!(scoped[1]["authority"], "granted");
    assert_eq!(scoped[2]["authority"], "granted");
    assert_eq!(scoped[3]["authority"], "not_granted");

    let all = run(&["graph", "--stack", "production"]);
    assert_eq!(
        all,
        run(&[
            "graph",
            "--target",
            "production/worker",
            "--target",
            "production/www"
        ])
    );
    // Changing labels and switching formats must not alter selection or order.
    let source = fs::read_to_string(root.path().join("az.toml")).unwrap();
    let mut json: serde_json::Value = toml::from_str(&source).unwrap();
    json["stacks"]["production"]["targets"]["worker"]["categories"] = serde_json::json!([]);
    fs::write(root.path().join("other.json"), json.to_string()).unwrap();
    assert_eq!(
        all,
        run(&["graph", "--manifest", "other.json", "--stack", "production"])
    );
    let reversal = "rollback:production/www:0123456789abcdef0123456789abcdef";
    let reverse = run(&["graph", "--target", "production/www", "--allow", reversal]);
    assert_eq!(reverse["result"]["targets"][1]["operation"], "rollback");
    assert_eq!(reverse["result"]["targets"][0]["authority"], "imported");
    assert_eq!(
        run(&["graph", "--stack", "production", "--allow", reversal])["ok"],
        false
    );
    assert_eq!(
        run(&[
            "graph",
            "--target",
            "production/www",
            "--allow",
            reversal,
            "--allow",
            "activate:production/www"
        ])["ok"],
        false
    );
    let host = run(&["graph", "--target", "production/www"]);
    assert_eq!(host["result"]["targets"][0]["id"], "platform/dns");
    let nodes = all["result"]["targets"].as_array().unwrap();
    assert_eq!(nodes.len(), 5);
    assert_eq!(nodes[3]["inputs"]["connection.host"]["type"], "string");
    assert_eq!(nodes[4]["after"][0], "production/www");

    json["inspectionOnly"] = true.into();
    fs::write(root.path().join("other.json"), json.to_string()).unwrap();
    assert_eq!(
        run(&["graph", "--manifest", "other.json"])["result"]["inspection_only"],
        true
    );
    for action in ["plan", "status", "deploy", "run"] {
        let refused = run(&[action, "--manifest", "other.json"]);
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("inspection-only"),
            "{refused}"
        );
    }
}

#[test]
fn standalone_graph_rechecks_exports_before_applying_the_saved_plan() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for project in ["base", "route"] {
        fs::create_dir(dir.join(project)).unwrap();
    }
    fs::write(
        dir.join("az.toml"),
        r#"
version = 1
roots = ["route"]
[targets.base]
type = "terraform"
directory = "base"
outputs.endpoint = "string"
[targets.route]
type = "terraform"
directory = "route"
services = ["edge"]
inputs.address = {from="base", output="endpoint"}
"#,
    )
    .unwrap();
    executable(
        &dir.join("tofu"),
        r#"#!/bin/sh
set -eu
case "$1" in
    init) test "$3" = -lockfile=readonly ;;
    plan)
        case "$PWD" in */base) test ! -f ../cold || exit 2; exit 0 ;; esac
        if test -f applied; then exit 0; fi
        test "$4" = -lock=true
        read -r input < "${5#-var-file=}" || test -n "$input"
        test "$input" = '{"address":"internal.invalid"}'
        printf '%s\n' prepared > "${6#-out=}"
        if test -f ../stale; then : > ../changed; fi
        exit 2 ;;
    output)
        address=internal.invalid
        if test -f ../changed; then address=stale.invalid; fi
        printf '{"endpoint":{"sensitive":false,"value":"%s"}}\n' "$address" ;;
    apply)
        test "$#" = 4
        read -r plan < "$4"
        test "$plan" = prepared
        echo apply >> applied ;;
    *) exit 1 ;;
esac
"#,
    );
    let invoke = || {
        inspect_graph(
            dir,
            &[
                "run",
                "--manifest",
                "az.toml",
                "--service",
                "edge",
                "--allow",
                "apply:route",
            ],
        )
    };
    fs::write(dir.join("cold"), "").unwrap();
    let cold = inspect_graph(dir, &["plan", "--manifest", "az.toml"]);
    let targets = &cold["result"]["targets"];
    assert_eq!(cold["ok"], true, "{cold}");
    assert_eq!(targets[0]["outcome"], "planned");
    assert_eq!(targets[1]["outcome"], "waiting");
    assert_eq!(targets[1]["waiting_for"], serde_json::json!(["base"]));
    fs::remove_file(dir.join("cold")).unwrap();

    fs::write(dir.join("stale"), "").unwrap();
    let refused = invoke();
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("stale producer"),
        "{refused}"
    );
    let targets = &refused["result"]["targets"];
    assert_eq!(targets[0]["outcome"], "current");
    assert_eq!(targets[1]["outcome"], "check_failed");
    assert!(!refused.to_string().contains("internal.invalid"));
    assert!(!dir.join("route/applied").exists());
    for file in ["stale", "changed"] {
        fs::remove_file(dir.join(file)).unwrap();
    }
    for expected in ["changed", "current"] {
        let result = invoke();
        assert_eq!(
            result["result"]["targets"][1]["outcome"], expected,
            "{result}"
        );
        assert!(!result.to_string().contains("internal.invalid"));
    }
    assert_eq!(
        fs::read_to_string(dir.join("route/applied")).unwrap(),
        "apply\n"
    );
}

#[test]
fn standalone_graph_preserves_progress_without_retrying_unconfirmed_changes() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for project in ["base", "route", "site"] {
        fs::create_dir(dir.join(project)).unwrap();
    }
    fs::write(
        dir.join("az.toml"),
        r#"
version = 1
roots = ["site"]
[targets.base]
type = "terraform"
directory = "base"
[targets.route]
type = "terraform"
directory = "route"
requires = ["base"]
[targets.site]
type = "terraform"
directory = "site"
requires = ["route"]
after = ["base"]
"#,
    )
    .unwrap();
    executable(
        &dir.join("tofu"),
        r#"#!/bin/sh
set -eu
case "$1" in
    init) : > initialized ;;
    plan)
        if test -f applied; then
            if test -f drift; then exit 2; fi
            if test -f fail-verify; then echo private-diagnostic >&2; exit 1; fi
            exit 0
        fi
        if test -f drift-base; then : > ../base/drift; fi
        : > "${5#-out=}"
        exit 2 ;;
    apply)
        echo apply >> applied
        if test -f fail-apply; then echo private-diagnostic >&2; exit 1; fi ;;
    *) exit 1 ;;
esac
"#,
    );
    let cold = inspect_graph(dir, &["plan", "--manifest", "az.toml"]);
    let targets = &cold["result"]["targets"];
    assert_eq!(targets[1]["waiting_for"], serde_json::json!(["base"]));
    assert_eq!(targets[2]["waiting_for"], serde_json::json!(["route"]));
    assert!(!dir.join("route/initialized").exists());

    for failure in ["fail-apply", "fail-verify"] {
        let flag = dir.join("route").join(failure);
        fs::write(&flag, "").unwrap();
        let result = inspect_graph(
            dir,
            &[
                "run",
                "--manifest",
                "az.toml",
                "--allow",
                "apply:base",
                "--allow",
                "apply:route",
                "--allow",
                "apply:site",
            ],
        );
        assert_eq!(result["ok"], false, "{result}");
        let targets = &result["result"]["targets"];
        assert_eq!(targets[0]["outcome"], "changed", "{result}");
        assert_eq!(targets[1]["outcome"], "unconfirmed");
        assert_eq!(targets[2]["outcome"], "not_attempted");
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("inspect before retry")
        );
        assert!(!result.to_string().contains("private-diagnostic"));
        assert!(!dir.join("site/initialized").exists());
        for project in ["base", "route"] {
            let applied = dir.join(project).join("applied");
            assert_eq!(fs::read_to_string(&applied).unwrap(), "apply\n");
            fs::remove_file(applied).unwrap();
        }
        fs::remove_file(flag).unwrap();
    }

    // Route still verifies with its original inputs. Site must check base too.
    for project in ["base", "route"] {
        fs::write(dir.join(project).join("applied"), "").unwrap();
    }
    fs::write(dir.join("site/drift-base"), "").unwrap();
    let stopped = inspect_graph(
        dir,
        &["run", "--manifest", "az.toml", "--allow", "apply:site"],
    );
    assert_eq!(stopped["ok"], false, "{stopped}");
    assert_eq!(stopped["result"]["targets"][2]["outcome"], "check_failed");
    assert!(
        stopped["error"]["message"]
            .as_str()
            .unwrap()
            .contains("base: cannot confirm prerequisite")
    );
    assert!(!dir.join("site/applied").exists());
}

fn graph_evaluator(root: &Path) {
    executable(
        &root.join("nix"),
        r#"#!/bin/sh
set -eu
test "$1 $2 $3 $4" = "eval --json .#. --apply"
test -f flake.nix
printf '%s\n' "$@" > args
case "$5" in
  *nixosConfigurations*)
    read -r systems < systems
    printf '%s\n' "$systems" ;;
  *)
    read -r graph < projection
    printf '{"inventory":%s,"key":"fixture"}\n' "$graph" ;;
esac
"#,
    );
}

#[test]
fn flake_graph_reads_one_exact_output_and_never_falls_back_to_a_manifest() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| inspect_graph(root.path(), args);
    let dir = root.path().join("project");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("flake.nix"), "{}").unwrap();
    let body = r#""roots":["web"],"targets":{"web":{"type":"nixos","configuration":"web","connection":{"host":"web.example.test"}}}"#;
    let manifest = format!(r#"{{"version":1,{body}}}"#);
    fs::write(root.path().join("az.json"), &manifest).unwrap();
    let local = run(&["graph"]);
    assert_eq!(local["ok"], true, "{local}");
    graph_evaluator(root.path());
    let flake = || run(&["graph", "--flake", "project"]);
    let projection = dir.join("projection");
    fs::write(
        &projection,
        format!("{}\n", manifest.replace("\"version\"", "\"schemaVersion\"")),
    )
    .unwrap();
    assert_eq!(flake(), local);
    let args = fs::read_to_string(dir.join("args")).unwrap();
    for flag in [
        "--no-write-lock-file",
        "--no-update-lock-file",
        "allow-import-from-derivation\nfalse",
        "accept-flake-config\nfalse",
        "--max-jobs\n0",
        "--builders\n\n",
    ] {
        assert!(args.contains(flag), "{args}");
    }
    assert_eq!(
        run(&["graph", "--manifest", "az.json", "--flake", "project"])["ok"],
        false
    );
    assert_eq!(run(&["graph", "--inventory", "nixbot"])["ok"], false);
    for invalid in [
        manifest.as_str(),
        r#"{"hosts":{"web":{}},"schemaVersion":null}"#,
        r#"{"hosts":{"web":{}},"targets":{"web":{}}}"#,
        r#"{"hosts":{"web":{"deps":["missing"]}}}"#,
        r#"{"hosts":{"web":{"target":""}}}"#,
        r#"{"schemaVersion":2}"#,
        r#"{"schemaVersion":1,"roots":["absent"]}"#,
    ] {
        fs::write(&projection, format!("{invalid}\n")).unwrap();
        assert_eq!(flake()["ok"], false);
    }
}

#[test]
fn flake_graph_preserves_host_selection_and_exact_ids() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("flake.nix"), "{}").unwrap();
    graph_evaluator(root.path());
    let run = |args: &[&str]| inspect_graph(root.path(), args);
    let project = |inventory: &serde_json::Value| {
        fs::write(root.path().join("projection"), format!("{inventory}\n")).unwrap();
    };
    let mut hosts = serde_json::json!({
        "config": {"defaultGroup":"public","hostDefaults":{"user":"ops"}},
        "hosts": {
            "web":{"target":"web.example.test","groups":["public"],"deps":["db"],"parent":"vm","after":["all"]},
            "db":{}, "vm":{}, "all":{},
            "old":{"groups":["public"],"skip":true},
            "off":{"groups":["public"],"deploy":"skip"}
        }
    });
    project(&hosts);
    let default_graph = || run(&["graph", "--flake", "."]);
    let exact = |id: &str| run(&["graph", "--flake", ".", "--target", id]);
    let graph = default_graph();
    assert_eq!(graph["ok"], true, "{graph}");
    assert_eq!(graph, exact("web"));
    assert_eq!(graph["result"]["roots"], serde_json::json!(["web"]));
    let web = &graph["result"]["targets"][2];
    assert_eq!(web["type"], "nixos");
    assert_eq!(web["requires"], serde_json::json!(["db", "vm"]));
    assert_eq!(web["after"], serde_json::json!([]));
    assert!(!graph.to_string().contains("web.example.test"));
    assert_eq!(
        exact("all")["result"]["targets"].as_array().unwrap().len(),
        1
    );
    for id in ["old", "off", "*"] {
        assert_eq!(exact(id)["ok"], false);
    }

    hosts["hosts"]["db"]["groups"] = serde_json::json!(["-public"]);
    project(&hosts);
    let denied = default_graph();
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("excluded"),
        "{denied}"
    );
    assert_eq!(exact("web"), graph);
    hosts["hosts"]["db"]["deploy"] = "optional".into();
    project(&hosts);
    assert_eq!(exact("web")["ok"], false);
    assert_eq!(run(&["targets", "--flake", "."])["ok"], true);
}

fn toplevel(id: &str) -> serde_json::Value {
    serde_json::json!({
        "drv": format!("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-nixos-system-{id}.drv"),
        "system": format!("/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-nixos-system-{id}")
    })
}

#[test]
fn flake_plan_resolves_only_selected_systems_without_host_runtime() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("flake.nix"), "{}").unwrap();
    graph_evaluator(root.path());
    fs::write(
        root.path().join("projection"),
        r#"{"hosts":{"web":{"target":"private.example","deps":["db"],"after":["other"]},"db":{},"other":{}}}
"#,
    ).unwrap();
    let mut systems = serde_json::json!({"web":toplevel("web"),"db":toplevel("db")});
    let resolve = |outputs: &serde_json::Value| {
        fs::write(root.path().join("systems"), format!("{outputs}\n")).unwrap();
        inspect_graph(root.path(), &["plan", "--host", "web", "--flake", "."])
    };
    let plan = resolve(&systems);
    assert_eq!(plan["ok"], true, "{plan}");
    assert!(!plan.to_string().contains("private.example"));
    let nodes = &plan["result"]["targets"];
    assert_eq!(nodes[0]["selection"], "dependency");
    assert_eq!(nodes[0]["nixos"]["configuration"], "db");
    assert_eq!(nodes[0]["nixos"]["drv_path"], systems["db"]["drv"]);
    assert_eq!(nodes[1]["selection"], "root");
    assert_eq!(nodes[1]["nixos"]["system_path"], systems["web"]["system"]);
    assert_eq!(nodes[1]["nixos"]["transition"], "not_assessed");
    assert!(nodes[1]["nixos"].get("comparison").is_none());
    let args = fs::read_to_string(root.path().join("args")).unwrap();
    assert!(args.contains(r#""db" = null;"#) && args.contains(r#""web" = null;"#));
    assert!(!args.contains("other"));
    assert!(args.contains("--max-jobs\n0") && args.contains("allow-import-from-derivation\nfalse"));
    assert_eq!(
        plan,
        inspect_graph(root.path(), &["plan", "--flake=.", "--target", "web"])
    );
    assert_eq!(
        inspect_graph(
            root.path(),
            &["plan", "--flake", ".", "--host", "web", "--stack", "bad"]
        )["ok"],
        false
    );

    systems["db"]["drv"] = "/not/a/derivation".into();
    assert_eq!(resolve(&systems)["ok"], false);
    systems["db"] = toplevel("db");
    systems["web"]["system"] = "/nix/store/not-a-system".into();
    assert_eq!(resolve(&systems)["ok"], false);
    assert_eq!(
        resolve(&serde_json::json!({"web":toplevel("web")}))["ok"],
        false
    );
}

#[test]
fn flake_plan_compares_saved_generations_by_id_without_granting_admission() {
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("flake.nix"), "{}").unwrap();
    graph_evaluator(dir);
    fs::write(
        dir.join("projection"),
        "{\"hosts\":{\"web\":{\"deps\":[\"db\"]},\"db\":{}}}\n",
    )
    .unwrap();
    let systems = json!({"web":toplevel("web"),"db":toplevel("db")});
    fs::write(dir.join("systems"), format!("{systems}\n")).unwrap();
    let row = |host: &str| {
        json!({
            "host":host, "configuration":host, "transition":"observed",
            "observed":{"current":systems[host]["system"],"profile":systems[host]["system"],
                "agent":"not-for-display","missing_dispatcher":false,"polling":false,"attempt":null}
        })
    };
    let run = |status: &serde_json::Value| {
        fs::write(dir.join("status.json"), status.to_string()).unwrap();
        inspect_graph(
            dir,
            &[
                "plan",
                "--flake",
                ".",
                "--host",
                "web",
                "--status-file",
                "status.json",
            ],
        )
    };
    let mut status =
        json!({"schema_version":1,"ok":true,"result":{"hosts":[row("web"),row("db")]}});
    let old = toplevel("old");
    status["result"]["hosts"][0]["observed"]["profile"] = old["system"].clone();
    let plan = run(&status);
    assert_eq!(plan["ok"], true, "{plan}");
    let targets = &plan["result"]["targets"];
    assert_eq!(targets[0]["nixos"]["comparison"]["change"], "unchanged");
    assert_eq!(targets[0]["nixos"]["transition"], "not_assessed");
    assert_eq!(targets[1]["nixos"]["comparison"]["change"], "profile_drift");
    assert_eq!(
        targets[1]["nixos"]["comparison"]["current"],
        systems["web"]["system"]
    );
    assert!(!plan.to_string().contains("not-for-display"));

    status["result"]["hosts"][0]["observed"]["current"] = old["system"].clone();
    status["result"]["hosts"][1]["observed"]["missing_dispatcher"] = true.into();
    let blocked = run(&status);
    assert_eq!(blocked["ok"], false);
    let targets = &blocked["result"]["targets"];
    assert_eq!(targets[0]["nixos"]["transition"], "missing_dispatcher");
    assert_eq!(
        targets[1]["nixos"]["comparison"]["change"],
        "change_required"
    );

    status["ok"] = false.into();
    status["result"]["hosts"][1] =
        json!({"host":"db","configuration":"db","transition":"unavailable","observed":null});
    let partial = run(&status);
    assert_eq!(partial["ok"], false, "{partial}");
    assert_eq!(
        partial["result"]["targets"][0]["nixos"]["comparison"]["change"], "unavailable",
        "{partial}"
    );
    assert_eq!(
        partial["result"]["targets"][1]["nixos"]["comparison"]["change"],
        "change_required"
    );
    status["ok"] = true.into();
    status["result"]["hosts"][1] = row("web");
    assert!(
        run(&status)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("duplicate status")
    );
    status["result"]["hosts"][1] = row("db");
    status["result"]["hosts"][1]["configuration"] = "other".into();
    assert!(
        run(&status)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("configuration does not match")
    );
}

#[test]
fn standalone_graph_never_guesses_a_source_root_or_output() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("az.json");
    let run = |args: &[&str]| inspect_graph(root.path(), args);
    let refused = |args: &[&str], message: &str| {
        let report = run(args);
        assert!(
            report["error"]["message"]
                .as_str()
                .is_some_and(|e| e.contains(message)),
            "{report}"
        );
    };
    let project = r#"{"version":1,"targets":{"api":{"type":"terraform","directory":"."}}}"#;
    fs::write(&file, project).unwrap();
    refused(&["graph"], "no deployment roots");
    refused(&["graph", "--target", "other"], "unknown target");
    refused(&["graph", "--host", "api"], "--host");
    refused(&["graph", "--target", "api", "--stack", "a"], "--stack");
    assert_eq!(
        run(&["graph", "--target", "api"])["result"]["targets"][0]["id"],
        "api"
    );
    fs::write(root.path().join("az.toml"), "invalid").unwrap();
    refused(&["targets"], "both az.toml and az.json");
    refused(&["targets", "--manifest", "az.toml"], "az.toml");
    assert_eq!(run(&["targets", "--manifest", "az.json"])["ok"], true);

    for (body, message) in [
        (
            r#""a":{"type":"terraform","directory":".","requires":["missing"]}"#,
            "unknown target",
        ),
        (
            r#""a":{"type":"terraform","directory":".","requires":["b"]},"b":{"type":"terraform","directory":"b","after":["a"]}"#,
            "cycle",
        ),
        (
            r#""a":{"type":"terraform","directory":"."},"a":{"type":"terraform","directory":"b"}"#,
            "duplicate name",
        ),
        (
            r#""a":{"type":"terraform","directory":".","requries":["b"]}"#,
            "unknown field",
        ),
        (
            r#""a":{"type":"terraform","directory":".","inputs":{"key":{"from":"b","output":"id"}}},"b":{"type":"terraform","directory":"b"}"#,
            "missing output",
        ),
        (
            r#""a":{"type":"nixos","configuration":"a","connection":{"host":{"from":"b","output":"id"}}},"b":{"type":"terraform","directory":"b","outputs":{"id":"number"}}"#,
            "incompatible output type",
        ),
    ] {
        fs::write(
            &file,
            format!(r#"{{"version":1,"roots":["a"],"targets":{{{body}}}}}"#),
        )
        .unwrap();
        refused(&["graph", "--manifest", "az.json"], message);
    }
}

#[test]
fn manager_config_uses_only_az_and_preserves_clap_precedence() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("manager.json");
    fs::write(&config, r#"{"schema_version":1,"ssh":{"program":"/no-ssh"},"hosts":{"fixture":{"address":"fixture.invalid"}}}"#).unwrap();
    let list = |new: Option<&Path>, old: Option<&Path>, flag: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_az"));
        cmd.current_dir(temp.path())
            .env_clear()
            .env("HOME", temp.path())
            .env("TMPDIR", temp.path());
        for (name, value) in [("AZ_CONFIG", new), ("ABIRD_HOST_MANAGER_CONFIG", old)] {
            if let Some(value) = value {
                cmd.env(name, value);
            }
        }
        if flag {
            cmd.arg("--config").arg(&config);
        }
        cmd.args(["--json", "host", "list"]).output().unwrap()
    };
    let baseline = list(None, None, true);
    assert!(
        baseline.status.success(),
        "{}",
        String::from_utf8_lossy(&baseline.stderr)
    );
    assert!(String::from_utf8_lossy(&baseline.stdout).contains("fixture"));
    let missing = temp.path().join("missing");
    for result in [
        list(Some(&config), None, false),
        list(Some(&config), Some(&config), false),
        list(Some(&missing), None, true),
    ] {
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, baseline.stdout);
    }
    for flag in [false, true] {
        assert_eq!(list(Some(Path::new("")), None, flag).status.code(), Some(2));
    }
    assert!(!list(None, Some(&config), false).status.success());
    assert_eq!(
        list(Some(&config), Some(&missing), false).stdout,
        baseline.stdout
    );
}

#[test]
fn forced_inventory_override_is_rejected_even_on_help() {
    let output = Command::new(env!("CARGO_BIN_EXE_az"))
        .env_clear()
        .env("SSH_ORIGINAL_COMMAND", "az --help")
        .env("AZ_CONFIG_OVERRIDE", "operator.nix")
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("only for direct developer execution"),
        "{stderr}"
    );
}

#[test]
fn both_binary_surfaces_configure_github_nix_access_before_execution() {
    let temporary = tempfile::tempdir().unwrap();
    fixture_repository(temporary.path());
    let token_log = temporary.path().join("token.log");
    let nix = temporary.path().join("nix");
    executable(
        &nix,
        r#"#!/bin/sh
set -eu
printf '%s\n---\n%s\n' "$GITHUB_TOKEN" "$NIX_CONFIG" > "$TOKEN_LOG"
case "$*" in
  'eval --json --file '*'/hosts.nix --apply inventory: if builtins.isFunction inventory then inventory {} else inventory') printf '%s\n' '{"hosts":{"app":{}},"config":{}}' ;;
  'eval --json .#nixbot.deployDependencies --no-update-lock-file --no-write-lock-file') printf '{}\n' ;;
  *) echo "unexpected nix argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    let config = temporary.path().join("hosts.nix");
    fs::write(&config, "{}\n").unwrap();

    for (program, arguments) in [
        (
            env!("CARGO_BIN_EXE_nixbot"),
            vec![
                "--list-groups".to_owned(),
                format!("--config={}", config.display()),
                "--no-override".to_owned(),
            ],
        ),
        (
            env!("CARGO_BIN_EXE_az"),
            vec![
                format!("--nix-program={}", nix.display()),
                "fleet".to_owned(),
                "groups".to_owned(),
                format!("--config={}", config.display()),
                "--no-override".to_owned(),
            ],
        ),
    ] {
        let output = Command::new(program)
            .args(arguments)
            .env("AZ_NIX", &nix)
            .env("GH_TOKEN", "fallback-token")
            .env_remove("GITHUB_TOKEN")
            .env("NIX_CONFIG", "warn-dirty = false")
            .env("TOKEN_LOG", &token_log)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&token_log).unwrap(),
            "fallback-token\n---\nwarn-dirty = false\nextra-access-tokens = github.com=fallback-token\n"
        );
    }
}

#[test]
fn list_groups_evaluates_the_nix_inventory_and_renders_stable_members() {
    let temporary = tempfile::tempdir().unwrap();
    fixture_repository(temporary.path());
    let nix = temporary.path().join("nix");
    executable(
        &nix,
        r#"#!/bin/sh
set -eu
case "$*" in
  'eval --json --file '*'/hosts.nix --apply inventory: if builtins.isFunction inventory then inventory {} else inventory')
    printf '%s\n' '{"hosts":{"app":{"target":"10.0.0.2","groups":["prod"]},"db":{"target":"10.0.0.3","groups":["prod","data"]},"ungrouped":{"target":"10.0.0.4"}},"config":{}}'
    ;;
  'eval --json .#nixbot.deployDependencies --no-update-lock-file --no-write-lock-file') printf '{}\n' ;;
  *) echo "unexpected nix argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    let config = temporary.path().join("hosts.nix");
    fs::write(&config, "{}\n").unwrap();

    for (program, arguments) in [
        (
            env!("CARGO_BIN_EXE_nixbot"),
            vec![
                "--list-groups".to_owned(),
                format!("--config={}", config.display()),
                "--no-override".to_owned(),
            ],
        ),
        (
            env!("CARGO_BIN_EXE_az"),
            vec![
                format!("--nix-program={}", nix.display()),
                "fleet".to_owned(),
                "groups".to_owned(),
                format!("--config={}", config.display()),
                "--no-override".to_owned(),
            ],
        ),
    ] {
        let output = Command::new(program)
            .args(arguments)
            .env("AZ_NIX", &nix)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "Groups:\n  - data\n    - db\n  - prod\n    - app\n    - db\n  - (ungrouped)\n    - ungrouped\n"
        );
    }
}

// The executable loads each layer separately. Stub only Nix evaluation.
fn write_layer(path: &Path, value: serde_json::Value) {
    fs::write(path, format!("{value}\n")).unwrap();
}

fn listing_fixture(root: &Path, inventory: serde_json::Value) {
    fixture_repository(root);
    let nix = root.join("nix");
    executable(
        &nix,
        r#"#!/bin/sh
set -eu
if [ -n "${INPUT_LOG-}" ]; then
  printf '%s|%s' "${AZ_CONFIG_OVERRIDE-<unset>}" "${NIXBOT_CONFIG_OVERRIDE_PATH-<unset>}" > "$INPUT_LOG"
fi
case "$3" in
  --file) IFS= read -r json < "$4"; printf '%s\n' "$json" ;;
  '.#nixbot.deployDependencies') printf '{}\n' ;;
  *) echo "unexpected nix argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    write_layer(&root.join("hosts.nix"), inventory);
}

fn listing(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nixbot"));
    command
        .current_dir(root)
        .env_clear()
        .env("AZ_NIX", root.join("nix"))
        .args(["--list-hosts", "--config=hosts.nix"]);
    command
}

fn listed(command: &mut Command) -> String {
    let result = command.output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(result.stdout.is_empty());
    String::from_utf8(result.stderr).unwrap()
}

#[test]
fn listing_only_borrows_a_marked_checkout_and_ignores_inherited_scratch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let checkout = root.join("borrowed");
    let diag = root.join("diagnostics");
    for path in [&checkout, &diag] {
        fs::create_dir(path).unwrap();
        fs::write(path.join("keep"), "sentinel").unwrap();
    }
    listing_fixture(&checkout, serde_json::json!({"hosts":{"app":{}}}));
    fs::remove_dir(checkout.join(".git")).unwrap();
    fs::write(checkout.join(".git"), "gitdir: fixture\n").unwrap();
    let log = root.join("inputs");
    let mut command = listing(&checkout);
    command
        .env("NIXBOT_REPO_ROOT", root)
        .env("NIXBOT_REPO_WORKTREE_ROOT", &checkout)
        .env("NIXBOT_RUNTIME_WORK_DIR", &checkout)
        .env("NIXBOT_RUNTIME_DIAG_DIR", &diag)
        .env("INPUT_LOG", &log);
    for (marker, source, worktree) in [
        ("0", root, &checkout),
        ("1", checkout.as_path(), &checkout),
        ("1", root, &diag),
    ] {
        let output = command
            .env("NIXBOT_REEXECED_FROM_REPO", marker)
            .env("NIXBOT_REPO_ROOT", source)
            .env("NIXBOT_REPO_WORKTREE_ROOT", worktree)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(
            !log.exists(),
            "invalid handoff reached inventory evaluation"
        );
    }
    command.env("NIXBOT_REPO_WORKTREE_ROOT", &checkout);
    assert!(listed(&mut command).contains("app"));
    fs::write(checkout.join("hosts.nix"), "invalid\n").unwrap();
    assert!(!command.output().unwrap().status.success());
    executable(
        &checkout.join("nix"),
        "#!/bin/sh\nkill -TERM \"$PPID\"\nexit 1\n",
    );
    let cancelled = command.output().unwrap();
    assert_eq!(cancelled.status.code(), Some(143), "{cancelled:?}");
    for path in [&checkout, &diag] {
        assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "sentinel");
    }
}

#[test]
fn listing_rejects_unrepresentable_inventory_fields() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    listing_fixture(root, serde_json::json!({}));
    let mut command = listing(root);
    let mut reject = |raw: &str| {
        fs::write(root.join("hosts.nix"), format!("{raw}\n")).unwrap();
        let output = command.output().unwrap();
        assert!(!output.status.success(), "accepted {raw:?}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("Hosts:"),
            "{output:?}"
        );
    };
    for raw in ["", "{", "[]", "null", r#"{"hosts":{"app":{}}} {}"#] {
        reject(raw);
    }
    for defaults in [
        serde_json::json!({"knownHosts": {}}),
        serde_json::json!({"operatorKey": []}),
        serde_json::json!({"knownHosts": "line\0tail"}),
        serde_json::json!({"": "empty key"}),
        serde_json::json!({"bad\0key": "value"}),
    ] {
        let inventory =
            serde_json::json!({"hosts": {"app": {}}, "config": {"hostDefaults": defaults}});
        reject(&inventory.to_string());
    }
    reject(r#"{"hosts":{"app":{"proxyCommand":"prefix\u0000suffix"}}}"#);
    reject(r#"{"hosts":{"app":{"routes":{"ts":"node\u0000name"}}}}"#);
}

#[test]
fn override_environment_is_honored_and_no_override_wins() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    listing_fixture(
        root,
        serde_json::json!({"hosts": {"app": {"target": "tracked"}}}),
    );
    for (name, target) in [
        ("hosts", "sibling"),
        ("operator", "operator"),
        ("abird", "abird"),
    ] {
        write_layer(
            &root.join(format!("{name}.override.nix")),
            serde_json::json!({"hosts": {"app": {"target": target}}}),
        );
    }
    assert_eq!(listed(&mut listing(root)), "Hosts:\n  - app (sibling)\n");

    // Keep both original inputs intact while resolving the winning path.
    let inputs = root.join("inputs");
    let mut command = listing(root);
    command
        .env("INPUT_LOG", &inputs)
        .env("NIXBOT_CONFIG_OVERRIDE_PATH", "operator.override.nix")
        // Neither setting selects managed execution.
        .env("AZ_CONTROLLER_EXECUTION", "1")
        .env("NIXBOT_REPO_PATH", "mirror");
    for (az, target) in [
        (None, "operator"),
        (Some(""), "operator"),
        (Some("abird.override.nix"), "abird"),
    ] {
        if let Some(value) = az {
            command.env("AZ_CONFIG_OVERRIDE", value);
        }
        assert_eq!(
            listed(&mut command),
            format!("Hosts:\n  - app ({target})\n")
        );
        assert_eq!(
            fs::read_to_string(&inputs).unwrap(),
            format!("{}|operator.override.nix", az.unwrap_or("<unset>"))
        );
    }

    let mut explicit = listing(root);
    explicit
        .env("NIXBOT_CONFIG_OVERRIDE_PATH", root.join("missing.nix"))
        .arg(format!(
            "--config-override={}",
            root.join("operator.override.nix").display()
        ));
    assert_eq!(listed(&mut explicit), "Hosts:\n  - app (operator)\n");

    // Last flag wins, relative to the caller, not the config or managed mirror.
    let caller = root.join("caller");
    fs::create_dir(&caller).unwrap();
    write_layer(
        &caller.join("second.nix"),
        serde_json::json!({"hosts": {"app": {"target": "second"}}}),
    );
    let mut relative = listing(root);
    relative
        .current_dir(&caller)
        .env("AZ_CONFIG_OVERRIDE", "env.nix")
        .args(["--config-override", "first.nix", "--config"])
        .arg(root.join("hosts.nix"))
        .args(["--config-override=second.nix", "--repo-path", "mirror"]);
    assert_eq!(listed(&mut relative), "Hosts:\n  - app (second)\n");

    let mut missing = listing(root);
    missing.env("NIXBOT_CONFIG_OVERRIDE_PATH", root.join("gone.nix"));
    let failed = missing.output().unwrap();
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stderr)
            .contains("NIXBOT_CONFIG_OVERRIDE_PATH does not name a file")
    );
    for command in [&mut command, &mut missing] {
        assert_eq!(
            listed(command.arg("--no-override")),
            "Hosts:\n  - app (tracked)\n"
        );
    }
}

#[test]
fn managed_auxiliary_action_rejects_operator_override_before_dispatch() {
    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args([
            "clean",
            "--dry",
            "--config-override",
            "missing-operator.nix",
        ])
        .env("NIXBOT_EXECUTOR_KIND", "managed")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("direct developer execution"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ci_trigger_rejects_named_override_environment() {
    let temporary = tempfile::tempdir().unwrap();
    for name in ["AZ_CONFIG_OVERRIDE", "NIXBOT_CONFIG_OVERRIDE_PATH"] {
        let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
            .current_dir(temporary.path())
            .env_clear()
            .env("HOME", temporary.path())
            .env("AZ_GIT", temporary.path().join("unexpected-git"))
            .env("AZ_NIX", temporary.path().join("unexpected-nix"))
            .env(name, "operator.nix")
            .args(["deploy", "--ci-trigger", "--no-override"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains(&format!("CI inventory forbids {name}")),
            "{stderr}"
        );
    }
    let explicit = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .current_dir(temporary.path())
        .env_clear()
        .args([
            "deploy",
            "--ci-trigger",
            "--config-override",
            "operator.nix",
        ])
        .output()
        .unwrap();
    assert!(!explicit.status.success());
    assert!(
        String::from_utf8_lossy(&explicit.stderr).contains("forbids --config-override"),
        "{explicit:?}"
    );
    assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 0);
}

#[test]
fn list_groups_validates_route_schema_without_selecting_a_route() {
    let temporary = tempfile::tempdir().unwrap();
    fixture_repository(temporary.path());
    let nix = temporary.path().join("nix");
    executable(
        &nix,
        r#"#!/bin/sh
set -eu
case "$*" in
  'eval --json --file '*'/hosts.nix --apply inventory: if builtins.isFunction inventory then inventory {} else inventory')
    printf '%s
' '{"hosts":{"app":{"target":"10.0.0.2","groups":["prod"],"routes":false}},"config":{}}'
    ;;
  'eval --json .#nixbot.deployDependencies --no-update-lock-file --no-write-lock-file') printf '{}\n' ;;
  *) echo "unexpected nix argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    let config = temporary.path().join("hosts.nix");
    fs::write(&config, "{}\n").unwrap();

    let groups = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args([
            "--list-groups".to_owned(),
            format!("--config={}", config.display()),
            "--no-override".to_owned(),
        ])
        .env("AZ_NIX", &nix)
        .output()
        .unwrap();
    assert!(!groups.status.success());
    assert!(
        String::from_utf8_lossy(&groups.stderr).contains("routes must be an attrset"),
        "{}",
        String::from_utf8_lossy(&groups.stderr)
    );
}

#[test]
fn list_groups_keeps_empty_group_and_ungrouped_markers() {
    let temporary = tempfile::tempdir().unwrap();
    fixture_repository(temporary.path());
    let nix = temporary.path().join("nix");
    executable(
        &nix,
        r#"#!/bin/sh
set -eu
case "$*" in
  'eval --json --file '*'/hosts.nix --apply inventory: if builtins.isFunction inventory then inventory {} else inventory')
    printf '%s\n' '{"hosts":{"ungrouped":{"target":"10.0.0.4"}},"config":{}}'
    ;;
  'eval --json .#nixbot.deployDependencies --no-update-lock-file --no-write-lock-file') printf '{}\n' ;;
  *) echo "unexpected nix argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    let config = temporary.path().join("hosts.nix");
    fs::write(&config, "{}\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args([
            "--list-groups".to_owned(),
            format!("--config={}", config.display()),
            "--no-override".to_owned(),
        ])
        .env("AZ_NIX", &nix)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Groups:\n  - (none)\n  - (ungrouped)\n    - ungrouped\n"
    );
}

#[test]
fn list_hosts_uses_config_defaults_selection_dependencies_and_exclusions() {
    let temporary = tempfile::tempdir().unwrap();
    fixture_repository(temporary.path());
    let nix = temporary.path().join("nix");
    executable(
        &nix,
        r#"#!/bin/sh
set -eu
case "$*" in
  'eval --json --file '*'/hosts.nix --apply inventory: if builtins.isFunction inventory then inventory {} else inventory')
    printf '%s\n' '{"hosts":{"parent":{"target":"10.0.0.1","groups":["prod"]},"app":{"target":"10.0.0.2","groups":["prod"],"parent":"parent"},"other":{"target":"10.0.0.3","groups":["other"]}},"config":{"defaultGroup":"prod","defaultHosts":"app"}}'
    ;;
  'eval --json .#nixbot.deployDependencies --no-update-lock-file --no-write-lock-file') printf '{}\n' ;;
  *) echo "unexpected nix argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    let config = temporary.path().join("hosts.nix");
    fs::write(&config, "{}\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args([
            "--list-hosts".to_owned(),
            format!("--config={}", config.display()),
            "--no-override".to_owned(),
            "--route=default".to_owned(),
        ])
        .env("AZ_NIX", &nix)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Hosts:\n  - parent (10.0.0.1)\n    └─ app (10.0.0.2)\n"
    );
}

#[test]
fn ci_trigger_routes_to_the_controller_without_forwarding_local_context() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    listing_fixture(
        root,
        serde_json::json!({
            "config": {
                "controller": "ci", "transferBroker": "ci", "builders": ["ci"],
                "hostDefaults": {
                    "knownHosts": "10.0.0.20 ssh-ed25519 AAAA\n10.0.0.20 ssh-rsa BBBB\n\n",
                    "operatorUser": "operator"
                },
                "registries": {"nix": {"host": "ci", "url": "http://cache.invalid"}}
            },
            "hosts": {
                "controller": {
                    "resourceId": "ci", "target": "10.0.0.20", "proxyJump": "edge"
                },
                "edge": {
                    "target": "10.0.0.10", "knownHosts": "edge.example ssh-ed25519 fixture",
                    "routes": {"cf": {"target": "edge.example", "proxyCommand": "cloudflared access ssh --hostname %h"}}
                }
            }
        }),
    );
    // The sibling would change the selected controller if CI loaded it.
    write_layer(
        &root.join("hosts.override.nix"),
        serde_json::json!({
            "hosts": {"controller": {"target": "operator.invalid"}}
        }),
    );
    executable(
        &root.join("git"),
        r#"#!/bin/sh
case "$*" in
  'rev-parse --show-toplevel') pwd ;;
  'rev-parse --verify HEAD^{commit}') printf '%s\n' abcdef0123456789 ;;
  *) echo "unexpected git argv: $*" >&2; exit 91 ;;
esac
"#,
    );
    executable(&root.join("ssh"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", root)
        .env("AZ_GIT", root.join("git"))
        .env("AZ_NIX", root.join("nix"))
        .args([
            "deploy",
            "--ci-trigger",
            "--config=hosts.nix",
            "--route=cf",
            "--hosts=controller",
            "--ci-ssh-key=fixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "  routing: cf via 10.0.0.20 through edge + cloudflared (fallback to default; --route)"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("Route scope: caller to controller only; not forwarded"),
        "{stderr}"
    );
    let ssh = String::from_utf8(output.stdout).unwrap();
    assert!(
        ssh.contains("cloudflared access ssh --hostname edge.example"),
        "{ssh}"
    );
    assert!(ssh.contains("operator@edge.example"), "{ssh}");
    assert!(ssh.contains("nixbot@10.0.0.20"), "{ssh}");
    let (_, encoded) = ssh.lines().last().unwrap().split_once(' ').unwrap();
    let remote = az_cli::fleet::repository::decode_argv(encoded).unwrap();
    assert!(
        remote
            .windows(2)
            .any(|pair| pair == ["--hosts", "controller"]),
        "{remote:?}"
    );
    assert!(
        remote.iter().any(|arg| arg == "--no-override"),
        "{remote:?}"
    );
    assert!(
        !remote
            .iter()
            .any(|arg| arg.starts_with("--route") || arg.starts_with("--config")),
        "{remote:?}"
    );
}

#[test]
fn list_hosts_applies_named_route_selection() {
    let temporary = tempfile::tempdir().unwrap();
    listing_fixture(
        temporary.path(),
        serde_json::json!({"hosts": {
            "edge": {
                "target": "10.9.9.9",
                "routes": {
                    "cf": {"target": "edge.example", "proxyCommand": "cloudflared access ssh --hostname %h"},
                    "ts": "edge"
                },
                "groups": ["prod"]
            },
            "guest": {"target": "10.0.0.20", "proxyJump": "edge", "groups": ["prod"]}
        }}),
    );
    let invalid = listing(temporary.path())
        .env("NIXBOT_ROUTE", "sideways")
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("sideways"),
        "{invalid:?}"
    );

    let cf = "Hosts:\n  - edge (edge.example via proxy-command)\n  - guest (10.0.0.20 via edge)\n";
    let list = |args: &[&str]| {
        listed(
            listing(temporary.path())
                .arg("--no-override")
                .env("NIXBOT_ROUTE", "cf")
                .args(args),
        )
    };
    assert_eq!(list(&[]), cf);
    assert_eq!(
        list(&["--route=default"]),
        "Hosts:\n  - edge (10.9.9.9)\n  - guest (10.0.0.20 via edge)\n"
    );
    assert_eq!(list(&["--route", "cf"]), cf);
    // Keep the selected target and its direct jump, not the jump's proxy command.
    assert_eq!(
        list(&["--route=cf", "--host=guest"]),
        "Hosts:\n  - guest (10.0.0.20 via edge)\n"
    );
    assert_eq!(
        list(&["--route=ts"]),
        "Hosts:\n  - edge\n  - guest (10.0.0.20 via edge)\n"
    );
}

#[test]
fn listing_keeps_route_and_overlay_selection_independent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    listing_fixture(
        root,
        serde_json::json!({"hosts": {
            "edge": {
                "target": "internal",
                "routes": {"cf": {"target": "public", "proxyCommand": "proxy"}, "ts": "mesh"}
            }
        }}),
    );
    write_layer(
        &root.join("hosts.override.nix"),
        serde_json::json!({
            "config": {"route": "default"},
            "hosts": {
                "edge": {"routes": {"cf": {"target": "local", "proxyJump": "jump"}}},
                "jump": {}
            }
        }),
    );
    let mut command = listing(root);
    command.arg("--host=edge");
    assert_eq!(listed(&mut command), "Hosts:\n  - edge (internal)\n");
    assert_eq!(
        listed(command.arg("--route=cf")),
        "Hosts:\n  - edge (local via jump)\n"
    );
    command.env("NIXBOT_EXECUTOR_KIND", "managed");
    let denied = command.output().unwrap();
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("direct developer execution"),
        "{denied:?}"
    );
    // Disabling the overlay must not disable automatic or explicit routes.
    let mut plain = listing(root);
    plain.args(["--host=edge", "--no-override"]);
    assert_eq!(
        listed(&mut plain),
        "Hosts:\n  - edge (public via proxy-command)\n"
    );
    plain
        .env("NIXBOT_EXECUTOR_KIND", "managed")
        .arg("--route=ts");
    assert_eq!(listed(&mut plain), "Hosts:\n  - edge (mesh)\n");
}

#[test]
fn managed_listing_requires_a_tracked_identity_only_for_auto() {
    let dir = tempfile::tempdir().unwrap();
    listing_fixture(
        dir.path(),
        serde_json::json!({"hosts": {
            "plain-route-fixture": {"target": "internal"},
            "edge-route-fixture": {"target": "private", "routes": {"cf": "public", "ts": "mesh"}}
        }}),
    );
    let mut command = listing(dir.path());
    command
        .env("NIXBOT_EXECUTOR_KIND", "managed")
        .arg("--host=plain-route-fixture");
    let failed = command.output().unwrap();
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("does not match any tracked host"),
        "{failed:?}"
    );
    assert_eq!(
        listed(command.arg("--route=default")),
        "Hosts:\n  - plain-route-fixture (internal)\n"
    );
    let unused = command.arg("--route=cf").output().unwrap();
    assert!(!unused.status.success());
    assert!(
        String::from_utf8_lossy(&unused.stderr).contains("selected host path"),
        "{unused:?}"
    );

    let alias = az_cli::fleet::system_identity::local_kernel_host_aliases()
        .into_iter()
        .next()
        .unwrap();
    write_layer(
        &dir.path().join("hosts.nix"),
        serde_json::json!({"hosts": {
            "edge": {"resourceId": alias, "target": "private", "routes": {"cf": "public"}}
        }}),
    );
    let mut matched = listing(dir.path());
    assert_eq!(
        listed(matched.env("NIXBOT_EXECUTOR_KIND", "managed")),
        "Hosts:\n  - edge (private)\n"
    );
    assert_eq!(
        listed(matched.env("NIXBOT_EXECUTOR_KIND", "developer")),
        "Hosts:\n  - edge (public)\n"
    );
}

#[test]
fn listing_validates_dormant_routes_before_applying_replacements() {
    let dir = tempfile::tempdir().unwrap();
    listing_fixture(
        dir.path(),
        serde_json::json!({"hosts": {
            "edge": {"routes": {"cf": {"target": "public", "proxyJump": "missing"}}}
        }}),
    );
    write_layer(
        &dir.path().join("hosts.override.nix"),
        serde_json::json!({
            "hosts": {"edge": {"routes": {"cf": "local"}}}
        }),
    );
    let mut command = listing(dir.path());
    command.arg("--route=default");
    let reject = |command: &mut Command, expected: &str| {
        let result = command.output().unwrap();
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
    };
    reject(&mut command, "missing");
    for (cf, expected) in [
        (serde_json::json!({}), "requires non-empty target"),
        (serde_json::json!({"target": "x", "port": 0}), "1 to 65535"),
        (
            serde_json::json!({"target": "x", "proxyJump": "edge", "proxyCommand": "proxy"}),
            "both proxyJump and proxyCommand",
        ),
    ] {
        write_layer(
            &dir.path().join("hosts.nix"),
            serde_json::json!({
                "hosts": {"edge": {"routes": {"cf": cf}}}
            }),
        );
        reject(&mut command, expected);
    }
}

#[test]
fn compatibility_binary_rejects_unknown_actions_without_running_tools() {
    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .arg("destroy-everything")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unknown nixbot action"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn compatibility_binary_hydrates_forced_command_arguments_without_a_shell() {
    let encoded = encode_arguments(&["version"]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .env(
            "SSH_ORIGINAL_COMMAND",
            format!("{ARGUMENT_PREFIX} {encoded}"),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2026.07.23\n");
}

#[test]
fn dependency_actions_check_the_packaged_runtime_path() {
    let temporary = tempfile::tempdir().unwrap();
    for program in REQUIRED_PROGRAMS {
        executable(&temporary.path().join(program), "#!/bin/sh\nexit 0\n");
    }
    for action in ["deps", "check-deps"] {
        let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
            .arg(action)
            .env("PATH", temporary.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let progress = String::from_utf8_lossy(&output.stderr);
        assert!(
            progress.contains("● Check runtime dependencies"),
            "{progress}"
        );
        assert!(
            progress.contains("✓ Check runtime dependencies"),
            "{progress}"
        );
    }

    fs::remove_file(temporary.path().join("tofu")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .arg("check-deps")
        .env("PATH", temporary.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("tofu"));
    assert!(error.contains("✗ Check runtime dependencies"), "{error}");
    assert!(!error.contains("Command stopped"), "{error}");
}

#[test]
fn compatibility_clean_action_is_bounded_to_configured_roots() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = temporary.path().join("runtime");
    let fallback = temporary.path().join("fallback");
    let diagnostic = temporary.path().join("diagnostic");
    let host_local_lock = temporary.path().join("host-local.lock.d");
    fs::create_dir_all(runtime.join("run-current")).unwrap();
    fs::create_dir_all(fallback.join("run-current")).unwrap();
    fs::create_dir_all(diagnostic.join("diag-current")).unwrap();

    let dry = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args(["clean", "all", "--dry"])
        .env("NIXBOT_RUNTIME_WORK_ROOT", &runtime)
        .env("NIXBOT_RUNTIME_FALLBACK_ROOT", &fallback)
        .env("NIXBOT_DIAG_KEEP_ROOT", &diagnostic)
        .env("NIXBOT_HOST_LOCAL_LOCK_PATH", &host_local_lock)
        .output()
        .unwrap();
    assert!(dry.status.success());
    let dry_progress = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry_progress.contains("● Clean runtime state"),
        "{dry_progress}"
    );
    assert!(
        dry_progress.contains("✓ Clean runtime state"),
        "{dry_progress}"
    );
    assert!(runtime.exists() && fallback.exists() && diagnostic.exists());
    assert_eq!(
        String::from_utf8(dry.stdout).unwrap(),
        format!(
            "would remove {}\nwould remove {}\nwould remove {}\n",
            runtime.display(),
            fallback.display(),
            diagnostic.display()
        )
    );

    let applied = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args(["clean", "all"])
        .env("NIXBOT_RUNTIME_WORK_ROOT", &runtime)
        .env("NIXBOT_RUNTIME_FALLBACK_ROOT", &fallback)
        .env("NIXBOT_DIAG_KEEP_ROOT", &diagnostic)
        .env("NIXBOT_HOST_LOCAL_LOCK_PATH", &host_local_lock)
        .output()
        .unwrap();
    assert!(applied.status.success());
    let applied_progress = String::from_utf8_lossy(&applied.stderr);
    assert!(
        applied_progress.contains("✓ Clean runtime state"),
        "{applied_progress}"
    );
    assert!(!runtime.exists() && !fallback.exists() && !diagnostic.exists());
}

#[test]
fn host_local_lock_wait_is_visible_and_interruptible() {
    let temporary = tempfile::tempdir().unwrap();
    let lock = temporary.path().join("host-local-lock");
    fs::create_dir(&lock).unwrap();
    let holder = OpenOptions::new().read(true).open(&lock).unwrap();
    // SAFETY: `holder` is an open descriptor owned by this test.
    assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX) }, 0);

    let spawn_waiter = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_nixbot"))
            .current_dir(temporary.path())
            .args(args)
            .env_remove("NIXBOT_SKIP_GLOBAL_LOCK")
            .env("NIXBOT_STATE_LOCK_TIMEOUT", "1")
            .env("NIXBOT_HOST_LOCAL_LOCK_PATH", &lock)
            .env("NIXBOT_RUNTIME_WORK_ROOT", temporary.path().join("runtime"))
            .env(
                "NIXBOT_RUNTIME_FALLBACK_ROOT",
                temporary.path().join("fallback"),
            )
            .env("NIXBOT_DIAG_KEEP_ROOT", temporary.path().join("diagnostic"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };

    let timed_out = spawn_waiter(&["deploy"]).wait_with_output().unwrap();
    assert!(!timed_out.status.success());
    assert!(String::from_utf8_lossy(&timed_out.stderr).contains("host-local lock busy after 1s"));
    let waiter = spawn_waiter(&["clean", "all", "--dry"]);
    std::thread::sleep(Duration::from_millis(250));
    // SAFETY: `holder` remains open and locked by this test.
    assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_UN) }, 0);
    let output = waiter.wait_with_output().unwrap();
    assert!(output.status.success());
    let progress = String::from_utf8_lossy(&output.stderr);
    assert!(progress.contains("Host-local lock: waiting"), "{progress}");
    assert!(
        progress.contains("Host-local lock: acquired (waited "),
        "{progress}"
    );

    // SAFETY: the same descriptor remains open and can be locked again.
    assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX) }, 0);
    let started = Instant::now();
    // No repository in this cwd: prepare must block before trying to find one.
    let interrupted = spawn_waiter(&["prepare"]);
    std::thread::sleep(Duration::from_millis(250));
    // SAFETY: the child pid is live and belongs to this test.
    assert_eq!(
        unsafe { libc::kill(interrupted.id() as i32, libc::SIGINT) },
        0
    );
    let output = interrupted.wait_with_output().unwrap();
    // SAFETY: `holder` remains open and locked by this test.
    let _ = unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_UN) };
    assert_eq!(output.status.code(), Some(130), "{output:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
    let progress = String::from_utf8_lossy(&output.stderr);
    assert!(progress.contains("Host-local lock: waiting"), "{progress}");
    assert!(progress.contains("Interrupt received"), "{progress}");
}

#[test]
fn local_tofu_wrapper_executes_directly_without_a_shell() {
    let temporary = tempfile::tempdir().unwrap();
    let tofu = temporary.path().join("tofu");
    let argv = temporary.path().join("argv");
    executable(
        &tofu,
        &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", argv.display()),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args(["tofu", "version", "-json"])
        .env("PATH", temporary.path())
        .current_dir(temporary.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let progress = String::from_utf8_lossy(&output.stderr);
    assert!(
        progress.contains("● Run infrastructure command"),
        "{progress}"
    );
    assert!(
        progress.contains("✓ Run infrastructure command"),
        "{progress}"
    );
    assert_eq!(fs::read_to_string(argv).unwrap(), "version\n-json\n");
}

#[test]
fn project_tofu_wrapper_materializes_encrypted_environment_and_redacts_output() {
    let temporary = tempfile::tempdir().unwrap();
    let repository = temporary.path().join("repo");
    let tools = temporary.path().join("tools");
    let home = temporary.path().join("home");
    let project = repository.join("tf/cloudflare-dns");
    let secret_root = repository.join("data/secrets/globals/cloudflare");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&secret_root).unwrap();
    fs::create_dir_all(&tools).unwrap();
    fs::write(repository.join("flake.nix"), "{}\n").unwrap();

    let recipient = age::x25519::Identity::generate();
    let identity = home.join(".ssh/id_ed25519");
    fs::create_dir_all(identity.parent().unwrap()).unwrap();
    fs::write(&identity, recipient.to_string().expose_secret()).unwrap();

    for (name, value) in [
        ("r2-account-id.key.age", "account"),
        ("r2-state-bucket.key.age", "bucket"),
        ("r2-access-key-id.key.age", "access"),
        ("r2-secret-access-key.key.age", "backend-secret-value"),
        ("api-token.key.age", "provider-token-value"),
    ] {
        fs::write(
            secret_root.join(name),
            age::encrypt(&recipient.to_public(), format!("{value}\n").as_bytes()).unwrap(),
        )
        .unwrap();
    }

    let argv = temporary.path().join("tofu-argv");
    executable(
        &tools.join("tofu"),
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" > '{}'\nprintf '%s %s\\n' \"$R2_SECRET_ACCESS_KEY\" \"$CLOUDFLARE_API_TOKEN\"\n",
            argv.display()
        ),
    );

    // `age` is no longer an external program and its overrides are gone. Point
    // both the PATH entry and the removed runtime override at a stub that would
    // record any invocation, proving neither can influence decryption.
    let age_log = temporary.path().join("age-invocation.log");
    executable(
        &tools.join("age"),
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> '{}'\nexit 97\n",
            age_log.display()
        ),
    );

    let output = Command::new(env!("CARGO_BIN_EXE_nixbot"))
        .args(["tofu", "-chdir=tf/cloudflare-dns", "init"])
        .env("PATH", &tools)
        .env("HOME", &home)
        .env_remove("AGE_KEY_FILE")
        .env("AZ_AGE", tools.join("age"))
        .current_dir(&repository)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let visible = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!visible.contains("backend-secret-value"));
    assert!(!visible.contains("provider-token-value"));
    assert!(visible.contains("<redacted>"));
    let arguments = fs::read_to_string(argv).unwrap();
    assert!(arguments.contains("-chdir=tf/cloudflare-dns init"));
    assert!(arguments.contains("-backend-config=bucket=bucket"));
    assert!(
        !age_log.exists(),
        "the removed age override or PATH stub was invoked: {}",
        fs::read_to_string(&age_log).unwrap_or_default()
    );
}
