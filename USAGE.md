# AnyDock CLI and workspace guide

[Start here](README.md) for one-prompt setup.

## Install in a new workspace

Open the extracted AnyDock folder for a blank workspace. To set up an existing project, ask your agent to run the verified executable with `-C <project> setup`. Setup adds the workflow to the project's `AGENTS.md` and preserves the existing text and adapters. Start a fresh session in that project when you want another agent to pick up the work.

To check a workspace with a newer binary, run `anydock -C <workspace-root> upgrade --check`. Pass the folder containing `anydock.version` itself. For a side workspace, pass `.anydock-work` explicitly. The command reports the checked root and binary version. Use `check --exact-root` for the same root validation. Ordinary `check` can discover a workspace from a child folder.

For an earlier layout with a different `.version` marker, use `upgrade --check --from-marker <filename>` while the workspace is stopped. Use the same command without `--check` to publish the upgrade in place and preserve a verified sibling backup. Open that backup with the prior executable if you need to resume from the pre-upgrade state.

## Update AnyDock on one machine

Use the same local executable for all your projects. Download the release archive for your platform and its `SHA256SUMS.txt` and `MANIFEST.json`. Verify the archive checksum and extract it outside your workspaces. A push to the source repository leaves installed copies as they are.

On the first installation, run the command below with the verified release executable, adding `--workspace <exact-root>` for each existing workspace you want checked. A new installation can start with an empty list. On later updates, omit `--workspace` to reuse the saved list, or supply the complete new list when projects move.

```text
<extracted-bin-anydock> installation switch --source <extracted-bin-anydock> --manifest <MANIFEST.json> --workspace <exact-root>
```

If you already verified an executable separately, you can provide its SHA-256 with `--sha256` in place of the manifest. The installer verifies the executable, preflights the workspace roots and switches the selected binary only after those checks pass. It keeps the previous binary. It leaves your workspace files, runs and approvals in place.

Use the launcher path printed by `anydock installation status` in your PATH or harness settings. On Windows this is normally `%LOCALAPPDATA%\Programs\AnyDock\anydock.exe`. On Linux and macOS it is under `$XDG_DATA_HOME/anydock`, or `~/.local/share/anydock`. Use the stable path once, including for a local MCP configuration. The installation commands also accept `--root <install-directory>` for a separate user installation.

New AnyDock invocations use the selected release. A running MCP session keeps the process it started with until it reconnects.

Run `anydock installation rollback` from the launcher to restore the previous selection. It checks the saved workspace roots again. The launcher stays available for rollback if the selected executable is missing or damaged. A release that changes the workspace data format requires a separate migration with a verified backup.

Routine switches leave the launcher executable in place. If a release calls for a launcher refresh, run the verified extracted executable directly with `--refresh-launcher` on the switch command above. The launcher keeps the same path. On Windows, close other processes using the launcher and rerun the same command if a file sharing error interrupts the refresh.

## Cross-project dependency preflight

Use AnyDock 0.2.4 or later for the dependency preflight controls below. Build the CLI from source if you have an earlier release installed.

Create `.anydock/dependencies.json` in a local catalog directory to opt in. The catalog can be outside the projects it describes and needs no workspace marker. Keep the policy and receipts private. Each check is a command you trust to run in the consumer project directory.

```json
{
  "version": 1,
  "projects": {"provider": "../provider", "consumer": "../consumer"},
  "surfaces": {"contract": {"provider": "provider", "files": ["contract.json"]}},
  "checks": [{
    "surface": "contract",
    "consumer": "consumer",
    "command": ["python", "check_contract.py"],
    "files": ["check_contract.py"],
    "timeout_seconds": 60
  }]
}
```

```text
anydock -C <catalog> dependencies impact --surface contract
anydock -C <catalog> dependencies check --surface contract
anydock -C <catalog> dependencies check --surface contract -- <release-command> <arguments>
```

Use `--changed <file>` to select a surface by an exact declared file. Pass an absolute path or a path relative to the catalog. Repeat `--surface` or `--changed` for a change touching multiple interfaces. Impact shows direct consumers and follows the declared interfaces of affected consumers to identify further checks.

