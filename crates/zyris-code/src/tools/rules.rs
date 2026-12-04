//! The repo's conventions (`CLAUDE.md`·`AGENTS.md`) as a tool the agent can call.
//!
//! **This is the only way they reach the agent.** Every conversation this node opens is a job or
//! a thread, and neither carries a session preamble (`ZNewJob` and `ZNewThread` have no such
//! field), so which node this is, the repo's conventions and the skill list are all here. Read on
//! demand, they are also never stale.
//!
//! It only reads, so the approval gate lets it through (`gate::decide`).

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Rules {
    cwd: PathBuf,
    /// The skill list (`skill::preamble`), read once at startup like the skills themselves.
    skills: Option<String>,
}

impl Rules {
    pub fn new(cwd: PathBuf) -> Rules {
        Rules { cwd, skills: None }
    }

    pub fn with_skills(self, skills: Option<String>) -> Rules {
        Rules { skills, ..self }
    }

    /// The current `CLAUDE.md`·`AGENTS.md` collected for the working directory, preamble-formatted.
    /// `None` when there is nothing.
    pub fn load(&self) -> Option<String> {
        crate::instructions::preamble(&self.cwd)
    }

    /// **Which node this is comes first, and it is always there**: this tool is the only way the
    /// agent can find out whose machine it is holding. Conventions come before skills — they must
    /// be followed no matter what, while skills are only used when relevant.
    pub fn whole(&self) -> String {
        let here = crate::conn::node_preamble(&self.cwd, crate::conn::address().as_ref());
        let rules = self.load().unwrap_or_else(|| {
            "(no CLAUDE.md or AGENTS.md rules in this working directory)".to_string()
        });
        match &self.skills {
            Some(skills) => format!("{here}\n\n{rules}\n\n{skills}"),
            None => format!("{here}\n\n{rules}"),
        }
    }
}

#[zyris::capability(name = "rules", version = 1)]
pub trait RulesCap {
    /// Which node this conversation is coming from, and the `CLAUDE.md`·`AGENTS.md` conventions
    /// of its working directory. Read it at the start of a task, and again whenever the repo's
    /// conventions might have changed. It also lists the skills this node has.
    async fn load(&self) -> zyris::Result<String>;
}

#[async_trait::async_trait]
impl RulesCap for Rules {
    async fn load(&self) -> zyris::Result<String> {
        Ok(self.whole())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(at: &std::path::Path, name: &str, body: &str) {
        std::fs::create_dir_all(at).unwrap();
        std::fs::write(at.join(name), body).unwrap();
    }

    /// Reading the rules returns the repo's conventions.
    #[tokio::test]
    async fn load_returns_the_conventions() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "CLAUDE.md", "cargo fmt를 돌리지 말 것");
        let r = Rules::new(d.path().to_path_buf());
        let out = RulesCap::load(&r).await.unwrap();
        assert!(out.contains("cargo fmt"), "{out}");
    }

    /// A directory with no conventions returns an explicit notice, not an error — an empty
    /// string would read as a broken tool.
    /// **The skill list rides here**, since no conversation carries a preamble any more.
    #[tokio::test]
    async fn load_lists_the_skills_after_the_conventions() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "CLAUDE.md", "cargo fmt");
        let r = Rules::new(d.path().to_path_buf()).with_skills(Some("- deploy ‒ ship it".into()));
        let out = RulesCap::load(&r).await.unwrap();
        let (rules, skill) = (out.find("cargo fmt").unwrap(), out.find("deploy").unwrap());
        assert!(rules < skill, "{out}");
    }

    #[tokio::test]
    async fn load_with_nothing_says_so() {
        let d = tempfile::tempdir().unwrap();
        let r = Rules::new(d.path().to_path_buf());
        let out = RulesCap::load(&r).await.unwrap();
        assert!(out.contains("no CLAUDE.md or AGENTS.md rules"), "{out}");
    }

    /// **Which node this is comes back even from a directory with no conventions.** No
    /// conversation gets a preamble, so this tool is the only place its agent can learn
    /// whose files it is about to open — and with several nodes on one account, "this repo" means
    /// nothing until it knows which of them is the person's.
    #[tokio::test]
    async fn load_says_which_node_it_is_speaking_from() {
        let d = tempfile::tempdir().unwrap();
        let r = Rules::new(d.path().to_path_buf());
        let out = RulesCap::load(&r).await.unwrap();
        assert!(out.contains("node_path"), "the node is not named: {out}");
        assert!(out.contains(&d.path().display().to_string()), "the directory is missing: {out}");
        assert!(out.contains(std::env::consts::OS), "the platform is missing: {out}");
    }
}
