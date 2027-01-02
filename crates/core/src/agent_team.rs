//! DSH 团队结果校验、`AgentAnalysis` 适配与归档。
//!
//! 团队角色身份只取自 [`snapshot`] 捕获的资产库快照（`Kind::Team::subagents`
//! 去重后的稳定角色 ID 与对应 `Kind::Subagent` 模板标题）；运行结束后用
//! [`prepare_snapshot`] 严格按该快照校验，不重读模板，因此外部改名/删除不会
//! 污染已捕获的执行前身份。模型回复中的角色/标题等自报字段一律忽略。
//! 模型裁决只负责结构化内容，标的名称与归档价格只取 Vernier 可信行情，
//! 决策日期由 Vernier 本地日期生成。

use crate::agent_assets::{Kind, Library};
use crate::agents::record_decision;
use crate::domain::{
    AgentAnalysis, AgentTraceStep, AnalystReport, DebateTurn, DecisionRecord, Quote, Stance,
    Verdict,
};
use crate::llm::extract_json;
use crate::providers::service::MarketService;
use crate::storage::Store;
use crate::util::normalize_symbol;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// `agent_runtime::team` 返回的原始报告与主控裁决。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// 角色稳定 ID 与真实子任务输出或错误。
    pub reports: Vec<(String, Result<String, String>)>,
    /// 主控原始裁决 JSON 文本（可带 Markdown JSON 围栏）。
    pub verdict: String,
    /// 脱敏可见轨迹。
    pub trace: Vec<String>,
}

/// `agent_team::prepare` / [`prepare_snapshot`] 产出的可归档结果；不参与模型推理。
#[derive(Clone, Debug)]
pub struct Prepared {
    pub analysis: AgentAnalysis,
    pub price: f64,
}

/// 执行前捕获的团队身份快照：团队信息与去重后的角色稳定 ID、模板标题。
/// 字段私有，调用方只能通过 [`snapshot`] 获取，无法伪造角色身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamSnapshot {
    team_id: String,
    team_name: String,
    roles: Vec<(String, String)>,
}

impl TeamSnapshot {
    /// 快照对应的团队稳定 ID。
    pub fn team_id(&self) -> &str {
        &self.team_id
    }

    /// 快照对应的团队名称。
    pub fn team_name(&self) -> &str {
        &self.team_name
    }

    /// 按团队选择顺序（去重后）返回角色稳定 ID 与快照时的模板标题。
    pub fn roles(&self) -> impl Iterator<Item = (&str, &str)> {
        self.roles
            .iter()
            .map(|(id, title)| (id.as_str(), title.as_str()))
    }
}

const TEAM_MODE: &str = "DSH 团队协作";

/// 兼容入口：调用时读取当前资产库并立即校验输出。
///
/// 若需要严格使用“运行前”身份，请先调用 [`snapshot`]，运行结束后再调用
/// [`prepare_snapshot`]；否则运行期间的外部改名/删除会被当作当前团队内容。
pub fn prepare(
    svc: &MarketService,
    library: &Library,
    team_id: &str,
    symbol: &str,
    output: Output,
) -> Result<Prepared, String> {
    prepare_with_quote(library, team_id, symbol, output, |sym| svc.quote(sym))
}

/// 捕获团队快照：团队 ID/名称及按选择顺序去重后的角色稳定 ID 与模板标题。
pub fn snapshot(library: &Library, team_id: &str) -> Result<TeamSnapshot, String> {
    let team = library
        .get(Kind::Team, team_id)
        .map_err(|e| format!("读取团队 {team_id} 失败：{e}"))?;
    let mut seen_roles = HashSet::new();
    let mut roles: Vec<(String, String)> = Vec::new();
    for role_id in &team.subagents {
        if !seen_roles.insert(role_id.clone()) {
            continue;
        }
        let subagent = library
            .get(Kind::Subagent, role_id)
            .map_err(|e| format!("团队角色 {role_id} 缺失或无效：{e}"))?;
        let template_title = if subagent.name.trim().is_empty() {
            role_id.clone()
        } else {
            subagent.name.trim().to_string()
        };
        roles.push((role_id.clone(), template_title));
    }
    if roles.is_empty() {
        return Err(format!("团队 {team_id} 未选择任何角色"));
    }
    let team_name = {
        let trimmed = team.name.trim();
        if trimmed.is_empty() {
            team_id.to_string()
        } else {
            trimmed.to_string()
        }
    };
    Ok(TeamSnapshot {
        team_id: team_id.to_string(),
        team_name,
        roles,
    })
}

/// 仅按执行前快照与 Vernier 可信行情校验团队输出；不会访问资产库或重读模板。
pub fn prepare_snapshot(
    svc: &MarketService,
    snapshot: &TeamSnapshot,
    symbol: &str,
    output: Output,
) -> Result<Prepared, String> {
    prepare_snapshot_with_quote(snapshot, symbol, output, |sym| svc.quote(sym))
}

fn prepare_with_quote<F>(
    library: &Library,
    team_id: &str,
    symbol: &str,
    output: Output,
    quote_fn: F,
) -> Result<Prepared, String>
where
    F: FnOnce(&str) -> Result<Quote, String>,
{
    let requested_symbol = normalize_symbol(symbol);
    if requested_symbol.is_empty() {
        return Err("无效股票代码".into());
    }
    let snap = snapshot(library, team_id)?;
    prepare_snapshot_with_quote(&snap, &requested_symbol, output, quote_fn)
}

