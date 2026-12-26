//! The stdio loop goes on after input it cannot take, and answers nothing it must not.

use rust_motion_mcp::McpServer;
use serde_json::{json, Value};

/// The replies to `input`, followed by a ping, which has to be answered last.
fn serve(input: &[u8]) -> Vec<Value> {
    let ping = br#"{"jsonrpc":"2.0","id":99,"method":"ping"}"#;
    let input = [input, b"\n", ping, b"\n"].concat();
    let mut output = Vec::new();
    McpServer::new()
        .run_stdio(input.as_slice(), &mut output)
        .expect("the loop ends with the input");
    let mut replies: Vec<Value> = String::from_utf8(output)
        .expect("UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect();
    let pong = replies.pop().expect("a reply to the ping");
    assert_eq!(pong, json!({ "jsonrpc": "2.0", "id": 99, "result": {} }));
    replies
}

fn error_code(replies: &[Value]) -> i64 {
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["id"], Value::Null);
    replies[0]["error"]["code"].as_i64().expect("an error")
}

#[test]
fn a_line_that_is_not_utf8_is_a_parse_error() {
    assert_eq!(error_code(&serve(b"{\"x\":\"\xff\"}")), -32700);
}

#[test]
fn a_line_longer_than_a_project_can_be_is_refused() {
    let line = vec![b' '; 10 << 20];
    assert_eq!(error_code(&serve(&line)), -32600);
}

#[test]
fn a_notification_is_never_answered() {
    for method in [
        "notifications/cancelled",
        "notifications/progress",
        "no/such/notification",
        "resources/read",
    ] {
        let line = json!({ "jsonrpc": "2.0", "method": method, "params": {} }).to_string();
        assert_eq!(serve(line.as_bytes()), Vec::<Value>::new(), "{method}");
    }
}

#[test]
fn a_request_for_an_unknown_method_is_still_answered() {
    let replies = serve(br#"{"jsonrpc":"2.0","id":1,"method":"no/such/method"}"#);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["error"]["code"], -32601);
    // Neither is something that is not a message at all a notification.
    assert_eq!(error_code(&serve(b"{}")), -32601);
}
