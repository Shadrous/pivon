//! Pure-Rust CSV & JSON table query/aggregation using exact `Decimal` math.

use super::decimal::Decimal;
use crate::path_policy::{Access, PathPolicy};
use crate::read_result::ResultScopeHandle;
use anyhow::{bail, Context, Result};
use pivon_memory::MetadataStore;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::PathBuf;

const MAX_TABLE_BYTES: u64 = 4 * 1024 * 1024;
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

/// Valid `filter_op` values, exactly the schema enum (compute/mod.rs).
/// Validated before any row is scanned so an unknown operator is an
/// argument error, not an empty result.
const FILTER_OPS: [&str; 7] = ["eq", "ne", "contains", "gt", "gte", "lt", "lte"];

pub async fn execute_table(
    args: &Value,
    path_policy: Option<&PathPolicy>,
    store: Option<&MetadataStore>,
    scope: Option<&ResultScopeHandle>,
) -> Result<String> {
    let path = optional_str(args, "path");
    let result_id = optional_str(args, "result_id");
    let raw_text = match (path, result_id) {
        (Some(_), Some(_)) => bail!("pass either 'path' or 'result_id', not both"),
        (None, None) => bail!("compute table requires either 'path' or 'result_id'"),
        (Some(path_str), None) => read_table_file(path_str, path_policy).await?,
        (None, Some(id)) => read_table_result(id, store, scope)?,
    };

    let (headers, mut rows) = parse_table(&raw_text)?;

    if let Some(filter_col) = optional_str(args, "filter_column") {
        let col_idx = find_column(&headers, filter_col)?;
        let filter_val = args
            .get("filter_value")
            .and_then(value_to_string)
            .context("filter_column requires 'filter_value'")?;
        let filter_op = optional_str(args, "filter_op")
            .unwrap_or("eq")
            .to_ascii_lowercase();
        if !FILTER_OPS.contains(&filter_op.as_str()) {
            bail!(
                "unknown filter_op '{filter_op}'; valid filter_op values: {}",
                FILTER_OPS.join(", ")
            );
        }
        rows.retain(|row| {
            let cell = row.get(col_idx).map(String::as_str).unwrap_or("");
            matches_filter(cell, &filter_op, &filter_val)
        });
    }

    let matched_rows = rows.len();
    let agg_op = optional_str(args, "aggregate_op").map(str::to_ascii_lowercase);
    let agg_col = optional_str(args, "aggregate_column");
    let group_by = optional_str(args, "group_by");

    if let Some(group_col) = group_by {
        let group_idx = find_column(&headers, group_col)?;
        let op = agg_op.as_deref().unwrap_or("count");
        let val_idx = match op {
            "count" => None,
            _ => Some(find_column(
                &headers,
                agg_col.context("aggregate_op requires 'aggregate_column'")?,
            )?),
        };
        let mut buckets: BTreeMap<String, Vec<&Vec<String>>> = BTreeMap::new();
        for row in &rows {
            let key = row.get(group_idx).cloned().unwrap_or_default();
            buckets.entry(key).or_default().push(row);
        }
        let mut groups_out = Vec::with_capacity(buckets.len());
        for (group_key, group_rows) in buckets {
            let value = compute_aggregate(op, val_idx, &group_rows)?;
            groups_out.push(json!({
                "group": group_key,
                "count": group_rows.len(),
                "value": value,
            }));
        }
        let limit = read_limit(args);
        let total_groups = groups_out.len();
        groups_out.truncate(limit);
        return Ok(serde_json::to_string(&json!({
            "matched_rows": matched_rows,
            "group_by": group_col,
            "aggregate_op": op,
            "aggregate_column": agg_col,
            "total_groups": total_groups,
            "groups": groups_out,
        }))?);
    }

    if let Some(op) = agg_op.as_deref() {
        let val_idx = match op {
            "count" => None,
            _ => Some(find_column(
                &headers,
                agg_col.context("aggregate_op requires 'aggregate_column'")?,
            )?),
        };
        let row_refs: Vec<&Vec<String>> = rows.iter().collect();
        let value = compute_aggregate(op, val_idx, &row_refs)?;
        return Ok(serde_json::to_string(&json!({
            "matched_rows": matched_rows,
            "aggregate_op": op,
            "aggregate_column": agg_col,
            "value": value,
        }))?);
    }

    if let Some(sort_col) = optional_str(args, "sort_by") {
        let sort_idx = find_column(&headers, sort_col)?;
        let desc = args.get("desc").and_then(Value::as_bool).unwrap_or(false);
        // `sort_by` is stable, so ties (compare_sort_values == Equal, e.g.
        // "1" vs "1.0") keep input order. Descending reverses the whole
        // total order defined by compare_sort_values: non-numeric values
        // come first in reverse lexical order, then numeric values in
        // reverse numeric order. Ties remain Equal under reversal, so
        // they still keep input order in descending sorts too.
        rows.sort_by(|a, b| {
            let av = a.get(sort_idx).map(String::as_str).unwrap_or("");
            let bv = b.get(sort_idx).map(String::as_str).unwrap_or("");
            let ord = compare_sort_values(av, bv);
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
    }

    let limit = read_limit(args);
    let truncated = rows.len() > limit;
    let out_rows: Vec<Value> = rows
        .into_iter()
        .take(limit)
        .map(|row| {
            let mut obj = serde_json::Map::new();
            for (idx, header) in headers.iter().enumerate() {
                obj.insert(
                    header.clone(),
                    Value::String(row.get(idx).cloned().unwrap_or_default()),
                );
            }
            Value::Object(obj)
        })
        .collect();

    Ok(serde_json::to_string(&json!({
        "headers": headers,
        "matched_rows": matched_rows,
        "truncated": truncated,
        "rows": out_rows,
    }))?)
}

async fn read_table_file(raw_path: &str, path_policy: Option<&PathPolicy>) -> Result<String> {
    let resolved = match path_policy {
        Some(policy) => policy.resolve(raw_path, Access::Read)?,
        None => PathBuf::from(raw_path),
    };
    let meta = tokio::fs::metadata(&resolved)
        .await
        .with_context(|| format!("failed to access '{raw_path}'"))?;
    if !meta.is_file() {
        bail!("path '{raw_path}' is not a file");
    }
    if meta.len() > MAX_TABLE_BYTES {
        bail!(
            "table file '{raw_path}' exceeds maximum supported size of {} MiB",
            MAX_TABLE_BYTES / (1024 * 1024)
        );
    }
    tokio::fs::read_to_string(&resolved)
        .await
        .with_context(|| format!("failed to read '{raw_path}' as UTF-8 text"))
}

fn read_table_result(
    id: &str,
    store: Option<&MetadataStore>,
    scope: Option<&ResultScopeHandle>,
) -> Result<String> {
    let store = store.context("stored result lookup is unavailable")?;
    let scope = scope
        .and_then(ResultScopeHandle::current)
        .context("stored result lookup is unavailable without an active conversation lineage")?;
    let (_tool_name, content) = store
        .get_tool_message_in_branch(&scope.session_id, scope.leaf_message_id.as_deref(), id)?
        .with_context(|| format!("no stored result handle '{id}' in this conversation branch"))?;
    if content.len() as u64 > MAX_TABLE_BYTES {
        bail!("stored result '{id}' exceeds maximum table size");
    }
    Ok(content)
}

fn parse_table(raw: &str) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        bail!("table input is empty");
    }
    if trimmed.starts_with('[') {
        return parse_json_table(trimmed);
    }
    parse_csv_table(trimmed)
}