fn prepare_snapshot_with_quote<F>(
    snapshot: &TeamSnapshot,
    symbol: &str,
    output: Output,
    quote_fn: F,
) -> Result<Prepared, String>
where
    F: FnOnce(&str) -> Result<Quote, String>,
{
    let requested_symbol = normalize_symbol(symbol);
    if requested_symbol.is_empty() {
        return Err("无效股票代码".into());
    }
    let team_id = snapshot.team_id.as_str();
    let roles = &snapshot.roles;
    if roles.is_empty() {
        return Err(format!("团队 {team_id} 未选择任何角色"));
    }

    // 角色身份只来自快照：稳定 ID 与模板标题均为执行前捕获值。
    let selected_ids: HashSet<&str> = roles.iter().map(|(id, _)| id.as_str()).collect();
    let mut report_map: HashMap<String, &Result<String, String>> = HashMap::new();
    for (role_id, result) in &output.reports {
        if !selected_ids.contains(role_id.as_str()) {
            return Err(format!("报告包含未选择或伪造的角色：{role_id}"));
        }
        if report_map.insert(role_id.clone(), result).is_some() {
            return Err(format!("角色报告重复：{role_id}"));
        }
    }
    for (role_id, _) in roles {
        if !report_map.contains_key(role_id) {
            return Err(format!("缺少角色报告：{role_id}"));
        }
    }

    let mut analysts: Vec<AnalystReport> = Vec::with_capacity(roles.len());
    let mut failures: Vec<(String, String, String)> = Vec::new();
    let mut parsed_ok = 0usize;
    let mut total_missing = 0u32;
    for (role_id, title) in roles {
        let result = report_map
            .get(role_id)
            .ok_or_else(|| format!("缺少角色报告：{role_id}"))?;
        match result {
            Ok(raw) => match parse_role_reply(raw) {
                Ok(reply) => {
                    parsed_ok += 1;
                    total_missing = total_missing.saturating_add(reply.missing_data);
                    let quality = grade_success(reply.points.len(), reply.missing_data);
                    analysts.push(AnalystReport {
                        role: role_id.clone(),
                        title: title.clone(),
                        stance: reply.stance,
                        summary: reply.summary,
                        points: reply.points,
                        evidence: reply.evidence,
                        quality,
                        missing_data: reply.missing_data,
                    });
                }
                Err(e) => {
                    let reason = format!("回复解析失败：{e}");
                    failures.push((role_id.clone(), title.clone(), reason.clone()));
                    analysts.push(failure_card(role_id, title, &reason));
                }
            },
            Err(e) => {
                let reason = {
                    let text = e.trim();
                    if text.is_empty() {
                        "角色执行失败（无错误信息）".to_string()
                    } else {
                        text.to_string()
                    }
                };
                failures.push((role_id.clone(), title.clone(), reason.clone()));
                analysts.push(failure_card(role_id, title, &reason));
            }
        }
    }

    total_missing = total_missing.saturating_add(failures.len() as u32);
    if parsed_ok == 0 {
        let details = failures
            .iter()
            .map(|(id, title, reason)| format!("{id}（{title}）：{reason}"))
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!(
            "团队全部 {} 个角色失败，未生成裁决：{}",
            roles.len(),
            details
        ));
    }

    let lead = parse_lead_reply(&output.verdict, &requested_symbol)?;
    let n = roles.len();
    let quality_grade = if !failures.is_empty() {
        "D"
    } else if total_missing == 0 {
        "A"
    } else if total_missing <= 2 {
        "B"
    } else if total_missing <= 5 {
        "C"
    } else {
        "D"
    }
    .to_string();
    let mut quality_notes = Vec::new();
    for (role_id, title, reason) in &failures {
        quality_notes.push(format!("角色失败 {role_id}（{title}）：{reason}"));
    }
    quality_notes.push(format!(
        "团队 {team_id} 选中 {} 个角色（去重后），成功解析 {}/{} 个角色（DSH）",
        n, parsed_ok, n
    ));
    quality_notes.push(format!(
        "团队数据缺口计数 {}；质量评级 {}",
        total_missing, quality_grade
    ));
    let trace = output
        .trace
        .iter()
        .map(|item| AgentTraceStep {
            stage: "DSH 团队".into(),
            tool: "agent_runtime::team".into(),
            status: "trace".into(),
            detail: item.clone(),
        })
        .collect();

    let mut analysis = AgentAnalysis {
        symbol: requested_symbol.clone(),
        name: String::new(),
        generated_at: crate::util::now_str(),
        mode: TEAM_MODE.into(),
        analysts,
        debate: lead.debate,
        research_plan: None,
        trader: None,
        risk_debate: Vec::new(),
        final_decision: lead.verdict,
        quality_grade,
        quality_notes,
        llm_note: Some(format!("DSH 团队完成 {parsed_ok}/{n} 个角色")),
        trace,
        llm_roles_ok: parsed_ok,
    };

    let quote = quote_fn(&requested_symbol).map_err(|e| format!("获取 Vernier 可信行情失败：{e}"))?;
    let quote_symbol = normalize_symbol(&quote.symbol);
    if quote_symbol != requested_symbol {
        return Err(format!(
            "可信行情标的不匹配：期望 {requested_symbol}，收到 {}",
            quote.symbol
        ));
    }
    if !quote.price.is_finite() || quote.price <= 0.0 {
        return Err(format!("可信行情价格无效（{requested_symbol}）"));
    }
    analysis.name = if quote.name.trim().is_empty() {
        requested_symbol.clone()
    } else {
        quote.name.trim().to_string()
    };
    Ok(Prepared {
        analysis,
        price: quote.price,
    })
}

/// 仅由 UI 在代次校验通过后调用：归档分析历史与同标的同日去重的决策记录。
///
/// 校验标的、评级与可信基准价；`agents.json` 保留最近 50 条，
/// `decisions.json` 按 `workflows::agents_live` 的同日同标的规则替换，其它历史保留。
pub fn archive(store: &Store, prepared: &Prepared) -> Result<(), String> {
    let mut analysis = prepared.analysis.clone();
    let symbol = normalize_symbol(&analysis.symbol);
    if symbol.is_empty() {
        return Err("归档失败：无效标的代码".into());
    }
    analysis.symbol = symbol.clone();
    analysis.final_decision.rating = normalize_rating(&analysis.final_decision.rating)?;
    if !prepared.price.is_finite() || prepared.price <= 0.0 {
        return Err(format!("归档失败：可信基准价无效（{symbol}）"));
    }
    store.with_dsh_archive_lock(|| {
        // 严格读取两份历史：任一文件损坏时直接失败，绝不按空历史覆盖。
        let mut agents: Vec<AgentAnalysis> = store
            .read_strict::<Vec<AgentAnalysis>>("agents.json")?
            .unwrap_or_default();
        let mut decisions: Vec<DecisionRecord> = store
            .read_strict::<Vec<DecisionRecord>>("decisions.json")?
            .unwrap_or_default();

        agents.retain(|a| !(a.symbol == analysis.symbol && a.generated_at == analysis.generated_at));
        agents.insert(0, analysis.clone());
        agents.truncate(50);
        let record = record_decision(&analysis, prepared.price);
        decisions.retain(|d| !(d.symbol == record.symbol && d.date == record.date));
        decisions.push(record);

        let agents_json = serde_json::to_string_pretty(&agents)
            .map_err(|e| format!("归档失败：序列化 agents.json 失败：{e}"))?;
        let decisions_json = serde_json::to_string_pretty(&decisions)
            .map_err(|e| format!("归档失败：序列化 decisions.json 失败：{e}"))?;
        store.write_json_files_checked(&[
            ("agents.json", agents_json),
            ("decisions.json", decisions_json),
        ])
    })
}

fn failure_card(role_id: &str, title: &str, reason: &str) -> AnalystReport {
    AnalystReport {
        role: role_id.to_string(),
        title: title.to_string(),
        stance: Stance::Neutral,
        summary: format!("角色失败：{reason}"),
        points: vec![format!("角色失败：{reason}")],
        evidence: Vec::new(),
        quality: "F".into(),
        missing_data: 1,
    }
}

fn grade_success(points_len: usize, missing_data: u32) -> String {
    if points_len == 0 {
        "F".into()
    } else if missing_data == 0 && points_len >= 4 {
        "A".into()
    } else if missing_data <= 1 && points_len >= 3 {
        "B".into()
    } else if missing_data <= 2 {
        "C".into()
    } else {
        "D".into()
    }
}

struct RoleReply {
    stance: Stance,
    summary: String,
    points: Vec<String>,
    evidence: Vec<String>,
    missing_data: u32,
}

fn parse_role_reply(raw: &str) -> Result<RoleReply, String> {
    let map = extract_json_object(raw, "角色回复")?;
    let stance_raw = required_string(&map, "stance", "角色回复")?;
    let stance = parse_stance(&stance_raw)?;
    let summary = required_string(&map, "summary", "角色回复")?;
    let points = required_string_array(&map, "points", "角色回复", 1)?;
    let evidence = required_string_array(&map, "evidence", "角色回复", 0)?;
    let missing_data = required_missing_data(&map, "角色回复")?;
    if evidence.is_empty() && missing_data == 0 {
        return Err("角色回复缺少证据且未标注数据缺失（missing_data 必须大于 0）".into());
    }
    Ok(RoleReply {
        stance,
        summary,
        points,
        evidence,
        missing_data,
    })
}

struct LeadReply {
    verdict: Verdict,
    debate: Vec<DebateTurn>,
}

