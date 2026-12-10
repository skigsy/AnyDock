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

const ARTIFACT: &str = "provider/contract.txt";
const DESTINATION: &str = "release/contract.txt";

fn release_fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    environment(temp.path());
    fs::create_dir(temp.path().join("release")).unwrap();
    temp
}

fn release_command(root: &Path, id: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_anydock"));
    command
        .arg("-C")
        .arg(root)
        .args([
            "dependencies",
            "release",
            "--artifact",
            ARTIFACT,
            "--destination",
            DESTINATION,
            "--plan",
            id,
        ])
        .env("ANYDOCK_TEST_DEPENDENCY", "pass");
    command
}

fn release_preview(root: &Path, destination: &str) -> Output {
    call(
        root,
        "plan",
        "fail",
        &["--artifact", ARTIFACT, "--destination", destination],
        false,
    )
}

fn plan_id(preview: &str) -> &str {
    preview
        .lines()
        .find_map(|line| line.strip_prefix("Plan SHA-256: "))
        .unwrap()
}

#[test]
fn interactive_release_rejects_a_pipe_without_starting_checks() {
    let temp = release_fixture();
    let root = temp.path();
    failure(
        call(
            root,
            "release",
            "fail",
            &[
                "--artifact",
                ARTIFACT,
                "--destination",
                DESTINATION,
                "--confirm",
            ],
            false,
        ),
        "requires a human terminal confirmation",
    );
    assert!(!root.join("direct consumer/checked").exists());
    assert!(!root.join(".anydock/dependency-releases").exists());
    assert!(!root.join(DESTINATION).exists());
}

