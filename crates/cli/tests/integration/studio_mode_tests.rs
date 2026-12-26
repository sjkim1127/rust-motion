//! Which of its two modes `studio --project` starts in, and what each refuses of the other.

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use clap::CommandFactory;
use futures_util::{SinkExt, StreamExt};
use reqwest::{header, Method, StatusCode};
use rust_motion_cli::studio::{serve_studio, session::default_project};
use rust_motion_cli::Cli;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error as WsError, Message};

/// Generous: it only keeps a broken studio from hanging the test.
const PATIENCE: Duration = Duration::from_secs(60);

/// The routes that only a project has, with the method a client uses on each.
const PROJECT_ROUTES: [(Method, &str); 7] = [
    (Method::GET, "/api/project"),
    (Method::GET, "/api/frame?frame=0"),
    (Method::GET, "/api/compositions"),
    (Method::POST, "/api/project/ops"),
    (Method::POST, "/api/project/undo"),
    (Method::POST, "/api/project/redo"),
    (Method::POST, "/api/project/save"),
];

fn scene() -> String {
    json!({
        "viewport": { "width": 160, "height": 90 },
        "nodes": [ { "id": "block", "shape": { "type": "box", "size": [1.0, 1.0, 1.0] } } ]
    })
    .to_string()
}

fn project() -> String {
    let mut project = default_project();
    project.settings.width = 160;
    project.settings.height = 90;
    serde_json::to_string(&project).unwrap()
}

/// A file called `name` that holds `text`, in a folder of its own.
fn file(name: &str, text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, text).unwrap();
    (dir, path)
}

async fn listen() -> (tokio::net::TcpListener, SocketAddr) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Serve `project` on a free port for the rest of the test.
async fn start(project: Option<&Path>) -> SocketAddr {
    let (listener, address) = listen().await;
    let project = project.map(Path::to_path_buf);
    tokio::spawn(async move {
        serve_studio(listener, project.as_deref()).await.unwrap();
    });
    address
}

/// The error that `studio --project <path>` stops with. Fails the test if it starts.
async fn refusal(path: &Path) -> String {
    let (listener, _) = listen().await;
    match tokio::time::timeout(PATIENCE, serve_studio(listener, Some(path))).await {
        Ok(Err(error)) => {
            let error = error.to_string();
            let name = path.display().to_string();
            assert!(error.contains(&name), "{error} does not name {name}");
            error
        }
        Ok(Ok(())) => panic!("the studio stopped without an error"),
        Err(_) => panic!("the studio started on {}", path.display()),
    }
}

/// The status of a request and its JSON answer, or `Null` if the answer is not JSON.
async fn ask(address: SocketAddr, method: Method, path: &str) -> (StatusCode, Value) {
    let response = reqwest::Client::new()
        .request(method, format!("http://{address}{path}"))
        .send()
        .await
        .unwrap();
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
}

async fn get(address: SocketAddr, path: &str) -> (StatusCode, Value) {
    ask(address, Method::GET, path).await
}

