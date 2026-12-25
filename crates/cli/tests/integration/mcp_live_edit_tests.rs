//! `rust-motion mcp`: an agent edits a project over MCP on stdio while the preview server shows
//! it over HTTP and WebSocket. These tests drive the built binary.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use futures_util::{Stream, StreamExt};
use rust_motion_cli::studio::session::default_project;
use rust_motion_project::Project;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    connect_async, tungstenite::Message as WsMessage, MaybeTlsStream, WebSocketStream,
};

/// Only stops a broken server from hanging a test, so it is generous.
const TIMEOUT: Duration = Duration::from_secs(120);

const TOOLS: [&str; 6] = [
    "preview_frame",
    "project_edit",
    "project_get",
    "project_redo",
    "project_save",
    "project_undo",
];

/// A directory with a small project file in it.
fn project_dir() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.rust_motion.json");
    let mut project = default_project();
    project.settings.width = 160;
    project.settings.height = 90;
    project.settings.duration = 60;
    project.save(&path).unwrap();
    (dir, path)
}

fn mcp_command(project: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rust-motion"));
    command.args(["mcp", "--project"]).arg(project);
    command
}

/// A running `rust-motion mcp`. Every line it writes to stdout has to be a JSON-RPC message.
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
    stderr_reader: Option<thread::JoinHandle<()>>,
    next_id: u64,
}

impl Mcp {
    fn start(project: &Path) -> Self {
        Self::spawn(mcp_command(project))
    }

    fn spawn(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("rust-motion starts");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = channel();
        thread::spawn(move || {
            for line in stdout.lines() {
                let line = line.expect("stdout is UTF-8");
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut error_output = child.stderr.take().unwrap();
        let stderr = Arc::new(Mutex::new(String::new()));
        let collected = Arc::clone(&stderr);
        let stderr_reader = thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(read @ 1..) = error_output.read(&mut chunk) {
                collected
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&chunk[..read]));
            }
        });
        Self {
            child,
            stdin,
            lines,
            stderr,
            stderr_reader: Some(stderr_reader),
            next_id: 0,
        }
    }

    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    fn send_line(&mut self, line: &str) {
        self.send_bytes(format!("{line}\n").as_bytes());
    }

    fn send_bytes(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(bytes).expect("the server reads stdin");
        stdin.flush().unwrap();
    }

    fn read_reply(&mut self) -> Value {
        let line = self.lines.recv_timeout(TIMEOUT).unwrap_or_else(|error| {
            panic!("no reply ({error}); stderr:\n{}", self.stderr());
        });
        json_rpc(&line)
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send_line(
            &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        );
        let reply = self.read_reply();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    /// The `result` of a tool call.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let reply = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        assert!(reply["result"].is_object(), "{reply}");
        reply["result"].clone()
    }

    /// The JSON a successful tool call returns.
    fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], false, "{result}");
        let text = result["content"][0]["text"].as_str().expect("text content");
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
    }

    /// The message of a failed tool call.
    fn fail(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"]
            .as_str()
            .expect("text content")
            .to_string()
    }

    /// The PNG `preview_frame` returns, decoded.
    fn preview(&mut self, arguments: Value) -> image::RgbaImage {
        let result = self.call("preview_frame", arguments);
        assert_eq!(result["isError"], false, "{result}");
        let content = result["content"].as_array().expect("content");
        assert_eq!(content.len(), 2, "{result}");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        let png = BASE64
            .decode(content[1]["data"].as_str().expect("image data"))
            .expect("Base64");
        image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .expect("a PNG")
            .to_rgba8()
    }

    /// The preview URL, as `project_get` gives it.
    fn url(&mut self) -> String {
        self.ok("project_get", json!({}))["preview_url"]
            .as_str()
            .expect("preview_url")
            .to_string()
    }

    /// Wait for the process to end by itself.
    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the server did not end; stderr:\n{}",
                self.stderr()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Close stdin, then check that the process succeeds and wrote nothing but JSON-RPC.
    /// Returns all it wrote to stderr.
    fn finish(mut self) -> String {
        drop(self.stdin.take());
        self.ended()
    }

    /// The same checks for a process that was made to end some other way.
    fn ended(mut self) -> String {
        let status = self.wait();
        assert!(status.success(), "{status}; stderr:\n{}", self.stderr());
        while let Ok(line) = self.lines.recv_timeout(TIMEOUT) {
            json_rpc(&line);
        }
        if let Some(reader) = self.stderr_reader.take() {
            reader.join().expect("stderr is read");
        }
        self.stderr()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn json_rpc(line: &str) -> Value {
    let message: Value = serde_json::from_str(line)
        .unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {line:?}"));
    assert_eq!(message["jsonrpc"], "2.0", "{line}");
    message
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Connect as the browser does, and take the state sent on connecting.
async fn watch(url: &str) -> Socket {
    let address = url.strip_prefix("http://").expect("an HTTP URL");
    let (mut socket, _) = connect_async(format!("ws://{address}/ws"))
        .await
        .expect("the preview server accepts a WebSocket");
    next_update(&mut socket).await;
    socket
}

/// The next `project_updated`, skipping preview frames.
async fn next_update<S>(socket: &mut S) -> Value
where
    S: Stream<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let message = socket.next().await.expect("socket open").expect("read");
            if let WsMessage::Text(text) = message {
                let value: Value = serde_json::from_str(&text).expect("JSON message");
                if value["type"] == "project_updated" {
                    return value;
                }
            }
        }
    })
    .await
    .expect("no project_updated")
}

