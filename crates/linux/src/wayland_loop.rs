//! Wayland dispatch loops that other threads can wake with commands.
//!
//! Each Wayland-facing thread owns its event queue. Other threads talk to it
//! through a [`Mailbox`]; sending writes one byte to a socket pair so the
//! owning thread's `poll` returns even when the compositor is quiet.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
};

use rustix::event::{poll, PollFd, PollFlags};
use wayland_client::EventQueue;

/// The receiving thread has exited, so the command was not delivered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MailboxClosed;

impl std::fmt::Display for MailboxClosed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Wayland thread has exited")
    }
}

impl std::error::Error for MailboxClosed {}

/// Sending half of a command channel into a Wayland thread.
#[derive(Debug)]
pub struct Mailbox<T> {
    sender: Sender<T>,
    wake: Arc<UnixStream>,
}

impl<T> Clone for Mailbox<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            wake: Arc::clone(&self.wake),
        }
    }
}

impl<T> Mailbox<T> {
    /// Queue a command and wake the owning thread.
    ///
    /// # Errors
    /// Returns [`MailboxClosed`] when the owning thread has exited.
    pub fn send(&self, command: T) -> Result<(), MailboxClosed> {
        self.sender.send(command).map_err(|_| MailboxClosed)?;
        // A full socket buffer already guarantees a pending wakeup.
        let _ = (&*self.wake).write(&[1]);
        Ok(())
    }
}

/// Receiving half owned by the Wayland thread.
#[derive(Debug)]
pub(crate) struct Inbox<T> {
    receiver: Receiver<T>,
    wake: UnixStream,
}

impl<T> Inbox<T> {
    /// Take every queued command without blocking.
    pub(crate) fn drain(&self) -> Vec<T> {
        self.receiver.try_iter().collect()
    }
}

/// Create a connected mailbox and inbox.
pub(crate) fn mailbox<T>() -> io::Result<(Mailbox<T>, Inbox<T>)> {
    let (writer, reader) = UnixStream::pair()?;
    writer.set_nonblocking(true)?;
    reader.set_nonblocking(true)?;
    let (sender, receiver) = mpsc::channel();
    Ok((
        Mailbox {
            sender,
            wake: Arc::new(writer),
        },
        Inbox {
            receiver,
            wake: reader,
        },
    ))
}

/// Dispatch pending events, then sleep until the compositor or the inbox has work.
pub(crate) fn wait<State, T>(
    queue: &mut EventQueue<State>,
    state: &mut State,
    inbox: &Inbox<T>,
) -> io::Result<()> {
    queue.dispatch_pending(state).map_err(io::Error::other)?;
    queue.flush().map_err(io::Error::other)?;
    if let Some(guard) = queue.prepare_read() {
        let (wayland_ready, wake_ready) = {
            let connection_fd = guard.connection_fd();
            let mut fds = [
                PollFd::new(&connection_fd, PollFlags::IN),
                PollFd::new(&inbox.wake, PollFlags::IN),
            ];
            loop {
                match poll(&mut fds, None) {
                    Ok(_) => break,
                    Err(rustix::io::Errno::INTR) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            (!fds[0].revents().is_empty(), !fds[1].revents().is_empty())
        };
        if wayland_ready {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(error))
                    if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(io::Error::other(error)),
            }
        } else {
            drop(guard);
        }
        if wake_ready {
            let mut buffer = [0_u8; 64];
            while matches!((&inbox.wake).read(&mut buffer), Ok(count) if count > 0) {}
        }
    }
    queue.dispatch_pending(state).map_err(io::Error::other)?;
    Ok(())
}
