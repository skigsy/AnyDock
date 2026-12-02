use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const POLICY: &str = ".anydock/dependencies.json";

fn write(root: &Path, path: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn worker() -> Vec<String> {
    vec![
        std::env::current_exe().unwrap().to_str().unwrap().into(),
        "--exact".into(),
        "dependency_preflight_worker".into(),
        "--nocapture".into(),
    ]
}

#[test]
fn dependency_preflight_worker() {
    let Ok(mode) = std::env::var("ANYDOCK_TEST_DEPENDENCY") else {
        return;
    };
    let cwd = std::env::current_dir().unwrap();
    if let Ok(interface) = std::env::var("ANYDOCK_INTERFACE") {
        let provider = std::env::var_os("ANYDOCK_PROVIDER_ROOT").unwrap();
        let file = Path::new(&provider).join("contract.txt");
        assert_eq!(fs::read_to_string(&file).unwrap(), "supported\n");
        fs::write(cwd.join("checked"), &interface).unwrap();
        assert_ne!(mode, "fail", "consumer rejected this revision");
        if mode == "change" {
            fs::write(file, "changed during the check\n").unwrap();
        }
    } else {
        fs::write(cwd.join("published"), "release command ran\n").unwrap();
    }
}

fn environment(root: &Path) -> Value {
    for project in ["provider", "direct consumer", "downstream"] {
        write(root, &format!("{project}/contract.txt"), "supported\n");
    }
    write(root, "registry.json", serde_json::to_vec(&json!({
        "components": [{"id":"provider","label":"Project Provider"},{"id":"direct","label":"Project Direct"},{"id":"later","label":"Project Later"}],
        "connections": [{"id":"first","from":"direct","to":"provider"},{"id":"second","from":"later","to":"direct"}]
    })).unwrap());
    let config = json!({
        "version":1,
        "inventory":"registry.json",
        "projects":{"provider":"provider","direct":"direct consumer","later":"downstream"},
        "surfaces":{
            "api":{"provider":"provider","files":["contract.txt"]},
            "adapter":{"provider":"direct","files":["contract.txt"]}
        },
        "checks":[
            {"surface":"api","consumer":"direct","relationship":"first","command":worker(),"files":["contract.txt"]},
            {"surface":"adapter","consumer":"later","relationship":"second","command":worker()}
        ]
    });
    write(root, POLICY, serde_json::to_vec(&config).unwrap());
    config
}

fn call(root: &Path, action: &str, mode: &str, selector: &[&str], publish: bool) -> Output {
    let mut anydock = Command::new(env!("CARGO_BIN_EXE_anydock"));
    anydock
        .arg("-C")
        .arg(root)
        .args(["dependencies", action])
        .args(selector)
        .env("ANYDOCK_TEST_DEPENDENCY", mode);
    if publish {
        anydock.arg("--").args(worker());
    }
    anydock.output().unwrap()
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn failure(output: Output, expected: &str) {
    assert!(!output.status.success());
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        errors.contains(expected),
        "expected {expected:?} in {errors}"
    );
}

#[test]
fn preview_is_opt_in_and_identifies_direct_and_transitive_checks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    failure(
        call(root, "impact", "pass", &["--surface", "api"], false),
        "disabled here",
    );
    assert!(!root.join(".anydock").exists());
    let config = environment(root);
    let impact = success(call(
        root,
        "impact",
        "fail",
        &["--changed", "provider/contract.txt"],
        false,
    ));
    assert!(impact.contains("direct: Project Direct depends on api"));
    assert!(impact.contains("downstream: Project Later depends on adapter"));
    assert!(!root.join("direct consumer/checked").exists());
    assert!(!root.join(".anydock/dependency-preflights").exists());
    failure(
        call(
            root,
            "impact",
            "pass",
            &["--changed", "registry.json"],
            false,
        ),
        "no declared interface",
    );
    let mut incorrect = config;
    incorrect["checks"][0]["relationship"] = json!("second");
    write(root, POLICY, serde_json::to_vec(&incorrect).unwrap());
    failure(
        call(root, "check", "pass", &["--surface", "api"], true),
        "inventory relationship second must connect direct to provider",
    );
    assert!(!root.join("published").exists());
}

#[test]
fn gate_runs_both_checks_and_only_releases_after_a_current_pass() {
    for (mode, reason) in [
        ("fail", "incompatible"),
        ("change", "changed during preflight"),
        ("missing", "missing or redirected"),
        ("pass", ""),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        environment(root);
        if mode == "missing" {
            fs::remove_file(root.join("provider/contract.txt")).unwrap();
        }
        let result = call(root, "check", mode, &["--surface", "api"], true);
        if reason.is_empty() {
            assert!(success(result).contains("Starting the release command"));
            assert!(root.join("published").is_file());
        } else {
            failure(result, reason);
            assert!(!root.join("published").exists());
        }
        if matches!(mode, "pass" | "fail") {
            assert!(root.join("direct consumer/checked").is_file());
            assert!(root.join("downstream/checked").is_file());
        }
        let mut receipts = fs::read_dir(root.join(".anydock/dependency-preflights")).unwrap();
        let receipt: Value =
            serde_json::from_slice(&fs::read(receipts.next().unwrap().unwrap().path()).unwrap())
                .unwrap();
        assert!(receipts.next().is_none());
        let outcome = receipt["outcome"].as_str().unwrap();
        assert!(if reason.is_empty() {
            outcome == "release succeeded"
        } else {
            outcome.starts_with("blocked:")
        });
    }
}
