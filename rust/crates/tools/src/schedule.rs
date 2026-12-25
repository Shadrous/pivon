use crate::{ListedItem, Tool};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use croner::Cron;
use pivon_memory::{MetadataStore, ScheduledTaskRecord};
use serde_json::{json, Value};
use std::str::FromStr;

fn default_timezone_name() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

fn split_timezone_expression(expression: &str) -> Result<(&str, Tz)> {
    let trimmed = expression.trim();
    let (timezone_name, cron_expression) = trimmed
        .strip_prefix("TZ=")
        .and_then(|value| value.split_once(';'))
        .map_or((default_timezone_name(), trimmed), |(name, cron)| {
            (name.to_string(), cron.trim())
        });
    let timezone = Tz::from_str(&timezone_name)
        .map_err(|_| anyhow::anyhow!("Unknown IANA schedule timezone '{timezone_name}'"))?;
    Ok((cron_expression, timezone))
}

fn split_cron_timezone(expression: &str) -> Result<(&str, Tz)> {
    let (cron_expression, timezone) = split_timezone_expression(expression)?;
    if cron_expression.split_whitespace().count() != 5 {
        bail!("Cron schedule must use exactly five fields: '{cron_expression}'");
    }
    Ok((cron_expression, timezone))
}

/// When a task runs, in words a small model can repeat: "every day at 09:00",
/// "At 09:00, on Monday" for cron, "every 2 hours", "once on Thursday 2026-08-27
/// at 15:00". The stored expression is kept where it has no plain reading.
pub fn schedule_in_words(schedule_type: &str, schedule_expr: &str) -> String {
    let (expression, zone) = match schedule_expr
        .strip_prefix("TZ=")
        .and_then(|rest| rest.split_once(';'))
    {
        Some((zone, expression)) => (expression.trim(), Some(zone)),
        None => (schedule_expr.trim(), None),
    };
    let words = match schedule_type {
        _ if expression.split_whitespace().count() == 5 => match Cron::from_str(expression) {
            Ok(cron) => cron.describe().trim_end_matches('.').to_string(),
            Err(_) => return format!("{schedule_type} ({schedule_expr})"),
        },
        "daily" => format!("every day at {expression}"),
        "interval" => match expression.parse() {
            Ok(seconds) => interval_in_words(seconds),
            Err(_) => return format!("{schedule_type} ({schedule_expr})"),
        },
        "once" => match once_time(expression) {
            Some(time) => return format!("once on {}", time.format("%A %Y-%m-%d at %H:%M")),
            None => return format!("{schedule_type} ({schedule_expr})"),
        },
        _ => return format!("{schedule_type} ({schedule_expr})"),
    };
    match zone {
        Some(zone) if zone != default_timezone_name() => format!("{words} ({zone} time)"),
        _ => words,
    }
}

/// The largest unit that divides the interval evenly: 5400 is "every 90 minutes".
fn interval_in_words(seconds: u64) -> String {
    let (count, unit) = [(86_400, "day"), (3_600, "hour"), (60, "minute")]
        .into_iter()
        .find(|(size, _)| seconds >= *size && seconds.is_multiple_of(*size))
        .map_or((seconds, "second"), |(size, unit)| (seconds / size, unit));
    if count == 1 {
        format!("every {unit}")
    } else {
        format!("every {count} {unit}s")
    }
}

/// The local date and time of a one-time schedule.
fn once_time(expression: &str) -> Option<chrono::NaiveDateTime> {
    DateTime::parse_from_rfc3339(expression)
        .map(|time| time.with_timezone(&Local).naive_local())
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(expression, "%Y-%m-%dT%H:%M:%S"))
        .ok()
}