/// The arguments of `project_edit` that set the title.
fn title(title: &str) -> Value {
    json!({ "ops": [{ "op": "patch_props", "patch": { "title": title } }] })
}

/// Change the project as the person in the browser does.
async fn in_the_browser(url: &str, action: &str, body: Value) {
    let response = reqwest::Client::new()
        .post(format!("{url}/api/project/{action}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    assert!(status.is_success(), "{action}: {status}");
}

async fn http_project(url: &str) -> Value {
    reqwest::get(format!("{url}/api/project"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[test]
fn initialize_and_tool_list() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);

    let initialized = mcp.request("initialize", json!({ "protocolVersion": "2024-11-05" }));
    let result = &initialized["result"];
    assert_eq!(result["protocolVersion"], "2024-11-05");
    assert_eq!(result["serverInfo"]["name"], "Rust Motion live editor");
    assert!(result["capabilities"]["tools"].is_object());
    let instructions = result["instructions"].as_str().unwrap();
    for word in [
        "project_get",
        "project_edit",
        "preview_frame",
        "project_save",
        "expected_revision",
    ] {
        assert!(instructions.contains(word), "{word}: {instructions}");
    }

    mcp.send_line(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string());
    let listed = mcp.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, TOOLS);
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(!tool["description"].as_str().unwrap().is_empty(), "{tool}");
    }

    let save = tools.iter().find(|t| t["name"] == "project_save").unwrap();
    let force = save["inputSchema"]["properties"]["force"]["description"]
        .as_str()
        .unwrap();
    assert!(
        force.contains("discards") && force.contains("on disk"),
        "{force}"
    );
    mcp.finish();
}

/// One operation of every kind, in an order in which all of them apply.
fn one_of_each_operation(project: &Project) -> Vec<Value> {
    let clip = |id: &str| json!({ "id": id, "composition": "HelloWorld", "start": 0, "duration": 30, "props": {} });
    vec![
        json!({ "op": "replace_project", "project": project }),
        json!({ "op": "set_composition", "composition": "HelloWorld" }),
        json!({ "op": "set_props", "props": { "title": "Set" } }),
        json!({ "op": "patch_props", "patch": { "title": "Patched" } }),
        json!({ "op": "update_settings", "duration": 90, "fps": 24.0, "crf": null }),
        json!({ "op": "add_track", "id": "a" }),
        json!({ "op": "add_track", "id": "b" }),
        json!({ "op": "add_clip", "track_id": "a", "clip": clip("one") }),
        json!({ "op": "add_clip", "track_id": "a", "clip": clip("two") }),
        json!({ "op": "update_clip", "track_id": "a", "clip_id": "one", "duration": 45,
                "props_patch": { "title": "Clip" } }),
        json!({ "op": "move_clip", "from_track_id": "a", "to_track_id": "b", "clip_id": "one",
                "start": 10 }),
        json!({ "op": "remove_clip", "track_id": "a", "clip_id": "two" }),
        json!({ "op": "remove_track", "track_id": "a" }),
        json!({ "op": "upsert_event", "id": "beat", "frame": 12 }),
        json!({ "op": "upsert_event", "id": "drop", "frame": 24 }),
        json!({ "op": "remove_event", "id": "drop" }),
    ]
}

#[tokio::test]
async fn the_edit_tool_describes_every_operation() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let listed = mcp.request("tools/list", json!({}));
    let edit = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "project_edit")
        .unwrap()
        .clone();
    let variants = edit["inputSchema"]["properties"]["ops"]["items"]["anyOf"]
        .as_array()
        .expect("one schema per operation");
    let op_of = |variant: &Value| {
        variant["properties"]["op"]["const"]
            .as_str()
            .expect("op constant")
            .to_string()
    };

    // The same operations the HTTP API lists.
    let url = mcp.url();
    let compositions: Value = reqwest::get(format!("{url}/api/compositions"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut listed_ops: Vec<String> = compositions["edit_ops"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op.as_str().unwrap().to_string())
        .collect();
    let mut described: Vec<String> = variants.iter().map(op_of).collect();
    listed_ops.sort();
    described.sort();
    assert_eq!(described, listed_ops);
    let description = edit["description"].as_str().unwrap();
    for op in &described {
        assert!(description.contains(op.as_str()), "{op}: {description}");
    }

    // The schema of each operation matches what the server accepts.
    let ops = one_of_each_operation(&Project::load(&project).unwrap());
    let mut used: Vec<String> = Vec::new();
    for op in &ops {
        let name = op["op"].as_str().unwrap();
        let variant = variants.iter().find(|v| op_of(v) == name).unwrap();
        assert_eq!(variant["additionalProperties"], false, "{name}");
        for key in op.as_object().unwrap().keys() {
            assert!(
                variant["properties"].get(key).is_some(),
                "{name}: {key} is not in the schema"
            );
        }
        for key in variant["required"].as_array().unwrap() {
            assert!(
                op.get(key.as_str().unwrap()).is_some(),
                "{name}: {key} is required by the schema"
            );
        }
        used.push(name.to_string());
    }
    used.sort();
    used.dedup();
    assert_eq!(used, described, "every operation is tried");

    let edited = mcp.ok("project_edit", json!({ "ops": ops }));
    assert_eq!(edited["revision"], 1);
    let state = mcp.ok("project_get", json!({}));
    assert_eq!(state["project"]["props"], json!({ "title": "Patched" }));
    assert_eq!(state["project"]["settings"]["duration"], 90);
    assert_eq!(state["project"]["tracks"][0]["id"], "b");
    assert_eq!(state["project"]["tracks"][0]["clips"][0]["start"], 10);
    assert_eq!(
        state["project"]["events"],
        json!([{ "id": "beat", "frame": 12 }])
    );
    mcp.finish();
}

#[tokio::test]
async fn an_edit_made_over_mcp_reaches_the_browser() {
    let (_dir, project) = project_dir();
    let before = std::fs::read(&project).unwrap();
    let mut mcp = Mcp::start(&project);

    let state = mcp.ok("project_get", json!({}));
    assert_eq!(state["revision"], 0);
    assert_eq!(state["dirty"], false);
    assert_eq!(state["project_path"], project.display().to_string());
    assert_eq!(state["project"]["settings"]["width"], 160);
    assert!(state["compositions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|composition| composition["id"] == "HelloWorld"));
    let url = state["preview_url"].as_str().unwrap().to_string();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let deadline = Instant::now() + TIMEOUT;
    while !mcp.stderr().contains(&url) {
        assert!(Instant::now() < deadline, "stderr: {}", mcp.stderr());
        thread::sleep(Duration::from_millis(20));
    }

    // The page a person opens.
    let page = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(page.contains("new WebSocket"), "{page}");
    let mut browser = watch(&url).await;

    let edited = mcp.ok(
        "project_edit",
        json!({
            "expected_revision": 0,
            "ops": [
                { "op": "add_track", "id": "main" },
                { "op": "patch_props", "patch": { "title": "Live" } },
            ],
        }),
    );
    assert_eq!(edited["revision"], 1);
    assert_eq!(edited["dirty"], true);
    assert_eq!(edited["can_undo"], true);
    assert_eq!(edited["can_redo"], false);

    let update = next_update(&mut browser).await;
    assert_eq!(update["revision"], 1);
    assert_eq!(update["project"]["tracks"][0]["id"], "main");
    assert_eq!(update["project"]["props"]["title"], "Live");

    let over_http = http_project(&url).await;
    assert_eq!(over_http["revision"], 1);
    assert_eq!(over_http["dirty"], true);
    assert_eq!(over_http["project"], update["project"]);
    assert_eq!(
        mcp.ok("project_get", json!({}))["project"],
        update["project"]
    );
    assert_eq!(
        std::fs::read(&project).unwrap(),
        before,
        "an edit is not saved"
    );

    // An edit made in the browser is seen over MCP.
    let response = reqwest::Client::new()
        .post(format!("{url}/api/project/undo"))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let state = mcp.ok("project_get", json!({}));
    assert_eq!(state["revision"], 2);
    let stale = mcp.fail(
        "project_edit",
        json!({ "expected_revision": 1, "ops": [{ "op": "add_track", "id": "late" }] }),
    );
    assert!(stale.contains("[conflict]"), "{stale}");

    // The process ends with a browser still connected.
    mcp.finish();
}

#[tokio::test]
async fn undo_redo_and_save() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let url = mcp.url();
    let mut browser = watch(&url).await;

    let nothing = mcp.fail("project_undo", json!({}));
    assert!(nothing.contains("[nothing_to_undo]"), "{nothing}");
    let nothing = mcp.fail("project_redo", json!({}));
    assert!(nothing.contains("[nothing_to_redo]"), "{nothing}");

    assert_eq!(mcp.ok("project_edit", title("One"))["revision"], 1);
    assert_eq!(next_update(&mut browser).await["revision"], 1);

    let stale = mcp.fail("project_undo", json!({ "expected_revision": 0 }));
    assert!(stale.contains("[conflict]"), "{stale}");
    let undone = mcp.ok("project_undo", json!({ "expected_revision": 1 }));
    assert_eq!(undone["revision"], 2);
    assert_eq!(undone["can_redo"], true);
    let update = next_update(&mut browser).await;
    assert_eq!(update["revision"], 2);
    assert_eq!(update["project"]["props"], json!({}));

    let redone = mcp.ok("project_redo", json!({}));
    assert_eq!(redone["revision"], 3);
    let update = next_update(&mut browser).await;
    assert_eq!(update["project"]["props"]["title"], "One");

    let saved = mcp.ok("project_save", json!({}));
    assert_eq!(saved["path"], project.display().to_string());
    assert_eq!(saved["revision"], 3);
    assert_eq!(saved["dirty"], false);
    let update = next_update(&mut browser).await;
    assert_eq!(update["dirty"], false);
    assert_eq!(Project::load(&project).unwrap().props["title"], "One");

    // Someone else writes the file.
    let mut theirs = Project::load(&project).unwrap();
    theirs.props = json!({ "title": "Theirs" });
    theirs.save(&project).unwrap();
    mcp.ok("project_edit", title("Two"));
    let refused = mcp.fail("project_save", json!({}));
    assert!(refused.contains("[file_changed]"), "{refused}");
    assert!(refused.contains("ask the person"), "{refused}");
    assert_eq!(Project::load(&project).unwrap().props["title"], "Theirs");

    // Saving elsewhere is not possible: only the launch file is written.
    let elsewhere = project.with_file_name("elsewhere.json");
    let refused = mcp.fail("project_save", json!({ "path": elsewhere }));
    assert!(refused.contains("path"), "{refused}");
    assert!(!elsewhere.exists());

    mcp.ok("project_save", json!({ "force": true }));
    assert_eq!(Project::load(&project).unwrap().props["title"], "Two");
    mcp.finish();
}

#[test]
fn the_preview_follows_edits() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);

    let before = mcp.preview(json!({ "frame": 10 }));
    assert_eq!(before.dimensions(), (160, 90));
    mcp.ok(
        "project_edit",
        json!({ "ops": [{
            "op": "patch_props",
            "patch": { "background_start": "#ff0000", "background_end": "#ff0000" },
        }] }),
    );
    let after = mcp.preview(json!({ "frame": 10 }));
    assert_ne!(before, after);
    let [red, green, blue, _] = after.get_pixel(1, 1).0;
    assert!(red > 200 && green < 40 && blue < 40, "{red} {green} {blue}");

    mcp.ok("project_undo", json!({}));
    assert_eq!(mcp.preview(json!({ "frame": 10 })), before);

    // Without arguments it is frame 0, and a large picture is scaled down.
    assert_eq!(mcp.preview(json!({})).dimensions(), (160, 90));
    assert_eq!(
        mcp.preview(json!({ "max_side": 64 })).dimensions(),
        (64, 36)
    );

    let outside = mcp.fail("preview_frame", json!({ "frame": 60 }));
    assert!(outside.contains("0..=59"), "{outside}");
    for arguments in [
        json!({ "frame": -1 }),
        json!({ "max_side": 63 }),
        json!({ "max_side": 4097 }),
        json!({ "time": 1 }),
    ] {
        mcp.fail("preview_frame", arguments);
    }

    // A project that cannot be drawn is an error, and the server goes on.
    mcp.ok(
        "project_edit",
        json!({ "ops": [{ "op": "set_composition", "composition": "NoSuchThing" }] }),
    );
    let unknown = mcp.fail("preview_frame", json!({}));
    assert!(
        unknown.contains("[render_failed]") && unknown.contains("NoSuchThing"),
        "{unknown}"
    );
    mcp.ok("project_undo", json!({}));
    assert_eq!(mcp.preview(json!({ "frame": 10 })), before);
    mcp.finish();
}

