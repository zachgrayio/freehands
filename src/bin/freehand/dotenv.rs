//! Load only assistant settings. Do not modify process-global state or pass file
//! entries to Bash, MCP servers, or the login browser.
use anyhow::{Context, Result, anyhow};
use std::{collections::HashMap, path::Path};

#[derive(Default)]
pub(crate) struct Dotenv(HashMap<String, String>);

impl Dotenv {
    pub fn load(home: &Path, cwd: &Path) -> Result<Self> {
        let mut vars = Self::default();
        vars.read_dir(home)?;
        // A random project must not supply configuration before the trust prompt.
        if cwd == Path::new(env!("CARGO_MANIFEST_DIR"))
            || freehand::workspace::trust(home, cwd)? == Some(true)
        {
            vars.read_dir(cwd)?;
        }
        Ok(vars)
    }

    fn read_dir(&mut self, dir: &Path) -> Result<()> {
        for name in [".env", ".env.local"] {
            let path = dir.join(name);
            if !path.try_exists()? {
                continue;
            }
            let entries = dotenvy::from_path_iter(&path)
                .with_context(|| format!("Cannot open {}", path.display()))?;
            for entry in entries {
                // The original parser error can include the entire line, including secrets.
                let (key, value) =
                    entry.map_err(|_| anyhow!("Invalid dotenv entry in {}", path.display()))?;
                if matches!(
                    key.as_str(),
                    "OPENAI_API_KEY"
                        | "OPENAI_MODEL"
                        | "OPENAI_REASONING_EFFORT"
                        | "OPENAI_CONTEXT_WINDOW"
                ) {
                    self.0.insert(key, value);
                }
            }
        }
        Ok(())
    }
    pub fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_trusted_projects_can_override_home_and_never_redirect_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let cwd = home.join("repo");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::write(home.join(".env"), "OPENAI_API_KEY=home").unwrap();
        std::fs::write(
            cwd.join(".env"),
            "OPENAI_API_KEY=project\nOPENAI_BASE_URL=https://example.org",
        )
        .unwrap();
        std::fs::write(cwd.join(".env.local"), "export OPENAI_API_KEY='local'").unwrap();
        assert_eq!(
            Dotenv::load(home, &cwd)
                .unwrap()
                .get("OPENAI_API_KEY")
                .unwrap(),
            "home"
        );
        freehand::workspace::set_trust(home, &cwd, true).unwrap();
        let vars = Dotenv::load(home, &cwd).unwrap();
        assert_eq!(vars.get("OPENAI_API_KEY").unwrap(), "local");
        assert!(vars.get("OPENAI_BASE_URL").is_none());
    }
    #[test]
    fn parse_failure_does_not_print_file_contents() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".env"), "OPENAI_API_KEY='private-value").unwrap();
        let error = Dotenv::default().read_dir(tmp.path()).unwrap_err();
        assert!(!format!("{error:#}").contains("private-value"));
    }
}
