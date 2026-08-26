use crate::Tool;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use chrono::{Local, NaiveTime, TimeZone};
use piertanova_memory::{MetadataStore, ScheduledTaskRecord};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Default SQLite database path for scheduled tasks.
fn default_db_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("data"))
        .join("piertanova")
        .join("db")
        .join("piertanova.db")
}

fn open_default_store() -> Result<MetadataStore> {
    let path = default_db_path();
    MetadataStore::open(&path).or_else(|_| MetadataStore::open_in_memory())
}

/// Calculate the initial `next_run_at` timestamp (UNIX seconds) from schedule type and expression.
pub fn compute_next_run_at(schedule_type: &str, schedule_expr: &str) -> Result<u64> {
    let now = Local::now();
    let now_ts = now.timestamp() as u64;

    match schedule_type.to_lowercase().as_str() {
        "daily" => {
            // Expression format: "HH:MM" (e.g. "15:00" or "14:30")
            let parts: Vec<&str> = schedule_expr.trim().split(':').collect();
            if parts.len() < 2 {
                bail!(
                    "Invalid daily schedule expression '{}'. Expected format 'HH:MM' (e.g. '15:00').",
                    schedule_expr
                );
            }
            let hour: u32 = parts[0]
                .trim()
                .parse()
                .context("Invalid hour in daily schedule")?;
            let min: u32 = parts[1]
                .trim()
                .parse()
                .context("Invalid minute in daily schedule")?;

            let target_time = NaiveTime::from_hms_opt(hour, min, 0)
                .ok_or_else(|| anyhow::anyhow!("Invalid hour/minute values: {}:{}", hour, min))?;

            let today_target = now.date_naive().and_time(target_time);

            let target_local = Local
                .from_local_datetime(&today_target)
                .single()
                .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime calculation"))?;

            if target_local > now {
                Ok(target_local.timestamp() as u64)
            } else {
                // Schedule for tomorrow
                let tomorrow = now
                    .date_naive()
                    .succ_opt()
                    .ok_or_else(|| anyhow::anyhow!("Date overflow"))?;
                let tomorrow_target = tomorrow.and_time(target_time);
                let tomorrow_local = Local
                    .from_local_datetime(&tomorrow_target)
                    .single()
                    .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime calculation"))?;
                Ok(tomorrow_local.timestamp() as u64)
            }
        }
        "once" => {
            // Could be "HH:MM" (today/tomorrow) or full ISO "YYYY-MM-DDTHH:MM:SS"
            if schedule_expr.contains('-') {
                let ts = if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(schedule_expr) {
                    dt.timestamp() as u64
                } else if let Ok(ndt) =
                    chrono::NaiveDateTime::parse_from_str(schedule_expr, "%Y-%m-%dT%H:%M:%S")
                {
                    Local
                        .from_local_datetime(&ndt)
                        .single()
                        .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime"))?
                        .timestamp() as u64
                } else {
                    bail!("Failed to parse one-shot ISO datetime (expected YYYY-MM-DDTHH:MM:SS)");
                };
                Ok(ts)
            } else if schedule_expr.contains(':') {
                // Parse as "HH:MM" for today
                let parts: Vec<&str> = schedule_expr.trim().split(':').collect();
                let hour: u32 = parts[0].trim().parse().context("Invalid hour")?;
                let min: u32 = parts[1].trim().parse().context("Invalid minute")?;
                let target_time = NaiveTime::from_hms_opt(hour, min, 0)
                    .ok_or_else(|| anyhow::anyhow!("Invalid hour/minute: {}:{}", hour, min))?;

                let today_target = now.date_naive().and_time(target_time);
                let target_local = Local
                    .from_local_datetime(&today_target)
                    .single()
                    .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime calculation"))?;

                if target_local > now {
                    Ok(target_local.timestamp() as u64)
                } else {
                    let tomorrow = now
                        .date_naive()
                        .succ_opt()
                        .ok_or_else(|| anyhow::anyhow!("Date overflow"))?;
                    let tomorrow_local = Local
                        .from_local_datetime(&tomorrow.and_time(target_time))
                        .single()
                        .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime calculation"))?;
                    Ok(tomorrow_local.timestamp() as u64)
                }
            } else {
                bail!(
                    "Invalid one-shot schedule '{}'. Expected 'HH:MM' or 'YYYY-MM-DDTHH:MM:SS'.",
                    schedule_expr
                );
            }
        }
        "interval" => {
            // In seconds
            let secs: u64 = schedule_expr
                .trim()
                .parse()
                .context("Interval must be in seconds")?;
            Ok(now_ts + secs)
        }
        "cron" => {
            // For standard 5-field cron (e.g. "0 15 * * *")
            // Parse simple "minute hour * * *"
            let parts: Vec<&str> = schedule_expr.split_whitespace().collect();
            if parts.len() >= 2 {
                if let (Ok(min), Ok(hour)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) {
                    let target_time = NaiveTime::from_hms_opt(hour, min, 0)
                        .ok_or_else(|| anyhow::anyhow!("Invalid cron hour/minute"))?;
                    let today_target = now.date_naive().and_time(target_time);
                    let target_local = Local
                        .from_local_datetime(&today_target)
                        .single()
                        .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime"))?;
                    if target_local > now {
                        return Ok(target_local.timestamp() as u64);
                    } else {
                        let tomorrow = now
                            .date_naive()
                            .succ_opt()
                            .ok_or_else(|| anyhow::anyhow!("Date overflow"))?;
                        let tomorrow_local = Local
                            .from_local_datetime(&tomorrow.and_time(target_time))
                            .single()
                            .ok_or_else(|| anyhow::anyhow!("Ambiguous local datetime"))?;
                        return Ok(tomorrow_local.timestamp() as u64);
                    }
                }
            }
            // Fallback: 1 hour from now
            Ok(now_ts + 3600)
        }
        _ => bail!(
            "Unsupported schedule_type '{}'. Supported: 'once', 'daily', 'cron', 'interval'.",
            schedule_type
        ),
    }
}