#[tokio::test]
async fn a_bad_operation_is_an_error_that_changes_nothing() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let url = mcp.url();
    let mut browser = watch(&url).await;
    let before = mcp.ok("project_get", json!({}));

    let add = json!({ "op": "add_track", "id": "a" });
    for (bad, expected) in [
        (
            json!({ "op": "remove_clip", "track_id": "a", "clip_id": "missing" }),
            "[invalid_op]",
        ),
        (
            json!({ "op": "add_track", "id": "b", "extra": 1 }),
            "ops[1]",
        ),
        (json!({ "op": "no_such_op" }), "ops[1]"),
        (json!({ "op": "add_clip", "track_id": "a" }), "ops[1]"),
        (json!(["add_track", "b"]), "ops[1]"),
        (
            json!({ "op": "update_settings", "duration": 0 }),
            "[validation_failed]",
        ),
        (
            json!({ "op": "update_settings", "width": 100_000 }),
            "[limit_exceeded]",
        ),
    ] {
        let error = mcp.fail("project_edit", json!({ "ops": [add, bad] }));
        assert!(error.contains(expected), "{bad}: {error}");
    }
    for arguments in [
        json!({}),
        json!({ "ops": [] }),
        json!({ "ops": add }),
        json!({ "ops": [add], "expected": 0 }),
        json!({ "ops": [add], "expected_revision": "0" }),
        json!([add]),
    ] {
        mcp.fail("project_edit", arguments);
    }
    let unknown = mcp.fail("project_delete", json!({}));
    assert!(unknown.contains("project_delete"), "{unknown}");

    assert_eq!(mcp.ok("project_get", json!({})), before);
    mcp.ok("project_edit", json!({ "ops": [add] }));
    // Nothing was published for the calls that failed.
    assert_eq!(next_update(&mut browser).await["revision"], 1);
    mcp.finish();
}

