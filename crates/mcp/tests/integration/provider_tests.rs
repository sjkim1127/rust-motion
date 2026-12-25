//! The protocol handling serves whatever provides the tools, not only the editing session.

use rust_motion_mcp::tools::ToolDef;
use rust_motion_mcp::{McpServer, ToolProvider};
use serde_json::{json, Value};

/// A provider with one tool, which gives back its arguments.
struct Echo;

impl ToolProvider for Echo {
    fn server_name(&self) -> &str {
        "echo"
    }

    fn instructions(&self) -> &str {
        "Call echo."
    }

    fn tools(&self) -> Vec<ToolDef> {
        vec![ToolDef {
            name: "echo",
            description: "Give back the arguments.",
            input_schema: json!({ "type": "object" }),
        }]
    }

    fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, String> {
        match name {
            "echo" => Ok(arguments),
            _ => Err(format!("unknown tool '{name}'")),
        }
    }
}

#[test]
fn another_provider_is_served_over_the_same_protocol() {
    let request = |id: u32, method: &str, params: Value| {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    };
    let input = [
        request(1, "initialize", json!({})),
        request(2, "tools/list", json!({})),
        request(
            3,
            "tools/call",
            json!({ "name": "echo", "arguments": { "a": 1 } }),
        ),
        request(4, "tools/call", json!({ "name": "project_create" })),
        request(5, "resources/list", json!({})),
        request(6, "resources/read", json!({ "uri": "motion://project" })),
    ]
    .join("\n");

    let mut output = Vec::new();
    McpServer::with_provider(Echo)
        .run_stdio(input.as_bytes(), &mut output)
        .expect("the loop ends with the input");
    let replies: Vec<Value> = String::from_utf8(output)
        .expect("UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect();

    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "echo");
    assert_eq!(replies[0]["result"]["instructions"], "Call echo.");
    let tools = replies[1]["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "echo");
    assert_eq!(replies[2]["result"]["isError"], false);
    let echoed: Value = serde_json::from_str(
        replies[2]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("the result as JSON");
    assert_eq!(echoed, json!({ "a": 1 }));
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(
        replies[3]["result"]["content"][0]["text"],
        "Error: unknown tool 'project_create'"
    );
    assert_eq!(replies[4]["result"]["resources"], json!([]));
    assert_eq!(replies[5]["error"]["code"], -32602);
}
