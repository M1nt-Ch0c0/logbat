//! Exercise the host's actual protocol, including failed edits, cursor scopes and byte exports.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn protocol() -> (impl FnMut(Value) -> Value, Child) {
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_logbat-bridge"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = bridge.stdin.take().unwrap();
    let mut output = BufReader::new(bridge.stdout.take().unwrap());
    let rpc = move |cmd: Value| {
        writeln!(input, "{cmd}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str::<Value>(&line).unwrap()
    };
    (rpc, bridge)
}

#[test]
fn desktop_protocol_isolates_tabs_and_preserves_export_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("样本 日志.log");
    let source = b"01-02 10:00:00.000  101  11 I Net   : timeout reach\r\n01-02 10:00:01.000  102  12 W Disk  : timeout ignore\n01-02 10:00:02.000  103  13 D SoloTag  : idle\n\xff\0";
    fs::write(&path, source).unwrap();
    let (mut rpc, mut bridge) = protocol();
    let opened = rpc(json!({"op":"open","paths":[path]}));
    assert_eq!(opened["total"], 4, "{opened}");
    let id = &opened["session"];
    let second = rpc(json!({"op":"open","paths":[path]}));
    assert_ne!(second["session"], *id);
    let result = rpc(
        json!({"op":"filter","session":id,"rules":[{"field":"msg","pattern":"^time(out)","regex":true},{"field":"tag","pattern":"disk","exclude":true}]}),
    );
    assert_eq!(result["matched"], 1, "{result}");
    assert_eq!(
        rpc(
            json!({"op":"filter","session":id,"rules":[{"field":"msg","pattern":"[","regex":true}]})
        )["ok"],
        false
    );
    assert_eq!(
        rpc(json!({"op":"bookmark","session":id,"id":2,"on":true}))["ok"],
        true
    );
    let page = rpc(json!({"op":"page","session":id,"scope":"withBookmarks","start":0,"limit":2}));
    assert_eq!(page["total"], 2, "{page}");
    assert_eq!(page["rows"][0]["msg"], "timeout reach");
    assert_eq!(page["rows"][1]["bookmarked"], true);
    assert_eq!(page["rows"][1]["id"], 2);
    let found = rpc(
        json!({"op":"find","session":id,"scope":"full","pattern":"IDLE","after":null,"backwards":true}),
    );
    assert_eq!(found["offset"], 2);
    assert!(
        rpc(json!({"op":"find","session":id,"scope":"filtered","pattern":"idle"}))["id"].is_null()
    );
    let out = dir.path().join("结果.log");
    assert_eq!(
        rpc(json!({"op":"export","session":id,"scope":"filtered","format":"msg","path":out}))
            ["bytes"],
        14
    );
    assert_eq!(fs::read(&out).unwrap(), b"timeout reach\n");
    assert_eq!(
        rpc(json!({"op":"export","session":id,"scope":"full","format":"source","path":out}))["ok"],
        true
    );
    assert_eq!(fs::read(&out).unwrap(), source);
    // The viewport can render rows before and after a wide line; full detail
    // reassembles the original bytes, even across a UTF-8 boundary.
    let wide_path = dir.path().join("wide.log");
    let wide = format!("{}🧭tail", "a".repeat(4095));
    fs::write(&wide_path, format!("{wide}\nfollow\n")).unwrap();
    let new = rpc(json!({"op":"open","paths":[wide_path]}));
    let wide_tab = &new["session"];
    let preview = rpc(json!({"op":"page","session":wide_tab,"scope":"full","start":0,"limit":2}));
    assert_eq!(preview["rows"][0]["truncated"], true);
    assert_eq!(preview["rows"][0]["raw"].as_str().unwrap().len(), 4095);
    assert_eq!(preview["rows"][1]["raw"], "follow");
    let segment = rpc(json!({"op":"lineChunk","session":wide_tab,"id":0,"offset":4095,"limit":8}));
    assert_eq!(segment["hex"], "f09fa7ad7461696c");
    assert_eq!(segment["next"], wide.len());

    let blank = rpc(json!({"op":"new"}));
    assert_eq!(blank["total"], 0);
    assert_eq!(
        rpc(json!({"op":"close","session":blank["session"]}))["ok"],
        true
    );

    assert_eq!(rpc(json!({"op":"close","session":id}))["ok"], true);
    assert_eq!(
        rpc(json!({"op":"page","session":id,"scope":"full","start":0,"limit":1}))["ok"],
        false
    );
    assert_eq!(
        rpc(
            json!({"op":"page","session":second["session"],"scope":"filtered","start":0,"limit":1})
        )["total"],
        4
    );
    drop(rpc);
    assert!(bridge.wait().unwrap().success());
}

fn wait_for_status(
    rpc: &mut dyn FnMut(Value) -> Value,
    session: &Value,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let timeout = Instant::now() + Duration::from_secs(5);
    loop {
        let status = rpc(json!({"op":"captureStatus","session":session}));
        assert_eq!(status["ok"], true, "{status}");
        if ready(&status) {
            return status;
        }
        assert!(Instant::now() < timeout, "last source state {status}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn capture_maps_pid_per_generation_and_recovers_after_terminal_reader_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.log");
    let line = "01-02 10:00:00.000  101  11 I Net   : message\n";
    fs::write(&path, line).unwrap();
    let (mut rpc, mut bridge) = protocol();
    let session = rpc(json!({"op":"new"}))["session"].clone();
    let start = json!({"op":"captureStart","session":session,"kind":"file","path":path});
    assert_eq!(rpc(start.clone())["ok"], true);
    let first = wait_for_status(&mut rpc, &session, |s| s["total"] == 1);
    let set = |key: &Value, name: &str| {
        json!({"op":"setProcesses","session":session,
        "sourceKey":key,"processes":{"101":name}})
    };
    assert_eq!(rpc(set(&first["sourceKey"], "old.process"))["ok"], true);
    fs::rename(&path, dir.path().join("first.log")).unwrap();
    fs::write(&path, line).unwrap();
    let second = wait_for_status(&mut rpc, &session, |s| s["total"] == 2);
    assert_eq!(first["sourceId"], second["sourceId"]);
    assert_ne!(first["generation"], second["generation"]);
    assert_eq!(rpc(set(&second["sourceKey"], "new.process"))["ok"], true);
    let invalid = json!({"id":first["sourceId"],"generation":"999999"});
    assert_eq!(rpc(set(&invalid, "wrong"))["ok"], false);
    let rows = rpc(json!({"op":"page","session":session,"scope":"full","start":0,"limit":3}));
    assert_eq!(rows["rows"][0]["process"], "old.process");
    assert_eq!(rows["rows"][1]["process"], "new.process");
    #[cfg(unix)]
    {
        fs::rename(&path, dir.path().join("second.log")).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();
        let failed = wait_for_status(&mut rpc, &session, |s| s["state"] == "failed");
        assert_eq!(failed["pendingBytes"], 0);
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"recovered\n").unwrap();
        assert_eq!(rpc(start)["ok"], true);
        let restored = wait_for_status(&mut rpc, &session, |s| s["total"] == 3);
        assert_eq!(restored["sourceId"], failed["sourceId"]);
        assert_eq!(
            restored["generation"].as_u64(),
            failed["generation"].as_u64().map(|g| g + 1)
        );
    }
    assert_eq!(rpc(json!({"op":"close","session":session}))["ok"], true);
    drop(rpc);
    assert!(bridge.wait().unwrap().success());
}
