//! 严格的工具参数校验：真实 JSON 类型、必填、长度/数值范围、枚举与未知字段拒绝。

use crate::domain::Period;
use crate::signal::Sensitivity;
use chrono::NaiveDate;
use serde_json::{Map, Value};

pub(super) fn object<'a>(
    tool: &str,
    args: &'a Value,
    allowed: &[&str],
) -> Result<&'a Map<String, Value>, String> {
    let Some(map) = args.as_object() else {
        return Err(format!("{tool}: arguments 必须是 JSON 对象"));
    };
    for key in map.keys() {
        if !allowed.iter().any(|name| *name == key.as_str()) {
            return Err(format!("{tool}: 未知参数 `{key}`"));
        }
    }
    Ok(map)
}

fn find<'a>(
    map: &'a Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<&'a Value>, String> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::Null) => Err(format!("{tool}: 参数 `{key}` 不能为 null")),
        Some(value) => Ok(Some(value)),
    }
}

pub(super) fn req_str_bounded(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
    min_chars: usize,
    max_chars: usize,
) -> Result<String, String> {
    let Some(value) = find(map, tool, key)? else {
        return Err(format!("{tool}: 缺少必填参数 `{key}`"));
    };
    let Some(text) = value.as_str() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为字符串"));
    };
    let text = text.trim();
    let len = text.chars().count();
    if len < min_chars || len > max_chars {
        return Err(format!(
            "{tool}: 参数 `{key}` 长度必须在 {min_chars}-{max_chars} 字符之间"
        ));
    }
    Ok(text.to_string())
}

pub(super) fn opt_str_bounded(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
    min_chars: usize,
    max_chars: usize,
) -> Result<Option<String>, String> {
    let Some(value) = find(map, tool, key)? else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为字符串"));
    };
    let text = text.trim();
    let len = text.chars().count();
    if len < min_chars || len > max_chars {
        return Err(format!(
            "{tool}: 参数 `{key}` 长度必须在 {min_chars}-{max_chars} 字符之间"
        ));
    }
    Ok(Some(text.to_string()))
}

fn validate_code(raw: &str, tool: &str, key: &str) -> Result<String, String> {
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{tool}: 参数 `{key}` 必须为 6 位数字股票代码"));
    }
    Ok(raw.to_string())
}

pub(super) fn req_code(map: &Map<String, Value>, tool: &str, key: &str) -> Result<String, String> {
    let Some(value) = find(map, tool, key)? else {
        return Err(format!("{tool}: 缺少必填参数 `{key}`"));
    };
    let Some(raw) = value.as_str() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为字符串"));
    };
    validate_code(raw, tool, key)
}

pub(super) fn opt_code(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<String>, String> {
    let Some(value) = find(map, tool, key)? else {
        return Ok(None);
    };
    let Some(raw) = value.as_str() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为字符串"));
    };
    Ok(Some(validate_code(raw, tool, key)?))
}

pub(super) fn req_codes(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
    max_items: usize,
) -> Result<Vec<String>, String> {
    let Some(value) = find(map, tool, key)? else {
        return Err(format!("{tool}: 缺少必填参数 `{key}`"));
    };
    let Some(items) = value.as_array() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为字符串数组"));
    };
    if items.is_empty() || items.len() > max_items {
        return Err(format!("{tool}: 参数 `{key}` 必须包含 1-{max_items} 项"));
    }
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let Some(raw) = item.as_str() else {
            return Err(format!("{tool}: 参数 `{key}[{idx}]` 必须为字符串"));
        };
        let code = validate_code(raw, tool, key)?;
        if out.contains(&code) {
            return Err(format!("{tool}: 参数 `{key}` 包含重复代码"));
        }
        out.push(code);
    }
    Ok(out)
}

fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..].iter().all(u8::is_ascii_digit)
        && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

pub(super) fn opt_date(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<String>, String> {
    let Some(value) = find(map, tool, key)? else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为 YYYY-MM-DD 字符串"));
    };
    if !is_iso_date(text) {
        return Err(format!("{tool}: 参数 `{key}` 必须为有效日期（YYYY-MM-DD）"));
    }
    Ok(Some(text.to_string()))
}

pub(super) fn opt_u32(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, String> {
    let Some(value) = find(map, tool, key)? else {
        return Ok(default);
    };
    let Some(number) = value.as_u64() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为整数"));
    };
    if number < u64::from(min) || number > u64::from(max) {
        return Err(format!("{tool}: 参数 `{key}` 超出范围（{min}-{max}）"));
    }
    Ok(number as u32)
}

pub(super) fn opt_f64(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
    default: f64,
    min: f64,
    max: f64,
) -> Result<f64, String> {
    let Some(value) = find(map, tool, key)? else {
        return Ok(default);
    };
    let Some(number) = value.as_f64() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为数字"));
    };
    if !number.is_finite() || number < min || number > max {
        return Err(format!("{tool}: 参数 `{key}` 超出范围（{min}-{max}）"));
    }
    Ok(number)
}

pub(super) fn opt_enum(
    map: &Map<String, Value>,
    tool: &str,
    key: &str,
    default: &str,
    allowed: &[&str],
) -> Result<String, String> {
    let Some(value) = find(map, tool, key)? else {
        return Ok(default.to_string());
    };
    let Some(text) = value.as_str() else {
        return Err(format!("{tool}: 参数 `{key}` 必须为字符串"));
    };
    if allowed.contains(&text) {
        Ok(text.to_string())
    } else {
        Err(format!(
            "{tool}: 参数 `{key}` 必须为 {} 之一",
            allowed.join("/")
        ))
    }
}

