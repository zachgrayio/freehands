//! Four independent providers replace a legacy API in disjoint shell modules,
//! then load and test the integrated result. Clocks cover whole agent turns.
use super::*;
use std::time::SystemTime;

impl Group {
    pub(super) async fn packages(&self, model: &mut model::Model, agent: &mut Agent) -> Result<()> {
        let i = self.i;
        let mut view = agent.peer_view().context("no peer view")?;
        timeout(WAIT, view.wait_for(|v| v.peers.len() == self.n - 1)).await??;
        self.barrier("ready").await?;
        let plan = format!("Move adapter {i} to codec_core; retain wire v1");
        model
            .edit(
                agent,
                &format!("printf '%s' '{plan}' > \"$FREEHANDS_SESSION/shared.md\""),
                &[],
                "Plan adapter migration",
            )
            .await?;
        timeout(
            WAIT,
            view.wait_for(|v| {
                v.peers.iter().all(|p| {
                    p.markdown.starts_with("Move adapter ") && p.task == "Plan adapter migration"
                })
            }),
        )
        .await??;
        let file = format!("adapter{i}.sh");
        for round in 0..4 {
            let parallel = matches!(round, 1 | 2);
            let dir = format!("case{round}");
            let path = format!("{dir}/{file}");
            let script = format!(
                "set -e; cd {dir}; sed 's/legacy_codec/codec_core/g' {file} > {file}.new; mv {file}.new {file}; source core.sh; source {file}; test \"$(adapter{i} v1)\" = 'core:v1'"
            );
            self.barrier(&format!("ready-{round}")).await?;
            if !parallel && i > 0 {
                timeout(WAIT, async {
                    while !self.dir.join(format!("timing-{round}-{}", i - 1)).exists() {
                        sleep(Duration::from_millis(1)).await;
                    }
                })
                .await?;
            }
            let start = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_micros();
            let clock = Instant::now();
            model
                .edit(
                    agent,
                    &script,
                    &[path.clone(), format!("{path}.new")],
                    "Replace legacy codec and verify compatibility",
                )
                .await?;
            let end = start + clock.elapsed().as_micros();
            fs::write(
                self.dir.join(format!("timing-{round}-{i}")),
                serde_json::to_vec(&(start, end))?,
            )?;
            self.barrier(&format!("done-{round}")).await?;
            if i == 0 {
                let mut test = format!("set -e; cd {dir}; source core.sh");
                for j in 0..self.n {
                    test +=
                        &format!("; source adapter{j}.sh; test \"$(adapter{j} v1)\" = 'core:v1'");
                }
                model
                    .edit(agent, &test, &[], "Test integrated wire compatibility")
                    .await?;
            }
        }
        self.barrier("cleared").await?;
        drop(view);
        Ok(())
    }
}

pub(super) fn setup(dir: &std::path::Path, n: usize) -> Result<()> {
    for round in 0..4 {
        let root = dir.join("workspace").join(format!("case{round}"));
        fs::create_dir(&root)?;
        fs::write(
            root.join("core.sh"),
            "codec_core() { printf 'core:%s' \"$1\"; }\n",
        )?;
        for i in 0..n {
            fs::write(
                root.join(format!("adapter{i}.sh")),
                format!("adapter{i}() {{ legacy_codec \"$1\"; }}\n"),
            )?;
        }
    }
    Ok(())
}

pub(super) fn report(dir: &std::path::Path, n: usize) -> Result<()> {
    for round in 0..4 {
        let mut times = vec![];
        for i in 0..n {
            times.push(serde_json::from_slice::<(u64, u64)>(&fs::read(
                dir.join(format!("timing-{round}-{i}")),
            )?)?);
            ensure!(
                fs::read_to_string(dir.join(format!("workspace/case{round}/adapter{i}.sh")))?
                    == format!("adapter{i}() {{ codec_core \"$1\"; }}\n")
            );
        }
        let wall = times
            .iter()
            .map(|t| t.1)
            .max()
            .context("no measured turns")?
            - times
                .iter()
                .map(|t| t.0)
                .min()
                .context("no measured turns")?;
        let peak = times
            .iter()
            .map(|(t, _)| times.iter().filter(|(a, b)| a <= t && t < b).count())
            .max()
            .context("no measured turns")?;
        let parallel = matches!(round, 1 | 2);
        eprintln!("agents={n} parallel={parallel} end_to_end_us={wall} peak_turns={peak}");
        if !parallel {
            ensure!(peak == 1);
        }
    }
    Ok(())
}
