//! Deterministic calendar, weekday, business-day, and IANA timezone math.

use crate::extras::WeekdayRules;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Weekday};
use chrono_tz::Tz;
use serde_json::{json, Value};

pub(super) fn execute_date(args: &Value, weekday_rules: Option<&WeekdayRules>) -> Result<String> {
    execute_date_localized_at(args, Local::now().date_naive(), weekday_rules)
}

#[cfg(test)]
pub(crate) fn execute_date_at(args: &Value, host_today: NaiveDate) -> Result<String> {
    execute_date_localized_at(args, host_today, None)
}

pub(super) fn execute_date_localized_at(
    args: &Value,
    host_today: NaiveDate,
    weekday_rules: Option<&WeekdayRules>,
) -> Result<String> {
    let op = resolve_date_op(args)?;
    validate_date_fields(&op, args)?;

    let anchor_date = match optional_str(args, "date") {
        Some(raw) => parse_naive_date(raw)?,
        None => host_today,
    };

    match op.as_str() {
        "today" => format_date_json("today", host_today, None, weekday_rules),
        "weekday" => format_date_json("weekday", anchor_date, None, weekday_rules),
        "next_weekday" => {
            let target_raw = optional_str(args, "weekday")
                .context("compute date op='next_weekday' requires 'weekday'")?;
            let target = parse_weekday(target_raw, weekday_rules)?;
            let anchor_num = i64::from(anchor_date.weekday().num_days_from_monday());
            let target_num = i64::from(target.num_days_from_monday());
            let mut delta = (target_num - anchor_num).rem_euclid(7);
            if delta == 0 {
                delta = 7;
            }
            let next_date = anchor_date + Duration::days(delta);
            format_date_json("next_weekday", next_date, Some(json!({
                "anchor_date": anchor_date.format("%Y-%m-%d").to_string(),
                "days_ahead": delta,
            })), weekday_rules)
        }
        "add_days" => {
            let days = required_i64(args, "days", "add_days")?;
            let result = anchor_date
                .checked_add_signed(Duration::days(days))
                .context("date overflow in add_days")?;
            format_date_json("add_days", result, Some(json!({
                "anchor_date": anchor_date.format("%Y-%m-%d").to_string(),
                "days_added": days,
            })), weekday_rules)
        }
        "add_business_days" => {
            let days = required_i64(args, "days", "add_business_days")?;
            let result = add_business_days(anchor_date, days)?;
            format_date_json("add_business_days", result, Some(json!({
                "anchor_date": anchor_date.format("%Y-%m-%d").to_string(),
                "business_days_added": days,
            })), weekday_rules)
        }
        "diff_days" => {
            let date2_raw = optional_str(args, "date2")
                .context("compute date op='diff_days' requires 'date2'")?;
            let date2 = parse_naive_date(date2_raw)?;
            let calendar_days = (date2 - anchor_date).num_days();
            let business_days = count_business_days_between(anchor_date, date2);
            Ok(serde_json::to_string(&json!({
                "op": "diff_days",
                "date": anchor_date.format("%Y-%m-%d").to_string(),
                "weekday": weekday_english(anchor_date.weekday()),
                "date2": date2.format("%Y-%m-%d").to_string(),
                "weekday2": weekday_english(date2.weekday()),
                "calendar_days": calendar_days,
                "business_days": business_days,
            }))?)
        }
        "convert_tz" => {
            let raw_dt = optional_str(args, "date")
                .context("compute date op='convert_tz' requires 'date'")?;
            let to_tz_raw = optional_str(args, "to_tz")
                .context("compute date op='convert_tz' requires 'to_tz'")?;
            let to_tz: Tz = to_tz_raw
                .parse()
                .map_err(|_| anyhow::anyhow!("unknown IANA timezone '{to_tz_raw}'"))?;
            let from_tz_raw = optional_str(args, "from_tz");
            convert_timezone(raw_dt, from_tz_raw, to_tz)
        }
        _ => bail!(
            "unknown compute date op '{op}'; use today, weekday, next_weekday, add_days, add_business_days, diff_days, or convert_tz"
        ),
    }
}