fn release_journal(root: &Path, id: &str) -> Value {
    let path = root.join(format!(".anydock/dependency-releases/{id}.json"));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn release_preview_names_exact_bytes_and_consumers_without_side_effects() {
    let empty = tempfile::tempdir().unwrap();
    failure(release_preview(empty.path(), DESTINATION), "disabled here");
    assert!(!empty.path().join(".anydock").exists());

    let temp = release_fixture();
    let root = temp.path();
    let preview = success(release_preview(root, DESTINATION));
    let sha = format!("{:x}", Sha256::digest(b"supported\n"));
    assert!(preview.contains(&format!("Artifact SHA-256: {sha}")));
    assert!(preview.contains("direct: Project Direct (direct) depends on api"));
    assert!(preview.contains("downstream: Project Later (later) depends on adapter"));
    assert!(preview.contains("Check later against adapter"));
    assert!(preview.contains("Destination ") && preview.contains("contract.txt"));
    assert_eq!(preview, success(release_preview(root, DESTINATION)));
    for path in [
        ".anydock/dependency-preflight.lock",
        ".anydock/dependency-releases",
        "direct consumer/checked",
        "downstream/checked",
        DESTINATION,
    ] {
        assert!(
            !root.join(path).exists(),
            "unexpected side effect at {path}"
        );
    }
}

#[test]
fn release_checks_reject_stale_plans_failures_and_input_changes() {
    let temp = release_fixture();
    let root = temp.path();
    let preview = success(release_preview(root, DESTINATION));
    let id = plan_id(&preview);
    write(root, ARTIFACT, "different before checks\n");
    failure(
        release_command(root, id).output().unwrap(),
        "preview it again",
    );
    assert!(!root.join("direct consumer/checked").exists());
    write(root, ARTIFACT, "supported\n");
    failure(
        release_command(root, id)
            .env("ANYDOCK_TEST_DEPENDENCY", "fail")
            .output()
            .unwrap(),
        "incompatible",
    );
    failure(
        release_command(root, id)
            .env("ANYDOCK_TEST_DEPENDENCY", "change")
            .output()
            .unwrap(),
        "changed during preflight",
    );
    assert!(!root.join(DESTINATION).exists());
    assert!(!root.join(".anydock/dependency-releases").exists());
}

#[test]
fn release_preview_contains_paths_and_requires_every_artifact_enrollment() {
    let temp = release_fixture();
    let root = temp.path();
    let elsewhere = tempfile::tempdir().unwrap();
    create_alias(&root.join("redirect"), elsewhere.path());
    for dest in [
        "../outside.txt",
        ".anydock/overwrite.json",
        "redirect/escape.txt",
    ] {
        assert!(
            !release_preview(root, dest).status.success(),
            "accepted {dest}"
        );
    }
    assert!(!elsewhere.path().join("escape.txt").exists());
    let mut policy = environment(root);
    policy["surfaces"]["also-api"] = policy["surfaces"]["api"].clone();
    write(root, POLICY, serde_json::to_vec(&policy).unwrap());
    failure(
        call(
            root,
            "plan",
            "pass",
            &[
                "--surface",
                "api",
                "--artifact",
                ARTIFACT,
                "--destination",
                DESTINATION,
            ],
            false,
        ),
        "also-api: no consumer check",
    );
    assert!(!root.join("direct consumer/checked").exists());
    remove_alias(&root.join("redirect"));
}

#[test]
fn release_refuses_an_occupied_destination_even_with_the_same_bytes() {
    let temp = release_fixture();
    let root = temp.path();
    let preview = success(release_preview(root, DESTINATION));
    write(root, DESTINATION, "supported\n");
    failure(
        release_command(root, plan_id(&preview)).output().unwrap(),
        "already exists",
    );
    assert!(!root.join("direct consumer/checked").exists());
    assert!(!root.join(".anydock/dependency-releases").exists());
}

#[test]
fn concurrent_local_releases_result_in_one_publication() {
    let temp = release_fixture();
    let root = temp.path();
    let preview = success(release_preview(root, DESTINATION));
    let id = plan_id(&preview);
    let spawn = || {
        release_command(root, id)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn();
    let b = spawn();
    let mut output = Vec::new();
    for result in [a.wait_with_output().unwrap(), b.wait_with_output().unwrap()] {
        if result.status.success() {
            output.push(success(result));
        } else {
            assert!(!String::from_utf8_lossy(&result.stdout).contains("Checking "));
            failure(result, "dependency preflight is busy");
        }
    }
    let retry = success(release_command(root, id).output().unwrap());
    assert!(retry.contains("Already published ") && !retry.contains("Checking "));
    assert_eq!(
        output
            .iter()
            .filter(|text| text.lines().any(|line| line.starts_with("Published ")))
            .count(),
        1
    );
    assert_eq!(
        output
            .iter()
            .map(|text| text.matches("Checking ").count())
            .sum::<usize>(),
        2
    );
    assert_eq!(fs::read(root.join(DESTINATION)).unwrap(), b"supported\n");
    let journal = release_journal(root, id);
    assert_eq!(journal["phase"], "published");
    assert_eq!(journal["checks"].as_array().unwrap().len(), 2);
}

#[test]
#[cfg(debug_assertions)]
fn release_recovers_after_commit_without_republishing_or_rechecking() {
    let temp = release_fixture();
    let root = temp.path();
    let preview = success(release_preview(root, DESTINATION));
    let id = plan_id(&preview);
    let interrupted = release_command(root, id)
        .env("ANYDOCK_TEST_STOP", "after-local-publish")
        .output()
        .unwrap();
    assert_eq!(interrupted.status.code(), Some(71), "{interrupted:?}");
    assert_eq!(release_journal(root, id)["phase"], "publishing");
    let dest = root.join(DESTINATION);
    let before = fs::metadata(&dest).unwrap().modified().unwrap() - Duration::from_secs(60);
    fs::OpenOptions::new()
        .write(true)
        .open(&dest)
        .unwrap()
        .set_modified(before)
        .unwrap();
    fs::remove_file(root.join(ARTIFACT)).unwrap();
    fs::remove_file(root.join(POLICY)).unwrap();
    for marker in ["direct consumer/checked", "downstream/checked"] {
        fs::remove_file(root.join(marker)).unwrap();
    }
    let retry = success(
        release_command(root, id)
            .env("ANYDOCK_TEST_DEPENDENCY", "fail")
            .output()
            .unwrap(),
    );
    assert!(retry.contains("Recovered publication "));
    assert!(!retry.contains("Checking "));
    assert_eq!(fs::read(&dest).unwrap(), b"supported\n");
    assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), before);
    assert_eq!(release_journal(root, id)["phase"], "published");
    let again = success(call(root, "recover", "fail", &[id], false));
    assert!(again.contains("Already published "));
    println!(
        "plan {id}: exit 71 after commit, publishing -> published, same bytes and timestamp, zero check reruns"
    );
}

