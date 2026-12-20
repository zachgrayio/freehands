//! Private, nonblocking wakeups. Never change the process umask to bind a
//! listener. Messages carry only hints: roster and bus remain authoritative.
use anyhow::Result;
use iceoryx2::prelude::{FileDescriptor, FileDescriptorBased, SynchronousMultiplexing};
use std::{
    io,
    os::{fd::AsRawFd, unix::net::UnixDatagram},
    path::{Path, PathBuf},
};

fn path(dir: &Path, instance: [u8; 16]) -> PathBuf {
    dir.join(format!("wake-{:032x}", u128::from_be_bytes(instance)))
}

#[derive(Debug)]
pub(crate) struct Wake {
    fd: FileDescriptor,
    socket: UnixDatagram,
    sender: UnixDatagram,
    path: PathBuf,
}
impl FileDescriptorBased for Wake {
    fn file_descriptor(&self) -> &FileDescriptor {
        &self.fd
    }
}
impl SynchronousMultiplexing for Wake {}
impl Drop for Wake {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
impl Wake {
    pub(crate) fn bind(instance: [u8; 16]) -> Result<Self> {
        // short_root verifies owner and mode 0700; the node instance is
        // unique even across concurrent reopens of the same session.
        let path = path(&super::short_root()?, instance);
        // Keep senders separate from the sockets being polled. Otherwise
        // concurrent A -> B and B -> A sends contend on both receive sockets.
        let sender = UnixDatagram::unbound()?;
        sender.set_nonblocking(true)?;
        let socket = UnixDatagram::bind(&path)?;
        // SAFETY: fd is a non-owning view, dropped before socket.
        let fd = unsafe { FileDescriptor::non_owning_new_unchecked(socket.as_raw_fd()) };
        let wake = Self {
            fd,
            socket,
            sender,
            path,
        };
        wake.socket.set_nonblocking(true)?;
        Ok(wake)
    }
    pub(crate) fn send(&self, instance: [u8; 16], id: usize) -> io::Result<()> {
        let target = path(self.path.parent().expect("absolute wake path"), instance);
        self.sender.send_to(&[id as u8], target).map(|_| ())
    }
    pub(crate) fn drain(&self, mut observe: impl FnMut(usize)) -> io::Result<()> {
        let mut buf = [0];
        for _ in 0..256 {
            match self.socket.recv(&mut buf) {
                Ok(1) => observe(buf[0] as usize),
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