/// A run time with its weekday, which models get wrong when left to count it.
fn run_time(timestamp: u64) -> String {
    Local
        .timestamp_opt(timestamp as i64, 0)
        .single()
        .map(|time| time.format("%A %Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| format!("timestamp {timestamp}"))
}

/// Calculate a schedule against an injected UTC clock. Croner owns the POSIX
/// five-field parsing and its timezone resolution handles DST gaps/overlaps.
pub fn compute_next_run_at_at(
    schedule_type: &str,
    schedule_expr: &str,
    now_utc: DateTime<Utc>,
) -> Result<u64> {
    match schedule_type.trim().to_ascii_lowercase().as_str() {
        "cron" => {
            let (cron_expression, timezone) = split_cron_timezone(schedule_expr)?;
            let cron = Cron::from_str(cron_expression)
                .map_err(|error| anyhow::anyhow!("Invalid cron expression: {error}"))?;
            let mut cursor = now_utc.with_timezone(&timezone);
            // Croner deliberately moves a fixed-time occurrence in a spring DST
            // gap to the next valid wall-clock instant. The product contract is
            // to skip that nonexistent occurrence, so advance once more when
            // the returned instant does not actually match the parsed pattern.
            for _ in 0..4 {
                let next = cron.find_next_occurrence(&cursor, false).map_err(|error| {
                    anyhow::anyhow!("Unable to calculate next cron occurrence: {error}")
                })?;
                if cron.is_time_matching(&next).map_err(|error| {
                    anyhow::anyhow!("Unable to validate cron occurrence: {error}")
                })? {
                    return u64::try_from(next.timestamp())
                        .context("Cron occurrence timestamp overflow");
                }
                cursor = next;
            }
            bail!("Unable to find a valid cron occurrence after DST adjustment")
        }
        "interval" => {
            let seconds: u64 = schedule_expr
                .trim()
                .parse()
                .context("Interval must be a positive number of seconds")?;
            if seconds == 0 {
                bail!("Interval must be greater than zero");
            }
            u64::try_from(now_utc.timestamp())
                .context("Current timestamp cannot be represented as an unsigned value")?
                .checked_add(seconds)
                .ok_or_else(|| anyhow::anyhow!("Interval exceeds timestamp capacity"))
        }
        "once" => {
            let timestamp = if let Ok(datetime) = DateTime::parse_from_rfc3339(schedule_expr) {
                datetime.timestamp()
            } else {
                let naive = chrono::NaiveDateTime::parse_from_str(
                    schedule_expr.trim(),
                    "%Y-%m-%dT%H:%M:%S",
                )
                .context("One-shot schedule must be RFC3339 or YYYY-MM-DDTHH:MM:SS")?;
                Local
                    .from_local_datetime(&naive)
                    .single()
                    .ok_or_else(|| {
                        anyhow::anyhow!("One-shot local time is ambiguous or nonexistent")
                    })?
                    .timestamp()
            };
            if timestamp <= now_utc.timestamp() {
                bail!("One-shot schedule must be in the future");
            }
            u64::try_from(timestamp).context("One-shot timestamp overflow")
        }
        "daily" => {
            let (time_expression, timezone) = split_timezone_expression(schedule_expr)?;
            // Models often write a daily schedule as cron ("0 9 * * *").
            if time_expression.split_whitespace().count() == 5 {
                return compute_next_run_at_at("cron", schedule_expr, now_utc);
            }
            let time = NaiveTime::parse_from_str(time_expression, "%H:%M")
                .context("Daily schedule must use HH:MM")?;
            compute_next_run_at_at(
                "cron",
                &format!("TZ={timezone};{} {} * * *", time.minute(), time.hour()),
                now_utc,
            )
        }
        other => bail!(
            "Unsupported schedule_type '{}'. Supported: 'once', 'daily', 'cron', 'interval'.",
            other
        ),
    }
}

pub fn persisted_schedule_expression(schedule_type: &str, expression: &str) -> String {
    if matches!(
        schedule_type.to_ascii_lowercase().as_str(),
        "cron" | "daily"
    ) && !expression.trim_start().starts_with("TZ=")
    {
        format!("TZ={};{}", default_timezone_name(), expression.trim())
    } else {
        expression.trim().to_string()
    }
}

/// Default unattended permission snapshot for a newly-created task.
pub fn default_permission_policy(task_type: &str) -> &'static str {
    match task_type {
        "system_command" => "exact_system_command",
        "reminder" => "notify_only",
        _ => "bounded_local_reads",
    }
}

/// Calculate the initial `next_run_at` timestamp (UNIX seconds) from schedule type and expression.
pub fn compute_next_run_at(schedule_type: &str, schedule_expr: &str) -> Result<u64> {
    compute_next_run_at_at(schedule_type, schedule_expr, Utc::now())
}

/// Canonical request payload for creating and persisting a scheduled task.
#[derive(Debug, Clone, Copy)]
pub struct CreateScheduledTaskRequest<'a> {
    pub task_type: &'a str,
    pub schedule_type: &'a str,
    pub schedule_expr: &'a str,
    pub payload: &'a str,
    pub description: &'a str,
    pub permission_policy: Option<&'a str>,
}

