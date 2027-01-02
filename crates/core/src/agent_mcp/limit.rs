//! 工具结果长度限制与统一截断提示。

use serde_json::{Map, Value, json};

/// 单次工具结果文本的最大字节数（UTF-8 JSON 文本）。
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024;
/// 统一截断提示；调用方不得静默截断。
pub const TRUNCATION_NOTICE: &str =
    "响应已截断：仅保留部分内容，请缩小查询范围或减少 limit 后重试。";
/// `data_brief` 正文字符上限。
pub const MAX_BRIEF_CHARS: usize = 6000;
/// `agent_memory` 单条文本字段字符上限。
pub const MAX_MEMORY_TEXT_CHARS: usize = 600;

/// 取不超过 `max_bytes` 的最长合法 UTF-8 前缀（不会切断汉字/emoji）。
pub(super) fn utf8_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// 按字符数截断文本；发生截断时附加明确提示。
pub(super) fn truncate_chars_with_notice(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return (prefix, false);
    }
    (format!("{prefix}\n…（{TRUNCATION_NOTICE}）"), true)
}

fn wrap_preview(text: &str, original_bytes: usize, value: &Value) -> Value {
    let mut object = Map::new();
    object.insert("truncated".into(), Value::Bool(true));
    object.insert("notice".into(), Value::String(TRUNCATION_NOTICE.into()));
    object.insert("original_bytes".into(), json!(original_bytes));
    if let Some(code) = value
        .as_object()
        .and_then(|obj| obj.get("code"))
        .and_then(Value::as_str)
    {
        object.insert("code".into(), Value::String(code.to_string()));
    }
    let mut budget = MAX_RESPONSE_BYTES.saturating_sub(192);
    loop {
        let preview = utf8_prefix(text, budget).to_string();
        object.insert("preview".into(), Value::String(preview));
        let candidate = Value::Object(object.clone());
        let encoded = serde_json::to_string(&candidate).unwrap_or_default();
        if encoded.len() <= MAX_RESPONSE_BYTES || budget == 0 {
            return candidate;
        }
        let excess = encoded.len().saturating_sub(MAX_RESPONSE_BYTES);
        budget = budget.saturating_sub(excess.max(64));
    }
}

/// 保证返回 JSON 的序列化长度不超过上限；超限时返回带提示的合法 JSON 包装，而非切坏 JSON。
pub(super) fn bounded_json(value: Value) -> Value {
    let text = match serde_json::to_string(&value) {
        Ok(text) => text,
        Err(_) => {
            return json!({
                "truncated": true,
                "notice": TRUNCATION_NOTICE,
                "error": "结果序列化失败"
            });
        }
    };
    if text.len() <= MAX_RESPONSE_BYTES {
        return value;
    }
    let original = text.len();
    wrap_preview(&text, original, &value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_prefix_never_splits_chinese_characters() {
        let text = "贵州茅台";
        for limit in 0..text.len() {
            let prefix = utf8_prefix(text, limit);
            assert!(text.starts_with(prefix));
            assert!(prefix.is_char_boundary(prefix.len()));
            assert!(prefix.len() <= limit);
        }
        assert_eq!(utf8_prefix(text, 3), "贵");
        assert_eq!(utf8_prefix(text, 6), "贵州");
        assert_eq!(utf8_prefix(text, 4), "贵");
    }

    #[test]
    fn text_truncation_includes_visible_notice() {
        let (short, truncated) = truncate_chars_with_notice("短文本", 10);
        assert_eq!(short, "短文本");
        assert!(!truncated);
        let (long, truncated) = truncate_chars_with_notice(&"贵州茅台".repeat(20), 12);
        assert!(truncated);
        assert!(long.contains("截断"));
        assert!(long.starts_with("贵州茅台贵州茅台贵州"));
    }

    #[test]
    fn oversized_json_keeps_valid_json_with_truncation_notice() {
        let big = json!({"code": "600519", "items": (0..5000).map(|i| format!("记录{i}")).collect::<Vec<_>>()});
        assert!(serde_json::to_string(&big).unwrap().len() > MAX_RESPONSE_BYTES);
        let bounded = bounded_json(big);
        let text = serde_json::to_string(&bounded).unwrap();
        assert!(
            text.len() <= MAX_RESPONSE_BYTES,
            "bounded length {}",
            text.len()
        );
        assert_eq!(bounded["truncated"], true);
        assert_eq!(bounded["code"], "600519");
        assert!(bounded["notice"].as_str().unwrap().contains("截断"));
        assert!(!bounded["preview"].as_str().unwrap().is_empty());
    }

    #[test]
    fn small_json_is_returned_unchanged() {
        let value = json!({"ok": true});
        assert_eq!(bounded_json(value.clone()), value);
    }
}