#[test]
fn stdout_carries_only_json_rpc_until_stdin_closes() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);

    mcp.send_line("this is not JSON");
    let reply = mcp.read_reply();
    assert_eq!(reply["error"]["code"], -32700, "{reply}");
    mcp.send_line("");
    mcp.send_line(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string());
    // The next line on stdout answers this request: nothing else was written.
    assert!(mcp.request("ping", json!({}))["result"].is_object());
    assert_eq!(
        mcp.request("resources/list", json!({}))["result"]["resources"],
        json!([])
    );
    let missing = mcp.request("resources/read", json!({ "uri": "motion://project" }));
    assert_eq!(missing["error"]["code"], -32602, "{missing}");
    mcp.preview(json!({}));
    mcp.finish();
}

#[test]
fn a_missing_project_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("absent.rust_motion.json");
    let output = mcp_command(&project).stdin(Stdio::null()).output().unwrap();

    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to load project") && stderr.contains("absent.rust_motion.json"),
        "{stderr}"
    );
    assert!(!project.exists());
}

#[test]
fn a_port_in_use_is_an_error() {
    let (_dir, project) = project_dir();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let output = mcp_command(&project)
        .args(["--port", &port])
        .stdin(Stdio::null())
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(&port), "{stderr}");
}

#[tokio::test]
async fn the_preview_server_refuses_callers_from_elsewhere() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let url = mcp.url();
    let client = reqwest::Client::new();
    for (name, value) in [
        ("Host", "attacker.example"),
        ("Origin", "http://attacker.example"),
    ] {
        let status = client
            .get(format!("{url}/api/project"))
            .header(name, value)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, reqwest::StatusCode::FORBIDDEN, "{name}: {value}");
    }
    mcp.finish();
}

