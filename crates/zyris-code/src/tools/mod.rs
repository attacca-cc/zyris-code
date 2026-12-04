//! What this node hands out to agents.
//!
//! **The moment we announce, every agent in every session of that account sees this node.** Sessions
//! running in other windows can touch this computer too, and the shared path resolution isn't a
//! jail, so (`zyris_caps::resolve_under`, `path.rs`: "the root is a default, not a jail") absolute
//! paths escape the working directory.
//! **Catching that escape is `Gate`'s job** — anything outside the working directory follows
//! the `/config` directory-access setting (deny by default; `allow` runs it without asking).

pub mod bridge;
pub mod budget;
pub mod clean;
pub mod diff;
pub mod edit;
pub mod gate;
pub mod guard;
pub mod jobs;
pub mod readonly;
pub mod rules;
pub mod search;
pub mod skill;
pub mod trim;
pub mod wait;
pub mod work;

use std::path::PathBuf;

use zyris::NodeBuilder;
use zyris_capkit::terminal::PtyTerminal;
use zyris_caps::TerminalServer;

use bridge::Bridge;
use edit::{CodeEditServer, LocalEdit};
use guard::Gate;
use readonly::ReadOnlyFileIo;
use rules::Rules;

/// The base from which tools resolve relative paths — where the process was launched.
///
/// **The screen and the tools must see the same thing.** If the strip above the input points at A
/// while the tool runs in B, you can't tell which file the `src/app.rs` on a tool line
/// means. So there's one definition here.
pub fn working_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Takes this app's identity variables out of a child's environment.
///
/// **Nothing started from here should inherit who this window is.** `main` exports
/// `ZYRIS_NODE_NAME`, `ZYRIS_SCOPES`, `ZYRIS_CONFIG_DIR`, `ZYRIS_PROFILE` and the credential
/// variables into its own environment so the modules can read them, and a child inherits all of it
/// unless told otherwise. A `zyris-code` an agent starts from a shell — or a test that spawns the
/// binary — would then ask Attacca for *this* window's node name while working in another
/// directory, reuse this window's scope list after the required one grew, and read a credential
/// that was handed to this window specifically. Removed per child rather than from the process, so
/// this app's own reads are untouched.
///
/// **`ZYRIS_CODE_*` settings are left alone.** The log path, the language and the trace switch are
/// things a person set for the app, and a child that reports to the same log is a feature rather
/// than a leak.
pub fn scrub_identity(command: &mut tokio::process::Command) {
    for key in IDENTITY_VARS {
        command.env_remove(key);
    }
}

/// The variables that say *which* node a process is. See [`scrub_identity`].
const IDENTITY_VARS: [&str; 7] = [
    "ZYRIS_NODE_NAME",
    "ZYRIS_SCOPES",
    "ZYRIS_CONFIG_DIR",
    "ZYRIS_PROFILE",
    "ZYRIS_CREDENTIAL",
    "ZYRIS_CREDENTIAL_FILE",
    "ZYRIS_CODE_UPDATED",
];