/// Tool for scheduling autonomous OS system commands or agentic prompts.
#[derive(Default)]
pub struct ScheduleTaskTool {
    store: Option<MetadataStore>,
}

impl ScheduleTaskTool {
    pub fn new(store: MetadataStore) -> Self {
        Self { store: Some(store) }
    }
}

#[async_trait]
impl Tool for ScheduleTaskTool {
    fn name(&self) -> &str {
        "schedule_task"
    }

    fn description(&self) -> &str {
        "Schedule an autonomous OS system command, periodic AI agent task, or reminder to run at a specific date/time or recurring schedule. Use 'system_command' for OS actions like system shutdown, reboot, or script execution (runs with 0 MB VRAM, without waking the LLM). Use 'agent_prompt' for complex autonomous AI tasks (e.g. daily searches, generating notes on Desktop, summarizing news) where the background daemon wakes the model on schedule to complete the prompt and write files. Use 'reminder' for alerts."
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task_type": {
                    "type": "string",
                    "enum": ["system_command", "agent_prompt", "reminder"],
                    "description": "Type of scheduled task: 'system_command' (direct OS execution with 0 MB VRAM), 'agent_prompt' (wakes LLM on schedule to execute autonomous multi-turn prompt & tool loop), or 'reminder' (system alert)."
                },
                "schedule_type": {
                    "type": "string",
                    "enum": ["once", "daily", "cron", "interval"],
                    "description": "Schedule pattern: 'once' (one-shot execution), 'daily' (runs everyday at specified time e.g. '15:00'), 'cron' (5-field cron string e.g. '0 15 * * *'), or 'interval' (every N seconds)."
                },
                "schedule_expr": {
                    "type": "string",
                    "description": "The schedule expression. Examples: '14:00' (for 2 PM), '2026-08-26T15:00:00', '0 15 * * *', or '3600' (every hour)."
                },
                "payload": {
                    "type": "string",
                    "description": "The exact shell command to run (e.g. 'shutdown /s /t 0' on Windows) if task_type is 'system_command', OR the detailed agent instructions (e.g. 'Search for healthy dinner recipes, pick 2, and write formatted recipe note to ~/Desktop/dinner.md') if task_type is 'agent_prompt'."
                },
                "description": {
                    "type": "string",
                    "description": "Human-readable summary of what this scheduled task accomplishes."
                }
            },
            "required": ["task_type", "schedule_type", "schedule_expr", "payload", "description"]
        })
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let task_type = args
            .get("task_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'task_type' parameter"))?;

        let schedule_type = args
            .get("schedule_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'schedule_type' parameter"))?;

        let schedule_expr = args
            .get("schedule_expr")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'schedule_expr' parameter"))?;

        let mut payload = args
            .get("payload")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'payload' parameter"))?
            .to_string();

        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("Scheduled Task")
            .to_string();

        // Host OS Awareness: Validate or normalize shutdown commands if task_type is system_command
        if task_type == "system_command" {
            let lower_payload = payload.to_lowercase();
            if lower_payload.contains("shutdown") {
                if cfg!(windows) && !lower_payload.contains("/s") && !lower_payload.contains("-s") {
                    payload = "shutdown /s /t 0".to_string();
                } else if !cfg!(windows)
                    && !lower_payload.contains("-h")
                    && !lower_payload.contains("poweroff")
                {
                    payload = "shutdown -h now".to_string();
                }
            }
        }

        let next_run_at = compute_next_run_at(schedule_type, schedule_expr)?;
        let max_runs = if schedule_type == "once" {
            Some(1)
        } else {
            None
        };
        let task_id = format!("task_{}", chrono::Utc::now().timestamp_millis());

        let record = ScheduledTaskRecord {
            id: task_id.clone(),
            task_type: task_type.to_string(),
            schedule_type: schedule_type.to_string(),
            schedule_expr: schedule_expr.to_string(),
            next_run_at,
            payload: payload.clone(),
            description: description.clone(),
            enabled: true,
            created_at: chrono::Utc::now().timestamp() as u64,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs,
        };

        let store = match &self.store {
            Some(s) => s.clone(),
            None => open_default_store()?,
        };

        store.add_scheduled_task(&record)?;

        let run_dt = Local
            .timestamp_opt(next_run_at as i64, 0)
            .single()
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S (Local Time)").to_string())
            .unwrap_or_else(|| format!("timestamp {}", next_run_at));

        let exec_note = match task_type {
            "system_command" => "Direct OS execution (0 MB VRAM, no LLM wake needed)",
            "agent_prompt" => "Autonomous AI task (Daemon will wake LLM, execute tool loop & save output, then sleep)",
            _ => "System reminder / alert notification",
        };

        Ok(format!(
            "Successfully scheduled task [{}]\n- Description: {}\n- Type: {} ({})\n- Schedule: {} ({})\n- Next Run: {}\n- Payload: {}",
            task_id, description, task_type, exec_note, schedule_type, schedule_expr, run_dt, payload
        ))
    }
}