fn format_date_json(
    op: &str,
    date: NaiveDate,
    extra: Option<Value>,
    weekday_rules: Option<&WeekdayRules>,
) -> Result<String> {
    let mut obj = serde_json::Map::new();
    obj.insert("op".into(), json!(op));
    obj.insert("date".into(), json!(date.format("%Y-%m-%d").to_string()));
    obj.insert("weekday".into(), json!(weekday_english(date.weekday())));
    obj.insert(
        "iso_weekday".into(),
        json!(date.weekday().number_from_monday()),
    );
    if let Some(rules) = weekday_rules {
        let label = &rules.labels[date.weekday().num_days_from_monday() as usize];
        obj.insert(rules.field.clone(), json!(label));
    }
    if let Some(Value::Object(map)) = extra {
        for (k, v) in map {
            obj.insert(k, v);
        }
    }
    Ok(serde_json::to_string(&Value::Object(obj))?)
}

fn resolve_date_op(args: &Value) -> Result<String> {
    if let Some(op) = optional_str(args, "op") {
        return Ok(op.to_ascii_lowercase());
    }
    let has_to_tz = optional_str(args, "to_tz").is_some();
    let has_from_tz = optional_str(args, "from_tz").is_some();
    let has_date2 = optional_str(args, "date2").is_some();
    let has_weekday = optional_str(args, "weekday").is_some();
    let has_days = args.get("days").is_some_and(|v| !v.is_null());
    let has_date = optional_str(args, "date").is_some();

    if has_from_tz && !has_to_tz {
        bail!("ambiguous date arguments: 'from_tz' requires 'to_tz' and op='convert_tz'");
    }
    if has_days && !has_to_tz && !has_date2 && !has_weekday {
        bail!(
            "ambiguous date arguments: 'days' without 'op' could mean calendar 'add_days' or 'add_business_days'; specify 'op' explicitly"
        );
    }

    let mut inferred = Vec::new();
    if has_to_tz {
        inferred.push("convert_tz");
    }
    if has_date2 {
        inferred.push("diff_days");
    }
    if has_weekday {
        inferred.push("next_weekday");
    }
    if has_days {
        inferred.push("add_days");
    }

    match inferred.as_slice() {
        [] if has_date => Ok("weekday".to_string()),
        [] => Ok("today".to_string()),
        [single] => Ok((*single).to_string()),
        _ => bail!("conflicting date arguments without 'op'; specify 'op' explicitly"),
    }
}

