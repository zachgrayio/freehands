//! Observer notifications are independent of worker reports and tool results.
use super::*;
use std::time::{Duration, Instant};

#[tokio::test]
async fn filesystem_activity_is_opt_in_and_not_tool_output() -> Result<()> {
    for enabled in [false, true] {
        let outside = tempfile::tempdir()?;
        let dir = tempfile::tempdir_in(outside.path())?;
        let (_root, home, mut child, mut ws) = start_exec_in(
            "javascript",
            tempfile::tempdir()?,
            dir,
            false,
            &[],
            Some(enabled),
        )
        .await?;
        let code = r#"write('../outside-π', 'private-body'); 'done'"#;
        let text = call_mode(
            &mut ws,
            "javascript",
            "write",
            json!({"action":"eval", "code":code}),
        )
        .await?;
        ensure!(
            text.contains("done") && !text.contains("outside-π"),
            "{text}"
        );
        // Simulate an unrelated process between cells. It must only be
        // reported by the native observer, never as an attributed write.
        std::fs::write(outside.path().join("unrelated"), "local only")?;
        let meta = freehands::session::all(home.path())?
            .pop()
            .context("session")?;
        let events = home
            .path()
            .join("sessions")
            .join(meta.id)
            .join("events.jsonl");
        if enabled {
            // Native notifications, particularly FSEvents, can be delayed.
            for _ in 0..30 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                // The journal must drain even with no further tool calls.
                if std::fs::read_to_string(&events)?.contains("unrelated") {
                    break;
                }
            }
            ensure!(
                std::fs::read_to_string(&events)?.contains("unrelated"),
                "did not persist while idle"
            );
        }
        send(&mut ws, done("finish", say("ok"))).await;
        ensure!(child.wait().await?.success());
        let log = std::fs::read_to_string(events)?;
        let rows = log
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let helper = rows
            .iter()
            .find(|r| r["kind"] == "filesystem_activity" && r["data"]["source"] == "helper");
        ensure!(
            helper.is_some() == enabled,
            "helper telemetry opt-in: {enabled}"
        );
        ensure!(rows.iter().any(|r| r["kind"] == "filesystem_coverage") == enabled);
        let observed = rows.iter().any(|r| {
            r["kind"] == "filesystem_activity"
                && r["data"]["source"] == "observed"
                && r["data"]["paths"]
                    .as_object()
                    .is_some_and(|paths| paths.keys().any(|p| p.ends_with("unrelated")))
        });
        ensure!(observed == enabled, "native observer opt-in: {enabled}");
        if let Some(row) = helper {
            ensure!(!row.to_string().contains("unrelated"));
            ensure!(
                row["data"]["provider"] == "javascript" && row["data"]["incomplete"] == false,
                "{row}"
            );
            ensure!(
                row["data"]["paths"][0]
                    .as_str()
                    .is_some_and(|p| p.ends_with("outside-π"))
            );
            ensure!(!row.to_string().contains("private-body"));
        }
    }
    Ok(())
}

// Run explicitly with [bench-audit]. Do not gate CI on OS notification
// counts or timings: the observer is best effort, including on busy workers.
#[tokio::test]
#[ignore = "paired filesystem activity benchmark"]
async fn audit_burst() -> Result<()> {
    for pair in 0..6 {
        for enabled in [pair % 2 == 1, pair % 2 == 0] {
            let outer = tempfile::tempdir()?;
            let outside = tempfile::tempdir_in(outer.path())?;
            let dir = tempfile::tempdir_in(outside.path())?;
            let (_root, home, mut child, mut ws) = start_exec_in(
                "javascript",
                tempfile::tempdir()?,
                dir,
                false,
                &[],
                Some(enabled),
            )
            .await?;
            let mut times = Vec::new();
            for i in 0..10 {
                let start = Instant::now();
                let text = call_mode(
                    &mut ws,
                    "javascript",
                    &format!("call{i}"),
                    json!({"action":"eval", "code":"write('../report', 'summary'); 'ok'"}),
                )
                .await?;
                times.push(start.elapsed().as_micros());
                ensure!(text.contains("ok"), "{text}");
            }
            times[1..].sort_unstable();
            // Same external writer in both arms. Time only creation, not
            // delivery latency (FSEvents in particular can batch for a while).
            let start = Instant::now();
            for i in 0..1000 {
                std::fs::write(outside.path().join(format!("burst{i}")), b"datum")?;
            }
            let burst = start.elapsed().as_micros();
            tokio::time::sleep(Duration::from_millis(1000)).await;
            send(&mut ws, done("finish", say("ok"))).await;
            ensure!(child.wait().await?.success());
            let meta = freehands::session::all(home.path())?
                .pop()
                .context("session")?;
            let log = std::fs::read_to_string(
                home.path()
                    .join("sessions")
                    .join(meta.id)
                    .join("events.jsonl"),
            )?;
            let mut names = std::collections::HashSet::new();
            let mut helper = 0;
            let mut partial = false;
            for line in log.lines() {
                let event: Value = serde_json::from_str(line)?;
                if event["kind"] != "filesystem_activity" {
                    continue;
                }
                let data = &event["data"];
                partial |= data["incomplete"] == true;
                if data["source"] == "helper" {
                    helper += 1;
                } else if let Some(paths) = data["paths"].as_object() {
                    for name in paths
                        .keys()
                        .filter_map(|p| std::path::Path::new(p).file_name()?.to_str())
                    {
                        if name.starts_with("burst") {
                            names.insert(name.to_owned());
                        }
                    }
                }
            }
            ensure!(helper == if enabled { 10 } else { 0 });
            println!(
                "AUDIT_BENCH {}",
                json!({"pair":pair,"on":enabled,"first_us":times[0],"warm_us":times[5],"burst_us":burst,"observed":names.len(),"gap":partial})
            );
        }
    }
    Ok(())
}
