//! Read command output while the process runs. Explicit stops terminate the owned
//! process group so an inheriting child cannot keep the stdout reader blocked.

use command_group::{CommandGroup, GroupChild};
use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

#[derive(Default)]
pub struct CommandOutput {
    child: Option<GroupChild>,
    reader: Option<JoinHandle<io::Result<()>>>,
    pending: Arc<Mutex<Vec<u8>>>,
}

impl CommandOutput {
    pub fn start(program: &str, args: &[String]) -> io::Result<Self> {
        let mut child = Command::new(program)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .group_spawn()?;
        let mut stdout = child.inner().stdout.take().expect("piped stdout");
        let mut command = Self::default();
        command.child = Some(child);
        let pending = Arc::clone(&command.pending);
        command.reader = Some(thread::Builder::new().spawn(move || {
            let mut block = [0; 8192];
            loop {
                match stdout.read(&mut block) {
                    Ok(0) => return Ok(()),
                    Ok(n) => pending
                        .lock()
                        .expect("stdout buffer")
                        .extend_from_slice(&block[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
        })?);
        Ok(command)
    }

    /// Consume just the bytes delivered since the last poll.
    pub fn poll(&mut self) -> io::Result<Vec<u8>> {
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| reader.is_finished())
        {
            self.join_reader()?;
        }
        if self.reader.is_none() {
            if let Some(child) = self.child.as_mut() {
                if child.try_wait()?.is_some() {
                    self.child = None;
                }
            }
        }
        Ok(self.take_pending())
    }

    pub fn stop(&mut self) -> io::Result<Vec<u8>> {
        if let Some(child) = self.child.as_mut() {
            child.kill()?;
            child.wait()?;
            self.child = None;
        }
        self.join_reader()?;
        Ok(self.take_pending())
    }

    fn join_reader(&mut self) -> io::Result<()> {
        if let Some(reader) = self.reader.take() {
            reader
                .join()
                .map_err(|_| io::Error::other("stdout reader panicked"))??;
        }
        Ok(())
    }

    pub fn pending_bytes(&self) -> u64 {
        self.pending.lock().expect("stdout buffer").len() as u64
    }

    fn take_pending(&mut self) -> Vec<u8> {
        std::mem::take(&mut *self.pending.lock().expect("stdout buffer"))
    }
}

impl Drop for CommandOutput {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