fn validate_date_fields(op: &str, args: &Value) -> Result<()> {
    let has = |key: &str| {
        args.get(key)
            .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
    };
    let allowed: &[&str] = match op {
        "today" => &[],
        "weekday" => &["date"],
        "next_weekday" => &["date", "weekday"],
        "add_days" | "add_business_days" => &["date", "days"],
        "diff_days" => &["date", "date2"],
        "convert_tz" => &["date", "from_tz", "to_tz"],
        _ => return Ok(()),
    };
    for field in ["date", "date2", "days", "weekday", "from_tz", "to_tz"] {
        if has(field) && !allowed.contains(&field) {
            bail!(
                "conflicting date argument '{field}' for op='{op}'; remove '{field}' or change 'op'"
            );
        }
    }
    Ok(())
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn required_i64(args: &Value, key: &str, op: &str) -> Result<i64> {
    args.get(key)
        .and_then(Value::as_i64)
        .with_context(|| format!("compute date op='{op}' requires integer '{key}'"))
}

fn parse_naive_date(raw: &str) -> Result<NaiveDate> {
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(date);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok(dt.date_naive());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M"))
    {
        return Ok(ndt.date());
    }
    bail!("invalid date '{raw}'; expected YYYY-MM-DD or RFC3339 timestamp")
}

fn parse_weekday(raw: &str, weekday_rules: Option<&WeekdayRules>) -> Result<Weekday> {
    if let Some(day) = weekday_rules
        .and_then(|rules| rules.aliases.get(&raw.trim().to_lowercase()))
        .and_then(|day| day.checked_sub(1))
    {
        return Ok(Weekday::try_from(day)?);
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "mon" | "monday" => Ok(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Ok(Weekday::Tue),
        "wed" | "wednesday" => Ok(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Ok(Weekday::Thu),
        "fri" | "friday" => Ok(Weekday::Fri),
        "sat" | "saturday" => Ok(Weekday::Sat),
        "sun" | "sunday" => Ok(Weekday::Sun),
        _ => bail!("unknown weekday '{raw}'"),
    }
}

fn weekday_english(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

fn is_weekend(day: Weekday) -> bool {
    matches!(day, Weekday::Sat | Weekday::Sun)
}

fn add_business_days(start: NaiveDate, days: i64) -> Result<NaiveDate> {
    if days.unsigned_abs() > 100_000 {
        bail!("business day offset too large");
    }
    let step = if days >= 0 { 1 } else { -1 };
    let mut remaining = days.abs();
    let mut current = start;
    while remaining > 0 {
        current += Duration::days(step);
        if !is_weekend(current.weekday()) {
            remaining -= 1;
        }
    }
    Ok(current)
}

fn count_business_days_between(start: NaiveDate, end: NaiveDate) -> i64 {
    if start == end {
        return 0;
    }
    let (step, target) = if end > start { (1, end) } else { (-1, end) };
    let mut current = start;
    let mut count = 0i64;
    while current != target {
        current += Duration::days(step);
        if !is_weekend(current.weekday()) {
            count += step;
        }
    }
    count
}

fn convert_timezone(raw_dt: &str, from_tz: Option<&str>, to_tz: Tz) -> Result<String> {
    let converted = if let Ok(dt) = DateTime::parse_from_rfc3339(raw_dt) {
        if from_tz.is_some() {
            bail!(
                "timestamp '{raw_dt}' already carries an explicit timezone offset; omit from_tz or pass a naive timestamp"
            );
        }
        dt.with_timezone(&to_tz)
    } else {
        let naive = NaiveDateTime::parse_from_str(raw_dt, "%Y-%m-%d %H:%M:%S")
            .or_else(|_| NaiveDateTime::parse_from_str(raw_dt, "%Y-%m-%dT%H:%M:%S"))
            .or_else(|_| NaiveDateTime::parse_from_str(raw_dt, "%Y-%m-%d %H:%M"))
            .or_else(|_| {
                NaiveDate::parse_from_str(raw_dt, "%Y-%m-%d")
                    .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
            })
            .with_context(|| {
                format!("invalid timestamp '{raw_dt}'; expected RFC3339 or YYYY-MM-DD[ HH:MM[:SS]]")
            })?;
        let source_name = from_tz
            .map(str::to_string)
            .or_else(|| iana_time_zone::get_timezone().ok())
            .unwrap_or_else(|| "UTC".to_string());
        let source_tz: Tz = source_name
            .parse()
            .map_err(|_| anyhow::anyhow!("unknown IANA timezone '{source_name}'"))?;
        let local_dt = source_tz
            .from_local_datetime(&naive)
            .earliest()
            .with_context(|| {
                format!("ambiguous or invalid local time '{raw_dt}' in {source_tz}")
            })?;
        local_dt.with_timezone(&to_tz)
    };
    Ok(serde_json::to_string(&json!({
        "op": "convert_tz",
        "to_tz": to_tz.name(),
        "timestamp": converted.to_rfc3339(),
        "date": converted.date_naive().format("%Y-%m-%d").to_string(),
        "time": converted.time().format("%H:%M:%S").to_string(),
        "weekday": weekday_english(converted.weekday()),
    }))?)
}
