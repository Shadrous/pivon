//! Zero-approval, offline-safe pure-Rust `compute` tool for exact decimal
//! arithmetic (`eval`), deterministic calendar/timezone math (`date`), and
//! confined CSV/JSON table filtering & aggregation (`table`).

mod date;
mod decimal;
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
        "Deterministic read-only calculator for exact decimal math (action='eval'), calendar/weekday/timezone math (action='date'), and filtering/summing CSV or JSON tables from workspace files or #rN handles (action='table')."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["eval", "date", "table"],
                    "description": "Operation family: eval (arithmetic), date (calendar/tz), or table (CSV/JSON)."
                },
                "expression": {
                    "type": "string",
                    "description": "eval: arithmetic expression (e.g. '1250.40 * 1.20', 'sum(10, 20.5)')."
                },
                "precision": {
                    "type": "integer",
                    "description": "eval: optional decimal places to round/format (0-9)."
                },
                "op": {
                    "type": "string",
                    "enum": ["today", "weekday", "next_weekday", "add_days", "add_business_days", "diff_days", "convert_tz"],
                    "description": "date: calendar operation."
                },
                "date": {
                    "type": "string",
                    "description": "date: YYYY-MM-DD or RFC3339 timestamp (defaults to today)."
                },
                "date2": {
                    "type": "string",
                    "description": "date(diff_days): second YYYY-MM-DD date."
                },
                "days": {
                    "type": "integer",
                    "description": "date(add_days/add_business_days): signed day offset."
                },
                "weekday": {
                    "type": "string",
                    "description": if let Some(rules) = &self.weekday_rules {
                        format!("date(next_weekday): monday..sunday or {}.", rules.labels.join(", "))
                    } else {
                        "date(next_weekday): monday..sunday.".to_string()
                    }
                },
                "from_tz": {
                    "type": "string",
                    "description": "date(convert_tz): optional source IANA timezone."
                },
                "to_tz": {
                    "type": "string",
                    "description": "date(convert_tz): target IANA timezone (e.g. 'Europe/Istanbul')."
                },
                "path": {
                    "type": "string",
                    "description": "table: workspace CSV or JSON file path."
                },
                "result_id": {
                    "type": "string",
                    "description": "table: stored tool output handle (e.g. '#r3f2a1c8b')."
                },
                "filter_column": {
                    "type": "string",
                    "description": "table: optional column name to filter on."
                },
                "filter_op": {
                    "type": "string",
                    "enum": ["eq", "ne", "contains", "gt", "gte", "lt", "lte"],
                    "description": "table: filter operator (default eq)."
                },
                "filter_value": {
                    "type": "string",
                    "description": "table: comparison value for filter_column."
                },
                "aggregate_op": {
                    "type": "string",
                    "enum": ["sum", "avg", "min", "max", "count"],
                    "description": "table: optional aggregation."
                },
                "aggregate_column": {
                    "type": "string",
                    "description": "table: numeric column for sum/avg/min/max."
                },
                "group_by": {
                    "type": "string",
                    "description": "table: optional column to group rows by."
                },
                "sort_by": {
                    "type": "string",
                    "description": "table: optional column to sort rows by."
                },
                "desc": {
                    "type": "boolean",
                    "description": "table: sort descending when true."
                },
                "limit": {
                    "type": "integer",
                    "description": "table: max rows/groups to return (default 50, max 200)."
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

    fn mutation_for_args(&self, args: &Value) -> Result<bool> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .context("compute requires 'action' ('eval', 'date', or 'table')")?;
        match action {
            "eval" | "date" | "table" => Ok(false),
            other => bail!("unknown compute action '{other}'; use eval, date, or table"),
        }
    }

    async fn execute_result(&self, args: Value) -> Result<crate::ToolExecutionResult> {
        let scalar = matches!(args["action"].as_str().map(str::trim), Some("eval" | "date"));
        let output = self.execute(args).await?;
        if scalar {
            Ok(crate::ToolExecutionResult::with_completion(
                output,
                crate::ToolCompletion::ConcreteSuccess,
            ))
        } else {
            // A table lookup can succeed without returning any rows.
            Ok(crate::ToolExecutionResult::text(output))
        }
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
                let result = decimal::eval_expression(expr, precision)?;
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