/// Attaches everything this node hands out to the node being built.
///
/// **It takes the builder, not the runner.** `Runner` used to collect capabilities itself; the
/// type it collected them into is not public any more, and its public replacement
/// (`zyris::Capabilities::add`) is `async`, so there is nowhere synchronous left on that side to
/// hang them. `zyris::NodeBuilder` is synchronous and is exactly that collector, so this function
/// takes one and hands it back — the caller then names the node, builds it, and gives the `Node`
/// to `Runner::new`.
///
/// `cwd` is the process's working directory. Relative paths resolve against it, but **it is not a
/// jail** — absolute paths go straight through. What stops them is `Gate`.
///
/// **Every single one is wrapped in `Gate`.** If even one goes out bare, that capability
/// becomes a back door around the fence.
pub fn announce(
    node: NodeBuilder,
    cwd: PathBuf,
    bridge: Bridge,
    api: tokio::sync::watch::Receiver<Option<std::sync::Arc<zyris_attacca::AttaccaApiClient>>>,
) -> NodeBuilder {
    let edit = LocalEdit::new(cwd.clone());
    // The git tools run in it and read the GitHub remote out of it, so they need their own copy —
    // `search` takes `cwd` by value further down.
    let cwd3 = cwd.clone();
    // `/undo` must see the **same history** as the edit tool. Built separately, their locks would drift apart.
    bridge.set_undo(edit.undo());
    // **The reference for what counts as going outside.** Without this, the gate wouldn't see anything as outside.
    bridge.set_root(cwd.clone());

    // The background-job registry. **The tool and the screen must see the same one** so that
    // `/jobs` sees what the tool started and the exit path can kill it.
    let jobs = jobs::Jobs::new(cwd.clone());
    bridge.set_jobs(jobs.clone());

    // Skills are this node's plus the plugins'. The list goes once in the session preamble and
    // bodies go through `skill.load` — loading everything would eat context every turn.
    let mut skill_dirs = vec![cwd.join(".zyris-code/skills")];
    // The user tier is `conn::app_dir` — see `Skills::discover`, which must stay in step.
    if let Some(dir) = crate::conn::app_dir() {
        skill_dirs.insert(0, dir.join("skills"));
    }
    skill_dirs.extend(skill::plugin_skill_dirs(&cwd));
    let skills = skill::Skills::new(skill_dirs);

    // What the plugins want run around a tool call. **Read once, here** — the gate wraps every
    // capability separately, so a list held per wrapper would drift the moment one was rebuilt.
    bridge.set_hooks(crate::plugin::hooks(&crate::plugin::active(&cwd)));

    // What goes in the session besides **which node this is**: this repo's conventions
    // (`CLAUDE.md`·`AGENTS.md`), then the skill list. Conventions come first: they must be
    // followed no matter what, while skills are only used when relevant. The node block is put in
    // front by `Bridge::preamble` when a session is made, because only a connection has a path.
    let parts = [crate::instructions::preamble(&cwd), skill::preamble(&skills)];
    let joined: Vec<String> = parts.into_iter().flatten().collect();
    bridge.set_preamble(cwd.clone(), (!joined.is_empty()).then(|| joined.join("\n\n")));

    node.capability(Gate::new(skill::SkillServer(skills), bridge.clone()))
        .capability(Gate::new(rules::RulesCapServer(Rules::new(cwd.clone())), bridge.clone()))
        .capability(Gate::new(ReadOnlyFileIo::new(cwd.clone()), bridge.clone()))
        // Search is reading too. But **paths going outside are asked about even when read-only.**
        .capability(Gate::new(search::SearchServer(search::LocalSearch::new(cwd)), bridge.clone()))
        .capability(Gate::new(TerminalServer(PtyTerminal::default()), bridge.clone()))
        .capability(Gate::new(CodeEditServer(edit), bridge.clone()))
        // **This is where work you want left running goes.** `exec` runs to this node's ceiling
        // now rather than being cut at the wire (`guard::declare_limits`), so length alone is no
        // longer the reason to come here — holding the turn open is. `until` answers **with
        // success** even when it hasn't finished, so the agent doesn't read waiting as failing.
        // It lives here rather than upstream because one of its branches waits on a work.
        .capability(Gate::new(
            wait::WaitServer(wait::Waits::new(jobs, api.clone(), bridge.clone())),
            bridge.clone(),
        ))
        // **The repository you are in and the place it is hosted, as one capability.** Git as
        // tools rather than shell text, because reading has to work in plan mode, a commit has to
        // pick up the signing key by itself, and a push has to authenticate without the token
        // ever reaching a command line ‒ none of which `terminal.exec` can do. And GitHub without
        // needing `gh` on the machine, announced whether or not anybody has signed in: the tools
        // say "not signed in" plainly, which beats a tool that is simply absent and leaves the
        // agent shelling out to a `gh` that is not there.
        .capability(Gate::new(crate::git::GitCapServer(crate::git::Git::new(cwd3)), bridge.clone()))
        // **Only this one reaches outside this computer.** Big jobs are handed to attacca so a
        // subagent runs them (`work.rs`). The handle arrives after we attach, so we receive it via `watch`.
        .capability(Gate::new(work::WorkServer(work::Works::new(api)), bridge))
}

/// Spawns the configured MCP servers **in the background** and attaches them as capabilities.
///
/// It must not block the app from coming up — servers fetched via `npx` take seconds, and the
/// screen must not wait. `Capabilities::add` is a full replacement announce, so growing later is fine.
///
/// **What attaches here passes through `Gate` too.** This is where someone else's code runs on
/// this computer, so it should pass even more.
pub fn start_mcp(caps: zyris::Capabilities, cwd: PathBuf, bridge: Bridge) {
    tokio::spawn(async move {
        // What plugins add + what the config file says. **The config file wins** — what a person
        // wrote directly is more specific.
        let mut specs = crate::plugin::mcp_servers(&crate::plugin::active(&cwd));
        for spec in crate::mcp::bridge::load_user_config() {
            match specs.iter_mut().find(|s| s.slug == spec.slug) {
                Some(slot) => *slot = spec,
                None => specs.push(spec),
            }
        }
        // Repository and other-client entries start only if this machine said yes (`/mcp on`).
        // Merely finding an executable definition on disk is not consent to run it.
        let allowed = crate::mcp::discovery::Allowed::load();
        for found in crate::mcp::discovery::found(&cwd) {
            if !allowed.allows_found(&cwd, &found) {
                continue;
            }
            match specs.iter_mut().find(|s| s.slug == found.spec.slug) {
                Some(slot) => *slot = found.spec,
                None => specs.push(found.spec),
            }
        }
        if specs.is_empty() {
            return;
        }
        let (started, failed) = crate::mcp::bridge::start_all(&specs).await;
        for (slug, why) in &failed {
            tracing::warn!("could not start MCP server '{slug}': {why}");
            // **If it fails silently, a person waits thinking the tool exists.** The status line
            // disappears after 6 seconds, so we note it separately so `/mcp` can still show it later.
            bridge.note_mcp(slug, Err(why.clone()));
            bridge.frame(crate::app::Frame::Problem(format!(
                "MCP server '{slug}' did not start: {why}"
            )));
        }
        for cap in started {
            let d = zyris::ServeCapability::descriptor(&cap);
            let (name, tools) = (d.name, d.tools.len());
            if let Err(e) = caps.add(Gate::new(cap, bridge.clone())).await {
                tracing::warn!("could not announce {name}: {e}");
                bridge.note_mcp(&name, Err(e.to_string()));
            } else {
                tracing::info!("announcing {name}");
                bridge.note_mcp(&name, Ok(tools));
            }
        }
    });
}
