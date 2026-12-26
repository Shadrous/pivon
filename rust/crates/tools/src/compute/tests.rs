use super::date::execute_date_at;
use super::eval::eval_expression;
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

/// Calculations Qwen3.5 4B sent for the vendor cost case, word for word.
const QWEN_CALCULATIONS: [(&str, &str); 9] = [
    (
        r"# Vendor A calculation
setup_fee = 450 * (1 - 0.12)  # $450 with 12% discount
year1 = 13.40 * 12  # $13.40/month × 12 months
year2 = year1 * 1.085  # Year 2 escalated by 8.5%
year3 = year2 * 1.085  # Year 3 escalated by another 8.5%
vendor_a_total = setup_fee + year1 + year2 + year3
vendor_a_total",
        "920.57",
    ),
    (
        r"# Vendor A calculation
setup_fee = 450
discount = 0.12
net_setup_fee = setup_fee * (1 - discount)
year1_monthly = 13.40
year1_total = year1_monthly * 12
year2_total = year1_total * 1.085
year3_total = year2_total * 1.085
vendor_a_total = net_setup_fee + year1_total + year2_total + year3_total
round(vendor_a_total, 2)",
        "920.57",
    ),
    (
        r"# Vendor B calculation
yearly_rate = 315.25
years = 3
vendor_b_total = yearly_rate * years
round(vendor_b_total, 2)",
        "945.75",
    ),
    (
        r"# Savings calculation
vendor_a = 920.58
vendor_b = 945.75
savings = vendor_b - vendor_a
round(savings, 2)",
        "25.17",
    ),
    (
        r"# Vendor A calculation
# Setup fee with 12% discount
setup_fee = 450 * 0.88
# Year 1
year1_monthly = 13.40
year1_total = year1_monthly * 12
# Year 2 (8.5% escalation)
year2_monthly = year1_monthly * 1.085
year2_total = year2_monthly * 12
# Year 3 (another 8.5% escalation from Year 2)
year3_monthly = year2_monthly * 1.085
year3_total = year3_monthly * 12
# Total Vendor A
vendor_a_total = setup_fee + year1_total + year2_total + year3_total

# Vendor B calculation
vendor_b_total = 315.25 * 3

# Savings
savings = vendor_b_total - vendor_a_total

# Round to 2 decimal places
round(vendor_a_total, 2), round(vendor_b_total, 2), round(savings, 2)",
        "round(vendor_a_total, 2) = 920.57; round(vendor_b_total, 2) = 945.75; round(savings, 2) = 25.18",
    ),
    (
        r"# Vendor A calculations
setup_fee_discounted = 450 * (1 - 0.12)  # $450 with 12% discount
year1_annual = 13.40 * 12  # Year 1 annual cost
year2_annual = year1_annual * 1.085  # Year 2 with 8.5% escalation
year3_annual = year2_annual * 1.085  # Year 3 with compounded 8.5% escalation
vendor_a_total = setup_fee_discounted + year1_annual + year2_annual + year3_annual
vendor_a_total",
        "920.57",
    ),
    (
        r"# Vendor A setup fee with 12% discount
vendor_a_setup = 450 * (1 - 0.12)
# Vendor A Year 1 monthly cost
vendor_a_year1_monthly = 13.40
# Vendor A Year 1 total
vendor_a_year1_total = vendor_a_year1_monthly * 12
# Vendor A Year 2 monthly cost (8.5% increase)
vendor_a_year2_monthly = vendor_a_year1_monthly * 1.085
# Vendor A Year 2 total
vendor_a_year2_total = vendor_a_year2_monthly * 12
# Vendor A Year 3 monthly cost (another 8.5% increase from Year 2)
vendor_a_year3_monthly = vendor_a_year2_monthly * 1.085
# Vendor A Year 3 total
vendor_a_year3_total = vendor_a_year3_monthly * 12
# Vendor A total TCO
vendor_a_total = vendor_a_setup + vendor_a_year1_total + vendor_a_year2_total + vendor_a_year3_total

# Vendor B flat rate for 3 years
vendor_b_total = 315.25 * 3

# Savings
savings = vendor_b_total - vendor_a_total

vendor_a_total, vendor_b_total, savings",
        "vendor_a_total = 920.57; vendor_b_total = 945.75; savings = 25.18",
    ),
    (
        r"# Vendor A calculation
# Setup fee with 12% discount
setup_fee_discounted = 450 * (1 - 0.12)
# Year 1 annual cost
year1_annual = 13.40 * 12
# Year 2 monthly fee (8.5% escalation)
year2_monthly = 13.40 * 1.085
year2_annual = year2_monthly * 12
# Year 3 monthly fee (compounded 8.5%)
year3_monthly = year2_monthly * 1.085
year3_annual = year3_monthly * 12
# Total Vendor A
vendor_a_total = setup_fee_discounted + year1_annual + year2_annual + year3_annual
vendor_a_total",
        "920.57",
    ),
    (
        r"# Vendor B calculation
vendor_b_total = 315.25 * 3
vendor_b_total",
        "945.75",
    ),
];

#[test]
fn eval_accepts_the_calculations_small_models_write() {
    for (expression, expected) in QWEN_CALCULATIONS {
        let result = eval_expression(expression, Some(2)).unwrap();
        assert_eq!(result, expected, "{expression}");
    }
    // From LFM3 1.7B in the same case.
    for (expression, expected) in [
        (
            "450 * 0.88 + 13.40 * 12 + (13.40 * 1.085) * 12 + (13.40 * 1.085**2) * 12",
            "920.57",
        ),
        (
            "450*0.88 + (13.40*12) + (13.40*1.085*12) + ((13.40*1.085**2)*12)",
            "920.57",
        ),
        (
            "(450*0.88) + (13.40*12) + (13.40*1.085*12) + (13.40*(1.085**2)*12)",
            "920.57",
        ),
        (
            "(450 * 0.88) + (13.40 * 12) + (13.40 * 1.085 * 12) + (13.40 * (1.085**2) * 12)",
            "920.57",
        ),
        ("1.085**2", "1.18"),
    ] {
        assert_eq!(eval_expression(expression, Some(2)).unwrap(), expected);
    }
}

