use crate::Tool;
use async_trait::async_trait;
use chrono::{Local, Utc};
use serde_json::json;

/// Native tool for retrieving the host computer's current real-world date and time.
pub struct GetCurrentTimeTool;

#[async_trait]
impl Tool for GetCurrentTimeTool {
    fn name(&self) -> &str {
        "get_current_time"
    }

    fn description(&self) -> &str {
        "Get the current real-world local and UTC date, day of week, and precise time from the system clock."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {},
            "required": []
        })
    }

    fn is_mutating(&self) -> bool {
        false
    }

    async fn execute(&self, _args: serde_json::Value) -> anyhow::Result<String> {
        let local_now = Local::now();
        let utc_now = Utc::now();

        let local_formatted = local_now
            .format("%A, %B %d, %Y %I:%M:%S %p (%Z)")
            .to_string();
        let utc_formatted = utc_now.format("%Y-%m-%d %H:%M:%S UTC").to_string();

        Ok(format!(
            "Current Local Time: {}\nUTC Time: {}",
            local_formatted, utc_formatted
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_get_current_time() {
        let tool = GetCurrentTimeTool;
        let res = tool.execute(json!({})).await.unwrap();
        assert!(res.contains("Current Local Time:"));
        assert!(res.contains("UTC Time:"));
    }
}
