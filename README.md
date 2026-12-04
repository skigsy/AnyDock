# AnyDock

**Switch agents. Keep the work.**

AnyDock gives your project a handoff that outlasts the agent, model, or harness you started with. The brief, working files, checkpoints, and exact review decisions live in your project folder. Open it with another agent and say **“Pick up where we left off.”**

> I use AnyDock in my daily AI work. When I come back to a project, I want to see the file that needs my decision and what happens after I make it. — Micah Robertson

[**Start with one prompt**](#one-prompt-setup) · [See a real handoff](#see-a-real-handoff) · [Download](#get-anydock)

![Switch agents and keep your place. AnyDock holds the current draft and pending decision in the project folder.](docs/assets/anydock-banner.svg)

## See a real handoff

An agent writes a budget summary and stops for review. In a fresh chat, you say **“Resume the budget review in this folder.”** AnyDock gives the agent `summary.md`, the same revision, and the decision still waiting for you.

![The budget review and the fresh session show the same pending question and revision, cb6d29ca.](docs/assets/workspace-handoff.svg)

The next agent can open the draft, show you the decision, and see which work is waiting on it. If you edit the draft in your own editor, AnyDock asks for approval on the new revision and keeps the previous draft and decision in the run history. [Run the budget example](docs/example.md).

## One-prompt setup

Open an existing project folder in your agent and give it this prompt.

```text
Reuse my stable AnyDock launcher if available. Otherwise get the latest release
from https://github.com/skigsy/AnyDock/releases/latest, verify the archive checksum,
and install the stable launcher as described in the bundled USAGE.md. Run setup here
through that launcher. Preserve my existing project instructions.
Start with [the work I want done].
```

Your agent checks the release checksum, sets up AnyDock, and adds its workflow to the project's `AGENTS.md`. Your existing instructions stay in place. After that, describe the work as usual. The agent starts or resumes the run, saves a checkpoint when it pauses, and leaves a handoff for the next session.

<details>
<summary>Set up a folder of projects</summary>

Open the folder that holds your projects and give your agent this prompt.

```text
Reuse my stable AnyDock launcher or get the latest release from
https://github.com/skigsy/AnyDock/releases/latest and verify its archive checksum.
Use the bundled USAGE.md to install the launcher and set up this folder's projects.
```

It runs `anydock setup --projects` once. Existing projects get their own workspace. Codex and Antigravity can set up new projects on first use when they have terminal and file access. All projects share one AnyDock executable. [Setup details](USAGE.md#install-in-a-new-workspace).

![Two projects share one AnyDock install and an optional library of skills and agent roles. Each project keeps its own rules, runs, and decisions.](docs/assets/project-layout.svg)

</details>

## What survives the switch

- **Pick up halfway through.** The next agent gets the last checkpoint, the files it needs, and the next authorized action. After the outgoing agent stops, a managed takeover can give the incoming agent a new attempt. AnyDock then refuses a late completion from the old attempt. [Continue in another harness](USAGE.md#continue-in-another-harness)
- **Carry your decisions forward.** A new agent sees exactly which revisions you approved and which still need a decision. When fresh inputs arrive for recurring work, AnyDock can carry forward verified results and approvals whose declared inputs still match. [Refresh a completed run](USAGE.md#refresh-a-completed-run)
- **Take a run to another machine.** Pack its brief, declared files, archived drafts, and review history into a verified bundle. Import it into another workspace and continue there. [Move a run](USAGE.md#managed-runs)
- **Keep the lessons you paid for.** Save a correction you want future agents to follow as editable workflow guidance. Project rules, skills, and roles are readable files the next agent can use. [Save a correction](USAGE.md#make-the-next-run-better) · [Skills and agent roles](USAGE.md#skills-and-agent-roles)


**See what needs you across projects.** The local review queue shows each pending decision with its file and revision. Keep an optional verified recovery pointer when a fresh copy needs to find a saved run bundle and restore the exact review. [Cross-project queue](USAGE.md#review-work-across-projects) · [Recover a pending review](USAGE.md#recover-a-pending-review-in-a-fresh-checkout)

A new workspace starts empty. Run files stay local and are ignored by Git by default.

## One install for your projects

Point your tools at one stable launcher. AnyDock checks the registered project roots before switching releases and keeps the previous binary available for rollback. Runs and approvals stay in their original folders. [Switch and roll back](USAGE.md#update-anydock-on-one-machine)

The Rust CLI gives you a native executable for file validation, atomic state updates, and review decisions tied to exact revisions. Bring a harness with file and terminal access to use those controls. Each harness supplies its own model, tools, accounts, and permissions.

## Check who depends on your change

Opt in to a local dependency catalog. When you change an interface, AnyDock names its direct and downstream consumers and can run their compatibility checks before starting your release command. Each check run leaves a local receipt with the file hashes and results. [Set up a dependency preflight](USAGE.md#cross-project-dependency-preflight)

AnyDock can preview a local release file and ask for your approval in one terminal command. See its SHA-256, destination, and affected consumers before checks run. If AnyDock stops after publishing the file, a retry verifies the destination and finishes recording the result. [Preview and recover a local release](USAGE.md#preview-and-recover-a-local-file-release)

## Where it fits

| What you already use | It gives you | What AnyDock adds |
| --- | --- | --- |
| Chat history | The conversation you had | The current draft, what was verified, and the next action |
| `AGENTS.md` | Standing instructions for working in the project | A record of where the current task stopped |
| Git | A history of committed changes | The draft revision awaiting review and the decision tied to it |

<details>
<summary>Bring in an existing project, documents, skills, or agent definitions</summary>

```text
Set up AnyDock at [local folder] for [what I want to use it for].
Bring in only [the documents, projects, skills or roles I name, with their paths].
Preserve the originals, Git history, and existing project instructions.
Verify any downloaded release against its SHA-256 checksum.
Activate only the skills or roles I name. Leave the workspace idle until I give it work.
Run anydock check and tell me how to continue in a fresh session.
```

</details>

The optional [daily brief](USAGE.md#daily-brief) brings local feeds, recent work, and pending decisions into one Markdown file.

## Get AnyDock

[Release downloads](https://github.com/skigsy/AnyDock/releases) · [Source ZIP](https://github.com/skigsy/AnyDock/archive/refs/heads/main.zip) · [CLI guide](USAGE.md) · [MIT license](LICENSE)

Extract a release archive and open its root to start with an empty workspace. Use the bundled executable for managed runs, review gates, and recovery.

| Platform | Check the extracted workspace |
| --- | --- |
| Windows x64 | `.\bin\anydock.exe check` |
| Linux x64 | `./bin/anydock check` |
| macOS ARM64 | `./bin/anydock check` |

To build from source, use Rust 1.89 or later and your platform linker.

```sh
cargo build --locked --release
```