fn parse_json_table(raw: &str) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let value: Value = serde_json::from_str(raw).context("invalid JSON table")?;
    let arr = value
        .as_array()
        .context("JSON table must be an array of objects")?;
    if arr.is_empty() {
        bail!("JSON table array is empty");
    }
    let mut headers = Vec::new();
    for item in arr {
        let obj = item
            .as_object()
            .context("each element of JSON table must be an object")?;
        for key in obj.keys() {
            if !headers.contains(key) {
                headers.push(key.clone());
            }
        }
    }
    let mut rows = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().unwrap();
        let row = headers
            .iter()
            .map(|h| {
                obj.get(h)
                    .and_then(value_to_string)
                    .unwrap_or_default()
            })
            .collect();
        rows.push(row);
    }
    Ok((headers, rows))
}

fn detect_csv_delimiter(first_line: &str) -> char {
    let mut in_quotes = false;
    let (mut commas, mut semis, mut tabs) = (0usize, 0usize, 0usize);
    for ch in first_line.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => commas += 1,
            ';' if !in_quotes => semis += 1,
            '\t' if !in_quotes => tabs += 1,
            _ => {}
        }
    }
    if semis > commas && semis >= tabs {
        ';'
    } else if tabs > commas && tabs > semis {
        '\t'
    } else {
        ','
    }
}