/// The browser is started with none of the server's stdio, so that it can neither write into the
/// protocol nor eat requests.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn open_starts_a_browser_that_cannot_touch_the_protocol() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, project) = project_dir();
    let opener = dir.path().join(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    std::fs::write(
        &opener,
        "#!/bin/sh\necho browser noise\nread -r stolen\nprintf '%s;%s' \"$1\" \"$stolen\" > \"$OPENED.part\"\nmv \"$OPENED.part\" \"$OPENED\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();
    let opened = dir.path().join("opened");
    let path = std::env::join_paths(
        std::iter::once(dir.path().to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let mut command = mcp_command(&project);
    command
        .arg("--open")
        .env("PATH", path)
        .env("OPENED", &opened);
    let mut mcp = Mcp::spawn(command);
    let url = mcp.url();
    let deadline = Instant::now() + TIMEOUT;
    while !opened.exists() {
        assert!(Instant::now() < deadline, "stderr: {}", mcp.stderr());
        thread::sleep(Duration::from_millis(20));
    }
    // It was given the URL, and read nothing from stdin.
    assert_eq!(std::fs::read_to_string(&opened).unwrap(), format!("{url};"));
    mcp.finish();
}

/// Undo takes back the newest change, whoever made it, and a later edit drops what was taken
/// back for good. So an agent may not undo what it has not been shown.
#[tokio::test]
async fn undo_and_redo_leave_changes_the_agent_has_not_seen() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let url = mcp.url();
    mcp.ok("project_edit", title("Agent"));
    let subtitle = json!({ "ops": [{ "op": "patch_props", "patch": { "subtitle": "Person" } }] });
    in_the_browser(&url, "ops", subtitle).await;

    let refused = mcp.fail("project_undo", json!({}));
    assert!(
        refused.contains("[conflict]") && refused.contains("project_get"),
        "{refused}"
    );
    let state = http_project(&url).await;
    assert_eq!(state["revision"], 2);
    assert_eq!(state["project"]["props"]["subtitle"], "Person");

    // Having read the change, the agent may take it back.
    mcp.ok("project_get", json!({}));
    assert_eq!(mcp.ok("project_undo", json!({}))["revision"], 3);

    in_the_browser(&url, "undo", json!({})).await;
    let refused = mcp.fail("project_redo", json!({}));
    assert!(refused.contains("[conflict]"), "{refused}");
    assert_eq!(http_project(&url).await["revision"], 4);

    // Naming the revision is a choice made knowingly.
    mcp.ok("project_redo", json!({ "expected_revision": 4 }));
    mcp.ok("project_undo", json!({}));
    mcp.finish();
}

#[tokio::test]
async fn replacements_built_on_a_stale_read_are_refused() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let url = mcp.url();
    let clip =
        json!({ "id": "c", "composition": "HelloWorld", "start": 0, "duration": 30, "props": {} });
    mcp.ok(
        "project_edit",
        json!({ "ops": [
            { "op": "add_track", "id": "v" },
            { "op": "add_clip", "track_id": "v", "clip": clip },
        ] }),
    );
    let stale = mcp.ok("project_get", json!({}))["project"].clone();
    let subtitle = json!({ "ops": [{ "op": "patch_props", "patch": { "subtitle": "Person" } }] });
    in_the_browser(&url, "ops", subtitle).await;

    let replacements = [
        json!({ "op": "replace_project", "project": stale }),
        json!({ "op": "set_props", "props": { "title": "Agent" } }),
        json!({ "op": "update_clip", "track_id": "v", "clip_id": "c", "props": {} }),
    ];
    let all_refused = |mcp: &mut Mcp| {
        for replacement in &replacements {
            let batch = json!({ "ops": [{ "op": "add_track", "id": "never" }, replacement] });
            let refused = mcp.fail("project_edit", batch);
            assert!(refused.contains("[conflict]"), "{replacement}: {refused}");
        }
    };
    all_refused(&mut mcp);
    assert_eq!(http_project(&url).await["revision"], 2);

    // A change that replaces nothing applies, and does not count as reading the person's.
    mcp.ok(
        "project_edit",
        json!({ "ops": [{ "op": "add_track", "id": "late" }] }),
    );
    all_refused(&mut mcp);
    // Nor does a picture, which does not show what is in the project.
    mcp.preview(json!({}));
    all_refused(&mut mcp);
    let state = http_project(&url).await;
    assert_eq!(state["revision"], 3);
    assert_eq!(state["project"]["props"]["subtitle"], "Person");

    mcp.ok("project_get", json!({}));
    for replacement in &replacements[1..] {
        mcp.ok("project_edit", json!({ "ops": [replacement] }));
    }
    mcp.finish();
}

#[test]
fn a_line_that_is_not_utf8_is_answered_and_the_session_goes_on() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    mcp.ok("project_edit", title("Kept"));
    mcp.send_bytes(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\",\"x\":\"\xff\"}\n");
    let reply = mcp.read_reply();
    assert_eq!(reply["error"]["code"], -32700, "{reply}");
    let state = mcp.ok("project_get", json!({}));
    assert_eq!(state["project"]["props"]["title"], "Kept");
    mcp.finish();
}