The provider's `files` are relative to its project root. Include the exact built artifact if that is what you deploy. Each check receives `ANYDOCK_INTERFACE`, `ANYDOCK_PROVIDER_ROOT`, and `ANYDOCK_CATALOG_ROOT`. Include the check script and its declared inputs under the check's `files`, relative to the consumer root.

AnyDock resolves check executables before it runs them and records their SHA-256 hashes. Use `@catalog/<relative-path>` to resolve a checker under the catalog. Set `command_sha256` to require a known executable revision. Checks run in the consumer directory. The default timeout is 120 seconds. AnyDock ends the check's process group on Unix or job on Windows when it finishes or times out. Check commands still run with your account's permissions.

`inventory` can point to an existing local JSON inventory relative to the catalog. If a check names a `relationship` ID, the inventory must contain that connection with `from` equal to the consumer and `to` equal to the provider. Inventory edges without a configured check remain descriptive.

The publisher starts after all affected checks pass and AnyDock confirms that the checked bytes and resolved paths are current. It receives the receipt in `ANYDOCK_PREFLIGHT_RECEIPT`. Have the publisher verify the artifact against the receipt and stage those same bytes before it makes changes. Existing human release authorization applies.

Receipts under `.anydock/dependency-preflights/` show the checked paths, hashes, consumer outcomes, and observed publisher result. Pass `--receipt-directory <directory>` with an existing, canonical absolute path to write a check receipt outside the catalog instead. A pending result or a change detected after the publisher started requires inspection before retry. The impact command only reads.

### Preview and recover a local file release

Use AnyDock 0.3.0 or later for this release flow. Declare the built file in the provider surface and create a local destination directory under the catalog. The destination file must be new.

```text
anydock -C <catalog> dependencies release --artifact <built-file> --destination release/package.zip --confirm
```

In an interactive terminal, `--confirm` shows the exact plan and waits for your approval. After you confirm, AnyDock checks that the displayed inputs are still current before starting any checker. An interruption can be reconciled with the plan SHA-256 shown in the terminal.

For a separate preview and approval, use the plan SHA-256 explicitly.

```text
anydock -C <catalog> dependencies plan --artifact <built-file> --destination release/package.zip
anydock -C <catalog> dependencies release --artifact <built-file> --destination release/package.zip --plan <SHA256>
anydock -C <catalog> dependencies recover <SHA256>
```

`plan` shows the resolved artifact path and its SHA-256, the exact destination, and the direct and downstream consumers with their checker paths. It runs no checks and writes nothing. AnyDock selects every declared interface for the artifact. Add `--surface` or `--changed` if the release affects additional interfaces.

Once the release is authorized, pass the printed plan SHA-256 to `release`. It verifies the same plan before any checks, runs the configured checks, and publishes the exact file only after they pass. A changed plan needs a new preview. The destination must be catalog-relative and on the same filesystem as the catalog's `.anydock` directory.

The journal under `.anydock/dependency-releases/` records the plan and check results. Rerun the same release command or use `recover` with its plan SHA-256. A prepared release can proceed while the checked inputs still match. If publication may already have happened, AnyDock verifies the destination bytes and records success without publishing again. A missing or different file at that point requires inspection. This recovery applies to AnyDock's local file publisher. A publisher run through `dependencies check -- <release-command>` keeps its own recovery procedure.

## Skills and agent roles

Keep the authored definitions with your files. AnyDock setup adds discovery instructions to `AGENTS.md`. An agent that reads those instructions and can access the files can use the definitions directly.

| Scope | Skill package | Agent role |
| --- | --- | --- |
| Project | `.agents/skills/<name>/SKILL.md` | `.agents/agents/<name>.md` |
| Shared library | `Skills/<name>/SKILL.md` | `Agents/<name>.md` |

The projects folder is the default shared library root. If that folder is named `Projects` and has an existing `Skills` or `Agents` directory beside it, the shared library root is their common parent. This location is written relative to the projects folder in its `AGENTS.md`. Run setup again when you update an older onboarding installation or change the folder layout. You can add or edit a definition in the library without running setup again.