fn parse_lead_reply(raw: &str, expected_symbol: &str) -> Result<LeadReply, String> {
    let map = extract_json_object(raw, "主控裁决")?;
    let received_symbol = required_string(&map, "symbol", "主控裁决")?;
    let normalized = normalize_symbol(&received_symbol);
    if normalized.is_empty() {
        return Err(format!("主控裁决标的无效：{received_symbol}"));
    }
    if normalized != expected_symbol {
        return Err(format!(
            "主控裁决标的错误：期望 {expected_symbol}，收到 {received_symbol}"
        ));
    }
    let rating = normalize_rating(&required_string(&map, "rating", "主控裁决")?)?;
    let summary = required_string(&map, "summary", "主控裁决")?;
    let thesis = required_string(&map, "thesis", "主控裁决")?;
    let horizon = required_string(&map, "horizon", "主控裁决")?;
    let confidence = required_string(&map, "confidence", "主控裁决")?;
    let strategic_actions = required_string_array(&map, "strategic_actions", "主控裁决", 0)?;
    let risk_alerts = required_string_array(&map, "risk_alerts", "主控裁决", 0)?;
    let debate_value = match map.get("debate") {
        Some(Value::Array(items)) => items,
        Some(_) => return Err("主控裁决字段 debate 必须是数组".into()),
        None => return Err("主控裁决缺少字段 debate".into()),
    };
    let mut debate = Vec::with_capacity(debate_value.len());
    for (idx, item) in debate_value.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("主控裁决 debate[{idx}] 必须是对象"))?;
        let speaker = required_string(obj, "speaker", &format!("主控裁决 debate[{idx}]"))?;
        let stance_raw = required_string(obj, "stance", &format!("主控裁决 debate[{idx}]"))?;
        let stance = parse_stance(&stance_raw)?;
        let content = required_string(obj, "content", &format!("主控裁决 debate[{idx}]"))?;
        debate.push(DebateTurn {
            round: (idx / 2 + 1) as u32,
            speaker,
            stance,
            content,
        });
    }
    let verdict = Verdict {
        rating,
        summary,
        thesis,
        horizon,
        confidence,
        strategic_actions,
        risk_alerts,
    };
    Ok(LeadReply { verdict, debate })
}

fn extract_json_object(raw: &str, what: &str) -> Result<Map<String, Value>, String> {
    if raw.trim().is_empty() {
        return Err(format!("{what}为空"));
    }
    let json = extract_json(raw).ok_or_else(|| format!("{what}未返回有效 JSON"))?;
    let value: Value = serde_json::from_str(&json).map_err(|e| format!("{what} JSON 解析失败：{e}"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(format!("{what}必须是 JSON 对象")),
    }
}

fn required_string(map: &Map<String, Value>, key: &str, ctx: &str) -> Result<String, String> {
    match map.get(key) {
        Some(Value::String(s)) => {
            let text = s.trim();
            if text.is_empty() {
                Err(format!("{ctx}字段 {key} 不能为空"))
            } else {
                Ok(text.to_string())
            }
        }
        Some(_) => Err(format!("{ctx}字段 {key} 必须是字符串")),
        None => Err(format!("{ctx}缺少字段 {key}")),
    }
}

fn required_string_array(
    map: &Map<String, Value>,
    key: &str,
    ctx: &str,
    min_items: usize,
) -> Result<Vec<String>, String> {
    match map.get(key) {
        Some(Value::Array(items)) => {
            if items.len() < min_items {
                return Err(format!("{ctx}字段 {key} 至少需要 {min_items} 项"));
            }
            let mut out = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                match item {
                    Value::String(s) => {
                        let text = s.trim();
                        if text.is_empty() {
                            return Err(format!("{ctx}字段 {key}[{idx}] 不能为空"));
                        }
                        out.push(text.to_string());
                    }
                    _ => return Err(format!("{ctx}字段 {key}[{idx}] 必须是字符串")),
                }
            }
            Ok(out)
        }
        Some(_) => Err(format!("{ctx}字段 {key} 必须是字符串数组")),
        None => Err(format!("{ctx}缺少字段 {key}")),
    }
}

fn required_missing_data(map: &Map<String, Value>, ctx: &str) -> Result<u32, String> {
    match map.get("missing_data") {
        Some(Value::Number(n)) => {
            let value = n
                .as_f64()
                .ok_or_else(|| format!("{ctx}字段 missing_data 数值无效"))?;
            if !value.is_finite()
                || value < 0.0
                || value.fract() != 0.0
                || value > u32::MAX as f64
            {
                return Err(format!("{ctx}字段 missing_data 必须是非负有限整数"));
            }
            Ok(value as u32)
        }
        Some(_) => Err(format!("{ctx}字段 missing_data 必须是数字")),
        None => Err(format!("{ctx}缺少字段 missing_data")),
    }
}

fn parse_stance(raw: &str) -> Result<Stance, String> {
    let text = raw.trim().to_lowercase();
    match text.as_str() {
        "看多" | "偏多" | "看涨" | "多" | "bullish" | "buy" | "long" => Ok(Stance::Bullish),
        "看空" | "偏空" | "看跌" | "空" | "bearish" | "sell" | "short" => Ok(Stance::Bearish),
        "中性" | "持有" | "观望" | "neutral" | "hold" | "flat" => Ok(Stance::Neutral),
        _ => {
            if text.contains("看多") || text.contains("偏多") || text.contains("看涨") || text.contains("bullish") {
                Ok(Stance::Bullish)
            } else if text.contains("看空") || text.contains("偏空") || text.contains("看跌") || text.contains("bearish") {
                Ok(Stance::Bearish)
            } else if text.contains("中性") || text.contains("观望") || text.contains("neutral") || text.contains("hold") {
                Ok(Stance::Neutral)
            } else {
                Err(format!("无法识别的角色方向：{raw}"))
            }
        }
    }
}

