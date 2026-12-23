use super::date::execute_date_at;
use super::decimal::eval_expression;
use super::*;
use chrono::NaiveDate;
use pivon_memory::ToolOutcomeStatus;
use serde_json::json;

#[tokio::test]
async fn turkish_weekday_aliases_are_opt_in_and_still_validated() {
    let date = json!({
        "action": "date", "op": "next_weekday", "date": "2026-12-11", "weekday": "SALI"
    });
    assert!(ComputeTool::default().execute(date.clone()).await.is_err());
    let rules = serde_json::from_value(json!({
        "field": "weekday_tr",
        "labels": ["Pazartesi", "Salı", "Çarşamba", "Perşembe", "Cuma", "Cumartesi", "Pazar"],
        "aliases": {"sali": 2}
    }))
    .unwrap();
    let localized = ComputeTool::default().with_weekday_rules(Some(Arc::new(rules)));
    let result: Value = serde_json::from_str(&localized.execute(date).await.unwrap()).unwrap();
    assert_eq!(result["date"], "2026-12-15");
    assert_eq!(result["iso_weekday"], 2);
    assert_eq!(result["weekday_tr"], "Salı");
    assert!(localized
        .execute(json!({
            "action": "date", "date": "2026-12-11", "weekday": "SALI", "days": 1
        }))
        .await
        .is_err());
}

#[test]
fn eval_exact_decimal_avoids_float_drift_and_supports_functions() {
    assert_eq!(eval_expression("0.1 + 0.2", None).unwrap(), "0.3");
    assert_eq!(eval_expression("17 * 23", None).unwrap(), "391");
    assert_eq!(
        eval_expression("(1250.40 + 349.60) * 1.20", Some(2)).unwrap(),
        "1920.00"
    );
    assert_eq!(
        eval_expression("round(avg(10, 20, 25), 2)", None).unwrap(),
        "18.33"
    );
    assert_eq!(
        eval_expression("abs(-42.5) + min(3, 1, 2)", None).unwrap(),
        "43.5"
    );
    assert!(eval_expression("10 / 0", None).is_err());
    assert!(eval_expression("2 + * 3", None).is_err());
}

