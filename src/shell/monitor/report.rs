//! Local, display-only process data. Neither sampled arguments nor helper
//! launch hints are part of the resource JSON persisted by history.
use freehands_code_mode::Launch;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashMap;

pub(super) const MEMBER_LIMIT: usize = 128;
pub(super) type Identity = (u64, u64);
pub(super) type Usage = (Option<f64>, Option<f64>);

/// Bounded, display-only process identity. Command lines are never deserialized
/// from or serialized into the session log.
#[derive(Clone, Default, serde::Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct ProcessInfo {
    /// Process identifier in the sampled job.
    pub pid: u64,
    /// OS creation timestamp, used to distinguish reused PIDs.
    pub created: u64,
    /// Parent PID if available. Never follow it outside the captured job.
    pub parent: Option<u64>,
    /// Executable name or path.
    pub image: String,
    /// Best effort, display only. May be missing or redacted.
    #[serde(skip)]
    pub command: Option<String>,
}

/// Last sampled percentages and bounded foreground process list for one cell.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct ProcessReport {
    /// CPU and RAM as a share of the machine, respectively.
    pub usage: Usage,
    /// Observed members, including ones that exited before the last sample.
    pub members: Vec<ProcessInfo>,
}

// Argument strings are separate from persisted resource rows. Never include the
// environment. Omit a whole line rather than guessing where a secret ends.
pub(super) fn display_command(raw: &str) -> String {
    let lower = raw
        .to_ascii_lowercase()
        .replace(|c: char| c.is_control() || matches!(c, '\'' | '"'), " ");
    // Recognize attached, quoted and = forms without confusing -h with -H.
    let sensitive_arg = raw
        .split(|c: char| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '\'' | '"' | '=' | ':' | ';' | '|' | '&')
        })
        .any(|arg| {
            [
                "-H",
                "-u",
                "-p",
                "-U",
                "-P",
                "ghp_",
                "github_pat_",
                "sk-",
                "AKIA",
                "xoxb-",
                "eyJ",
            ]
            .iter()
            .any(|prefix| arg.starts_with(prefix))
        });
    if sensitive_arg
        || [
            "token",
            "secret",
            "password",
            "passwd",
            "authorization",
            "bearer ",
            "basic ",
            "api-key",
            "api_key",
            "apikey",
            "cookie",
            "private_key",
            "private-key",
            "credential",
            "--auth",
            "--user ",
            "--user=",
            "--header",
        ]
        .iter()
        .any(|key| lower.contains(key))
        || lower.contains("://") && (lower.contains('@') || lower.contains('?'))
    {
        return "[arguments hidden]".into();
    }
    let mut s = raw
        .chars()
        .take(2048)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    if raw.len() > s.len() {
        s.push('…');
    }
    s
}

#[derive(Default)]
pub(super) struct Details {
    commands: HashMap<Identity, String>,
    launches: Vec<ProcessInfo>,
}
impl Details {
    pub(super) fn add_commands(&mut self, commands: &mut Vec<(Identity, String)>) {
        self.commands.extend(commands.drain(..));
    }
    // Plugin-provided PIDs are display hints, never inputs to process control.
    pub(super) fn add_launches(&mut self, parent: Option<u32>, records: Vec<Launch>) {
        for launch in records.into_iter().take(64) {
            if launch.pid == 0
                || Some(launch.pid) == parent
                || launch.program.len() > 1024
                || launch.command.len() > 2048
            {
                continue;
            }
            self.launches.push(ProcessInfo {
                pid: launch.pid.into(),
                parent: parent.map(u64::from),
                image: launch.program,
                command: (!launch.command.is_empty()).then(|| display_command(&launch.command)),
                // Unobserved births sort after the OS samples, in launch order.
                created: u64::MAX,
            });
        }
    }
    pub(super) fn report(&self, usage: Usage, rows: &IndexMap<Identity, Value>) -> ProcessReport {
        let mut members: Vec<_> = rows
            .iter()
            .take(MEMBER_LIMIT)
            .map(|(&(pid, created), row)| ProcessInfo {
                pid,
                created,
                parent: row["parent"].as_u64(),
                image: row["image"].as_str().unwrap_or_default().to_owned(),
                command: self.commands.get(&(pid, created)).cloned(),
            })
            .collect();
        // A sampled child already has a birth time, hierarchy and real image.
        // Prefer its launcher-provided args (without the bundled shell prelude).
        let sampled = members.len();
        let mut matched = vec![false; sampled];
        for record in &self.launches {
            if let Some(i) = (0..sampled).find(|&i| !matched[i] && members[i].pid == record.pid) {
                matched[i] = true;
                if record.command.is_some() {
                    members[i].command.clone_from(&record.command);
                }
            } else if members.len() < MEMBER_LIMIT {
                members.push(record.clone());
            }
        }
        ProcessReport { usage, members }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hides_sensitive_commands() {
        for cmd in [
            "cli --password=pass",
            "git fetch https://u:key@host",
            "curl -H 'Authorization: foo'",
            "helper --api-key hidden",
            "curl -uuser:example",
            "curl --user=test:example",
            "mysql -pExample",
            "mysql -p example",
            "helper -P value",
            "curl -u example:value",
            "curl --user example:value",
            "curl -H value",
            "sshpass -p=example",
            "curl -HX-Auth:example",
            "curl \"-HX-Auth: example\"",
            "helper --private-key=example",
            "helper Basic ZmFrZQ==",
            "helper BEARER\tvalue",
            "cli ghp_example",
            "cli github_pat_example",
            "cli sk-example",
            "cli AKIAEXAMPLE",
            "cli xoxb-example",
            "cli eyJexample",
        ] {
            assert_eq!(display_command(cmd), "[arguments hidden]");
        }
    }
    #[test]
    fn human_readable_flags_are_visible() {
        for cmd in [
            "df -h /",
            "ls -h file",
            "grep -h word file",
            "cmd -h",
            "echo task-list",
        ] {
            assert_eq!(display_command(cmd), cmd);
        }
    }
    #[test]
    fn matches_launches_once_and_keeps_reused_pids_distinct() {
        let mut details = Details::default();
        details.commands.insert((7, 2), "second".into());
        let launch = |pid, command: &str| ProcessInfo {
            pid,
            command: Some(command.into()),
            ..Default::default()
        };
        details.launches = vec![launch(7, "first"), launch(8, "fast")];
        let rows = IndexMap::from([((7, 1), Value::Null), ((7, 2), Value::Null)]);
        let report = details.report((Some(1.), None), &rows);
        let commands = report
            .members
            .iter()
            .map(|m| (m.pid, m.command.as_deref()))
            .collect::<Vec<_>>();
        assert_eq!(
            commands,
            [(7, Some("first")), (7, Some("second")), (8, Some("fast"))]
        );
    }
}