Follow the [Agent Skills format](https://agentskills.io/specification) for skills. Keep references and scripts in the package and use relative paths within it. For an agent role, put its `name` and `description` in YAML frontmatter and write its scope, work instructions, and expected result in Markdown. Use project rules to record enablement or opt-in requirements that should apply across harnesses. Setup leaves existing native discovery and configuration in place.

The Markdown role works in the current session or in an authorized delegate. Your harness supplies the model, subagent execution, tool access, hooks, and account connections. For tasks that depend on those capabilities, describe the prerequisites in the definition. An agent can read the relevant descriptions and load the matching files without loading the full library into every session.

## Managed runs

The source workspace works immediately through `AGENTS.md`. Its agent-only mode keeps a Markdown progress record. The Rust executable adds file validation, input version tracking, archived revisions, and enforced review gates for managed runs. The agent tells you which mode it is using.

The brief defines the task and authorization. Add free-form working notes in `runs/<run>/notes.md` to keep them available at handoff without changing the review basis. Declare any notes that a stage must consume under `inputs/` instead.

The Windows executable package includes `bin\anydock.exe`. The Linux x64 and macOS ARM64 packages include `bin/anydock`. For a source download, from this folder with Rust 1.89 or later and your platform's linker installed, run `cargo build --locked --release`. On Windows, the executable is `target\release\anydock.exe`. Elsewhere it is `target/release/anydock`. Run it from the workspace root, or put it on your PATH. `cargo run --locked -- <command>` also works from the root.

- `anydock check` validates the workspace and its definitions. A blank checkout passes.
- `anydock status` lists local runs without writing state. Add a run name for its next action, and `--diff` to preview unrecorded edits. Use `review <run>` to record and present the current revision, or `status <run> --reconcile` to record edits explicitly.
- `anydock setup` is the one-time project onboarding command. It configures agent startup instructions and records the current executable in the workspace's ignored `.anydock/executable` file. It reuses a workspace already configured in the project. If a reserved folder name is in use, it initializes `.anydock-work` and adds that path to the project's ignore file. Run setup again to refresh the executable location after moving a verified package.
- `anydock -C <projects-folder> setup --projects` applies setup to immediate child folders with project instructions, a Git checkout, an AnyDock marker, or a supported package manifest. It skips hidden folders, archives, backups, and redirected directories. Each project keeps its own workspace. The command adds a scoped rule to the parent `AGENTS.md` and to standard Codex and Antigravity startup files when those profiles exist. In a fresh session, an agent sets up a new project under that folder when you first ask for substantive work and it has CLI and workspace access. If the terminal denies setup, the agent uses authorized native file tools to do the work and leave a private `.anydock-handoff.md`. The following session reads the note, and managed setup can resume when the terminal is writable. On another computer, run this setup with the local path and executable when you want the same defaults there.
- `anydock init` prepares storage for a managed workspace and leaves existing project instructions byte-for-byte intact. Commands discover the nearest workspace from child folders. Use `anydock -C <directory> status` to select a workspace explicitly.
- `anydock adopt <run>` registers an existing agent-only run when managed work is authorized. It keeps the brief, progress notes, stage contracts and output files. Existing files still need managed completion and any required review.
- `anydock review <run>` shows the exact revision and a copyable approval command. `approve` accepts the full ID or the printed unique prefix. `reject <run> <stage> --revision <id> --note <text>` preserves the draft and opens rework. After the revised result is approved, `learn --from-rejection` can preview that feedback as reusable guidance.
- Use `anydock review <run> --interactive` to preview and approve, reject, or skip in one terminal. A batch approval applies to every listed stage. A batch rejection asks which stage needs changes.
- To require terminal confirmation for approvals, rejections, and review-policy changes, create `.anydock/approval.json` with `{"mode":"human-tty"}`. A direct approval shows the files, stage, and revision prefix before asking for `approve` or `y`. Terminal gating assumes ordinary access controls for the workspace and OS account.
- `anydock diff <run> <stage>` compares recorded handoffs. `history` shows archive IDs, and `restore` writes a verified copy to `recovered/`.
- `anydock --help` lists the commands your agent uses to run stages and save reusable definitions.

Inputs, handoffs, run records, saved workflows, and run bundles are ignored by Git.

To move a managed run, stop edits, then run `anydock pack <run> <bundle>`. Copy `bundles/<bundle>/` into the receiving workspace’s `bundles/` and run `anydock unpack <bundle> <run>`. The bundle contains the brief, stage contracts, declared files, archives, and review records. Keep it private as you would the run. After import, use the receiving copy for further work. For a full backup that includes undeclared files, copy the stopped run folder itself.


## Make the next run better

When you want to keep a method, save it with `anydock save-workflow <run> <name>`. After you edit and approve a result, tell the agent which correction should carry forward. It previews the wording and destination with `anydock learn <run> <stage> --workflow <name> --rule <text>`. Confirm that exact proposal to save it as editable Markdown for the matching stage. Review approval and saving guidance are separate decisions.

Next time, tell the agent to use the saved workflow with your new files. It can start in one step with `anydock repeat <name> <new-run> --brief <task> --input inbox/<new-file>=inputs/<expected-file>`. Only the new brief, selected files, saved stage definitions, and their guidance are used. Existing runs keep their copies.

## Set up and review repeat work

Use `anydock define <name> --from inbox/<definition>.json` to create a saved workflow in one step. The JSON contains a `stages` array. Each stage has `id`, `work`, and the same fields as an ordinary stage contract. Referenced files live beside the definition under their declared paths. Start the first job with `repeat` and use `update` when its sources change.

Use `anydock review <run>` at the review gate. It shows the exact decision and revision and compares the new draft with the previous approved output when available. Inline changes show the removed value in `[- -]` and the replacement in `{+ +}`. Review the linked full file if the preview is incomplete.

Review flags local Markdown links whose full bytes are outside the revision. To bind an appendix to the decision, declare it as an output or a whole-file input.

For independent stages, `anydock batch-review <run>` groups their decisions into one review session. Execute one stage at a time with `next` and `complete`. Dependent stages wait for their required approvals. When ready, `review <run>` shows each pending file and one exact batch token. Use `approve-batch <run> --revision <token>` after explicitly approving the displayed group. The setting carries forward when you update the run.

If the files for a recurring task already land in the same local folder, start it with
`anydock begin <task> --workflow <saved-workflow> --brief "<task>" --source "<folder>"`.
Then submit the latest packet with `anydock refresh <task> --submit`. AnyDock reads
the exact filenames declared by the workflow, keeps a verified copy in each run,
and leaves the original files in place. Use `anydock refresh <task>` to resume
the current run. Its files remain usable if the source folder is offline. Run
`anydock queue --sources` to see which tasks have new source files and which
already have a pending decision. The scan does not submit or approve work.

On the next submitted cycle, a saved workflow's approved guidance is copied into the affected stages. Its previous runs keep their pinned material and review records. A one-off JSON definition can still be used with `begin --definition`.

## Review work across projects

Use `anydock queue --registered` from any directory to read the workspace roots already saved by your local AnyDock installer. For a one-time selection, run `anydock queue --project "<workspace-a>" --project "<workspace-b>"`. Each path must be the exact workspace root, including `.anydock-work` where applicable. Use `--install-root <directory>` with `--registered` for a separate local installation.

The selected-project view includes current recurring work and standalone managed runs. It groups decisions and blockers by project, names the actual files, and shows the exact recorded review revision when available. If a draft has an unrecorded edit, open its file and use the printed `review` command to present the new revision. Use the usual review and execution authorization in the selected project. Add `--sources` to check saved source changes. The submit command for a ready packet is bound to the exact observed input revision. Add `--all` to see completed current work.

Use `--markdown` for a report with local file links or `--json` for scripts. Send stdout to a file of your choice if you want to save it. The queue reads files on demand and leaves project state and notes intact. If a project or task cannot be read, the command still displays the other results and exits with code 1. JSON includes `partial: true` for that case. Plain `anydock queue` still reads the current workspace's recurring tasks.

## Refresh a completed run

Ask the agent to update a completed run with your new files. It uses `anydock update <previous-run> <new-run> --input inbox/<new-file>=inputs/<declared-file>`. Pass `--inbox` instead when you have a complete set of files with the same names in inbox/. AnyDock copies forward verified output and approval when all declared inputs still match, including upstream results. It starts the first affected stage, shows what needs work, and keeps the previous run available. Any new approval applies to the new revision.

For local automation, `anydock session` accepts one JSON request per line with a fresh random `id` and an `args` array of ordinary CLI arguments. The command output is followed by an ASCII record separator and a JSON response with that `id`, success status, and any error. Send the next request after receiving its predecessor's response. The run stays on disk across requests, including the usual locks and review gates. Close stdin to exit.

If a source changes during a batch review, use `update <previous-run> <new-run> --pending` with the corrected input mapping. Matching recorded drafts carry forward with their existing approval status. After finishing the changed steps, use `review <new-run> --since <earlier-batch-token>` when the reviewer has already seen that earlier presentation. It shows changed draft content and identifies unchanged pending drafts. Approve only the current batch token. Add `--since <earlier-batch-token>` to the pending update to keep that comparison inside the new run. It stays available through more updates that retain the same token, including after the older folders are archived or the new run is moved in a verified bundle.

## Recover a pending review in a fresh checkout

Use a recovery pointer when another checkout should be able to find an exact pending review. In the original workspace, present the review, pack the run, and preview the pointer.

```text
anydock review <run>
anydock pack <run> <bundle>
anydock recovery pin <bundle>
```

The preview contains the run and bundle names, exact review revision, and SHA-256 of the bundle manifest. Add `--write` to create `anydock.recovery.json`. You can choose to track that one file in Git. Pick names you are comfortable sharing. The bundle, drafts, and approval history stay in the private local folders. Move an older pointer aside before writing one for a different review.

In a fresh checkout, `anydock status` names the missing bundle and pending revision. Put the intact bundle directory under the indicated `bundles/` path and run `anydock recovery restore`. For a bundle stored elsewhere, run `anydock recovery restore --from "<local-bundle-directory>"`. AnyDock uses the pointer you trust to verify the manifest, every required file, and the exact pending review before installing the run. Use `anydock review <run>` to open the restored decision.

## Continue in another harness

Stop the outgoing agent before the incoming agent edits. Open the same folder and use `anydock handoff <run>` to read progress and the next action. For an active stage, record a short note with `checkpoint` before stopping. Use `takeover <run> --attempt <id>` when an authorized transfer should fence the previous attempt. The optional launch helpers below carry the same files and decision gates.

- **Already have the receiving session open?** Open the same workspace and paste the message from `anydock offer <run> --attempt <id>`.
- **Launching from a terminal?** Use `anydock switch <run> --attempt <id> -- <executable> <arguments> "{handoff}"`. Put the placeholder where the receiving CLI takes its prompt. On Windows use its executable or the runtime that loads its entry file. Your usual login and permission settings apply.

Omit `--attempt` when no stage is active, including at human review. The receiving agent runs the printed `claim` command, which gives it the current handoff. An active attempt changes only when that claim commits. If the receiving process exits without claiming, the switch command reports it. The ticket is valid for 30 minutes or until the relevant state changes. For read-only inspection, use `anydock handoff <run>` or add `--json`.

`AGENTS.md` holds the workspace rules. The shipped instruction adapters point to it. If your agent does not discover workspace instructions, ask it to read `AGENTS.md` and run the handoff command.

For an authorized single-stage task, `anydock run` can register and begin in one command. Use `--source <file>` to snapshot a selected document by its original name, or `--input` for files in the workspace inbox. For an existing run, `next --context` returns the current attempt and a bounded preview of the declared material.

### Local MCP

In an MCP client, configure a local stdio server with the absolute executable path and the argument array `["-C", "<workspace>", "mcp"]`. Use `status {}` to discover runs and `handoff` for a named run. Use `queue {"sources":true}` for recurring tasks and changed source files. Add `--allow-work` to the argument array to expose `next`, `complete`, `review`, and exact-source `refresh` for authorized work. The server uses local files and closes with the client. Human decisions remain on the terminal approval path.

## Start or refresh a recurring task

From an empty workspace, use `anydock begin <task> --definition inbox/<definition>.json --brief "<task>"`. The definition uses the same format as `define`. Put the first complete input set in `inbox/` or select a subfolder with `--inbox`. The task enters the queue as soon as its first stage starts. Pass `--batch-review` to group independent reviews.

Run `anydock queue` to see which named tasks need a review or other action. It lists the current run, review files and decision without changing state. Use `--all` to include completed tasks or `--json` for local tools. Use the listed review command to present the exact revision.

Attach a name to a completed run with `anydock refresh <task> --from <completed-run>`. When the next complete set of input files is ready, use `anydock refresh <task> --inbox`, or give an inbox subfolder. AnyDock finds the latest run and opens work for the new input. The same submission returns the existing run with its current attempt or review. A different submission waits until the current run finishes.

Use `anydock refresh <task>` to find the current run after a break. Keep the latest run and the workspace's local tracking record together. A named refresh keeps the seed's task and contracts. Start from a new completed run under a new name when the task changes.

For a one-file update, use `anydock refresh <task> --input inbox/<file>`. Add `=inputs/<name>` when the destination name differs. Repeat `--input` for multiple replacements. AnyDock verifies and carries the other inputs from the current run.

To correct a named task while it waits for review, add `--pending` to an `--input` or `--inbox` refresh. If the reviewer saw an earlier batch, add `--since <earlier-batch-token>` to retain that comparison. Once the corrected work is ready, use `anydock review <task> --task --retained` to see the changes, or omit `--retained` to see the current batch. Use the printed approval command for the exact revision.

## Review the selected fields of an input

An external JSON input uses its whole file by default. A stage can instead declare `input_fields`, a map from a declared input path to the JSON pointers it needs. AnyDock keeps the full source and gives the stage the exact selected values. Use `anydock input <run> <stage> <path>` for the complete selection.

New runs canonicalize whitespace and object member order in selected values. Numeric literals stay exact. Use `"input_value_format": "exact"` when the selected value's original formatting matters. Archived runs and their updates retain the default recorded at registration. Older records without a default keep their exact hashing basis. A missing field, invalid source, or duplicate key in a selected object blocks the stage.

## Alternatives and delivery

- `anydock fork <run> <new-run>` copies the brief, stages, declared inputs, and guidance into an isolated run. Use `anydock compare <left> <right>` to compare current recorded handoffs.
- Stage contracts can require nonempty output, CSV headers and row widths, top-level JSON keys, or run-local Markdown links. The CLI names failed checks before recording a stage.
- `anydock delivery <run> --name <name> --include <output>` previews a packet. Repeat `--include` for each file. Add `--guidance` or `--decisions` to disclose those fields and `--confirm <token>` to write the exact selection locally. Inspect the selected files before sharing them.

## Daily brief

From the workspace root, run `anydock daily --feed "NAME=FOLDER"`. Repeat
`--feed` for each folder. The first run saves `.anydock/daily.json` and
writes `briefs/daily.md`. Each folder uses its top-level files and a 24-hour
freshness interval. You can also ask your agent to set up the feeds from
their paths.

To change the saved feeds, edit `.anydock/daily.json`. Each entry in the
`feeds` array has a short `name`, a local `folder`, and
`stale_after_hours`. Add `files` to select relative paths with forward
slashes. If the producer writes an error marker, name it in `failure_file`.
Its presence reports a failure until the producer removes it. For a JSON
source, `fields` can map its filename to a list of JSON pointers. The brief
shows those values and compares them with an earlier snapshot when available.
It links the full snapshots for values that exceed the preview. Observed
source changes stay in the brief for 24 hours, including past midnight.

Run `anydock daily` from the workspace root and open `briefs/daily.md` in
Obsidian or any Markdown editor. It links to full input snapshots, work in
progress, outputs from run records updated in the last 24 hours, and current
review files and revisions. For a revised draft, the brief shows bounded changes
from its last approved version when the verified archive is available. A fresh checkout stays idle. The brief does not
start work or authorize review.

When new files are ready for a finished recurring task, the brief shows a
submission command for the exact observed packet. Run it when you authorize
work on those files. If the producer has updated them again, regenerate the
brief to see the current packet and its command.

To schedule it on Windows, use the AnyDock executable as the Task Scheduler
action, set the argument to `daily`, and set **Start in** to the workspace
root. Keep personal notes in a separate Markdown file. If you edit the
generated brief, move it to keep your edits before regenerating.
