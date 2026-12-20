//! Translate job samples and saved tool calls into tree nodes.
use super::Node;
use crate::ui::{
    clean,
    inspector::transcript::{short, text},
};
use serde_json::Value;
use std::{path::Path, sync::Arc};

fn single(s: &str) -> String {
    clean(s).replace(['\n', '\t'], " ")
}
impl Node {
    pub fn job(id: &str, call: &Value, stats: &Value, saved: Option<(u64, usize)>) -> Arc<Self> {
        let live = saved.is_none();
        let elapsed = call["duration_s"].as_f64();
        let output = text(call, "output_file");
        let key = if output.is_empty() {
            format!("{id}/event/{saved:?}")
        } else {
            format!("{id}/job/{output}")
        };
        let mut children = Vec::new();
        for member in stats["members"].as_array().into_iter().flatten() {
            let pid = member["pid"].as_u64();
            let created = member["created"].as_u64().unwrap_or_default();
            let image = single(text(member, "image"));
            let running = live && member["running"] == true;
            let name = image.rsplit(['/', '\\']).next().unwrap_or_default();
            children.push(Arc::new(Self {
                key: format!("{key}/pid/{pid:?}/{created}"),
                session: id.into(),
                label: if name.is_empty() {
                    "Process".into()
                } else {
                    name.into()
                },
                detail: image,
                status: if running { "running" } else { "last seen" }.into(),
                live: running,
                recent: created as f64,
                elapsed: member["duration_s"].as_f64(),
                cpu: member["cpu"].as_f64(),
                ram: member["bytes"].as_f64().map(|n| n / 1048576.),
                pid,
                ..Default::default()
            }));
        }
        let exit = call["exit_code"].as_i64();
        let mut command = clean(text(call, "command"));
        let label = short(&command);
        if let Some(seconds) = stats["cpu_seconds"].as_f64() {
            use std::fmt::Write;
            let _ = write!(command, " · CPU {seconds:.3}s");
            for (key, name) in [
                ("peak_job_commit_bytes", "peak commit"),
                ("max_child_rss_bytes", "max child RSS"),
            ] {
                if let Some(bytes) = stats[key].as_u64() {
                    let _ = write!(command, " · {name} {:.1} MiB", bytes as f64 / 1048576.);
                }
            }
        }
        Arc::new(Self {
            key,
            session: id.into(),
            label,
            detail: command,
            status: if live {
                "running".into()
            } else {
                match text(call, "reason") {
                    "timeout" => "timeout".into(),
                    "cancelled" => "cancelled".into(),
                    "error" => "error".into(),
                    _ => exit.map_or_else(|| "done".into(), |n| format!("exit {n}")),
                }
            },
            failed: !live && exit.is_some_and(|n| n != 0),
            live,
            recent: saved.map_or_else(|| -elapsed.unwrap_or_default(), |(ts, _)| ts as f64),
            elapsed,
            cpu: stats["cpu"].as_f64(),
            ram: stats["ram"].as_f64(),
            children,
            ..Default::default()
        })
    }
    pub fn unavailable(id: &str, message: &str) -> Arc<Self> {
        Arc::new(Self {
            key: format!("{id}/error"),
            session: id.into(),
            label: "History unavailable".into(),
            detail: clean(message),
            failed: true,
            ..Default::default()
        })
    }
    pub fn session(id: &str, title: &str, cwd: &Path, mut children: Vec<Arc<Node>>) -> Arc<Self> {
        let active = children.iter().filter(|n| n.live).count();
        let live = active > 0;
        // Keep historical samples out of live rankings. Show the busiest
        // matching job per metric, not a sum of unrelated points in time.
        let jobs = children.iter().filter(|n| n.live == live);
        let recent = jobs
            .clone()
            .map(|n| n.recent)
            .max_by(f64::total_cmp)
            .unwrap_or_default();
        let cpu = jobs.clone().filter_map(|n| n.cpu).max_by(f64::total_cmp);
        let ram = jobs.filter_map(|n| n.ram).max_by(f64::total_cmp);
        // A busy session can have thousands of saved commands. Start those
        // folded so they don't push the next session's live jobs off screen.
        if live && active < children.len() {
            children.sort_by_key(|n| !n.live);
            let history = children.split_off(active);
            children.push(Arc::new(Self {
                key: format!("{id}/history"),
                session: id.into(),
                label: format!("History · {} commands", history.len()),
                detail: single(title),
                children: history,
                history: true,
                ..Default::default()
            }));
        }
        let path = single(&cwd.to_string_lossy());
        let title = if title.trim().is_empty() {
            path.clone()
        } else {
            single(title)
        };
        Arc::new(Self {
            key: id.into(),
            session: id.into(),
            label: format!("{:.8}  {title}", id),
            detail: format!("{path}  ·  {id}"),
            status: if live {
                format!("{active} live")
            } else {
                format!("{} jobs", children.len())
            },
            live,
            recent,
            cpu,
            ram,
            children,
            ..Default::default()
        })
    }
}
