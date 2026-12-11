use super::storage::{Charge, Class};
use super::version::Version;
use super::*;
use command_group::CommandGroup;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Record,
    Shell(String),
}
#[derive(Clone, Copy, Debug)]
pub struct TriggerMode {
    pub regex: bool,
    pub case_sensitive: bool,
    pub once: bool,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: u64,
    pub version: u64,
    pub name: String,
    pub pattern: String,
    pub action: Action,
    pub enabled: bool,
    pub mode: Option<TriggerMode>,
    pub(super) matcher: Option<Arc<regex::Regex>>,
    pub effective: Revision,
    pub(super) _allocation: Arc<Charge>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Completed(Option<i32>),
    Failed(String),
}
#[derive(Clone, Debug)]
pub struct JobInfo {
    pub row: RowId,
    pub rule: u64,
    pub rule_version: u64,
    pub state: JobState,
}
pub(super) struct Queued {
    pub info: JobInfo,
    action: Action,
    text: String,
    _charge: Charge,
}
impl Version {
    pub fn enqueue(
        &mut self,
        id: u64,
        r: super::index::Record,
        jobs: &mut Vec<Queued>,
    ) -> Result<()> {
        if !self.rules.values().any(|r| r.enabled) {
            return Ok(());
        }
        let stop = self.read_line(r, |bytes| {
            let line = String::from_utf8_lossy(bytes);
            let mut stop = None;
            let mut desktop_matched = false;
            for rule in self.rules.values().filter(|r| r.enabled) {
                if desktop_matched && rule.mode.is_some() {
                    continue;
                }
                let matches = rule.matcher.as_ref().map_or_else(
                    || line.contains(&rule.pattern),
                    |pattern| pattern.is_match(&line),
                );
                if !matches {
                    continue;
                }
                if let Some(mode) = rule.mode {
                    desktop_matched = true;
                    if mode.once {
                        stop = Some(rule.id)
                    }
                }
                let max = self.pool.limits().pending_jobs;
                if jobs.len() >= max {
                    return Err(Error::limit(
                        "pending_jobs",
                        jobs.len() as u64 + 1,
                        max as u64,
                    ));
                }
                let size = size_of::<Queued>()
                    + line.len()
                    + match &rule.action {
                        Action::Shell(s) => s.len(),
                        _ => 0,
                    };
                let charge = self.pool.reserve(Class::Directory, size as u64)?;
                jobs.push(Queued {
                    info: JobInfo {
                        row: self.row_id(id),
                        rule: rule.id,
                        rule_version: rule.version,
                        state: JobState::Queued,
                    },
                    text: line.to_string(),
                    action: rule.action.clone(),
                    _charge: charge,
                });
            }
            Ok(stop)
        })?;
        if let Some(id) = stop {
            // Only the transaction's private version is disarmed. A rejected batch
            // rolls back the rule state along with its queued action.
            let rule = Arc::make_mut(&mut self.rules).get_mut(&id).unwrap();
            rule.enabled = false;
            rule.version += 1;
            rule.effective = self.rev;
        }
        Ok(())
    }
}
pub(super) fn worker(host: Arc<Shared>) {
    loop {
        let job = {
            let mut state = host.lock();
            while state.pending.is_empty() && !host.is_closed() {
                state = host.changed.wait(state).unwrap();
            }
            if host.is_closed() {
                return;
            }
            let (idx, job) = state.pending.pop_front().unwrap();
            state.jobs[idx].state = JobState::Running;
            host.notify(&mut state);
            (idx, job)
        };
        let result = match &job.1.action {
            Action::Record => JobState::Completed(Some(0)),
            Action::Shell(script) => {
                execute(&host, script, &job.1.text).unwrap_or_else(JobState::Failed)
            }
        };
        let mut s = host.lock();
        s.jobs[job.0].state = result;
        host.notify(&mut s);
    }
}
fn execute(host: &Shared, script: &str, text: &str) -> std::result::Result<JobState, String> {
    #[cfg(unix)]
    let mut command = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script);
        c
    };
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("cmd.exe");
        use std::os::windows::process::CommandExt;
        // cmd /S removes exactly this outer pair; preserve quotes inside the caller's script.
        c.args(["/D", "/S", "/C"]).raw_arg(format!(r#""{script}""#));
        c
    };
    let mut child = command
        .env("LOG_LINE", text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .group_spawn()
        .map_err(|e| e.to_string())?;
    loop {
        let status = match child.try_wait() {
            Ok(s) => s,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        };
        if let Some(status) = status {
            return Ok(if status.success() {
                JobState::Completed(status.code())
            } else {
                JobState::Failed(status.to_string())
            });
        }
        if host.is_closed() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("session closed".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
