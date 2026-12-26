//! Zero-approval, offline-safe pure-Rust `compute` tool for exact decimal
//! arithmetic (`eval`), deterministic calendar/timezone math (`date`), and
//! confined CSV/JSON table filtering & aggregation (`table`).

mod date;
mod decimal;
mod eval;
mod table;

#[cfg(test)]
mod tests;

use crate::extras::WeekdayRules;
use crate::path_policy::PathPolicy;
use crate::read_result::ResultScopeHandle;
use crate::{Tool, ToolCapability};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use pivon_memory::MetadataStore;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Default)]
pub struct ComputeTool {
    path_policy: Option<Arc<PathPolicy>>,
    store: Option<MetadataStore>,
    scope: Option<ResultScopeHandle>,
    weekday_rules: Option<Arc<WeekdayRules>>,
}

impl ComputeTool {
    pub fn with_policy(path_policy: Option<Arc<PathPolicy>>) -> Self {
        Self {
            path_policy,
            store: None,
            scope: None,
            weekday_rules: None,
        }
    }

    pub fn with_context(
        path_policy: Option<Arc<PathPolicy>>,
        store: MetadataStore,
        scope: Option<ResultScopeHandle>,
    ) -> Self {
        Self {
            path_policy,
            store: Some(store),
            scope,
            weekday_rules: None,
        }
    }

    pub fn with_weekday_rules(mut self, rules: Option<Arc<WeekdayRules>>) -> Self {
        self.weekday_rules = rules;
        self
    }
}

#[async_trait]
impl Tool for ComputeTool {
    fn name(&self) -> &str {
        "compute"
    }

    fn description(&self) -> &str {
        "Exact calculator for decimal math (eval), calendar and timezone math (date), and filtering or summing CSV or JSON tables (table)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["eval", "date", "table"],
                    "description": "eval uses expression, precision. date uses op, date, date2, days, weekday, from_tz, to_tz. table uses path or result_id, and the filter, group, aggregate, sort and limit fields."
                },
                "expression": {
                    "type": "string",
                    "description": "Such as '1250.40 * 1.20' or 'sum(10, 20.5)'."
                },
                "precision": {
                    "type": "integer",
                    "description": "Decimal places, 0-9."
                },
                "op": {
                    "type": "string",
                    "enum": ["today", "weekday", "next_weekday", "add_days", "add_business_days", "diff_days", "convert_tz"],
                    "description": "Required for date."
                },
                "date": {
                    "type": "string",
                    "description": "Start date, YYYY-MM-DD or RFC3339. Default today."
                },
                "date2": {
                    "type": "string",
                    "description": "Only for diff_days: the second date."
                },
                "days": {
                    "type": "integer",
                    "description": "Signed offset for add_days and add_business_days."
                },
                "weekday": {
                    "type": "string",
                    "description": if let Some(rules) = &self.weekday_rules {
                        format!("For next_weekday: monday..sunday or {}.", rules.labels.join(", "))
                    } else {
                        "For next_weekday: monday..sunday.".to_string()
                    }
                },
                "from_tz": { "type": "string" },
                "to_tz": {
                    "type": "string",
                    "description": "IANA timezone such as 'Europe/Istanbul'."
                },
                "path": {
                    "type": "string",
                    "description": "CSV or JSON file."
                },
                "result_id": {
                    "type": "string",
                    "description": "Stored tool output, such as '#r3f2a1c8b'."
                },
                "filter_column": { "type": "string" },
                "filter_op": {
                    "type": "string",
                    "enum": ["eq", "ne", "contains", "gt", "gte", "lt", "lte"],
                    "description": "Default eq."
                },
                "filter_value": { "type": "string" },
                "aggregate_op": {
                    "type": "string",
                    "enum": ["sum", "avg", "min", "max", "count"],
                    "description": "Required to total or average aggregate_column."
                },
                "aggregate_column": { "type": "string" },
                "group_by": {
                    "type": "string",
                    "description": "Column."
                },
                "sort_by": {
                    "type": "string",
                    "description": "Column."
                },
                "desc": {
                    "type": "boolean",
                    "description": "Sort descending."
                },
                "limit": {
                    "type": "integer",
                    "description": "Default 50, max 200."
                }
            },
            "required": ["action"]
        })
    }

    fn supports_offline(&self) -> bool {
        true
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::LocalOnly
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .context("compute requires 'action' ('eval', 'date', or 'table')")?;
        match action {
            "eval" => {
                let expr = args
                    .get("expression")
                    .and_then(Value::as_str)
                    .context("compute action='eval' requires 'expression'")?;
                let precision = args
                    .get("precision")
                    .and_then(Value::as_u64)
                    .map(|p| p.min(9) as u8);
                let result = eval::eval_expression(expr, precision)?;
                Ok(serde_json::to_string(&json!({
                    "action": "eval",
                    "expression": expr,
                    "result": result,
                }))?)
            }
            "date" => date::execute_date(&args, self.weekday_rules.as_deref()),
            "table" => {
                table::execute_table(
                    &args,
                    self.path_policy.as_deref(),
                    self.store.as_ref(),
                    self.scope.as_ref(),
                )
                .await
            }
            other => bail!("unknown compute action '{other}'; use eval, date, or table"),
        }
    }
}
