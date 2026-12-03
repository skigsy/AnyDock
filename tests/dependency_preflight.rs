use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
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
    if mode == "alias" && std::env::var("ANYDOCK_INTERFACE").as_deref() == Ok("api") {
        let invoked = std::env::args_os().next().unwrap();
        assert!(Path::new(&invoked).ends_with("checker-alias"));
    }
    if mode == "background-child" {
        fs::write(cwd.join("child-started"), "").unwrap();
        thread::sleep(Duration::from_millis(1500));
        fs::write(cwd.join("child-survived"), "").unwrap();
        return;
    }
    if let Ok(interface) = std::env::var("ANYDOCK_INTERFACE") {
        let provider = std::env::var_os("ANYDOCK_PROVIDER_ROOT").unwrap();
        let file = Path::new(&provider).join("contract.txt");
        assert_eq!(fs::read_to_string(&file).unwrap(), "supported\n");
        fs::write(cwd.join("checked"), &interface).unwrap();
        assert_ne!(mode, "fail", "consumer rejected this revision");
        if mode == "change" {
            fs::write(file, "changed during the check\n").unwrap();
        }
        if interface == "api" && matches!(mode.as_str(), "timeout" | "background") {
            let args = worker();
            let mut child = Command::new(&args[0])
                .args(&args[1..])
                .env("ANYDOCK_TEST_DEPENDENCY", "background-child")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            for _ in 0..100 {
                if cwd.join("child-started").exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(cwd.join("child-started").exists());
            let reaper = thread::spawn(move || child.wait());
            if mode == "timeout" {
                reaper.join().unwrap().unwrap();
            }
        }
        if mode == "root-drift" && interface == "api" {
            let catalog = Path::new(&std::env::var_os("ANYDOCK_CATALOG_ROOT").unwrap()).to_owned();
            let alias = catalog.join("provider-alias");
            remove_alias(&alias);
            create_alias(&alias, &catalog.join("provider-alt"));
        }
    } else {
        let receipt = std::env::var_os("ANYDOCK_PREFLIGHT_RECEIPT").unwrap();
        let receipt: Value = serde_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
        assert_eq!(receipt["outcome"], "checks passed; release result pending");
        assert!(receipt["files"].as_object().unwrap().len() >= 5);
        fs::write(cwd.join("published"), "release command ran\n").unwrap();
        if mode == "publish-drift" {
            write(
                &cwd,
                "provider/contract.txt",
                "changed after publisher start\n",
            );
        }
    }
}

#[cfg(windows)]
fn create_alias(alias: &Path, target: &Path) {
    let output = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(alias)
        .arg(target)
        .output()
        .unwrap();
    success(output);
}

#[cfg(unix)]
fn create_alias(alias: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, alias).unwrap();
}

fn remove_alias(alias: &Path) {
    #[cfg(windows)]
    fs::remove_dir(alias).unwrap();
    #[cfg(unix)]
    fs::remove_file(alias).unwrap();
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

fn receipt(root: &Path) -> Value {
    let mut receipts = fs::read_dir(root.join(".anydock/dependency-preflights")).unwrap();
    let value =
        serde_json::from_slice(&fs::read(receipts.next().unwrap().unwrap().path()).unwrap())
            .unwrap();
    assert!(receipts.next().is_none());
    value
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
        let receipt = receipt(root);
        let outcome = receipt["outcome"].as_str().unwrap();
        assert!(if reason.is_empty() {
            outcome == "release command exited successfully"
        } else {
            outcome.starts_with("blocked:")
        });
    }
}

#[test]
fn changed_selection_fails_closed_on_invalid_declarations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = environment(root);
    config["surfaces"]["other"] =
        json!({"provider":"provider","files":["../provider/contract.txt"]});
    write(root, POLICY, serde_json::to_vec(&config).unwrap());
    failure(
        call(
            root,
            "check",
            "pass",
            &["--changed", "provider/contract.txt"],
            true,
        ),
        "interface other",
    );
    assert!(!root.join("published").exists());
}

