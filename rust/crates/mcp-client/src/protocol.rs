use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Tool definition advertised by an MCP server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpToolInfo {
    pub name: String,
    pub description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// Result of calling a tool on an MCP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolCallResult {
    #[serde(default)]
    pub content: Vec<McpContentItem>,
    #[serde(default, rename = "isError")]
    pub is_error: bool,
}

const MAX_OTHER_PREVIEW_CHARS: usize = 2_000;

fn format_bounded_json_preview(val: &Value, max_chars: usize) -> String {
    let raw = val.to_string();
    let mut chars = raw.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}... [truncated]")
    } else {
        preview
    }
}

impl McpToolCallResult {
    /// Format text content into a single string for tool output.
    pub fn to_output_string(&self) -> String {
        if self.content.is_empty() {
            return if self.is_error {
                "Tool execution failed with no error message.".to_string()
            } else {
                "Tool executed successfully with no output.".to_string()
            };
        }

        let mut output = String::new();
        for item in &self.content {
            match item {
                McpContentItem::Text { text } => {
                    output.push_str(text);
                    output.push('\n');
                }
                McpContentItem::Image { mime_type, .. } => {
                    output.push_str(&format!("[Image: {}]\n", mime_type));
                }
                McpContentItem::Resource { resource } => {
                    output.push_str(&format!("[Resource: {:?}]\n", resource));
                }
                McpContentItem::Other(val) => {
                    output.push_str(&format!(
                        "{}\n",
                        format_bounded_json_preview(val, MAX_OTHER_PREVIEW_CHARS)
                    ));
                }
            }
        }
        output.trim_end().to_string()
    }
}

/// Content items returned in tool call results.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpContentItem {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType", alias = "mime_type")]
        mime_type: String,
    },
    Resource {
        resource: Value,
    },
    #[serde(untagged)]
    Other(Value),
}

/// JSON-RPC 2.0 Request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    pub fn new(id: u64, method: &str, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(Value::from(id)),
            method: method.to_string(),
            params,
        }
    }

    pub fn notification(method: &str, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: None,
            method: method.to_string(),
            params,
        }
    }
}

/// JSON-RPC 2.0 Response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

/// JSON-RPC 2.0 Error object
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jsonrpc_request_serialization() {
        let req = JsonRpcRequest::new(1, "tools/list", None);
        let val = serde_json::to_value(&req).unwrap();
        assert_eq!(val["jsonrpc"], "2.0");
        assert_eq!(val["id"], 1);
        assert_eq!(val["method"], "tools/list");
    }

    #[test]
    fn test_mcp_tool_call_result_formatting() {
        let res = McpToolCallResult {
            content: vec![
                McpContentItem::Text {
                    text: "Hello from tool".to_string(),
                },
                McpContentItem::Text {
                    text: "Second line".to_string(),
                },
            ],
            is_error: false,
        };
        assert_eq!(res.to_output_string(), "Hello from tool\nSecond line");
    }

    #[test]
    fn test_image_content_item_mime_type_round_trip() {
        let raw = r#"{"type":"image","data":"abc","mimeType":"image/png"}"#;
        let item: McpContentItem = serde_json::from_str(raw).unwrap();
        match &item {
            McpContentItem::Image { data, mime_type } => {
                assert_eq!(data, "abc");
                assert_eq!(mime_type, "image/png");
            }
            other => panic!("expected Image variant, got {:?}", other),
        }

        let round_trip = serde_json::to_value(&item).unwrap();
        assert_eq!(
            round_trip,
            serde_json::json!({
                "type": "image",
                "data": "abc",
                "mimeType": "image/png"
            })
        );

        let snake_case = r#"{"type":"image","data":"xyz","mime_type":"image/jpeg"}"#;
        let item_alias: McpContentItem = serde_json::from_str(snake_case).unwrap();
        match item_alias {
            McpContentItem::Image { data, mime_type } => {
                assert_eq!(data, "xyz");
                assert_eq!(mime_type, "image/jpeg");
            }
            other => panic!("expected Image variant, got {:?}", other),
        }
    }

    #[test]
    fn test_other_content_item_output_is_bounded() {
        let huge = "a".repeat(5_000);
        let res = McpToolCallResult {
            content: vec![McpContentItem::Other(serde_json::json!({
                "type": "custom",
                "payload": huge
            }))],
            is_error: false,
        };
        let out = res.to_output_string();
        assert!(out.ends_with("... [truncated]"));
        assert!(out.chars().count() <= MAX_OTHER_PREVIEW_CHARS + "... [truncated]".len());
    }
}