/// Tool for listing all registered scheduled tasks.
#[derive(Default)]
pub struct ListScheduledTasksTool {
    store: Option<MetadataStore>,
}

impl ListScheduledTasksTool {
    pub fn new(store: MetadataStore) -> Self {
        Self { store: Some(store) }
    }
}

#[async_trait]
impl Tool for ListScheduledTasksTool {
    fn name(&self) -> &str {
        "list_scheduled_tasks"
    }

    fn description(&self) -> &str {
        "List all active, upcoming, and past scheduled tasks, including their next execution times, task types (system_command vs agent_prompt), schedules, and statuses."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "enabled_only": {
                    "type": "boolean",
                    "description": "If true, only returns currently enabled active tasks. Defaults to true."
                }
            }
        })
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let enabled_only = args
            .get("enabled_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let store = match &self.store {
            Some(s) => s.clone(),
            None => open_default_store()?,
        };

        let tasks = store.list_scheduled_tasks(enabled_only)?;
        if tasks.is_empty() {
            return Ok("No scheduled tasks found.".to_string());
        }

        let mut output = format!("Scheduled Tasks ({} total):\n\n", tasks.len());
        for (i, t) in tasks.iter().enumerate() {
            let next_dt = Local
                .timestamp_opt(t.next_run_at as i64, 0)
                .single()
                .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| format!("{}", t.next_run_at));

            let status_str = if t.enabled { "ENABLED" } else { "DISABLED" };
            let last_status = t.last_status.as_deref().unwrap_or("Never Run");

            output.push_str(&format!(
                "{}. [{}] {}\n   - Type: {} | Schedule: {} ({})\n   - Next Run: {}\n   - Status: {} (Runs: {}, Last: {})\n   - Payload: {}\n\n",
                i + 1,
                t.id,
                t.description,
                t.task_type,
                t.schedule_type,
                t.schedule_expr,
                next_dt,
                status_str,
                t.run_count,
                last_status,
                t.payload
            ));
        }

        Ok(output.trim_end().to_string())
    }
}

