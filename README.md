# AnyDock

**Start a new chat. Keep your place.**

AnyDock keeps the current draft, what you approved, and the next action in your project folder. Open that folder with another session, model, or agent and ask it to continue. The handoff is right there in Markdown.

> I use AnyDock in my daily AI work. When I come back to a project, I want to see the file that needs my decision and what happens after I make it. — Micah Robertson

[**Start with one prompt**](#one-prompt-setup) · [See a real handoff](#see-a-real-handoff) · [Download v0.2.2](#get-anydock)

![AnyDock keeps the current draft, next step, and pending decision in the project folder.](docs/assets/anydock-banner.svg)

## See a real handoff

An agent writes a budget summary and stops for review. In a fresh chat, you say **“Resume the budget review in this folder.”** AnyDock gives the agent `summary.md`, the same revision, and the decision still waiting for you.

![The budget review and the fresh session show the same pending question and revision, cb6d29ca.](docs/assets/workspace-handoff.svg)

If someone edits the reviewed draft, the new revision needs its own approval. The earlier draft and decision remain in the run history. [Run the budget example](docs/example.md).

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

## What stays with the project

- **Working memory.** Each run keeps its brief, selected inputs, drafts, and review history in local files. A new workspace starts empty, and run files are ignored by Git by default.
- **Instructions you can take with you.** Project rules live in `AGENTS.md`. Skills and agent roles use Markdown. Any agent with access to the folder can read the same files. Projects can share a library or keep their own versions. [Skills and agent roles](USAGE.md#skills-and-agent-roles)
- **Lessons from the last run.** Save an approved correction as editable guidance. On the next run, AnyDock can reuse results and approvals whose declared inputs still match. [Reuse a workflow](USAGE.md#make-the-next-run-better)

## One install for your projects

Point your tools at one stable launcher. AnyDock checks the registered project roots before switching releases and keeps the previous binary available for rollback. Runs and approvals stay in their original folders. [Switch and roll back](USAGE.md#update-anydock-on-one-machine)

The Rust CLI gives you a native executable for file validation, atomic state updates, and review decisions tied to exact revisions. Your agent supplies the model. AnyDock has no model API, background service, or cloud account to configure.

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