#[tokio::test]
async fn eval_result_labels_several_values() {
    let run = |expression: &'static str| async move {
        let output = ComputeTool::default()
            .execute(json!({"action": "eval", "expression": expression, "precision": 1}))
            .await
            .unwrap();
        serde_json::from_str::<Value>(&output).unwrap()["result"].clone()
    };
    assert_eq!(
        run("a = 2\nb = a / 3\na, b, max(a, b)").await,
        "a = 2.0; b = 0.7; max(a, b) = 2.0"
    );
    assert_eq!(run("a = 2\na * 2").await, "4.0");
}

#[test]
fn eval_lines_set_and_reuse_names() {
    for (expression, expected) in [
        ("x = 2\nx = x * 3", "6"),
        ("\n  # note\r\nx = 2\r\n\r\nx + 1  # done\n", "3"),
        ("total = (1 +  # one\n  2\n)\ntotal", "3"),
        ("1 +\n2", "3"),
        ("a = 1\nb = 2\na,\nb", "a = 1; b = 2"),
        // A name may match a function without breaking the call, and case counts.
        ("max = 5\nmax(max, 3) + max", "10"),
        ("P = 10\np = 3\nP - p", "7"),
        ("ROUND(2.5)", "3"),
        ("yıllık_ücret = 12\nمجموع = 3\nyıllık_ücret * مجموع", "36"),
        ("कीमत = 4\nकीमत * 2", "8"),
    ] {
        let result = eval_expression(expression, None).unwrap();
        assert_eq!(result, expected, "{expression}");
    }
}

#[test]
fn eval_powers_follow_ordinary_precedence_and_stay_bounded() {
    for (expression, expected) in [
        ("2 ** 10", "1024"),
        ("2 ^ 10", "1024"),
        ("2 ** 3 ** 2", "512"),
        ("-2 ** 2", "-4"),
        ("(-2) ** 3", "-8"),
        ("3 * 2 ** 2", "12"),
        ("0 ** 0", "1"),
        ("2 ** -2", "0.25"),
        ("0.001 ** -3", "1000000000"),
        ("round(1000 * 0.01 / (1 - 1.01 ** -12), 2)", "88.85"),
        ("1 ** 10000", "1"),
    ] {
        let result = eval_expression(expression, None).unwrap();
        assert_eq!(result, expected, "{expression}");
    }
    for (expression, expected) in [
        ("4 ** 0.5", "whole number"),
        ("1 ** 10001", "from -10000 to 10000"),
        ("1 ** -10001", "from -10000 to 10000"),
        ("9 ** 9 ** 9", "from -10000 to 10000"),
        ("10 ** 1000", "too large"),
        ("0 ** -1", "division by zero"),
    ] {
        let error = eval_expression(expression, None).unwrap_err().to_string();
        assert!(error.contains(expected), "{expression}: {error}");
    }
}

#[test]
fn eval_errors_say_what_to_send_instead() {
    for (expression, problem) in [
        ("", "empty"),
        ("# only a note", "empty"),
        ("$5 * 2", "unsupported character '$'"),
        ("\"text\"", "unsupported character '\"'"),
        ("2 x", "unexpected 'x'"),
        ("5 == 5", "unexpected '='"),
        ("x = 1, 2", "unexpected ','"),
        ("450 * 12%", "ends too early"),
        ("y = 3\nx = 12%\ny", "ends too early"),
        ("(1 + 2", "missing closing ')'"),
        ("1 + 2)", "unexpected ')'"),
        // Returning only the second line would silently drop the first.
        ("10 * 2\n30 * 4", "line '10 * 2' needs a name"),
        ("10\n+ 5", "line '10' needs a name"),
    ] {
        let error = eval_expression(expression, None).unwrap_err().to_string();
        assert!(error.contains(problem), "{expression}: {error}");
        assert!(
            error.contains("eval accepts numbers"),
            "{expression}: {error}"
        );
        assert!(error.len() < 320, "{error}");
    }
    for (expression, expected) in [
        (
            "price * 2",
            "unknown name 'price'; give it a value on an earlier line, as in price = 5",
        ),
        ("a = b\nb = 2\na", "unknown name 'b'"),
        ("sqrt(4)", "supported: abs, round, min, max, sum, avg"),
        ("x = 0\n5 / x", "division by zero"),
        ("5 % 0", "modulo by zero"),
        ("1,250.40 * 2", "write 1250.40, not 1,250.40"),
    ] {
        let error = eval_expression(expression, None).unwrap_err().to_string();
        assert!(error.contains(expected), "{expression}: {error}");
    }
}

#[test]
fn eval_bounds_its_input() {
    let nested = |depth: usize| format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    assert_eq!(eval_expression(&nested(60), None).unwrap(), "1");
    for (input, expected) in [
        (nested(1_000), "nested too deeply"),
        ("-".repeat(1_000) + "1", "nested too deeply"),
        ("1**".repeat(1_000) + "1", "nested too deeply"),
        ("x = 1\n".repeat(101), "more than 100 lines"),
        ("1".repeat(4_001), "longer than 4000 characters"),
    ] {
        let error = eval_expression(&input, None).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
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