#[test]
fn checks_use_and_record_a_pinned_catalog_executable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = environment(root);
    let program = root.join("checker.exe");
    fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let digest = format!("{:x}", Sha256::digest(fs::read(&program).unwrap()));
    let mut command = worker();
    command[0] = "@catalog/checker.exe".into();
    config["checks"][0]["command"] = json!(command);
    config["checks"][0]["command_sha256"] = json!("0".repeat(64));
    write(root, POLICY, serde_json::to_vec(&config).unwrap());
    failure(
        call(root, "check", "pass", &["--surface", "api"], true),
        "checker SHA-256 mismatch",
    );
    assert!(!root.join("published").exists());
    assert!(!root.join("direct consumer/checked").exists());
    let receipts = root.join(".anydock/dependency-preflights");
    fs::remove_file(
        fs::read_dir(receipts)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
    )
    .unwrap();
    config["checks"][0]["command_sha256"] = json!(digest);
    write(root, POLICY, serde_json::to_vec(&config).unwrap());
    success(call(root, "check", "pass", &["--surface", "api"], true));
    assert_eq!(
        receipt(root)["files"][program.canonicalize().unwrap().to_str().unwrap()],
        digest
    );
}

#[test]
fn check_descendants_end_on_success_and_timeout() {
    for mode in ["background", "timeout"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut config = environment(root);
        config["checks"][0]["timeout_seconds"] = json!(1);
        write(root, POLICY, serde_json::to_vec(&config).unwrap());
        let outcome = call(root, "check", mode, &["--surface", "api"], false);
        if mode == "timeout" {
            failure(outcome, "check timed out after 1 seconds");
        } else {
            success(outcome);
        }
        assert!(root.join("direct consumer/child-started").is_file());
        thread::sleep(Duration::from_millis(1600));
        assert!(!root.join("direct consumer/child-survived").exists());
    }
}

#[test]
fn publisher_gets_checked_receipt_and_later_drift_requires_inspection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    environment(root);
    failure(
        call(root, "check", "publish-drift", &["--surface", "api"], true),
        "inspect its result before retrying",
    );
    assert!(root.join("published").is_file());
    assert!(
        receipt(root)["outcome"]
            .as_str()
            .unwrap()
            .starts_with("release needs inspection:")
    );
}

#[test]
fn a_provider_alias_cannot_retarget_while_its_checks_run() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = environment(root);
    write(root, "provider-alt/contract.txt", "supported\n");
    create_alias(&root.join("provider-alias"), &root.join("provider"));
    config["projects"]["provider"] = json!("provider-alias");
    write(root, POLICY, serde_json::to_vec(&config).unwrap());
    failure(
        call(root, "check", "root-drift", &["--surface", "api"], true),
        "path now resolves elsewhere",
    );
    assert!(!root.join("published").exists());
    remove_alias(&root.join("provider-alias"));
}

#[cfg(unix)]
#[test]
fn checker_symlink_keeps_its_invocation_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = environment(root);
    let alias = root.join("direct consumer/checker-alias");
    create_alias(&alias, &std::env::current_exe().unwrap());
    let mut command = worker();
    command[0] = "./checker-alias".into();
    config["checks"][0]["command"] = json!(command);
    write(root, POLICY, serde_json::to_vec(&config).unwrap());
    success(call(root, "check", "alias", &["--surface", "api"], false));
}

#[test]
fn relative_publisher_resolves_in_the_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    environment(root);
    fs::copy(std::env::current_exe().unwrap(), root.join("publisher.exe")).unwrap();
    success(
        Command::new(env!("CARGO_BIN_EXE_anydock"))
            .current_dir(root.join("direct consumer"))
            .arg("-C")
            .arg(root)
            .args([
                "dependencies",
                "check",
                "--surface",
                "api",
                "--",
                "./publisher.exe",
            ])
            .args(&worker()[1..])
            .env("ANYDOCK_TEST_DEPENDENCY", "pass")
            .output()
            .unwrap(),
    );
    assert!(root.join("published").is_file());
}