fn normalize_rating(raw: &str) -> Result<String, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("评级为空".into());
    }
    let lower = text.to_lowercase();
    let has = |needle: &str| lower.contains(needle);
    if has("卖出") || has("sell") || has("强烈看空") || has("看空") {
        return Ok("卖出".into());
    }
    if has("减持")
        || has("低配")
        || has("underweight")
        || has("underperform")
        || has("reduce")
        || has("弱于大市")
        || has("跑输")
    {
        return Ok("减持".into());
    }
    if has("买入")
        || has("strong buy")
        || has("strongbuy")
        || has("buy")
        || has("强烈推荐")
        || has("强烈看多")
    {
        return Ok("买入".into());
    }
    if has("增持")
        || has("超配")
        || has("overweight")
        || has("outperform")
        || has("accumulate")
        || has("推荐")
        || has("优于大市")
        || has("跑赢")
    {
        return Ok("增持".into());
    }
    if has("持有")
        || has("中性")
        || has("观望")
        || has("hold")
        || has("neutral")
        || has("market perform")
        || has("sector perform")
        || has("equalweight")
        || has("equal-weight")
        || has("equal weight")
        || has("标配")
        || has("同步大市")
    {
        return Ok("持有".into());
    }
    Err(format!("无法识别的评级：{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_assets::Asset;
    use crate::agents::{performance_stats, resolve_record};
    use crate::fixtures::demo_quote;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "vernier-agent-team-{tag}-{}-{}-{}",
                std::process::id(),
                nanos,
                seq
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup_library(tag: &str) -> (TempDir, Library) {
        let tmp = TempDir::new(tag);
        let lib = Library::new(tmp.path().join("dsh-agent"));
        lib.seed().unwrap();
        (tmp, lib)
    }

    fn save_team(lib: &Library, id: &str, roles: &[&str]) {
        lib.save(&Asset {
            kind: Kind::Team,
            id: id.into(),
            name: format!("测试团队 {id}"),
            body: "测试团队".into(),
            skills: vec![],
            subagents: roles.iter().map(|s| (*s).to_string()).collect(),
            tools: vec![],
            model: None,
        })
        .unwrap();
    }

    fn role_json(stance: &str, summary: &str, points: &[&str], evidence: &[&str], missing: u32) -> String {
        serde_json::json!({
            "stance": stance,
            "summary": summary,
            "points": points,
            "evidence": evidence,
            "missing_data": missing,
        })
        .to_string()
    }

    fn verdict_json(symbol: &str, rating: &str) -> String {
        verdict_json_with(symbol, rating, &[], &[])
    }

    fn verdict_json_with(symbol: &str, rating: &str, actions: &[&str], risks: &[&str]) -> String {
        serde_json::json!({
            "symbol": symbol,
            "rating": rating,
            "summary": "团队综合结论",
            "thesis": "核心逻辑与观察位",
            "horizon": "5-10 个交易日",
            "confidence": "中",
            "strategic_actions": actions,
            "risk_alerts": risks,
            "debate": [{
                "speaker": "多方研究员",
                "stance": "看多",
                "content": "多方证据充分",
            }, {
                "speaker": "空方研究员",
                "stance": "看空",
                "content": "需注意回撤风险",
            }]
        })
        .to_string()
    }

    fn fake_quote(symbol: &str) -> Quote {
        let mut q = demo_quote("600519");
        q.symbol = symbol.to_string();
        q.name = "可信行情名称".into();
        q.price = 123.45;
        q
    }

    fn prepare_fake(
        lib: &Library,
        team_id: &str,
        symbol: &str,
        output: Output,
    ) -> Result<Prepared, String> {
        let q = fake_quote(symbol);
        prepare_with_quote(lib, team_id, symbol, output, move |_| Ok(q))
    }

    #[test]
    fn parses_json_fences_and_builds_analysis_with_trusted_quote_only() {
        let (_tmp, lib) = setup_library("fence");
        save_team(&lib, "team-two", &["market", "news"]);
        let mut verdict: Value = serde_json::from_str(&verdict_json_with(
            "600519",
            "增持",
            &["观察支撑位"],
            &["市场系统性风险"],
        ))
        .unwrap();
        verdict["price"] = serde_json::json!(9999.0);
        verdict["name"] = serde_json::json!("模型伪造名称");
        let verdict_text = format!("```json\n{}\n```", serde_json::to_string_pretty(&verdict).unwrap());
        let output = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(format!(
                        "```json\n{}\n```",
                        role_json("看多", "技术面偏多", &["量价配合"], &["kline"], 0)
                    )),
                ),
                (
                    "news".into(),
                    Ok(format!(
                        "说明文字\n```json\n{}\n```\n结尾",
                        role_json("中性", "消息面中性", &["无重大催化", "披露充分"], &["news"], 1)
                    )),
                ),
            ],
            verdict: verdict_text,
            trace: vec!["子代理开始:market".into(), "子代理完成:news".into()],
        };
        let prepared = prepare_fake(&lib, "team-two", "sh600519", output).unwrap();
        let analysis = &prepared.analysis;
        assert_eq!(prepared.price, 123.45);
        assert_eq!(analysis.symbol, "600519");
        assert_eq!(analysis.name, "可信行情名称");
        assert!(analysis.mode.contains("DSH"));
        assert_eq!(analysis.analysts.len(), 2);
        assert_eq!(analysis.analysts[0].role, "market");
        assert_eq!(analysis.analysts[0].title, "市场技术分析师");
        assert_eq!(analysis.analysts[0].stance, Stance::Bullish);
        assert_eq!(analysis.analysts[0].evidence, vec!["kline".to_string()]);
        assert_eq!(analysis.analysts[1].role, "news");
        assert_eq!(analysis.analysts[1].title, "新闻舆情分析师");
        assert_eq!(analysis.analysts[1].evidence, vec!["news".to_string()]);
        assert_eq!(analysis.analysts[1].missing_data, 1);
        assert_eq!(analysis.llm_roles_ok, 2);
        assert_eq!(analysis.final_decision.rating, "增持");
        assert_eq!(analysis.final_decision.strategic_actions, vec!["观察支撑位".to_string()]);
        assert_eq!(analysis.final_decision.risk_alerts, vec!["市场系统性风险".to_string()]);
        assert_eq!(analysis.debate.len(), 2);
        assert_eq!(analysis.debate[0].speaker, "多方研究员");
        assert_eq!(analysis.debate[0].stance, Stance::Bullish);
        assert_eq!(analysis.debate[1].stance, Stance::Bearish);
        assert_eq!(analysis.trace.len(), 2);
        assert_eq!(analysis.trace[0].detail, "子代理开始:market");
        assert!(analysis.quality_notes.iter().any(|n| n.contains("2 个角色")));
    }

    #[test]
    fn rejects_forged_duplicate_and_missing_role_reports() {
        let (_tmp, lib) = setup_library("forged");
        save_team(&lib, "team-two", &["market", "news"]);
        let good_verdict = verdict_json("600519", "持有");
        let market_ok = role_json("看多", "市场", &["论点"], &["kline"], 0);
        let news_ok = role_json("中性", "新闻", &["论点"], &["news"], 0);

        // 未在团队快照中的伪造角色。
        let forged = Output {
            reports: vec![
                ("market".into(), Ok(market_ok.clone())),
                ("news".into(), Ok(news_ok.clone())),
                ("fundamentals".into(), Ok(role_json("看多", "冒名", &["假"], &[], 0))),
            ],
            verdict: good_verdict.clone(),
            trace: vec![],
        };
        if let Err(e) = prepare_fake(&lib, "team-two", "600519", forged) {
            assert!(e.contains("伪造") || e.contains("未选择"), "unexpected: {e}");
        } else {
            panic!("forged report accepted");
        }

        // 同角色重复报告。
        let duplicate = Output {
            reports: vec![
                ("market".into(), Ok(market_ok.clone())),
                ("market".into(), Ok(market_ok.clone())),
                ("news".into(), Ok(news_ok.clone())),
            ],
            verdict: good_verdict.clone(),
            trace: vec![],
        };
        assert!(prepare_fake(&lib, "team-two", "600519", duplicate).is_err());

        // 缺少必需角色。
        let missing = Output {
            reports: vec![("market".into(), Ok(market_ok.clone()))],
            verdict: good_verdict.clone(),
            trace: vec!["子代理完成:news".into()],
        };
        let err = prepare_fake(&lib, "team-two", "600519", missing).err().unwrap();
        assert!(err.contains("缺少角色") && err.contains("news"), "unexpected: {err}");

        // 角色自报 role/title 不得冒名：仍使用快照元组的角色 ID 与模板标题。
        let spoof_json = serde_json::json!({
            "role": "fundamentals",
            "title": "基本面分析师",
            "stance": "看多",
            "summary": "自报冒名",
            "points": ["论点"],
            "evidence": ["kline"],
            "missing_data": 0,
        })
        .to_string();
        let spoofed = Output {
            reports: vec![
                ("market".into(), Ok(spoof_json)),
                ("news".into(), Ok(news_ok)),
            ],
            verdict: good_verdict,
            trace: vec![],
        };
        let prepared = prepare_fake(&lib, "team-two", "600519", spoofed).unwrap();
        assert_eq!(prepared.analysis.analysts[0].role, "market");
        assert_eq!(prepared.analysis.analysts[0].title, "市场技术分析师");
        assert_eq!(prepared.analysis.llm_roles_ok, 2);

        // 团队引用缺失角色资产时明确报错。
        save_team(&lib, "team-missing-role", &["market", "not-a-real-role"]);
        let output = Output {
            reports: vec![("market".into(), Ok(market_ok))],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let err = prepare_fake(&lib, "team-missing-role", "600519", output).err().unwrap();
        assert!(err.contains("团队角色"), "unexpected: {err}");
    }

    #[test]
    fn snapshot_keeps_pre_run_roles_after_external_rename_and_delete() {
        let (_tmp, lib) = setup_library("snapshot-stale");
        save_team(&lib, "team-snap", &["market", "news"]);
        let snap = snapshot(&lib, "team-snap").unwrap();
        assert_eq!(snap.team_id(), "team-snap");
        assert_eq!(snap.team_name(), "测试团队 team-snap");
        assert_eq!(
            snap.roles().collect::<Vec<_>>(),
            vec![
                ("market", "市场技术分析师"),
                ("news", "新闻舆情分析师"),
            ]
        );

        // 外部编辑：改名角色模板标题、重命名角色 ID 文件、删除团队文件。
        let news_path = lib.root().join("subagents").join("news.md");
        let news_raw = fs::read_to_string(&news_path).unwrap();
        let news_renamed = news_raw.replace("新闻舆情分析师", "外部改名分析师");
        assert_ne!(news_raw, news_renamed);
        fs::write(&news_path, news_renamed).unwrap();
        fs::rename(
            lib.root().join("subagents").join("market.md"),
            lib.root().join("subagents").join("renamed-market.md"),
        )
        .unwrap();
        fs::remove_file(lib.root().join("teams").join("team-snap.md")).unwrap();

        // 旧快照仍按执行前的角色 ID 与标题校验，不重读已经被改名/删除的模板。
        let q = fake_quote("600519");
        let output = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "旧快照市场", &["论点"], &["kline"], 0)),
                ),
                (
                    "news".into(),
                    Ok(role_json("中性", "旧快照新闻", &["论点"], &["news"], 0)),
                ),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let prepared = prepare_snapshot_with_quote(&snap, "600519", output, move |_| Ok(q)).unwrap();
        let titles: Vec<_> = prepared
            .analysis
            .analysts
            .iter()
            .map(|a| (a.role.as_str(), a.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            vec![
                ("market", "市场技术分析师"),
                ("news", "新闻舆情分析师"),
            ]
        );
        assert_eq!(prepared.analysis.llm_roles_ok, 2);
        assert_eq!(prepared.analysis.name, "可信行情名称");
        assert_eq!(prepared.price, 123.45);

        // 现在从磁盘重新捕获应失败（团队文件已删除），且改名后的角色身份无法冒名旧快照。
        assert!(snapshot(&lib, "team-snap").is_err());
        let forged_old = Output {
            reports: vec![
                (
                    "renamed-market".into(),
                    Ok(role_json("看多", "冒名", &["论点"], &["kline"], 0)),
                ),
                (
                    "news".into(),
                    Ok(role_json("中性", "新闻", &["论点"], &["news"], 0)),
                ),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let err = prepare_snapshot_with_quote(&snap, "600519", forged_old, |_| Ok(fake_quote("600519")))
            .err()
            .unwrap();
        assert!(err.contains("伪造") || err.contains("未选择"), "unexpected: {err}");
    }

    #[test]
    fn snapshot_ignores_self_reported_identity_and_rejects_new_team_roles() {
        let (_tmp, lib) = setup_library("snapshot-spoof");
        save_team(&lib, "team-snap", &["market", "news"]);
        let snap = snapshot(&lib, "team-snap").unwrap();
        let news_ok = role_json("中性", "新闻", &["论点"], &["news"], 0);
        let spoof = serde_json::json!({
            "role": "policy",
            "title": "冒名政策分析师",
            "stance": "看多",
            "summary": "自报身份",
            "points": ["论点"],
            "evidence": ["kline"],
            "missing_data": 0,
        })
        .to_string();
        let output = Output {
            reports: vec![
                ("market".into(), Ok(spoof)),
                ("news".into(), Ok(news_ok.clone())),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let prepared = prepare_snapshot_with_quote(&snap, "600519", output, |_| Ok(fake_quote("600519")))
            .unwrap();
        assert_eq!(prepared.analysis.analysts[0].role, "market");
        assert_eq!(prepared.analysis.analysts[0].title, "市场技术分析师");

        // 旧快照只接受执行前选中的角色；伪造/缺失/重复都会拒绝。
        let forged = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "市场", &["论点"], &["kline"], 0)),
                ),
                ("news".into(), Ok(news_ok.clone())),
                (
                    "policy".into(),
                    Ok(role_json("看多", "伪造", &["论点"], &["reports"], 0)),
                ),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let err = prepare_snapshot_with_quote(&snap, "600519", forged, |_| Ok(fake_quote("600519")))
            .err()
            .unwrap();
        assert!(err.contains("伪造") || err.contains("未选择"), "unexpected: {err}");

        let duplicate = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "市场", &["论点"], &["kline"], 0)),
                ),
                (
                    "market".into(),
                    Ok(role_json("看多", "市场重复", &["论点"], &["kline"], 0)),
                ),
                ("news".into(), Ok(news_ok.clone())),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        assert!(prepare_snapshot_with_quote(&snap, "600519", duplicate, |_| {
            Ok(fake_quote("600519"))
        })
        .is_err());

        // 外部把团队角色从 news 改成 policy 后，旧快照仍按 market+news 工作，
        // 新快照才反映 policy，且旧快照拒绝未在快照中的 policy 报告。
        save_team(&lib, "team-snap", &["market", "policy"]);
        let old_ok = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "市场", &["论点"], &["kline"], 0)),
                ),
                ("news".into(), Ok(news_ok.clone())),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let prepared = prepare_snapshot_with_quote(&snap, "600519", old_ok, |_| Ok(fake_quote("600519")))
            .unwrap();
        assert_eq!(prepared.analysis.analysts.len(), 2);
        assert_eq!(prepared.analysis.analysts[1].role, "news");

        let old_with_new_role = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "市场", &["论点"], &["kline"], 0)),
                ),
                (
                    "policy".into(),
                    Ok(role_json("看多", "新角色", &["论点"], &["reports"], 0)),
                ),
            ],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let err = prepare_snapshot_with_quote(&snap, "600519", old_with_new_role, |_| {
            Ok(fake_quote("600519"))
        })
        .err()
        .unwrap();
        assert!(err.contains("伪造") || err.contains("未选择"), "unexpected: {err}");

        let fresh = snapshot(&lib, "team-snap").unwrap();
        assert_eq!(
            fresh.roles().collect::<Vec<_>>(),
            vec![("market", "市场技术分析师"), ("policy", "政策分析师")]
        );
    }

    #[test]
    fn default_seeded_team_uses_all_seven_role_templates_in_order() {
        let (_tmp, lib) = setup_library("default-team");
        let team = lib.get(Kind::Team, "default").unwrap();
        assert_eq!(team.subagents.len(), 7);
        let reports: Vec<_> = team
            .subagents
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    Ok(role_json("中性", "模板角色报告", &["论点"], &["evidence"], 0)),
                )
            })
            .collect();
        let prepared = prepare_fake(
            &lib,
            "default",
            "600519",
            Output {
                reports,
                verdict: verdict_json("600519", "持有"),
                trace: vec![],
            },
        )
        .unwrap();
        let titles: Vec<_> = prepared
            .analysis
            .analysts
            .iter()
            .map(|a| (a.role.as_str(), a.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            vec![
                ("market", "市场技术分析师"),
                ("fundamentals", "基本面分析师"),
                ("news", "新闻舆情分析师"),
                ("policy", "政策分析师"),
                ("hot_money", "游资资金分析师"),
                ("lockup", "解禁减持观察员"),
                ("sentiment", "筹码情绪分析师"),
            ]
        );
        assert_eq!(prepared.analysis.llm_roles_ok, 7);
        assert_eq!(prepared.analysis.quality_grade, "A");
        assert_eq!(prepared.analysis.analysts.len(), 7);
    }

    #[test]
    fn failure_cards_and_all_failed_never_generate_verdict() {
        let (_tmp, lib) = setup_library("failure");
        save_team(&lib, "team-three", &["market", "news", "policy"]);
        let output = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "市场有效", &["论点1"], &["kline"], 0)),
                ),
                ("news".into(), Err("子任务超时".into())),
                (
                    "policy".into(),
                    Ok("```json\n{\"stance\":\"中性\",\"summary\":\"缺字段\"}\n```".into()),
                ),
            ],
            verdict: verdict_json("600519", "买入"),
            trace: vec![],
        };
        let prepared = prepare_fake(&lib, "team-three", "600519", output).unwrap();
        let analysis = &prepared.analysis;
        assert_eq!(analysis.analysts.len(), 3);
        let news = analysis.analysts.iter().find(|a| a.role == "news").unwrap();
        assert_eq!(news.quality, "F");
        assert_eq!(news.title, "新闻舆情分析师");
        assert!(news.summary.contains("角色失败"));
        assert!(news.summary.contains("子任务超时"));
        assert!(news.points.iter().any(|p| p.contains("子任务超时")));
        let policy = analysis.analysts.iter().find(|a| a.role == "policy").unwrap();
        assert_eq!(policy.quality, "F");
        assert!(policy.summary.contains("角色失败"));
        assert!(policy.summary.contains("解析失败"));
        assert_eq!(analysis.llm_roles_ok, 1);
        assert_eq!(analysis.quality_grade, "D");
        assert!(analysis
            .quality_notes
            .iter()
            .any(|n| n.contains("news") && n.contains("子任务超时")));
        assert!(analysis
            .quality_notes
            .iter()
            .any(|n| n.contains("policy") && n.contains("解析失败")));
        assert!(analysis.quality_notes.iter().any(|n| n.contains("3 个角色")));
        // 无证据且宣称零缺口属于校验失败；有缺口标注时允许证据为空。
        let no_evidence = Output {
            reports: vec![
                (
                    "market".into(),
                    Ok(role_json("看多", "市场有效", &["论点1"], &[], 0)),
                ),
                ("news".into(), Err("失败".into())),
                (
                    "policy".into(),
                    Ok(role_json("中性", "政策缺口", &["论点1"], &[], 1)),
                ),
            ],
            verdict: verdict_json("600519", "买入"),
            trace: vec![],
        };
        let prepared = prepare_fake(&lib, "team-three", "600519", no_evidence).unwrap();
        let market = prepared.analysis.analysts.iter().find(|a| a.role == "market").unwrap();
        assert_eq!(market.quality, "F");
        assert!(market.summary.contains("解析失败"));
        assert!(market.summary.contains("missing_data"));
        let policy = prepared.analysis.analysts.iter().find(|a| a.role == "policy").unwrap();
        assert_ne!(policy.quality, "F");
        assert_eq!(prepared.analysis.llm_roles_ok, 1);

        let all_failed = Output {
            reports: vec![
                ("market".into(), Err("错误1".into())),
                ("news".into(), Ok("not json".into())),
                ("policy".into(), Ok("{\"stance\":\"未知\",\"summary\":\"x\",\"points\":[\"x\"],\"evidence\":[],\"missing_data\":0}".into())),
            ],
            verdict: verdict_json("600519", "买入"),
            trace: vec![],
        };
        let err = prepare_fake(&lib, "team-three", "600519", all_failed)
            .err()
            .unwrap();
        assert!(err.contains("全部") && err.contains("未生成裁决"), "unexpected: {err}");
    }

    #[test]
    fn normalizes_ratings_rejects_wrong_symbol_and_bad_verdict() {
        let (_tmp, lib) = setup_library("rating");
        save_team(&lib, "team-one", &["market"]);
        let ok_role = role_json("看多", "市场", &["论点"], &["kline"], 0);
        for (raw, expected) in [
            ("买入", "买入"),
            ("Buy", "买入"),
            ("强烈买入（Strong Buy）", "买入"),
            ("增持", "增持"),
            ("增持（Overweight）", "增持"),
            ("Overweight", "增持"),
            ("Outperform", "增持"),
            ("持有", "持有"),
            ("持有观望", "持有"),
            ("Neutral", "持有"),
            ("Hold", "持有"),
            ("减持", "减持"),
            ("Underweight", "减持"),
            ("Reduce", "减持"),
            ("卖出", "卖出"),
            ("Strong Sell", "卖出"),
            ("Sell", "卖出"),
            ("强烈推荐", "买入"),
            ("审慎推荐", "增持"),
            ("推荐买入", "买入"),
            ("优于大市", "增持"),
            ("弱于大市", "减持"),
            ("标配", "持有"),
            ("Market Perform", "持有"),
        ] {
            let output = Output {
                reports: vec![("market".into(), Ok(ok_role.clone()))],
                verdict: verdict_json("600519", raw),
                trace: vec![],
            };
            let prepared = prepare_fake(&lib, "team-one", "600519", output)
                .unwrap_or_else(|e| panic!("rating {raw} should normalize: {e}"));
            assert_eq!(prepared.analysis.final_decision.rating, expected, "rating {raw}");
        }
        let invalid_rating = Output {
            reports: vec![("market".into(), Ok(ok_role.clone()))],
            verdict: verdict_json("600519", "神秘评级"),
            trace: vec![],
        };
        let err = prepare_fake(&lib, "team-one", "600519", invalid_rating)
            .err()
            .unwrap();
        assert!(err.contains("无法识别的评级"), "unexpected: {err}");

        let wrong_symbol = Output {
            reports: vec![("market".into(), Ok(ok_role.clone()))],
            verdict: verdict_json("000001", "持有"),
            trace: vec![],
        };
        let err = prepare_fake(&lib, "team-one", "600519", wrong_symbol)
            .err()
            .unwrap();
        assert!(err.contains("标的错误"), "unexpected: {err}");

        let bad_shape = Output {
            reports: vec![("market".into(), Ok(ok_role))],
            verdict: "{\"symbol\":\"600519\",\"rating\":\"买入\"}".into(),
            trace: vec![],
        };
        assert!(prepare_fake(&lib, "team-one", "600519", bad_shape).is_err());
    }

    #[test]
    fn dynamic_role_count_dedupes_and_quotes_must_be_trusted() {
        let (_tmp, lib) = setup_library("dynamic");
        save_team(
            &lib,
            "team-dyn",
            &["market", "news", "market", "policy", "sentiment"],
        );
        let reports = vec![
            ("market".into(), Ok(role_json("看多", "市场", &["论点1", "论点2"], &["kline"], 0))),
            ("news".into(), Ok(role_json("中性", "新闻", &["论点1"], &["news"], 0))),
            ("policy".into(), Ok(role_json("看多", "政策", &["论点1"], &["reports"], 0))),
            ("sentiment".into(), Ok(role_json("看空", "情绪", &["论点1"], &["chip"], 0))),
        ];
        let output = Output {
            reports: reports.clone(),
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let prepared = prepare_fake(&lib, "team-dyn", "600519", output).unwrap();
        assert_eq!(prepared.analysis.analysts.len(), 4);
        assert_eq!(prepared.analysis.llm_roles_ok, 4);
        assert!(prepared.analysis.quality_notes.iter().any(|n| n.contains("4 个角色")));
        assert!(!prepared.analysis.quality_notes.iter().any(|n| n.contains("7 个角色")));

        // 行情缺失/价格非有限或非正/标的错配时拒绝生成归档结果。
        let output = Output {
            reports: reports.clone(),
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        assert!(prepare_with_quote(&lib, "team-dyn", "600519", output, |_| Err("网络不可用".into()))
            .err()
            .unwrap()
            .contains("可信行情"));
        let output = Output {
            reports: reports.clone(),
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let mut zero = fake_quote("600519");
        zero.price = 0.0;
        assert!(prepare_with_quote(&lib, "team-dyn", "600519", output, |_| Ok(zero)).is_err());
        let output = Output {
            reports: reports.clone(),
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let mut nan = fake_quote("600519");
        nan.price = f64::NAN;
        assert!(prepare_with_quote(&lib, "team-dyn", "600519", output, |_| Ok(nan)).is_err());
        let output = Output {
            reports: reports.clone(),
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let wrong_quote = fake_quote("000001");
        let err = prepare_with_quote(&lib, "team-dyn", "600519", output, |_| Ok(wrong_quote))
            .err()
            .unwrap();
        assert!(err.contains("不匹配"), "unexpected: {err}");
        let output = Output {
            reports: reports.clone(),
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        let mut empty_symbol = fake_quote("600519");
        empty_symbol.symbol.clear();
        assert!(prepare_with_quote(&lib, "team-dyn", "600519", output, |_| Ok(empty_symbol)).is_err());

        // 未选择任何角色直接报错。
        save_team(&lib, "team-empty", &[]);
        let output = Output {
            reports: vec![],
            verdict: verdict_json("600519", "持有"),
            trace: vec![],
        };
        assert!(prepare_fake(&lib, "team-empty", "600519", output).is_err());
    }

    #[test]
    fn archive_preserves_history_dedupes_same_day_and_reports_write_errors() {
        let tmp = TempDir::new("archive");
        let store = Store::new(tmp.path().join("data"));
        // 旧历史（含缺少新字段的旧格式记录）。
        let (_lib_tmp, lib) = setup_library("archive-lib");
        save_team(&lib, "team-one", &["market"]);
        let prepared_old = prepare_fake(
            &lib,
            "team-one",
            "600519",
            Output {
                reports: vec![(
                    "market".into(),
                    Ok(role_json("看多", "旧历史", &["论点"], &["kline"], 0)),
                )],
                verdict: verdict_json("600519", "买入"),
                trace: vec![],
            },
        )
        .unwrap();
        let mut old_agent_value = serde_json::to_value(&prepared_old.analysis).unwrap();
        old_agent_value["symbol"] = serde_json::json!("000001");
        old_agent_value["generated_at"] = serde_json::json!("2026-01-02 09:00:00");
        if let Some(obj) = old_agent_value.as_object_mut() {
            obj.remove("trace");
            obj.remove("llm_roles_ok");
        }
        fs::write(
            store.root().join("agents.json"),
            serde_json::to_string_pretty(&vec![old_agent_value]).unwrap(),
        )
        .unwrap();
        let old_decision = serde_json::json!({
            "date": "2026-01-02",
            "symbol": "000001",
            "name": "平安银行",
            "rating": "持有",
            "price": 12.3
        });
        fs::write(
            store.root().join("decisions.json"),
            serde_json::to_string_pretty(&vec![old_decision]).unwrap(),
        )
        .unwrap();

        let make_prepared = |price_symbol: &str, rating: &str| {
            let mut prepared = prepare_fake(
                &lib,
                "team-one",
                price_symbol,
                Output {
                    reports: vec![(
                        "market".into(),
                        Ok(role_json("看多", "市场报告", &["论点"], &["kline"], 0)),
                    )],
                    verdict: verdict_json(price_symbol, rating),
                    trace: vec![],
                },
            )
            .unwrap();
            if price_symbol == "600519" {
                // 通过可信行情闭包设置的价格/名称。
                prepared.price = 100.0;
                prepared.analysis.name = "贵州茅台".into();
                prepared.analysis.generated_at = "2026-02-02 10:00:00".into();
            } else {
                prepared.price = 50.0;
                prepared.analysis.name = "测试标的".into();
                prepared.analysis.generated_at = "2026-02-03 10:00:00".into();
            }
            prepared
        };

        let p1 = make_prepared("600519", "增持");
        archive(&store, &p1).unwrap();
        assert_eq!(store.list_agents().len(), 2);
        assert_eq!(store.decisions().len(), 2);
        assert_eq!(store.list_agents()[0].symbol, "600519");
        assert_eq!(store.decisions().last().unwrap().price, 100.0);
        assert_eq!(store.decisions().last().unwrap().rating, "增持");
        assert!(store.decisions().iter().any(|d| d.symbol == "000001" && d.date == "2026-01-02"));

        // 同日同标的再次归档：替换旧决策，不重复也不丢失其他历史。
        let mut p2 = make_prepared("600519", "买入");
        p2.price = 101.5;
        archive(&store, &p2).unwrap();
        let decisions = store.decisions();
        assert_eq!(decisions.len(), 2);
        let same_day: Vec<_> = decisions.iter().filter(|d| d.symbol == "600519").collect();
        assert_eq!(same_day.len(), 1);
        assert_eq!(same_day[0].price, 101.5);
        assert_eq!(same_day[0].rating, "买入");
        assert!(decisions.iter().any(|d| d.symbol == "000001"));
        assert_eq!(store.list_agents().len(), 2);

        // 不同标的归档保留之前历史和旧格式历史。
        let p3 = make_prepared("300750", "持有");
        archive(&store, &p3).unwrap();
        assert_eq!(store.decisions().len(), 3);
        assert_eq!(store.list_agents().len(), 3);
        assert!(store.list_agents().iter().any(|a| a.symbol == "000001"));

        // 不可信价格拒绝归档，既不写历史也不写决策记录。
        let before_decisions = store.decisions().len();
        let before_agents = store.list_agents().len();
        let mut invalid_price = make_prepared("600519", "增持");
        invalid_price.price = f64::NAN;
        assert!(archive(&store, &invalid_price).is_err());
        invalid_price.price = 0.0;
        assert!(archive(&store, &invalid_price).is_err());
        assert_eq!(store.decisions().len(), before_decisions);
        assert_eq!(store.list_agents().len(), before_agents);

        // 无效评级即使直接构造 Prepared 也拒绝写入。
        let mut bad_rating = make_prepared("600519", "增持");
        bad_rating.analysis.final_decision.rating = "无法识别".into();
        assert!(archive(&store, &bad_rating).is_err());
        assert_eq!(store.decisions().len(), before_decisions);

        // 写入失败可报告错误。
        let blocked = tmp.path().join("blocked-root");
        fs::write(&blocked, "file").unwrap();
        let bad_store = Store::new(&blocked);
        assert!(archive(&bad_store, &p1).is_err());
    }

    #[test]
    fn archive_rejects_corrupt_decisions_without_overwriting_history() {
        let tmp = TempDir::new("archive-corrupt");
        let store = Store::new(tmp.path().join("data"));
        let (_lib_tmp, lib) = setup_library("archive-corrupt-lib");
        save_team(&lib, "team-one", &["market"]);
        let prepared = prepare_fake(
            &lib,
            "team-one",
            "600519",
            Output {
                reports: vec![(
                    "market".into(),
                    Ok(role_json("看多", "市场报告", &["论点"], &["kline"], 0)),
                )],
                verdict: verdict_json("600519", "买入"),
                trace: vec![],
            },
        )
        .unwrap();
        let mut old_agent = prepared.analysis.clone();
        old_agent.symbol = "000001".into();
        old_agent.name = "平安银行".into();
        old_agent.generated_at = "2026-01-02 09:00:00".into();
        let agents_before = serde_json::to_string_pretty(&vec![old_agent]).unwrap();
        fs::write(store.root().join("agents.json"), &agents_before).unwrap();
        let decisions_before = "[{\"date\":\"2026-02-02\",\"symbol\":\"600519\",";
        fs::write(store.root().join("decisions.json"), decisions_before).unwrap();

        let err = archive(&store, &prepared).err().unwrap();
        assert!(
            err.contains("decisions.json") && err.contains("损坏") && err.contains("拒绝覆盖"),
            "unexpected: {err}"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("agents.json")).unwrap(),
            agents_before
        );
        assert_eq!(
            fs::read_to_string(store.root().join("decisions.json")).unwrap(),
            decisions_before
        );
        assert!(!store.root().join("agents.json.tmp").exists());
        assert!(!store.root().join("decisions.json.tmp").exists());

        // 第一份文件损坏时同样拒绝覆盖第二个文件。
        let agents_corrupt = "{not-json";
        fs::write(store.root().join("agents.json"), agents_corrupt).unwrap();
        let err = archive(&store, &prepared).err().unwrap();
        assert!(
            err.contains("agents.json") && err.contains("损坏") && err.contains("拒绝覆盖"),
            "unexpected: {err}"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("agents.json")).unwrap(),
            agents_corrupt
        );
        assert_eq!(
            fs::read_to_string(store.root().join("decisions.json")).unwrap(),
            decisions_before
        );
    }

    #[test]
    fn archive_second_file_write_failure_is_atomic_and_commit_failure_rolls_back() {
        let tmp = TempDir::new("archive-write-fail");
        let store = Store::new(tmp.path().join("data"));
        let (_lib_tmp, lib) = setup_library("archive-write-fail-lib");
        save_team(&lib, "team-one", &["market"]);
        let prepared = prepare_fake(
            &lib,
            "team-one",
            "600519",
            Output {
                reports: vec![(
                    "market".into(),
                    Ok(role_json("看多", "市场报告", &["论点"], &["kline"], 0)),
                )],
                verdict: verdict_json("600519", "买入"),
                trace: vec![],
            },
        )
        .unwrap();
        let mut old_agent = prepared.analysis.clone();
        old_agent.symbol = "000001".into();
        old_agent.generated_at = "2026-01-02 09:00:00".into();
        let agents_before = serde_json::to_string_pretty(&vec![old_agent]).unwrap();
        fs::write(store.root().join("agents.json"), &agents_before).unwrap();
        let old_decision = DecisionRecord {
            date: "2026-01-02".into(),
            symbol: "000001".into(),
            name: "平安银行".into(),
            rating: "持有".into(),
            price: 12.3,
            ..Default::default()
        };
        let decisions_before = serde_json::to_string_pretty(&vec![old_decision]).unwrap();
        fs::write(store.root().join("decisions.json"), &decisions_before).unwrap();

        // 第二个临时文件无法准备：两个目标文件都不得变化，第一个临时文件应清理。
        let blocked_tmp = store.root().join("decisions.json.tmp");
        fs::create_dir_all(&blocked_tmp).unwrap();
        let err = archive(&store, &prepared).err().unwrap();
        assert!(
            err.contains("decisions.json.tmp") && err.contains("准备临时文件"),
            "unexpected: {err}"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("agents.json")).unwrap(),
            agents_before
        );
        assert_eq!(
            fs::read_to_string(store.root().join("decisions.json")).unwrap(),
            decisions_before
        );
        assert!(!store.root().join("agents.json.tmp").exists());
        fs::remove_dir_all(&blocked_tmp).unwrap();

        // 第二个文件提交失败：回滚已提交的第一个文件并清理临时文件。
        crate::storage::fail_rename_at_for_test(1);
        let err = archive(&store, &prepared).err().unwrap();
        assert!(
            err.contains("decisions.json")
                && err.contains("已回滚")
                && err.contains("agents.json"),
            "unexpected: {err}"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("agents.json")).unwrap(),
            agents_before
        );
        assert_eq!(
            fs::read_to_string(store.root().join("decisions.json")).unwrap(),
            decisions_before
        );
        assert!(!store.root().join("agents.json.tmp").exists());
        assert!(!store.root().join("decisions.json.tmp").exists());

        // 原文件不存在时，提交失败回滚应删除新建的第一个文件。
        let fresh = TempDir::new("archive-write-fail-fresh");
        let fresh_store = Store::new(fresh.path().join("data"));
        crate::storage::fail_rename_at_for_test(1);
        let err = archive(&fresh_store, &prepared).err().unwrap();
        assert!(
            err.contains("已回滚") && err.contains("agents.json"),
            "unexpected: {err}"
        );
        assert!(!fresh_store.root().join("agents.json").exists());
        assert!(!fresh_store.root().join("decisions.json").exists());
        assert!(!fresh_store.root().join("agents.json.tmp").exists());
        assert!(!fresh_store.root().join("decisions.json.tmp").exists());
    }

    #[test]
    fn concurrent_archives_are_serialized_and_same_day_dedupe() {
        let tmp = TempDir::new("archive-concurrent");
        let store = std::sync::Arc::new(Store::new(tmp.path().join("data")));
        let (_lib_tmp, lib) = setup_library("archive-concurrent-lib");
        save_team(&lib, "team-one", &["market"]);
        let mut prepared: Vec<Prepared> = Vec::new();
        for i in 0..8u32 {
            let symbol = format!("60{:04}", i);
            let mut p = prepare_fake(
                &lib,
                "team-one",
                &symbol,
                Output {
                    reports: vec![(
                        "market".into(),
                        Ok(role_json("看多", "并发报告", &["论点"], &["kline"], 0)),
                    )],
                    verdict: verdict_json(&symbol, "持有"),
                    trace: vec![],
                },
            )
            .unwrap();
            p.analysis.generated_at = format!("2026-02-02 10:00:{i:02}");
            p.price = 100.0 + i as f64;
            prepared.push(p);
        }
        let handles: Vec<_> = prepared
            .into_iter()
            .map(|p| {
                let store = store.clone();
                std::thread::spawn(move || archive(&store, &p))
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        let mut decision_symbols: Vec<_> = store
            .decisions()
            .into_iter()
            .map(|d| d.symbol)
            .collect();
        assert_eq!(decision_symbols.len(), 8);
        decision_symbols.sort();
        decision_symbols.dedup();
        assert_eq!(decision_symbols.len(), 8);
        assert_eq!(store.list_agents().len(), 8);

        // 同一天同一标的并发归档去重为一条决策，分析历史按生成时间去重保留。
        let same_day: Vec<_> = (0..8u32)
            .map(|i| {
                let mut p = prepare_fake(
                    &lib,
                    "team-one",
                    "600519",
                    Output {
                        reports: vec![(
                            "market".into(),
                            Ok(role_json("看多", "同日报告", &["论点"], &["kline"], 0)),
                        )],
                        verdict: verdict_json("600519", "买入"),
                        trace: vec![],
                    },
                )
                .unwrap();
                p.analysis.generated_at = format!("2026-03-03 11:00:{i:02}");
                p.price = 120.0 + i as f64;
                p
            })
            .collect();
        let handles: Vec<_> = same_day
            .into_iter()
            .map(|p| {
                let store = store.clone();
                std::thread::spawn(move || archive(&store, &p))
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        let decisions = store.decisions();
        assert_eq!(decisions.len(), 9);
        assert_eq!(
            decisions.iter().filter(|d| d.symbol == "600519").count(),
            1
        );
        assert_eq!(store.list_agents().len(), 16);
    }

    #[test]
    fn archived_decisions_resolve_and_review_statistics_are_real() {
        let tmp = TempDir::new("review");
        let store = Store::new(tmp.path().join("data"));
        let (_lib_tmp, lib) = setup_library("review-lib");
        save_team(&lib, "team-one", &["market"]);
        let mut prepared = prepare_fake(
            &lib,
            "team-one",
            "600519",
            Output {
                reports: vec![(
                    "market".into(),
                    Ok(role_json("看多", "市场报告", &["论点"], &["kline"], 0)),
                )],
                verdict: verdict_json("600519", "买入"),
                trace: vec![],
            },
        )
        .unwrap();
        prepared.price = 100.0;
        prepared.analysis.name = "贵州茅台".into();
        archive(&store, &prepared).unwrap();
        let mut records = store.decisions();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].price, 100.0);
        assert_eq!(records[0].rating, "买入");
        assert_eq!(records[0].forward_5d_return, None);

        // 不足 5 个自然日不结算。
        let date = chrono::NaiveDate::parse_from_str(&records[0].date, "%Y-%m-%d").unwrap();
        let record_date = records[0].date.clone();
        let day4 = (date + chrono::Duration::days(4)).format("%Y-%m-%d").to_string();
        assert!(!resolve_record(&mut records[0], &day4, |_, _| Some((120.0, 1.0))));
        assert!(records[0].forward_5d_return.is_none());

        // 第 5 日按真实收盘结算并生成复盘反思。
        let day5 = (date + chrono::Duration::days(5)).format("%Y-%m-%d").to_string();
        assert!(resolve_record(&mut records[0], &day5, |sym, d| {
            assert_eq!(sym, "600519");
            assert_eq!(d, record_date.as_str());
            Some((110.0, 2.0))
        }));
        assert_eq!(records[0].forward_5d_return, Some(10.0));
        assert_eq!(records[0].alpha_5d, Some(8.0));
        assert_eq!(records[0].resolved_date.as_deref(), Some(day5.as_str()));
        assert!(records[0].reflection.contains("方向判断正确"));
        store.save_decisions(&records);
        let reloaded = store.decisions();
        assert_eq!(reloaded[0].forward_5d_return, Some(10.0));
        let stats = performance_stats(&reloaded);
        assert_eq!(stats.total_decisions, 1);
        assert_eq!(stats.resolved, 1);
        assert!((stats.direction_accuracy - 100.0).abs() < 1e-9);
        assert!((stats.up_rate - 100.0).abs() < 1e-9);
        assert!((stats.outperform_rate - 100.0).abs() < 1e-9);
        assert!((stats.avg_return_5d - 10.0).abs() < 1e-9);
        assert!((stats.avg_alpha_5d - 8.0).abs() < 1e-9);
        assert!(stats.monotonic);
    }
}