/// The scene studio's state, once it has looked at the file.
async fn first_view(address: SocketAddr) -> Value {
    let started = Instant::now();
    loop {
        let (status, state) = get(address, "/api/scene").await;
        assert_eq!(status, StatusCode::OK, "{state}");
        if state["revision"].as_u64() > Some(0) {
            return state;
        }
        assert!(started.elapsed() < PATIENCE, "still at {state}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_project_in_a_json_file_is_edited_not_drawn() {
    let (_dir, path) = file("video.json", &project());
    let address = start(Some(&path)).await;

    let (status, body) = get(address, "/api/project").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["composition"], "HelloWorld");

    let edit = json!({ "ops": [{ "op": "add_track", "id": "main" }] });
    let client = reqwest::Client::new();
    let url = format!("http://{address}/api/project");
    let edited = client.post(format!("{url}/ops")).json(&edit).send().await;
    assert_eq!(edited.unwrap().status(), StatusCode::OK);
    let saved = client.post(format!("{url}/save")).send().await;
    assert_eq!(saved.unwrap().status(), StatusCode::OK);
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(on_disk["tracks"][0]["id"], "main");
}

#[tokio::test]
async fn a_scene_document_is_drawn_whatever_its_name() {
    let (_dir, path) = file("shot.txt", &scene());
    let address = start(Some(&path)).await;

    let view = first_view(address).await;
    assert_eq!(
        (&view["error"], &view["has_frame"]),
        (&Value::Null, &json!(true))
    );
    let (status, state) = get(address, "/api/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["mode"], "scene");
    assert_eq!(state["project"], path.display().to_string());
    assert_eq!(state["revision"], 1);
}

#[tokio::test]
async fn project_endpoints_do_not_act_in_scene_mode() {
    let (_dir, path) = file("scene.json", &scene());
    let address = start(Some(&path)).await;
    first_view(address).await;

    for (method, route) in PROJECT_ROUTES {
        let (status, body) = ask(address, method.clone(), route).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {route}: {body}");
        assert_eq!(body["code"], "scene_mode", "{method} {route}: {body}");
        assert_eq!(body["ok"], false, "{method} {route}: {body}");
    }

    let url = format!("ws://{address}/ws");
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let ops = json!([{ "op": "add_track", "id": "main" }]);
    for message in [
        json!({ "type": "apply_ops", "request_id": "edit", "ops": ops }),
        json!({ "type": "save", "request_id": "save", "force": true }),
    ] {
        socket
            .send(Message::Text(message.to_string().into()))
            .await
            .unwrap();
        // The scene itself is announced too.
        let reply = tokio::time::timeout(PATIENCE, async {
            loop {
                let text = socket.next().await.expect("open").expect("read");
                let value: Value = serde_json::from_str(text.to_text().unwrap()).unwrap();
                if value["type"] != "scene" {
                    return value;
                }
            }
        })
        .await
        .expect("an edit must be answered, not ignored");
        assert_eq!(reply["type"], "error", "{reply}");
        assert_eq!(reply["code"], "scene_mode", "{reply}");
        assert_eq!(reply["request_id"], message["request_id"], "{reply}");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), scene());
}

#[tokio::test]
async fn scene_endpoints_do_not_mislead_in_project_mode() {
    let (_dir, path) = file("video.rust_motion.json", &project());
    for project in [None, Some(path.as_path())] {
        let address = start(project).await;
        for route in ["/api/scene", "/api/scene/frame.png"] {
            let (status, body) = get(address, route).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
            assert_eq!(body["code"], "project_mode", "{route}: {body}");
        }
    }
}

#[tokio::test]
async fn each_page_reloads_when_the_studio_changed_mode() {
    let (_dir, path) = file("scene.json", &scene());
    for (project, other) in [
        (Some(path.as_path()), "if (message.type !== \"scene\")"),
        (None, "msg.type === 'scene'"),
    ] {
        let address = start(project).await;
        let page = reqwest::get(format!("http://{address}/"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(page.contains(other), "{other}");
        assert!(page.contains("location.reload()"), "{other}");
        // Only a page that connects again hears from a restarted studio.
        for reconnect in ["function connect()", "setTimeout(connect, 1000)"] {
            assert!(page.contains(reconnect), "{other}: {reconnect}");
        }
    }
}

#[tokio::test]
async fn a_file_that_cannot_be_read_stops_the_studio() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("scene.json");
    refusal(&missing).await;
    let error = refusal(dir.path()).await;
    assert!(error.contains("not a file"), "{error}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_fifo_or_a_file_without_read_permission_stops_the_studio() {
    use std::os::unix::fs::PermissionsExt as _;

    let (dir, path) = file("locked.json", &scene());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it all the same, and then there is nothing to check.
    if std::fs::read(&path).is_err() {
        refusal(&path).await;
    }

    let fifo = dir.path().join("fifo.json");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());
    let error = refusal(&fifo).await;
    assert!(error.contains("not a file"), "{error}");
}

#[tokio::test]
async fn a_file_that_is_not_a_json_object_stops_the_studio() {
    for text in ["", "{ not json", "[]", "\"scene\"", "let scene = #{};"] {
        let (_dir, path) = file("scene.json", text);
        let error = refusal(&path).await;
        assert!(error.contains("not a JSON object"), "{text:?}: {error}");
    }
}

#[tokio::test]
async fn a_file_that_could_be_either_or_neither_stops_the_studio() {
    for (text, reason) in [
        ("{}", "neither"),
        (r#"{ "version": 1 }"#, "neither"),
        (r#"{ "composition": "HelloWorld", "nodes": [] }"#, "both"),
    ] {
        let (_dir, path) = file("scene.json", text);
        let error = refusal(&path).await;
        assert!(error.contains(reason), "{text}: {error}");
    }
}

#[tokio::test]
async fn an_invalid_project_stops_the_studio() {
    let (_dir, path) = file("video.json", r#"{ "composition": "HelloWorld" }"#);
    let error = refusal(&path).await;
    assert!(error.contains("failed to load project"), "{error}");
}

#[tokio::test]
async fn a_broken_scene_document_starts_the_studio_and_shows_its_error() {
    let (_dir, path) = file("scene.json", r#"{ "nodes": 5 }"#);
    let address = start(Some(&path)).await;

    let view = first_view(address).await;

    let error = view["error"].as_str().expect("an error");
    assert!(error.starts_with("[parse]"), "{error}");
    assert_eq!(view["has_frame"], false);
}

#[tokio::test]
async fn every_route_of_a_scene_studio_is_guarded() {
    let (_dir, path) = file("scene.json", &scene());
    let address = start(Some(&path)).await;
    let client = reqwest::Client::new();
    let rebound = format!("attacker.example:{}", address.port());

    let pages = ["/", "/api/status", "/api/scene", "/api/scene/frame.png"];
    let routes = pages
        .map(|route| (Method::GET, route))
        .into_iter()
        .chain(PROJECT_ROUTES)
        .chain([(Method::GET, "/no/such/route")]);
    for (method, route) in routes {
        for (name, value) in [
            (header::HOST, rebound.as_str()),
            (header::ORIGIN, "http://localhost:1"),
            (header::ORIGIN, "null"),
        ] {
            let response = client
                .request(method.clone(), format!("http://{address}{route}"))
                .header(name.clone(), value)
                .send()
                .await
                .unwrap();
            let status = response.status();
            assert_eq!(status, StatusCode::FORBIDDEN, "{route} {name}: {value}");
        }
    }

    let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("host", rebound.parse().unwrap());
    match tokio_tungstenite::connect_async(request).await {
        Err(WsError::Http(response)) => assert_eq!(response.status(), 403),
        other => panic!("a foreign host was not refused: {other:?}"),
    }

    // A forwarded port is let in, as for a project.
    let forwarded = client
        .get(format!("http://{address}/api/status"))
        .header(header::HOST, "localhost:8000")
        .header(header::ORIGIN, "http://localhost:8000")
        .send()
        .await
        .unwrap();
    assert_eq!(forwarded.status(), StatusCode::OK);
}

#[test]
fn studio_project_help_names_both_kinds() {
    let command = Cli::command();
    let help = command
        .find_subcommand("studio")
        .unwrap()
        .get_arguments()
        .find(|argument| argument.get_id() == "project")
        .unwrap()
        .get_help()
        .unwrap()
        .to_string();
    assert!(help.contains(".rust_motion.json"), "{help}");
    assert!(help.contains("3D scene document"), "{help}");
    assert!(help.contains("must exist"), "{help}");
}