#[test]
#[cfg(debug_assertions)]
fn release_can_resume_a_prepared_intent_only_with_current_inputs() {
    for changed in [false, true] {
        let temp = release_fixture();
        let root = temp.path();
        let preview = success(release_preview(root, DESTINATION));
        let id = plan_id(&preview);
        let stopped = release_command(root, id)
            .env("ANYDOCK_TEST_STOP", "after-local-release-prepared")
            .output()
            .unwrap();
        assert_eq!(stopped.status.code(), Some(71), "{stopped:?}");
        assert_eq!(release_journal(root, id)["phase"], "prepared");
        assert!(!root.join(DESTINATION).exists());
        if changed {
            write(
                root,
                "direct consumer/contract.txt",
                "changed after checks\n",
            );
        }
        let output = call(root, "recover", "fail", &[id], false);
        if changed {
            failure(output, "checked release inputs changed");
            assert!(!root.join(DESTINATION).exists());
        } else {
            let recovered = success(output);
            assert!(recovered.contains("Published "));
            assert!(!recovered.contains("Checking "));
            assert_eq!(release_journal(root, id)["phase"], "published");
            assert_eq!(fs::read(root.join(DESTINATION)).unwrap(), b"supported\n");
        }
    }
}

#[test]
#[cfg(debug_assertions)]
fn release_leaves_missing_and_replaced_destinations_for_inspection() {
    for replacement in [None, Some("different file\n")] {
        let temp = release_fixture();
        let root = temp.path();
        let preview = success(release_preview(root, DESTINATION));
        let id = plan_id(&preview);
        let stopped = release_command(root, id)
            .env("ANYDOCK_TEST_STOP", "after-local-publish")
            .output()
            .unwrap();
        assert_eq!(stopped.status.code(), Some(71), "{stopped:?}");
        fs::remove_file(root.join(DESTINATION)).unwrap();
        if let Some(contents) = replacement {
            write(root, DESTINATION, contents);
        }
        failure(
            call(root, "recover", "pass", &[id], false),
            "needs inspection",
        );
        failure(
            release_command(root, id).output().unwrap(),
            "needs inspection",
        );
        assert_eq!(release_journal(root, id)["phase"], "publishing");
        assert_eq!(
            fs::read_to_string(root.join(DESTINATION)).ok().as_deref(),
            replacement
        );
    }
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

#[test]
fn check_receipt_directory_writes_outside_catalog_and_rejects_invalid_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    environment(root);

    let external = tempfile::tempdir().unwrap();
    let canonical = external.path().canonicalize().unwrap();
    let canonical_str = canonical.to_string_lossy();
    let canonical_arg = canonical_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical_str)
        .to_owned();

    let missing = canonical.join("missing");
    let missing_str = missing.to_string_lossy();
    let missing_arg = missing_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&missing_str)
        .to_owned();

    let file_path = canonical.join("not-a-dir.txt");
    fs::write(&file_path, "file\n").unwrap();
    let file_str = file_path.to_string_lossy();
    let file_arg = file_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&file_str)
        .to_owned();

    let alias_parent = tempfile::tempdir().unwrap();
    let alias_base = alias_parent.path().canonicalize().unwrap();
    let alias = alias_base.join("receipt-alias");
    create_alias(&alias, &canonical);
    let alias_str = alias.to_string_lossy();
    let alias_arg = alias_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&alias_str)
        .to_owned();

    for (bad_dir, expected_error) in [
        (
            "relative-receipts",
            "receipt directory must be an absolute path",
        ),
        (&missing_arg, "resolve receipt directory"),
        (&file_arg, "receipt destination must be a directory"),
        (
            &alias_arg,
            "receipt directory redirects or uses a different spelling",
        ),
    ] {
        failure(
            call(
                root,
                "check",
                "pass",
                &["--surface", "api", "--receipt-directory", bad_dir],
                true,
            ),
            expected_error,
        );
        assert!(!root.join("published").exists());
    }
    remove_alias(&alias);

    let output = success(call(
        root,
        "check",
        "pass",
        &["--surface", "api", "--receipt-directory", &canonical_arg],
        true,
    ));
    assert!(output.contains("Starting the release command"));
    assert!(root.join("published").is_file());
    assert!(!root.join(".anydock/dependency-preflights").exists());
    let receipts: Vec<_> = fs::read_dir(&canonical)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    assert_eq!(receipts.len(), 1);
    let saved: Value = serde_json::from_slice(&fs::read(&receipts[0]).unwrap()).unwrap();
    assert_eq!(saved["outcome"], "release command exited successfully");
}