#[test]
fn date_handles_next_weekday_business_days_timezones_and_omitted_op_inference() {
    let wed = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap(); // Wednesday
    let next_fri: Value = serde_json::from_str(
        &execute_date_at(&json!({"op": "next_weekday", "weekday": "friday"}), wed).unwrap(),
    )
    .unwrap();
    assert_eq!(next_fri["date"], "2026-12-11");
    assert_eq!(next_fri["weekday"], "Friday");
    assert_eq!(next_fri["days_ahead"], 2);

    // Next Wednesday from Wednesday advances 7 days.
    let next_wed: Value = serde_json::from_str(
        &execute_date_at(&json!({"op": "next_weekday", "weekday": "wednesday"}), wed).unwrap(),
    )
    .unwrap();
    assert_eq!(next_wed["date"], "2026-12-16");

    // +3 business days from Wednesday -> Mon Dec 14 (skips Sat/Sun).
    let biz: Value = serde_json::from_str(
        &execute_date_at(&json!({"op": "add_business_days", "days": 3}), wed).unwrap(),
    )
    .unwrap();
    assert_eq!(biz["date"], "2026-12-14");

    let diff: Value = serde_json::from_str(
        &execute_date_at(
            &json!({"op": "diff_days", "date": "2026-12-09", "date2": "2026-12-14"}),
            wed,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(diff["calendar_days"], 5);
    assert_eq!(diff["business_days"], 3);

    let tz: Value = serde_json::from_str(
        &execute_date_at(
            &json!({
                "op": "convert_tz",
                "date": "2026-12-09 12:00:00",
                "from_tz": "UTC",
                "to_tz": "Europe/Istanbul"
            }),
            wed,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(tz["date"], "2026-12-09");
    assert_eq!(tz["time"], "15:00:00");

    // Unambiguous omitted-op inference.
    let inferred_today: Value =
        serde_json::from_str(&execute_date_at(&json!({}), wed).unwrap()).unwrap();
    assert_eq!(inferred_today["op"], "today");

    let inferred_wd: Value =
        serde_json::from_str(&execute_date_at(&json!({"date": "2026-12-11"}), wed).unwrap())
            .unwrap();
    assert_eq!(inferred_wd["op"], "weekday");
    assert_eq!(inferred_wd["weekday"], "Friday");

    // Ambiguous 'days' without op must error instead of guessing calendar vs business days.
    let err_days = execute_date_at(&json!({"days": 2}), wed)
        .unwrap_err()
        .to_string();
    assert!(err_days.contains("add_days") && err_days.contains("add_business_days"));

    let inferred_next: Value =
        serde_json::from_str(&execute_date_at(&json!({"weekday": "mon"}), wed).unwrap()).unwrap();
    assert_eq!(inferred_next["op"], "next_weekday");
    assert_eq!(inferred_next["date"], "2026-12-14");

    let inferred_diff: Value = serde_json::from_str(
        &execute_date_at(&json!({"date": "2026-12-09", "date2": "2026-12-14"}), wed).unwrap(),
    )
    .unwrap();
    assert_eq!(inferred_diff["op"], "diff_days");
    assert_eq!(inferred_diff["calendar_days"], 5);

    let inferred_tz: Value = serde_json::from_str(
        &execute_date_at(
            &json!({"date": "2026-12-09 12:00:00", "from_tz": "UTC", "to_tz": "Europe/Berlin"}),
            wed,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(inferred_tz["op"], "convert_tz");

    // Conflicting and ambiguous combinations must return validation errors.
    assert!(execute_date_at(&json!({"from_tz": "UTC"}), wed).is_err());
    assert!(execute_date_at(&json!({"days": 2, "date2": "2026-12-14"}), wed).is_err());
    assert!(execute_date_at(&json!({"weekday": "friday", "to_tz": "UTC"}), wed).is_err());
    assert!(execute_date_at(&json!({"op": "today", "date": "2026-12-14"}), wed).is_err());
    assert!(execute_date_at(&json!({"op": "weekday", "days": 2}), wed).is_err());
    assert!(execute_date_at(
        &json!({"op": "add_days", "days": 2, "weekday": "friday"}),
        wed
    )
    .is_err());
    assert!(execute_date_at(
        &json!({"op": "add_business_days", "days": 2, "to_tz": "UTC"}),
        wed
    )
    .is_err());
    assert!(execute_date_at(
        &json!({"op": "diff_days", "date2": "2026-12-14", "days": 1}),
        wed
    )
    .is_err());
    assert!(execute_date_at(
        &json!({"op": "next_weekday", "weekday": "friday", "days": 1}),
        wed
    )
    .is_err());
    assert!(execute_date_at(
        &json!({"op": "convert_tz", "date": "2026-12-09 12:00:00", "to_tz": "UTC", "days": 1}),
        wed
    )
    .is_err());

    // RFC3339 timestamp with explicit offset must reject conflicting from_tz, while succeeding without from_tz.
    let rfc_err = execute_date_at(
        &json!({
            "op": "convert_tz",
            "date": "2026-12-09T12:00:00Z",
            "from_tz": "America/New_York",
            "to_tz": "Europe/Istanbul"
        }),
        wed,
    )
    .unwrap_err()
    .to_string();
    assert!(
        rfc_err.contains("already carries an explicit timezone offset"),
        "{rfc_err}"
    );

    let rfc_ok: Value = serde_json::from_str(
        &execute_date_at(
            &json!({
                "op": "convert_tz",
                "date": "2026-12-09T12:00:00Z",
                "to_tz": "Europe/Istanbul"
            }),
            wed,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(rfc_ok["time"], "15:00:00");
}

#[tokio::test]
async fn table_reconciles_filtered_csv_with_path_policy_and_branch_results() {
    let dir = std::env::temp_dir().join(format!("pivon-compute-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("invoices.csv");
    std::fs::write(
        &csv_path,
        "id;vendor;status;amount\n1;\"Acme, Inc\";paid;100.10\n2;Beta;pending;50.20\n3;Gamma;paid;200.30\n",
    )
    .unwrap();
    // Secret file inside root must still be blocked by PathPolicy.
    std::fs::write(dir.join(".env"), "SECRET=123\n").unwrap();

    let policy = Arc::new(PathPolicy::new(dir.clone()));
    let store = MetadataStore::open_in_memory().unwrap();
    store.create_session("s1", None, "Calc", None).unwrap();
    let msg_id = "3f2a1c8b-1111-2222-3333-444444444444";
    store
        .add_session_message(&pivon_memory::metadata::MessageRecord {
            id: msg_id.to_string(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: "tool".to_string(),
            content: Some(
                r#"[{"item":"a","cost":"10.25"},{"item":"b","cost":"19.75"}]"#.to_string(),
            ),
            name: Some("read_file".to_string()),
            tool_call_id: Some("c1".to_string()),
            tool_calls_json: None,
            sources_json: None,
            token_count: 12,
            created_at: 1,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::VerifiedSuccess),
            scrubbed: false,
        })
        .unwrap();
    let handle = "#r3f2a1c8b".to_string();
    let scope = ResultScopeHandle::new("s1", Some(msg_id.to_string()));
    let tool = ComputeTool::with_context(Some(policy), store, Some(scope));

    // Read-only even when the model leaves out `action`: never ask for approval.
    assert!(!tool
        .mutation_for_args(&json!({"expression": "48213 * 9177"}))
        .unwrap());

    // Filtered semicolon CSV sum.
    let res: Value = serde_json::from_str(
        &tool
            .execute(json!({
                "action": "table",
                "path": "invoices.csv",
                "filter_column": "status",
                "filter_op": "eq",
                "filter_value": "paid",
                "aggregate_op": "sum",
                "aggregate_column": "amount"
            }))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(res["matched_rows"], 2);
    assert_eq!(res["value"], "300.4");

    // PathPolicy blocks .env and traversal outside root.
    assert!(tool
        .execute(json!({"action": "table", "path": ".env"}))
        .await
        .is_err());
    assert!(tool
        .execute(json!({"action": "table", "path": "../outside.csv"}))
        .await
        .is_err());

    // JSON stored result handle lookup scoped by branch lineage.
    let json_res: Value = serde_json::from_str(
        &tool
            .execute(json!({
                "action": "table",
                "result_id": handle,
                "aggregate_op": "sum",
                "aggregate_column": "cost"
            }))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(json_res["value"], "30");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn table_orders_and_filters_a_column_of_numbers_and_text() {
    let root = std::env::temp_dir().join(format!("pivon-table-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("t.csv"), "v\n10\nn/a\n9\n1a\n100\n").unwrap();
    let store = MetadataStore::open_in_memory().unwrap();
    let tool = ComputeTool::with_context(
        Some(std::sync::Arc::new(PathPolicy::new(root.clone()))),
        store,
        None,
    );

    let sorted = tool
        .execute(json!({"action": "table", "path": "t.csv", "sort_by": "v"}))
        .await
        .unwrap();
    let places: Vec<_> = ["\"9\"", "\"10\"", "\"100\"", "\"1a\"", "\"n/a\""]
        .iter()
        .map(|value| {
            sorted
                .find(value)
                .unwrap_or_else(|| panic!("{value} in {sorted}"))
        })
        .collect();
    assert!(places.is_sorted(), "{sorted}");

    let filter = |op: &str| json!({"action": "table", "path": "t.csv", "filter_column": "v", "filter_op": op, "filter_value": "9"});
    let above: Value = serde_json::from_str(&tool.execute(filter("gt")).await.unwrap()).unwrap();
    assert_eq!(above["matched_rows"], 2);
    let error = tool.execute(filter("starts_with")).await.unwrap_err();
    assert!(error.to_string().contains("contains"), "{error}");
    let _ = std::fs::remove_dir_all(root);
}
