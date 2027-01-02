//! The outer header must be checked before interpreting the archive. The
//! returned reference cannot outlive the transport sample that owns it.
use super::state::PROTOCOL;
use anyhow::{Result, ensure};
use rkyv::{Archive, Serialize, rancor::Error, util::AlignedVec};

const HEADER: usize = 16;
pub(super) const LIMIT: usize = 64 * 1024;
const MAGIC: &[u8; 4] = b"FHIO";
type Id = [u8; 16];

#[derive(Archive, Serialize, rkyv::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub title: String,
    pub phase: String,
    pub task: String,
    pub outbox_md: Option<String>,
    pub edited: Vec<String>,
    pub share_transcript: bool,
}

#[derive(Archive, Serialize, rkyv::Deserialize, Clone, Debug)]
pub(super) enum Message {
    Hello {
        join: Id,
        reply_to: Option<Id>,
        epoch: u64,
        generation: u64,
        snapshot: Snapshot,
    },
    Status(Snapshot),
    Edited {
        epoch: u64,
        generation: u64,
        files: Vec<String>,
        before: String,
        after: String,
        summary: String,
    },
    Note {
        to: Option<Id>,
        text: String,
    },
    Bye {
        reason: Option<String>,
    },
    Relay {
        request: Id,
        target: Id,
        to: Option<Id>,
        text: String,
    },
    ContextReq {
        request: Id,
        target: Id,
        include_recent: bool,
    },
    ContextRes {
        request: Id,
        target: Id,
        epoch: u64,
        generation: u64,
        latest_seq: u64,
        snapshot: Snapshot,
        active_paths: Vec<String>,
        notes: Vec<String>,
        excerpts: Vec<String>,
    },
}

#[derive(Archive, Serialize, rkyv::Deserialize, Clone, Debug)]
pub(super) struct Envelope {
    pub workspace: Id,
    pub session: Id,
    pub instance: Id,
    pub seq: u64,
    pub kind: Message,
}

pub(super) fn encode(message: &Envelope) -> Result<AlignedVec<16>> {
    let mut bytes = AlignedVec::<16>::new();
    bytes.resize(HEADER, 0);
    let mut bytes = rkyv::api::high::to_bytes_in::<_, Error>(message, bytes)?;
    ensure!(bytes.len() <= LIMIT, "Peer message too large");
    let len = (bytes.len() - HEADER) as u32;
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4..6].copy_from_slice(&PROTOCOL.to_le_bytes());
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    Ok(bytes)
}

fn decode(bytes: &[u8], workspace: Id, recipient: Id, rpc: bool) -> Result<&ArchivedEnvelope> {
    ensure!(
        bytes.as_ptr().align_offset(16) == 0,
        "Misaligned peer sample"
    );
    ensure!(
        (HEADER..=LIMIT).contains(&bytes.len()),
        "Invalid peer sample size"
    );
    ensure!(
        &bytes[..4] == MAGIC && bytes[4..6] == PROTOCOL.to_le_bytes(),
        "Incompatible peer version"
    );
    ensure!(
        bytes[6..8] == [0; 2] && bytes[12..16] == [0; 4],
        "Unsupported peer header"
    );
    ensure!(
        bytes[8..12] == ((bytes.len() - HEADER) as u32).to_le_bytes(),
        "Invalid peer payload length"
    );
    let envelope = rkyv::access::<ArchivedEnvelope, Error>(&bytes[HEADER..])?;
    ensure!(envelope.workspace == workspace, "Different workspace");
    use ArchivedMessage::{ContextReq, ContextRes, Hello, Note, Relay, Status};
    let snapshot = match &envelope.kind {
        Relay { target, .. } | ContextReq { target, .. } | ContextRes { target, .. } => {
            ensure!(rpc && *target == recipient, "Misrouted peer RPC");
            if let ContextRes {
                snapshot, excerpts, ..
            } = &envelope.kind
            {
                ensure!(
                    excerpts.iter().map(|s| s.len()).sum::<usize>() <= 8192,
                    "Private excerpt too large"
                );
                Some(snapshot)
            } else {
                None
            }
        }
        kind => {
            ensure!(!rpc, "Unexpected broadcast on peer RPC");
            match kind {
                Hello { snapshot, .. } | Status(snapshot) => Some(snapshot),
                // Directed notes advance every subscriber's sequence. Filter
                // the recipient before updating the local inbox, not here.
                Note { text, .. } => {
                    ensure!(!text.is_empty() && text.len() <= 1024, "Invalid peer note");
                    None
                }
                _ => None,
            }
        }
    };
    if let Some(note) = snapshot.and_then(|s| s.outbox_md.as_ref()) {
        ensure!(note.len() <= 1024, "Shared Markdown too large");
    }
    Ok(envelope)
}