fn parse_csv_table(raw: &str) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let first_line = raw.lines().next().unwrap_or("");
    let delimiter = detect_csv_delimiter(first_line);
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current_field.push(ch);
            }
        } else if ch == '"' && current_field.is_empty() {
            in_quotes = true;
        } else if ch == delimiter {
            current_row.push(current_field.trim().to_string());
            current_field.clear();
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            current_row.push(current_field.trim().to_string());
            current_field.clear();
            if !(current_row.len() == 1 && current_row[0].is_empty()) {
                records.push(std::mem::take(&mut current_row));
            } else {
                current_row.clear();
            }
        } else {
            current_field.push(ch);
        }
    }
    if in_quotes {
        bail!("unterminated quoted CSV field");
    }
    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(current_field.trim().to_string());
        if !(current_row.len() == 1 && current_row[0].is_empty()) {
            records.push(current_row);
        }
    }
    if records.is_empty() {
        bail!("CSV table has no header row");
    }
    let headers = records.remove(0);
    Ok((headers, records))
}

fn find_column(headers: &[String], wanted: &str) -> Result<usize> {
    headers
        .iter()
        .position(|h| h == wanted)
        .or_else(|| headers.iter().position(|h| h.eq_ignore_ascii_case(wanted)))
        .with_context(|| format!("column '{wanted}' not found; available: {}", headers.join(", ")))
}