/// Canonical scheduled task creation entrypoint shared by tool execution and API callers.
pub fn create_scheduled_task(
    store: &MetadataStore,
    request: CreateScheduledTaskRequest<'_>,
) -> Result<ScheduledTaskRecord> {
    let task_type = request.task_type.trim();
    if !matches!(task_type, "reminder" | "agent_prompt" | "system_command") {
        bail!(
            "Unsupported task_type '{}'. Supported: 'reminder', 'agent_prompt', 'system_command'.",
            request.task_type
        );
    }

    let description = if request.description.trim().is_empty() {
        "Scheduled Task"
    } else {
        request.description.trim()
    };

    // A reminder's payload is its message; callers/models often leave it empty
    // and put the message in the description.
    let payload = if task_type == "reminder" && request.payload.trim().is_empty() {
        description
    } else {
        request.payload
    };

    let permission_policy = request
        .permission_policy
        .unwrap_or_else(|| default_permission_policy(task_type));
    if !matches!(
        permission_policy,
        "bounded_local_reads" | "exact_system_command" | "notify_only"
    ) {
        bail!("Unsupported scheduled permission policy '{permission_policy}'");
    }
    if task_type == "system_command" && permission_policy != "exact_system_command" {
        bail!("System commands require the exact_system_command permission policy");
    }
    if task_type == "reminder" && permission_policy != "notify_only" {
        bail!("Reminders require the notify_only permission policy");
    }
    if task_type == "agent_prompt" && permission_policy != "bounded_local_reads" {
        bail!("Agent prompts require the bounded_local_reads permission policy");
    }

    let persisted_expr =
        persisted_schedule_expression(request.schedule_type, request.schedule_expr);
    let next_run_at = compute_next_run_at(request.schedule_type, &persisted_expr)?;
    let max_runs = if request.schedule_type.eq_ignore_ascii_case("once") {
        Some(1)
    } else {
        None
    };

    static TASK_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let count = TASK_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let task_id = format!("task_{}_{}", Utc::now().timestamp_millis(), count);

    let record = ScheduledTaskRecord {
        id: task_id,
        task_type: task_type.to_string(),
        schedule_type: request.schedule_type.to_string(),
        schedule_expr: persisted_expr,
        next_run_at,
        payload: payload.to_string(),
        description: description.to_string(),
        enabled: true,
        created_at: Utc::now().timestamp() as u64,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs,
        permission_policy: permission_policy.to_string(),
    };

    store.add_scheduled_task(&record)?;
    Ok(record)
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
        "Schedule a reminder, a shell command, or an AI task to run later, once or repeatedly."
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
                    "description": "agent_prompt: the AI does the work each time, such as searching the news and writing a summary. system_command: runs a shell command, such as shutdown. reminder: only shows a message."
                },
                "schedule_type": {
                    "type": "string",
                    "enum": ["once", "daily", "cron", "interval"]
                },
                "schedule_expr": {
                    "type": "string",
                    "description": "'15:00' for daily, '15:00' or '2026-08-26T15:00:00' for once, '0 15 * * *' for cron, seconds such as '3600' for interval."
                },
                "payload": {
                    "type": "string",
                    "description": "The reminder message, the exact shell command, or the full instructions for the AI."
                },
                "description": {
                    "type": "string",
                    "description": "Short summary of the task."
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

        let payload = args
            .get("payload")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'payload' parameter"))?;

        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("Scheduled Task");

        let store = match &self.store {
            Some(s) => s,
            None => bail!("Scheduled-task storage is not configured for this runtime"),
        };

        let record = create_scheduled_task(
            store,
            CreateScheduledTaskRequest {
                task_type,
                schedule_type,
                schedule_expr,
                payload,
                description,
                permission_policy: None,
            },
        )?;

        let exec_note = match record.task_type.as_str() {
            "system_command" => "Direct OS execution (0 MB VRAM, no LLM wake needed)",
            "agent_prompt" => "Autonomous AI task (Daemon will wake LLM, execute tool loop & save output, then sleep)",
            _ => "System reminder / alert notification",
        };

        Ok(format!(
            "Successfully scheduled task [{}]\n- Description: {}\n- Type: {} ({})\n- Schedule: {}\n- Next Run: {} (local time)\n- Payload: {}",
            record.id,
            record.description,
            record.task_type,
            exec_note,
            schedule_in_words(&record.schedule_type, &record.schedule_expr),
            run_time(record.next_run_at),
            record.payload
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
        "List scheduled tasks with their IDs, types, schedules, next run times and statuses."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "enabled_only": {
                    "type": "boolean",
                    "description": "Default true. false also lists past and disabled tasks."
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
            None => bail!("Scheduled-task storage is not configured for this runtime"),
        };

        let tasks = store.list_scheduled_tasks(enabled_only)?;
        if tasks.is_empty() {
            return Ok("No scheduled tasks found.".to_string());
        }

        let mut output = format!("Scheduled Tasks ({} total):\n\n", tasks.len());
        for (i, t) in tasks.iter().enumerate() {
            let status_str = if t.enabled { "ENABLED" } else { "DISABLED" };
            let last_status = t.last_status.as_deref().unwrap_or("Never Run");

            output.push_str(&format!(
                "{}. [{}] {}\n   - Type: {} | Schedule: {}\n   - Next Run: {}\n   - Status: {} (Runs: {}, Last: {})\n   - Payload: {}\n\n",
                i + 1,
                t.id,
                t.description,
                t.task_type,
                schedule_in_words(&t.schedule_type, &t.schedule_expr),
                run_time(t.next_run_at),
                status_str,
                t.run_count,
                last_status,
                t.payload
            ));
        }

        Ok(output.trim_end().to_string())
    }
}

/// The enabled tasks in a `list_scheduled_tasks` result. Tasks that are over
/// or paused are left out: a request to cancel one names an active task.
pub fn listed_tasks(output: &str) -> Vec<ListedItem> {
    fn heading(line: &str) -> Option<(&str, &str)> {
        let (number, rest) = line.split_once(". [")?;
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        rest.split_once("] ")
    }

    let mut tasks = Vec::new();
    let mut lines = output.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((id, description)) = heading(line) else {
            continue;
        };
        let mut text = description.to_string();
        let mut next_run = "";
        let mut enabled = false;
        while let Some(line) = lines.next_if(|line| heading(line).is_none()) {
            let line = line.trim_start();
            if let Some(status) = line.strip_prefix("- Status: ") {
                enabled = status.starts_with("ENABLED");
                continue;
            }
            let value = if let Some(run) = line.strip_prefix("- Next Run: ") {
                next_run = run;
                run.to_string()
            } else if let Some(kind) = line.strip_prefix("- Type: ") {
                kind.replacen("| Schedule: ", "", 1)
            } else {
                line.strip_prefix("- Payload: ").unwrap_or(line).to_string()
            };
            text.push('\n');
            text.push_str(&value);
        }
        if enabled {
            tasks.push(ListedItem {
                id: id.to_string(),
                key: None,
                label: format!("{description} (next run {next_run})"),
                text,
            });
        }
    }
    tasks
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
        "Cancel a scheduled task."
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
                    "description": "Exact ID from list_scheduled_tasks."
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
            None => bail!("Scheduled-task storage is not configured for this runtime"),
        };

        if store.cancel_scheduled_task(task_id)? {
            Ok(format!(
                "Successfully cancelled scheduled task '{}'; durable run history was retained.",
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
    use chrono::Datelike;

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, minute, 0)
            .single()
            .expect("valid test timestamp")
    }

    #[test]
    fn cron_respects_five_fields_and_calendar_restrictions() {
        let next = compute_next_run_at_at(
            "cron",
            "TZ=America/New_York;*/5 * * * 1-5",
            utc(2024, 1, 6, 4, 59),
        )
        .unwrap();
        let local = Utc
            .timestamp_opt(next as i64, 0)
            .single()
            .unwrap()
            .with_timezone(&chrono_tz::America::New_York);
        assert_eq!(
            (local.weekday(), local.hour(), local.minute()),
            (chrono::Weekday::Mon, 0, 0)
        );

        assert!(compute_next_run_at_at(
            "cron",
            "TZ=America/New_York;61 * * * *",
            utc(2024, 1, 1, 0, 0),
        )
        .is_err());
        assert!(compute_next_run_at_at(
            "cron",
            "TZ=America/New_York;* * * *",
            utc(2024, 1, 1, 0, 0),
        )
        .is_err());
    }

    #[test]
    fn cron_skips_spring_gap_and_runs_one_fall_overlap() {
        let spring = compute_next_run_at_at(
            "cron",
            "TZ=America/New_York;30 2 * * *",
            utc(2024, 3, 10, 6, 0),
        )
        .unwrap();
        let spring_local = Utc
            .timestamp_opt(spring as i64, 0)
            .single()
            .unwrap()
            .with_timezone(&chrono_tz::America::New_York);
        assert_eq!(
            (
                spring_local.date_naive(),
                spring_local.hour(),
                spring_local.minute()
            ),
            (chrono::NaiveDate::from_ymd_opt(2024, 3, 11).unwrap(), 2, 30)
        );

        let fall = compute_next_run_at_at(
            "cron",
            "TZ=America/New_York;30 1 * * *",
            utc(2024, 11, 3, 4, 0),
        )
        .unwrap();
        let fall_local = Utc
            .timestamp_opt(fall as i64, 0)
            .single()
            .unwrap()
            .with_timezone(&chrono_tz::America::New_York);
        assert_eq!(
            (
                fall_local.date_naive(),
                fall_local.hour(),
                fall_local.minute()
            ),
            (chrono::NaiveDate::from_ymd_opt(2024, 11, 3).unwrap(), 1, 30)
        );
    }

    #[test]
    fn daily_schedule_uses_and_persists_named_timezone() {
        let next =
            compute_next_run_at_at("daily", "TZ=Asia/Tokyo;09:30", utc(2024, 1, 1, 0, 0)).unwrap();
        let local = Utc
            .timestamp_opt(next as i64, 0)
            .single()
            .unwrap()
            .with_timezone(&chrono_tz::Asia::Tokyo);
        assert_eq!((local.hour(), local.minute()), (9, 30));
        assert!(persisted_schedule_expression("daily", "09:30").starts_with("TZ="));
    }

    #[test]
    fn daily_written_as_cron_runs_like_cron() {
        let now = utc(2024, 1, 1, 0, 0);
        let daily = compute_next_run_at_at("daily", "TZ=Asia/Tokyo;0 9 * * *", now).unwrap();
        let cron = compute_next_run_at_at("cron", "TZ=Asia/Tokyo;0 9 * * *", now).unwrap();
        assert_eq!(daily, cron);
        let persisted = persisted_schedule_expression("daily", "0 9 * * *");
        assert!(compute_next_run_at_at("daily", &persisted, now).is_ok());
    }

    #[test]
    fn daily_skips_nonexistent_occurrence_like_equivalent_cron() {
        let now = utc(2024, 3, 10, 5, 0);
        let daily = compute_next_run_at_at("daily", "TZ=America/New_York;02:30", now).unwrap();
        let cron = compute_next_run_at_at("cron", "TZ=America/New_York;30 2 * * *", now).unwrap();
        assert_eq!(
            daily, cron,
            "daily must skip the same DST gap as equivalent cron"
        );
    }

    #[test]
    fn injected_clock_rejects_invalid_interval_and_past_one_shot() {
        let now = utc(2024, 1, 1, 0, 0);
        assert!(compute_next_run_at_at("interval", "0", now).is_err());
        assert!(compute_next_run_at_at("interval", "not-a-number", now).is_err());
        assert!(compute_next_run_at_at("once", "2023-12-31T23:59:59Z", now).is_err());

        let future = compute_next_run_at_at("once", "2024-01-01T00:00:01Z", now).unwrap();
        assert_eq!(future, now.timestamp() as u64 + 1);
    }

    #[tokio::test]
    async fn reminder_without_payload_uses_its_description() {
        let store = MetadataStore::open_in_memory().unwrap();
        ScheduleTaskTool::new(store.clone())
            .execute(json!({
                "task_type": "reminder",
                "schedule_type": "daily",
                "schedule_expr": "0 9 * * *",
                "payload": "",
                "description": "Drink water"
            }))
            .await
            .expect("reminder persists");
        let task = store.list_scheduled_tasks(false).unwrap().remove(0);
        assert_eq!(task.payload, "Drink water");
    }

    #[tokio::test]
    async fn schedule_tool_persists_real_named_timezone_cron_occurrence() {
        let store = MetadataStore::open_in_memory().unwrap();
        let schedule_tool = ScheduleTaskTool::new(store.clone());

        schedule_tool
            .execute(json!({
                "task_type": "reminder",
                "schedule_type": "cron",
                "schedule_expr": "TZ=America/New_York;0 0 29 2 *",
                "payload": "leap-day reminder",
                "description": "Leap-day reminder"
            }))
            .await
            .expect("real cron schedule should persist");

        let task = store
            .list_scheduled_tasks(false)
            .unwrap()
            .into_iter()
            .next()
            .expect("scheduled task persisted");
        assert_eq!(
            task.schedule_expr, "TZ=America/New_York;0 0 29 2 *",
            "the persisted task must retain its explicit timezone"
        );

        let next = chrono::Utc
            .timestamp_opt(task.next_run_at as i64, 0)
            .single()
            .expect("next timestamp is valid")
            .with_timezone(&chrono_tz::America::New_York);
        assert_eq!(
            (next.month(), next.day(), next.hour(), next.minute()),
            (2, 29, 0, 0)
        );
    }

    #[test]
    fn schedules_read_as_words() {
        for (kind, expression, words) in [
            ("daily", "07:30", "every day at 07:30"),
            ("cron", "0 9 * * 1", "At 09:00, on Monday"),
            (
                "cron",
                "0 13 * * 1-5",
                "At 13:00, on Monday, Tuesday, Wednesday, Thursday, and Friday",
            ),
            ("interval", "3600", "every hour"),
            ("interval", "5400", "every 90 minutes"),
            ("interval", "172800", "every 2 days"),
            ("interval", "45", "every 45 seconds"),
            (
                "once",
                "2026-08-26T15:00:00",
                "once on Wednesday 2026-08-26 at 15:00",
            ),
            ("once", "someday", "once (someday)"),
        ] {
            let stored = persisted_schedule_expression(kind, expression);
            assert_eq!(schedule_in_words(kind, &stored), words);
        }
        assert!(schedule_in_words("daily", "TZ=Asia/Tokyo;07:30").ends_with("(Asia/Tokyo time)"));
    }

    #[tokio::test]
    async fn listed_tasks_reads_the_enabled_tasks_back_from_the_list_result() {
        let store = MetadataStore::open_in_memory().unwrap();
        for (description, payload) in [
            ("Backup [weekly]", "backup Documents\n2. not a heading"),
            ("Backup photos", "backup Photos"),
        ] {
            create_scheduled_task(
                &store,
                CreateScheduledTaskRequest {
                    task_type: "reminder",
                    schedule_type: "daily",
                    schedule_expr: "03:00",
                    payload,
                    description,
                    permission_policy: None,
                },
            )
            .unwrap();
        }
        let output = ListScheduledTasksTool::new(store.clone())
            .execute(json!({}))
            .await
            .unwrap();
        let mut listed = listed_tasks(&output);
        listed.sort_by(|a, b| a.label.cmp(&b.label));
        assert_eq!(listed.len(), 2, "{output}");
        assert!(listed[0].label.starts_with("Backup [weekly] (next run "));
        assert!(listed[0].text.contains("backup Documents"));
        assert!(listed[0].text.contains("reminder every day at 03:00"));
        for word in ["Payload", "Schedule", "Status", "ENABLED"] {
            assert!(!listed[0].text.contains(word), "{}", listed[0].text);
        }
        assert!(store.get_scheduled_task(&listed[0].id).unwrap().is_some());

        let paused = output.replacen("Status: ENABLED", "Status: DISABLED", 1);
        assert_eq!(listed_tasks(&paused).len(), 1);
        assert!(listed_tasks("No scheduled tasks found.").is_empty());
    }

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
        assert_eq!(
            store
                .get_scheduled_task(res.split('[').nth(1).unwrap().split(']').next().unwrap())
                .unwrap()
                .unwrap()
                .payload,
            "shutdown",
            "the persisted approved command must remain byte-for-byte unchanged"
        );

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

        let list_after = list_tool
            .execute(json!({ "enabled_only": true }))
            .await
            .unwrap();
        assert!(list_after.contains("No scheduled tasks found."));
        assert!(store
            .get_scheduled_task(task_id)
            .unwrap()
            .is_some_and(|task| !task.enabled));
    }

    #[test]
    fn create_scheduled_task_validates_types_policies_and_persists_all_three_kinds() {
        let store = MetadataStore::open_in_memory().unwrap();

        assert!(create_scheduled_task(
            &store,
            CreateScheduledTaskRequest {
                task_type: "invalid_kind",
                schedule_type: "interval",
                schedule_expr: "60",
                payload: "echo hi",
                description: "Invalid",
                permission_policy: None,
            }
        )
        .is_err());

        assert!(create_scheduled_task(
            &store,
            CreateScheduledTaskRequest {
                task_type: "system_command",
                schedule_type: "interval",
                schedule_expr: "60",
                payload: "echo hi",
                description: "Mismatched policy",
                permission_policy: Some("notify_only"),
            }
        )
        .is_err());

        let reminder = create_scheduled_task(
            &store,
            CreateScheduledTaskRequest {
                task_type: "reminder",
                schedule_type: "daily",
                schedule_expr: "09:00",
                payload: "   ",
                description: "Drink water",
                permission_policy: None,
            },
        )
        .unwrap();
        assert_eq!(reminder.payload, "Drink water");
        assert_eq!(reminder.permission_policy, "notify_only");
        assert!(reminder.schedule_expr.starts_with("TZ="));

        let cmd = create_scheduled_task(
            &store,
            CreateScheduledTaskRequest {
                task_type: "system_command",
                schedule_type: "once",
                schedule_expr: "2099-01-01T00:00:00Z",
                payload: "echo ok",
                description: "Once cmd",
                permission_policy: None,
            },
        )
        .unwrap();
        assert_eq!(cmd.max_runs, Some(1));
        assert_eq!(cmd.permission_policy, "exact_system_command");

        let prompt = create_scheduled_task(
            &store,
            CreateScheduledTaskRequest {
                task_type: "agent_prompt",
                schedule_type: "interval",
                schedule_expr: "300",
                payload: "Summarize notes",
                description: "Prompt task",
                permission_policy: None,
            },
        )
        .unwrap();
        assert_eq!(prompt.permission_policy, "bounded_local_reads");
        assert_eq!(store.list_scheduled_tasks(false).unwrap().len(), 3);
    }
}