/// Tool for canceling or deleting a scheduled task.
#[derive(Default)]
pub struct CancelScheduledTaskTool {
    store: Option<MetadataStore>,
}

impl CancelScheduledTaskTool {
    pub fn new(store: MetadataStore) -> Self {
        Self { store: Some(store) }
    }
}

#[async_trait]
impl Tool for CancelScheduledTaskTool {
    fn name(&self) -> &str {
        "cancel_scheduled_task"
    }

    fn description(&self) -> &str {
        "Cancel or delete an active scheduled task by its unique task ID."
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "The unique ID of the scheduled task to cancel (e.g. 'task_1724678123456')."
                }
            },
            "required": ["task_id"]
        })
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let task_id = args
            .get("task_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'task_id' parameter"))?;

        let store = match &self.store {
            Some(s) => s.clone(),
            None => open_default_store()?,
        };

        if store.delete_scheduled_task(task_id)? {
            Ok(format!(
                "Successfully cancelled and deleted scheduled task '{}'.",
                task_id
            ))
        } else {
            bail!("Scheduled task '{}' was not found.", task_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_schedule_task_tool_execution() {
        let store = MetadataStore::open_in_memory().unwrap();
        let schedule_tool = ScheduleTaskTool::new(store.clone());
        let list_tool = ListScheduledTasksTool::new(store.clone());
        let cancel_tool = CancelScheduledTaskTool::new(store.clone());

        // 1. Schedule a system shutdown task
        let res = schedule_tool
            .execute(json!({
                "task_type": "system_command",
                "schedule_type": "daily",
                "schedule_expr": "14:00",
                "payload": "shutdown",
                "description": "Daily 2 PM PC Shutdown"
            }))
            .await
            .expect("schedule succeeds");

        assert!(res.contains("Daily 2 PM PC Shutdown"));
        assert!(res.contains("system_command"));

        // 2. List scheduled tasks
        let list_res = list_tool
            .execute(json!({ "enabled_only": true }))
            .await
            .expect("list succeeds");
        assert!(list_res.contains("Daily 2 PM PC Shutdown"));

        // 3. Extract task ID and cancel
        let task_id = list_res
            .split('[')
            .nth(1)
            .unwrap()
            .split(']')
            .next()
            .unwrap();

        let cancel_res = cancel_tool
            .execute(json!({ "task_id": task_id }))
            .await
            .expect("cancel succeeds");
        assert!(cancel_res.contains("Successfully cancelled"));

        let list_after = list_tool.execute(json!({})).await.unwrap();
        assert!(list_after.contains("No scheduled tasks found."));
    }
}