#[test]
fn an_overlong_line_is_refused_and_the_session_goes_on() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let ping = |length: usize| {
        let padding = "a".repeat(length);
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"x":"{padding}"}}}}"#)
    };
    // As much as the HTTP API takes for a project.
    mcp.send_line(&ping(8 << 20));
    let reply = mcp.read_reply();
    assert!(reply["result"].is_object(), "{}", reply["error"]);

    mcp.send_line(&ping(10 << 20));
    let reply = mcp.read_reply();
    assert_eq!(reply["error"]["code"], -32600, "{}", reply["result"]);
    assert_eq!(reply["id"], Value::Null);
    assert!(mcp.request("ping", json!({}))["result"].is_object());
    mcp.finish();
}

#[test]
fn notifications_are_not_answered() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    for (method, params) in [
        ("notifications/cancelled", json!({ "requestId": 1 })),
        ("notifications/roots/list_changed", json!({})),
        ("notifications/progress", json!({ "progress": 1 })),
        ("no/such/notification", json!({})),
        ("resources/read", json!({ "uri": "motion://project" })),
    ] {
        mcp.send_line(&json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string());
    }
    // The next line on stdout answers this request.
    assert!(mcp.request("ping", json!({}))["result"].is_object());
    mcp.finish();
}

/// The files of a directory, by name.
fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn unsaved_edits_go_to_a_new_file_beside_the_project() {
    let (dir, project) = project_dir();

    // Nothing is left unsaved: untouched, saved, or edited and undone.
    Mcp::start(&project).finish();
    let mut mcp = Mcp::start(&project);
    mcp.ok("project_edit", title("Saved"));
    mcp.ok("project_save", json!({}));
    mcp.finish();
    let mut mcp = Mcp::start(&project);
    mcp.ok("project_edit", title("Undone"));
    mcp.ok("project_undo", json!({}));
    mcp.finish();
    assert_eq!(files(dir.path()), ["live.rust_motion.json"]);

    let before = std::fs::read(&project).unwrap();
    for (round, name) in [
        (1, "live.unsaved.rust_motion.json"),
        (2, "live.unsaved-2.rust_motion.json"),
    ] {
        let mut mcp = Mcp::start(&project);
        let url = mcp.url();
        mcp.ok("project_edit", title(&format!("Agent {round}")));
        let subtitle = format!("Person {round}");
        let edit = json!({ "ops": [{ "op": "patch_props", "patch": { "subtitle": subtitle } }] });
        in_the_browser(&url, "ops", edit).await;
        let stderr = mcp.finish();

        let kept = dir.path().join(name);
        assert!(stderr.contains(name), "{stderr}");
        let props = Project::load(&kept).unwrap().props;
        assert_eq!(props["title"], format!("Agent {round}"));
        assert_eq!(props["subtitle"], subtitle);
        assert_eq!(std::fs::read(&project).unwrap(), before);
    }
    let first = dir.path().join("live.unsaved.rust_motion.json");
    assert_eq!(Project::load(first).unwrap().props["title"], "Agent 1");
}

