use serde_json::Value;

pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
}

pub struct ToolResult {
    pub name: String,
    pub output: String,
    pub success: bool,
}

pub struct ToolRegistry {
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {}
    }
    
    pub fn register(&mut self) {
        todo!("Register tool")
    }
    
    pub fn get(&self) {
        todo!("Get tool")
    }
}
