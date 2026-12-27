//! Adapt only the in-process Agent calls. The model, phase barriers, timing,
//! workspace checks and view predicates are identical on both targets.
use anyhow::{Context, Result, ensure};
use freehands::{
    agent::{Agent as Reference, Control},
    auth::{Auth, Settings},
    peer::PeerView,
    session::{Mode, Session, undo::Snapshots},
};
use std::{path::Path, process::Stdio, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{mpsc, watch},
    task::JoinHandle,
};

pub(super) enum Agent {
    Rust(Box<Reference>),
    Blood(Box<Participant>),
}

pub(super) struct Participant {
    child: Child,
    input: ChildStdin,
    view: watch::Receiver<PeerView>,
    replies: mpsc::Receiver<String>,
    reader: JoinHandle<Result<()>>,
}

impl Participant {
    async fn open(
        exe: std::ffi::OsString,
        home: &Path,
        root: &Path,
        url: &str,
        resume: Option<&str>,
    ) -> Result<(Agent, String)> {
        let mut child = Command::new(exe)
            .current_dir(root)
            .arg("participant")
            .arg(home)
            .arg(url)
            .arg(resume.unwrap_or_default())
            .env("OPENAI_API_KEY", "test-only")
            .env("FREEHANDS_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().context("participant stdin")?;
        let mut lines = BufReader::new(child.stdout.take().context("participant stdout")?).lines();
        let (publish, view) = watch::channel(PeerView::default());
        let (reply, mut replies) = mpsc::channel(1);
        // Keep draining public snapshots while the model or a barrier is blocked.
        let reader = tokio::spawn(async move {
            while let Some(line) = lines.next_line().await? {
                if line.starts_with('[') {
                    let peers = serde_json::from_str(&line)?;
                    publish.send_replace(PeerView {
                        peers,
                        ..Default::default()
                    });
                } else {
                    reply.send(line).await?;
                }
            }
            Ok(())
        });
        let sid = replies.recv().await.context("participant failed to join")?;
        if sid == "refused" {
            drop(input);
            let status = child.wait().await?;
            reader.await??;
            ensure!(status.success(), "crash on refusal: {status}");
            anyhow::bail!("participant refused membership");
        }
        uuid::Uuid::parse_str(&sid)?;
        if let Some(id) = resume {
            ensure!(id == sid, "did not resume the same session");
        }
        Ok((
            Agent::Blood(Box::new(Self {
                child,
                input,
                view,
                replies,
                reader,
            })),
            sid,
        ))
    }
    async fn send(&mut self, operation: &str) -> Result<()> {
        self.input
            .write_all(format!("{operation}\n").as_bytes())
            .await?;
        ensure!(
            self.replies.recv().await.as_deref() == Some("ok"),
            "participant failed: {operation}"
        );
        Ok(())
    }
}

impl Agent {
    pub(super) async fn join(
        home: &Path,
        root: &Path,
        url: String,
        resume: Option<&str>,
    ) -> Result<(Self, String)> {
        if option_env!("FH_BLOOD_STRESS").is_some() {
            let exe = std::env::var_os("FH_STRESS_PARTICIPANT").context("participant path")?;
            return Participant::open(exe, home, root, &url, resume).await;
        }
        let settings = Settings::new(home.into(), url, Auth::Api, Some("test-only".into()))?;
        let mut session = Session::open(
            home,
            root,
            Mode::Local,
            "model".into(),
            "low".into(),
            resume,
        )?;
        if resume.is_none() {
            session.save().await?;
        }
        let sid = session.meta.id.clone();
        let mut agent = Reference::new(settings, session, String::new());
        agent
            .join_workspace()
            .await
            .context("participant refused membership")?;
        Ok((Self::Rust(Box::new(agent)), sid))
    }
    pub(super) fn peer_view(&self) -> Option<watch::Receiver<PeerView>> {
        match self {
            Self::Rust(a) => a.peer_view(),
            Self::Blood(b) => Some(b.view.clone()),
        }
    }
    pub(super) async fn peers(&mut self, arg: &str) -> Result<()> {
        match self {
            Self::Rust(a) => {
                a.peers(arg).await?;
                Ok(())
            }
            Self::Blood(b) => b.send(arg).await,
        }
    }
    pub(super) async fn turn(&mut self, text: &str, checkpoint: Option<&str>) -> Result<()> {
        let a = match self {
            Self::Rust(a) => a,
            Self::Blood(b) => {
                return b
                    .send(if checkpoint.is_some() { text } else { "plan" })
                    .await;
            }
        };
        let (mut control, _events) = Control::new();
        let turn = if let Some(label) = checkpoint {
            let checkpoint = Arc::new(
                Snapshots::new(&a.session)?
                    .checkpoint_for(label, true)
                    .await?,
            );
            control.workspace = Some(watch::channel(Some(checkpoint.clone())).1);
            Some(checkpoint)
        } else {
            None
        };
        a.turn(text, &control).await?;
        if let Some(turn) = turn {
            turn.finish().await?;
        }
        Ok(())
    }
    pub(super) async fn restore(
        &mut self,
        file: &str,
        apply: impl AsyncFnOnce() -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Rust(a) => {
                a.restore(vec![file.to_owned()], async |_| apply().await)
                    .await
            }
            Self::Blood(b) => {
                b.send(&format!("reserve {file}")).await?;
                apply().await?;
                b.send(&format!("complete {file}")).await
            }
        }
    }
    pub(super) async fn stop(self) -> Result<()> {
        if let Self::Blood(mut b) = self {
            drop(b.input);
            let status = b.child.wait().await?;
            b.reader.await??;
            ensure!(status.success(), "participant exit: {status}");
        }
        Ok(())
    }
}