pub(super) fn opt_sensitivity(map: &Map<String, Value>, tool: &str) -> Result<Sensitivity, String> {
    match opt_enum(
        map,
        tool,
        "sensitivity",
        "standard",
        &["standard", "sensitive", "strict"],
    )?
    .as_str()
    {
        "sensitive" => Ok(Sensitivity::Sensitive),
        "strict" => Ok(Sensitivity::Strict),
        _ => Ok(Sensitivity::Standard),
    }
}

pub(super) fn opt_period(map: &Map<String, Value>, tool: &str) -> Result<Period, String> {
    match opt_enum(
        map,
        tool,
        "period",
        "daily",
        &["daily", "weekly", "monthly", "5m", "15m", "30m", "60m"],
    )?
    .as_str()
    {
        "weekly" => Ok(Period::Weekly),
        "monthly" => Ok(Period::Monthly),
        "5m" => Ok(Period::Min5),
        "15m" => Ok(Period::Min15),
        "30m" => Ok(Period::Min30),
        "60m" => Ok(Period::Min60),
        _ => Ok(Period::Daily),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_unknown_fields_and_wrong_types() {
        let map = json!({"limit": "10", "unknown": 1});
        let obj = object("kline", &map, &["code", "limit"]).unwrap_err();
        assert!(obj.contains("未知参数"));
        let map = json!({"limit": "10"});
        let obj = object("kline", &map, &["code", "limit"]).unwrap();
        assert!(
            opt_u32(obj, "kline", "limit", 5, 1, 20)
                .unwrap_err()
                .contains("整数")
        );
        let map = json!({"limit": 1.5});
        let obj = object("kline", &map, &["limit"]).unwrap();
        assert!(
            opt_u32(obj, "kline", "limit", 5, 1, 20)
                .unwrap_err()
                .contains("整数")
        );
        let map = json!({"limit": 21});
        let obj = object("kline", &map, &["limit"]).unwrap();
        assert!(
            opt_u32(obj, "kline", "limit", 5, 1, 20)
                .unwrap_err()
                .contains("范围")
        );
        let map = json!({"limit": null});
        let obj = object("kline", &map, &["limit"]).unwrap();
        assert!(
            opt_u32(obj, "kline", "limit", 5, 1, 20)
                .unwrap_err()
                .contains("null")
        );
    }

    #[test]
    fn validates_codes_dates_and_numbers() {
        let map = json!({"code": "600519"});
        let obj = object("quote", &map, &["code"]).unwrap();
        assert_eq!(req_code(obj, "quote", "code").unwrap(), "600519");
        for bad in [
            "../../secret",
            "http://127.0.0.1:32170",
            "60051",
            "600519?x=1",
            "sh600519",
            "６００５１９",
        ] {
            let map = json!({"code": bad});
            let obj = object("quote", &map, &["code"]).unwrap();
            assert!(req_code(obj, "quote", "code").is_err(), "must reject {bad}");
        }
        let map = json!({"codes": ["600519", "000001"]});
        let obj = object("quote", &map, &["codes"]).unwrap();
        assert_eq!(req_codes(obj, "quote", "codes", 20).unwrap().len(), 2);
        let map = json!({"codes": ["600519", "600519"]});
        let obj = object("quote", &map, &["codes"]).unwrap();
        assert!(
            req_codes(obj, "quote", "codes", 20)
                .unwrap_err()
                .contains("重复")
        );
        let map = json!({"codes": "600519"});
        let obj = object("quote", &map, &["codes"]).unwrap();
        assert!(
            req_codes(obj, "quote", "codes", 20)
                .unwrap_err()
                .contains("数组")
        );
        let map = json!({"date": "2026-02-30"});
        let obj = object("lhb", &map, &["date"]).unwrap();
        assert!(opt_date(obj, "lhb", "date").unwrap_err().contains("日期"));
        for bad in ["2025-02-29", "2026-13-01", "2026-00-10", "2026-04-31", "../2026-12-31", "2026-1-01"] {
            let map = json!({"date": bad});
            let obj = object("pit_financials", &map, &["date"]).unwrap();
            assert!(
                opt_date(obj, "pit_financials", "date").is_err(),
                "must reject invalid date {bad}"
            );
        }
        let map = json!({"date": "2024-02-29"});
        let obj = object("pit_financials", &map, &["date"]).unwrap();
        assert_eq!(
            opt_date(obj, "pit_financials", "date").unwrap().as_deref(),
            Some("2024-02-29")
        );
        let map = json!({"initial_cash": 1000});
        let obj = object("backtest", &map, &["initial_cash"]).unwrap();
        assert_eq!(
            opt_f64(obj, "backtest", "initial_cash", 100_000.0, 1000.0, 1e9).unwrap(),
            1000.0
        );
    }

    #[test]
    fn validates_enums_and_strings() {
        let map = json!({"code": "600519", "sensitivity": "SENSITIVE"});
        let obj = object("signal", &map, &["code", "sensitivity"]).unwrap();
        assert!(opt_sensitivity(obj, "signal").is_err());
        let map = json!({"query": "   "});
        let obj = object("kb_search", &map, &["query"]).unwrap();
        assert!(req_str_bounded(obj, "kb_search", "query", 1, 20).is_err());
        let map = json!({"query": "茅台"});
        let obj = object("kb_search", &map, &["query"]).unwrap();
        assert_eq!(
            req_str_bounded(obj, "kb_search", "query", 1, 20).unwrap(),
            "茅台"
        );
        let map = json!({"strategy": "unknown;drop table"});
        let obj = object("screen", &map, &["strategy"]).unwrap();
        let err = opt_enum(
            obj,
            "screen",
            "strategy",
            "balanced_alpha",
            &["balanced_alpha"],
        )
        .unwrap_err();
        assert!(err.contains("必须为"));
    }
}