pub(super) fn receive(bytes: &[u8], workspace: Id, recipient: Id, rpc: bool) -> Result<Envelope> {
    Ok(rkyv::deserialize::<Envelope, Error>(decode(
        bytes, workspace, recipient, rpc,
    )?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot() -> Snapshot {
        Snapshot {
            title: String::new(),
            phase: String::new(),
            task: String::new(),
            outbox_md: Some("Plan".into()),
            edited: vec![],
            share_transcript: false,
        }
    }
    fn frame(kind: Message) -> Result<AlignedVec<16>> {
        encode(&Envelope {
            workspace: [1; 16],
            session: [2; 16],
            instance: [3; 16],
            seq: 17,
            kind,
        })
    }

    #[test]
    fn wire_header_and_bytecheck() -> Result<()> {
        let read = |v: &[u8]| decode(v, [1; 16], [4; 16], false).is_ok();
        let bytes = frame(Message::Status(snapshot()))?;
        assert!(read(&bytes));
        assert!(decode(&bytes, [0; 16], [4; 16], false).is_err());
        assert!(!read(&bytes[1..]));
        assert!(!read(&bytes[..15]));
        for index in [0, 4, 6, 8, 12] {
            let mut invalid = bytes.clone();
            invalid[index] ^= 1;
            assert!(!read(&invalid));
        }
        let mut corrupt = bytes;
        corrupt[HEADER..].fill(255);
        assert!(!read(&corrupt));
        let mut huge = snapshot();
        huge.outbox_md = Some("x".repeat(1025));
        assert!(!read(&frame(Message::Status(huge))?));
        assert!(
            frame(Message::Note {
                to: None,
                text: "x".repeat(LIMIT)
            })
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn routing_separates_rpc_and_bus() -> Result<()> {
        let id = [4; 16];
        for msg in [
            Message::Hello {
                join: id,
                reply_to: None,
                epoch: 1,
                generation: 2,
                snapshot: snapshot(),
            },
            Message::Edited {
                epoch: 1,
                generation: 2,
                files: vec!["a".into()],
                before: "b".into(),
                after: "a".into(),
                summary: "edit".into(),
            },
            Message::Note {
                to: Some(id),
                text: "hello".into(),
            },
            Message::Bye { reason: None },
            Message::ContextReq {
                request: id,
                target: id,
                include_recent: true,
            },
            Message::ContextRes {
                request: id,
                target: id,
                epoch: 1,
                generation: 2,
                latest_seq: 1,
                snapshot: snapshot(),
                active_paths: vec![],
                notes: vec![],
                excerpts: vec!["private".into()],
            },
        ] {
            let rpc = matches!(msg, Message::ContextReq { .. } | Message::ContextRes { .. });
            let bytes = frame(msg)?;
            let envelope = decode(&bytes, [1; 16], id, rpc)?;
            assert_eq!(envelope.seq.to_native(), 17);
            assert!(decode(&bytes, [1; 16], id, !rpc).is_err());
            if rpc {
                assert!(decode(&bytes, [1; 16], [8; 16], true).is_err());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn protocol_two_archive_vectors() -> Result<()> {
    let mut frames = include_str!("archive.hex").lines();
    let snapshot = Snapshot {
        title: "Long session title".into(),
        phase: "editing".into(),
        task: "abcdefgh".into(),
        outbox_md: Some("🌱 Plan".into()),
        edited: vec!["a".into(), "src/main.blood".into()],
        share_transcript: true,
    };
    let id = [4; 16];
    let target = [5; 16];
    for kind in [
        Message::Hello {
            join: id,
            reply_to: Some(target),
            epoch: 1,
            generation: 2,
            snapshot: snapshot.clone(),
        },
        Message::Status(snapshot.clone()),
        Message::Edited {
            epoch: 1,
            generation: 2,
            files: vec!["src/lib.rs".into(), "b".into()],
            before: "before".into(),
            after: "after".into(),
            summary: "new content".into(),
        },
        Message::Note {
            to: Some(target),
            text: "hello".into(),
        },
        Message::Bye {
            reason: Some("leaving".into()),
        },
        Message::Relay {
            request: id,
            target,
            to: None,
            text: "a".repeat(80),
        },
        Message::ContextReq {
            request: id,
            target,
            include_recent: true,
        },
        Message::ContextRes {
            request: id,
            target,
            epoch: 1,
            generation: 2,
            latest_seq: 3,
            snapshot,
            active_paths: vec!["a".into()],
            notes: vec!["before after".into()],
            excerpts: vec!["use this path".into(), "text".into()],
        },
        Message::Status(Snapshot::default()),
    ] {
        let rpc = matches!(
            kind,
            Message::ContextReq { .. } | Message::ContextRes { .. } | Message::Relay { .. }
        );
        let bytes = encode(&Envelope {
            workspace: [1; 16],
            session: [2; 16],
            instance: [3; 16],
            seq: 17,
            kind,
        })?;
        receive(&bytes, [1; 16], target, rpc)?;
        use std::fmt::Write;
        let mut encoded = String::new();
        for b in bytes.iter() {
            write!(encoded, "{b:02x}")?;
        }
        assert_eq!(frames.next(), Some(encoded.as_str()));
    }
    assert!(frames.next().is_none());
    Ok(())
}
