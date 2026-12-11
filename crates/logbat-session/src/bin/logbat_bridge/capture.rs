//! Source lifecycle for a client session. The host selects the recording directory.
use logbat_session::backend::{Backend, CaptureOptions, FileChange, SourceHandle, SourceState};
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn start(backend: &Backend, req: &Value, previous: Option<&SourceHandle>) -> Result<SourceHandle, String> {
    let string = |key: &str| {
        req[key].as_str().filter(|v| !v.is_empty()).ok_or_else(|| format!("缺少 {key}"))
    };
    let id = backend.status().revision.session;
    if req["kind"] == "file" {
        return backend.follow_reading_file_from(id, string("path")?, previous).map_err(|e| e.to_string());
    }
    let options = CaptureOptions {
        directory: PathBuf::from(string("directory")?),
        prefix: req["prefix"].as_str().unwrap_or("logbat").to_owned(),
        lines_per_part: req["linesPerPart"].as_u64().filter(|n| *n != 0),
    };
    let args = req["args"].as_array().ok_or("参数必须是字符串数组")?.iter()
        .map(|v| v.as_str().map(str::to_owned).ok_or("无效的命令参数"))
        .collect::<Result<Vec<_>, _>>()?;
    match string("kind")? {
        "adb" => backend.start_adb_capture_from(id, string("serial")?, &args, options, previous),
        "command" => backend.start_command_capture_from(id, string("program")?, &args, options, previous),
        _ => return Err("未知的日志来源".into()),
    }.map_err(|e| e.to_string())
}

pub fn status(handle: &SourceHandle, stop: bool) -> Value {
    let info = if stop { handle.stop_and_drain() } else { handle.status() };
    let (state, error) = match info.state {
        SourceState::Running => ("running", None),
        SourceState::Paused => ("paused", None),
        SourceState::Stopped => ("stopped", None),
        SourceState::Exited(Some(0)) => ("finished", None),
        SourceState::Exited(None) => ("failed", Some("进程异常终止，未返回退出码".to_owned())),
        SourceState::Exited(Some(code)) => ("failed", Some(format!("退出码 {code}"))),
        SourceState::Failed(e) => ("failed", Some(e.to_string())),
        SourceState::Blocked(e) => ("blocked", Some(e.to_string())),
    };
    let change = match info.last_change {
        Some(FileChange::Rotated) => Some("rotated"),
        Some(FileChange::Truncated) => Some("truncated"),
        Some(FileChange::RewrittenPrefix { .. }) => Some("rewritten"),
        None => None,
    };
    json!({"ok":true,"sourceKey":info.source,"sourceId":info.source.id.to_string(),"generation":info.source.generation,
        "change":change,"state":state,"error":error,"offset":info.cursor,
        "pendingBytes":info.pending_bytes,"canClose":handle.can_restart(),"directory":handle.capture_directory()})
}
