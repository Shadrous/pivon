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
                    output.push_str(&format!("{}\n", val));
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
}