#[cfg(unix)]
#[test]
fn unsaved_edits_are_kept_when_the_process_is_told_to_stop() {
    for signal in ["-TERM", "-INT"] {
        let (dir, project) = project_dir();
        let mut mcp = Mcp::start(&project);
        mcp.ok("project_edit", title(signal));
        let sent = Command::new("kill")
            .args([signal, &mcp.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        mcp.ended();
        let kept = dir.path().join("live.unsaved.rust_motion.json");
        assert_eq!(Project::load(kept).unwrap().props["title"], signal);
    }
}

#[tokio::test]
async fn the_built_in_page_says_when_the_server_is_gone() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let url = mcp.url();
    let page = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(page.contains("ws.onclose"), "{page}");
    assert!(page.contains(r#"id="lost""#), "{page}");
    mcp.finish();
}

#[test]
fn project_get_gives_the_props_of_each_composition() {
    let (_dir, project) = project_dir();
    let mut mcp = Mcp::start(&project);
    let state = mcp.ok("project_get", json!({}));
    let compositions = state["compositions"].as_array().expect("compositions");
    let ids: Vec<&str> = compositions
        .iter()
        .map(|composition| composition["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, rust_motion_cli::built_in_registry().ids());

    let hello = compositions
        .iter()
        .find(|composition| composition["id"] == "HelloWorld")
        .unwrap();
    let props = hello["props"].as_array().expect("props");
    assert!(
        props.contains(
            &json!({ "name": "title", "type": "string", "default": "Hello Rust Motion" })
        ),
        "{hello}"
    );
    // Every listed prop shows in the preview.
    let plain = mcp.preview(json!({ "frame": 20 }));
    for prop in props {
        let value = if prop["type"] == "color" {
            "#12ab34"
        } else {
            "Changed"
        };
        let patch = json!({ prop["name"].as_str().unwrap(): value });
        mcp.ok(
            "project_edit",
            json!({ "ops": [{ "op": "patch_props", "patch": patch }] }),
        );
        assert_ne!(mcp.preview(json!({ "frame": 20 })), plain, "{prop}");
        mcp.ok("project_undo", json!({}));
    }
    mcp.finish();
}