/// The ONE total order used for table sorting, replacing the former
/// per-pair numeric-or-lexical choice (which was intransitive: numeric
/// 9 < 10, lexical 10 < 9a, lexical 9a > 9 formed a cycle).
///
/// Values that `Decimal::parse` accepts (finite decimals) sort first, in
/// numeric order. All remaining values sort after them, in lexical order
/// of the raw cell string. Numerically equal values such as "1" and "1.0"
/// compare Equal. Because the numeric/non-numeric partition is decided
/// per value (not per pair), this order is transitive and total up to
/// ties; stable sorting preserves input order for ties.
fn compare_sort_values(a: &str, b: &str) -> Ordering {
    match (Decimal::parse(a), Decimal::parse(b)) {
        (Ok(da), Ok(db)) => da.cmp(&db),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn matches_filter(cell: &str, op: &str, target: &str) -> bool {
    let cell_trimmed = cell.trim();
    let target_trimmed = target.trim();
    match op {
        "eq" => match (Decimal::parse(cell_trimmed), Decimal::parse(target_trimmed)) {
            (Ok(a), Ok(b)) => a == b,
            _ => cell_trimmed.eq_ignore_ascii_case(target_trimmed),
        },
        "ne" => !matches_filter(cell, "eq", target),
        "contains" => cell_trimmed
            .to_lowercase()
            .contains(&target_trimmed.to_lowercase()),
        "gt" | "gte" | "lt" | "lte" => {
            match (Decimal::parse(cell_trimmed), Decimal::parse(target_trimmed)) {
                (Ok(a), Ok(b)) => match op {
                    "gt" => a > b,
                    "gte" => a >= b,
                    "lt" => a < b,
                    "lte" => a <= b,
                    _ => unreachable!(),
                },
                _ => match op {
                    "gt" => cell_trimmed > target_trimmed,
                    "gte" => cell_trimmed >= target_trimmed,
                    "lt" => cell_trimmed < target_trimmed,
                    "lte" => cell_trimmed <= target_trimmed,
                    _ => unreachable!(),
                },
            }
        }
        _ => false,
    }
}

fn compute_aggregate(op: &str, col_idx: Option<usize>, rows: &[&Vec<String>]) -> Result<Value> {
    if op == "count" {
        return Ok(json!(rows.len()));
    }
    let idx = col_idx.context("aggregate_op requires 'aggregate_column'")?;
    let mut vals = Vec::with_capacity(rows.len());
    for row in rows {
        let cell = row.get(idx).map(String::as_str).unwrap_or("");
        if cell.trim().is_empty() {
            continue;
        }
        vals.push(
            Decimal::parse(cell)
                .with_context(|| format!("non-numeric value '{cell}' in aggregate column"))?,
        );
    }
    if vals.is_empty() {
        return Ok(Value::Null);
    }
    let res = match op {
        "sum" => {
            let mut acc = Decimal::ZERO;
            for v in vals {
                acc = acc.checked_add(v)?;
            }
            acc
        }
        "avg" => {
            let count = Decimal::from_i64(vals.len() as i64)?;
            let mut acc = Decimal::ZERO;
            for v in vals {
                acc = acc.checked_add(v)?;
            }
            acc.checked_div(count)?
        }
        "min" => vals.into_iter().min().unwrap(),
        "max" => vals.into_iter().max().unwrap(),
        _ => bail!("unknown aggregate_op '{op}'; use sum, avg, min, max, or count"),
    };
    Ok(Value::String(res.format(None)))
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn value_to_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn read_limit(args: &Value) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_LIMIT as u64)
        .clamp(1, MAX_LIMIT as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn run_table(csv: &str, mut args: Value) -> Result<Value> {
        let dir = std::env::temp_dir().join(format!("pivon-table-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("t.csv");
        std::fs::write(&path, csv)?;
        args.as_object_mut()
            .expect("table args object")
            .insert("path".to_string(), json!(path.to_string_lossy()));
        let out = execute_table(&args, None, None, None).await;
        let _ = std::fs::remove_dir_all(&dir);
        let out = out?;
        Ok(serde_json::from_str(&out)?)
    }

    fn row_ids(result: &Value) -> Vec<String> {
        result["rows"]
            .as_array()
            .expect("rows array")
            .iter()
            .map(|row| row["id"].as_str().expect("id cell").to_string())
            .collect()
    }

    fn permutations(items: &[&str]) -> Vec<Vec<String>> {
        if items.len() <= 1 {
            return vec![items.iter().map(|s| s.to_string()).collect()];
        }
        let mut out = Vec::new();
        for i in 0..items.len() {
            let mut rest = items.to_vec();
            let first = rest.remove(i);
            for tail in permutations(&rest) {
                let mut v = vec![first.to_string()];
                v.extend(tail);
                out.push(v);
            }
        }
        out
    }

    #[tokio::test]
    async fn unknown_filter_op_is_argument_error_naming_valid_ops() {
        let err = run_table(
            "id,val\n1,x\n",
            json!({
                "filter_column": "val",
                "filter_op": "bogus",
                "filter_value": "x"
            }),
        )
        .await
        .expect_err("unknown filter_op must be an argument error, not an empty result");
        let msg = err.to_string();
        assert!(msg.contains("unknown filter_op 'bogus'"), "{msg}");
        assert!(
            msg.contains("eq, ne, contains, gt, gte, lt, lte"),
            "valid ops must be named: {msg}"
        );
    }

    #[test]
    fn sort_total_order_covers_mixed_9_10_9a_cycle_all_permutations() {
        // The former per-pair comparator cycled on this triple:
        // 9 < 10 (numeric), 10 < 9a (lexical), 9a > 9 (lexical).
        assert_eq!(compare_sort_values("9", "10"), Ordering::Less);
        assert_eq!(compare_sort_values("10", "9a"), Ordering::Less);
        assert_eq!(compare_sort_values("9a", "9"), Ordering::Greater);

        // Finite numerics first numerically, then the rest lexically.
        // Every permutation must sort to this one canonical order.
        let canonical = vec![
            "2".to_string(),
            "9".to_string(),
            "10".to_string(),
            "9a".to_string(),
            "b".to_string(),
        ];
        for mut perm in permutations(&["9", "10", "9a", "2", "b"]) {
            perm.sort_by(|a, b| compare_sort_values(a, b));
            assert_eq!(perm, canonical);
        }
    }

    #[tokio::test]
    async fn sort_descending_reverses_total_order_with_stable_ties() {
        let csv = "id,val\na1,1.0\nb1,5\na2,1\nb2,5\nc1,x\nd1,9a\n";

        // Ascending: numerics 1.0/1 (tie, input order), 5/5 (tie, input
        // order), then lexical 9a < x.
        let asc = run_table(csv, json!({"sort_by": "val"})).await.unwrap();
        assert_eq!(row_ids(&asc), vec!["a1", "a2", "b1", "b2", "d1", "c1"]);

        // Descending reverses the total order: lexical reversed first
        // (x, 9a), then numerics reversed (5, then 1). Ties ("5"/"5" and
        // "1.0"/"1") still keep input order under the stable sort.
        let desc = run_table(csv, json!({"sort_by": "val", "desc": true}))
            .await
            .unwrap();
        assert_eq!(row_ids(&desc), vec!["c1", "d1", "b1", "b2", "a1", "a2"]);
    }
}
