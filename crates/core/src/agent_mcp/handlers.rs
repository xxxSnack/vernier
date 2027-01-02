//! 安全工具执行分发。
//!
//! 本文件只允许真实只读查询与纯计算：
//! - 数据访问一律走只读 `MarketService`（`agent_read_only()`，内存 SQLite/缓存，禁止落盘）；
//! - 业务记录只调用 `Store` 的只读读取函数，知识库只调用 `kb_read_only()`；
//! - 禁止 LLM、禁止写入/结算/刷新/同步（不调用 `screen_live_ai`、`nl_screen`、`agents_live`、
//!   `research_live`、`factor_research_live`、`kb_sync_symbol_live`、`performance_live`、
//!   `resolve_decisions_live`、`refresh_journal_excursions`、`sync_history` 等）。

use super::args as a;
use super::limit::{self, MAX_BRIEF_CHARS, MAX_MEMORY_TEXT_CHARS, TRUNCATION_NOTICE};
use crate::agents::data_brief as render_data_brief;
use crate::api::VERSION;
use crate::domain::*;
use crate::indicators::{chip_distribution, compute_snapshot};
use crate::providers::service::{MarketService, StockContext};
use crate::storage::Store;
use crate::workflows;
use serde_json::{Value, json};

pub(super) struct ToolContext<'a> {
    pub svc: &'a MarketService,
    pub store: &'a Store,
}

fn snippet(list: Vec<StockSnapshot>, limit: usize) -> Vec<Value> {
    list.into_iter()
        .take(limit)
        .map(|s| {
            json!({
                "symbol": s.symbol,
                "name": s.name,
                "price": s.price,
                "change_pct": s.change_pct,
                "amount": s.amount,
                "turnover": s.turnover,
                "volume_ratio": s.volume_ratio,
                "pe": s.pe,
                "pb": s.pb,
                "market_cap": s.market_cap,
                "change_60d": s.change_60d,
                "industry": s.industry,
                "main_net": s.main_net,
                "st": s.st
            })
        })
        .collect()
}

/// 智能体量化工具使用固定默认初始资金，不读取本地设置或账户信息。
const AGENT_DEFAULT_INITIAL_CASH: f64 = 100_000.0;

fn period_label(period: Period) -> &'static str {
    match period {
        Period::Daily => "daily",
        Period::Weekly => "weekly",
        Period::Monthly => "monthly",
        Period::Min5 => "5m",
        Period::Min15 => "15m",
        Period::Min30 => "30m",
        Period::Min60 => "60m",
    }
}

/// 截取前 `max_chars` 个字符；不附加提示，由调用方汇总 `truncated` 标志后统一提示。
fn clip_chars(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    let truncated = chars.next().is_some();
    (prefix, truncated)
}

pub(super) fn build_chip_value(code: &str, bars: &[Bar]) -> Result<Value, String> {
    if bars.len() < 2 {
        return Err("K线样本不足，无法计算筹码分布".into());
    }
    let chip = chip_distribution(bars, 120);
    let mut gaps = Vec::new();
    if bars.len() < 60 {
        gaps.push("日K样本不足 60 根，筹码分布参考性有限".to_string());
    }
    let start = bars.first().map(|b| b.date.clone()).unwrap_or_default();
    let end = bars.last().map(|b| b.date.clone()).unwrap_or_default();
    Ok(json!({
        "code": code,
        "bars": bars.len(),
        "start": start,
        "end": end,
        "chip": chip,
        "gaps": gaps,
    }))
}

/// `agents::data_brief` 内部在 12000 字节处静默裁剪；到达该边界时保守视为已截断。
const AGENTS_DATA_BRIEF_SILENT_LIMIT_BYTES: usize = 12_000;

pub(super) fn build_data_brief_value(code: &str, raw: &str) -> Value {
    let inner_truncated = raw.len() >= AGENTS_DATA_BRIEF_SILENT_LIMIT_BYTES.saturating_sub(3);
    let (mut brief, clipped) = limit::truncate_chars_with_notice(raw, MAX_BRIEF_CHARS);
    if inner_truncated && !clipped {
        brief.push_str(&format!("\n…（{TRUNCATION_NOTICE}）"));
    }
    let truncated = clipped || inner_truncated;
    let mut out = json!({
        "code": code,
        "brief": brief,
        "truncated": truncated,
    });
    if truncated {
        out["notice"] = json!(TRUNCATION_NOTICE);
    }
    out
}

/// 只读统一上下文投影：对超大章节做语义裁剪并标明截断章节与数据缺口。
pub(super) fn build_stock_context_value(
    code: &str,
    sensitivity_label: &str,
    ctx: &StockContext,
) -> Value {
    let mut gaps = Vec::new();
    if ctx.fundamentals.is_none() {
        gaps.push("财务数据缺失");
    }
    if ctx.f10.is_none() {
        gaps.push("F10 数据缺失");
    }
    if ctx.flow.is_none() {
        gaps.push("资金流数据缺失");
    }
    if ctx.intraday.is_none() {
        gaps.push("分时数据缺失");
    }
    if ctx.news.is_empty() {
        gaps.push("新闻数据缺失");
    }
    if ctx.announcements.is_empty() {
        gaps.push("公告数据缺失");
    }
    if ctx.reports.is_empty() {
        gaps.push("研报数据缺失");
    }
    if ctx.lhb.is_none() {
        gaps.push("龙虎榜数据缺失");
    }

    let mut truncated_sections: Vec<&'static str> = Vec::new();
    const RECENT_BARS: usize = 20;
    let bars_recent = if ctx.bars.len() > RECENT_BARS {
        truncated_sections.push("bars");
        ctx.bars[ctx.bars.len() - RECENT_BARS..].to_vec()
    } else {
        ctx.bars.clone()
    };
    let bars_start = ctx.bars.first().map(|b| b.date.clone()).unwrap_or_default();
    let bars_end = ctx.bars.last().map(|b| b.date.clone()).unwrap_or_default();

    const LIST_TAKE: usize = 6;
    let trim_items =
        |len: usize, section: &'static str, truncated: &mut Vec<&'static str>| -> usize {
            if len > LIST_TAKE {
                truncated.push(section);
                LIST_TAKE
            } else {
                len
            }
        };
    let news_n = trim_items(ctx.news.len(), "news", &mut truncated_sections);
    let ann_n = trim_items(
        ctx.announcements.len(),
        "announcements",
        &mut truncated_sections,
    );
    let rep_n = trim_items(ctx.reports.len(), "reports", &mut truncated_sections);
    let news: Vec<NewsItem> = ctx.news[..news_n].to_vec();
    let announcements: Vec<NewsItem> = ctx.announcements[..ann_n].to_vec();
    let reports: Vec<ResearchReportItem> = ctx.reports[..rep_n].to_vec();

    let intraday = ctx.intraday.as_ref().map(|intra| {
        const RECENT_POINTS: usize = 30;
        let points_recent = if intra.points.len() > RECENT_POINTS {
            truncated_sections.push("intraday.points");
            intra.points[intra.points.len() - RECENT_POINTS..].to_vec()
        } else {
            intra.points.clone()
        };
        json!({
            "symbol": intra.symbol,
            "date": intra.date,
            "prev_close": intra.prev_close,
            "points_count": intra.points.len(),
            "points_recent": points_recent,
            "source": intra.source,
        })
    });

    let truncated = !truncated_sections.is_empty();
    let mut out = json!({
        "code": code,
        "sensitivity": sensitivity_label,
        "quote": &ctx.quote,
        "bars": {
            "count": ctx.bars.len(),
            "start": bars_start,
            "end": bars_end,
            "recent": bars_recent,
        },
        "indicators": &ctx.indicators,
        "chip": &ctx.chip,
        "signal": &ctx.signal,
        "dashboard": &ctx.dashboard,
        "fundamentals": &ctx.fundamentals,
        "f10": &ctx.f10,
        "flow": &ctx.flow,
        "intraday": intraday,
        "news_count": ctx.news.len(),
        "news": news,
        "announcements_count": ctx.announcements.len(),
        "announcements": announcements,
        "reports_count": ctx.reports.len(),
        "reports": reports,
        "lhb": &ctx.lhb,
        "gaps": gaps,
        "truncated": truncated,
        "truncated_sections": truncated_sections,
    });
    if truncated {
        out["notice"] = json!(TRUNCATION_NOTICE);
    }
    out
}

fn compact_decision(record: &DecisionRecord) -> (Value, bool) {
    let (reflection, clipped) = if record.reflection.chars().count() > MAX_MEMORY_TEXT_CHARS {
        let (text, cut) = clip_chars(&record.reflection, MAX_MEMORY_TEXT_CHARS);
        (format!("{text}…"), cut)
    } else {
        (record.reflection.clone(), false)
    };
    let outcome = match record.forward_5d_return {
        Some(ret) => format!(
            "5日收益 {:+.2}%，超额 {:+.2}%",
            ret,
            record.alpha_5d.unwrap_or(0.0)
        ),
        None => "尚未结算".into(),
    };
    (
        json!({
            "date": record.date,
            "symbol": record.symbol,
            "name": record.name,
            "rating": record.rating,
            "price": record.price,
            "forward_5d_return": record.forward_5d_return,
            "alpha_5d": record.alpha_5d,
            "resolved_date": record.resolved_date,
            "outcome": outcome,
            "reflection": reflection,
        }),
        clipped,
    )
}

/// 只读投研记忆：历史决策 + 历史分析摘要 + 只读知识库检索。
/// 只有显式提供 `code` 时才读取并返回该股票的历史决策与分析；缺 `code` 时仅按 `query` 检索知识库，
/// 绝不返回全量本地历史。不调用 `performance_live` / `resolve_decisions_live`，不触发业务持久化。
pub(super) fn build_agent_memory_value(
    store: &Store,
    code: Option<&str>,
    query: Option<&str>,
    limit: usize,
) -> Value {
    let limit = limit.clamp(1, 20);
    let mut gaps = Vec::new();
    let mut truncated = false;
    let mut decisions_total = 0usize;
    let mut decision_values: Vec<Value> = Vec::new();
    let mut analyses_total = 0usize;
    let mut analysis_values: Vec<Value> = Vec::new();

    if let Some(code) = code {
        let wanted = crate::util::normalize_symbol(code);
        let mut decisions: Vec<DecisionRecord> = store
            .decisions()
            .into_iter()
            .filter(|d| crate::util::normalize_symbol(&d.symbol) == wanted)
            .collect();
        decisions.sort_by(|a, b| b.date.cmp(&a.date));
        decisions_total = decisions.len();
        if decisions_total > limit {
            truncated = true;
        }
        decision_values = decisions
            .iter()
            .take(limit)
            .map(|record| {
                let (value, clipped) = compact_decision(record);
                truncated |= clipped;
                value
            })
            .collect();
        if decisions_total == 0 {
            gaps.push("无本地历史决策记录");
        }

        let mut analyses: Vec<AgentAnalysis> = store
            .list_agents()
            .into_iter()
            .filter(|a| crate::util::normalize_symbol(&a.symbol) == wanted)
            .collect();
        analyses.sort_by(|a, b| b.generated_at.cmp(&a.generated_at));
        analyses_total = analyses.len();
        if analyses_total > limit {
            truncated = true;
        }
        analysis_values = analyses
            .iter()
            .take(limit)
            .map(|a| {
                let (summary, clipped) =
                    if a.final_decision.summary.chars().count() > MAX_MEMORY_TEXT_CHARS {
                        let (text, cut) = clip_chars(&a.final_decision.summary, MAX_MEMORY_TEXT_CHARS);
                        (format!("{text}…"), cut)
                    } else {
                        (a.final_decision.summary.clone(), false)
                    };
                truncated |= clipped;
                json!({
                    "symbol": a.symbol,
                    "name": a.name,
                    "generated_at": a.generated_at,
                    "mode": a.mode,
                    "quality_grade": a.quality_grade,
                    "rating": a.final_decision.rating,
                    "confidence": a.final_decision.confidence,
                    "summary": summary,
                })
            })
            .collect();
        if analyses_total == 0 {
            gaps.push("无本地历史分析记录");
        }
    } else {
        gaps.push("未提供 code：不返回本地历史决策与历史分析，仅按 query 检索本地知识库");
    }

    let kb_query = query
        .map(|q| q.to_string())
        .or_else(|| code.map(|c| c.to_string()));
    let mut kb_hits: Vec<Value> = Vec::new();
    let mut kb_status = "not_queried";
    if let Some(q) = kb_query.as_deref() {
        match store.kb_read_only() {
            Ok(kb) => match kb.search(q, limit) {
                Ok(hits) => {
                    kb_status = "ok";
                    if hits.is_empty() {
                        gaps.push("本地知识库未命中相关记录");
                    }
                    for hit in hits {
                        let (text, clipped) = if hit.text.chars().count() > MAX_MEMORY_TEXT_CHARS {
                            let (text, cut) = clip_chars(&hit.text, MAX_MEMORY_TEXT_CHARS);
                            (format!("{text}…"), cut)
                        } else {
                            (hit.text.clone(), false)
                        };
                        truncated |= clipped;
                        kb_hits.push(json!({
                            "source": hit.source,
                            "title": hit.title,
                            "symbol": hit.symbol,
                            "date": hit.date,
                            "score": hit.score,
                            "text": text,
                        }));
                    }
                }
                Err(_) => {
                    kb_status = "unavailable";
                    gaps.push("本地知识库数据不可用（缺少已有 kb.db 或读取失败）");
                }
            },
            Err(_) => {
                kb_status = "unavailable";
                gaps.push("本地知识库数据不可用（缺少已有 kb.db 或读取失败）");
            }
        }
    }

    let mut out = json!({
        "code": code,
        "query": kb_query,
        "decisions_total": decisions_total,
        "decisions": decision_values,
        "analyses_total": analyses_total,
        "analyses": analysis_values,
        "kb_status": kb_status,
        "kb_hits": kb_hits,
        "gaps": gaps,
        "truncated": truncated,
    });
    if truncated {
        out["notice"] = json!(TRUNCATION_NOTICE);
    }
    out
}

fn valid_screen_strategy(id: &str) -> bool {
    crate::screener::strategies().iter().any(|s| s.id == id)
}

fn valid_backtest_strategy(id: &str) -> bool {
    crate::backtest::strategy_catalog()
        .iter()
        .any(|s| s.id == id)
}

pub(super) fn call_tool(name: &str, args: &Value, ctx: &ToolContext<'_>) -> Result<Value, String> {
    match name {
        "health" => {
            a::object("health", args, &[])?;
            Ok(json!({
                "app": "vernier",
                "status": "ok",
                "version": VERSION,
                "real_data_only": true,
                "read_only": true,
                "scope": "agent",
                "time": crate::util::now_str(),
            }))
        }
        "data_status" => {
            a::object("data_status", args, &[])?;
            Ok(json!({"sources": ctx.svc.data_status(), "providers": ctx.svc.provider_names()}))
        }
        "quote" => {
            let map = a::object("quote", args, &["codes"])?;
            let codes = a::req_codes(map, "quote", "codes", 20)?;
            let quotes = ctx.svc.quotes(&codes)?;
            Ok(json!({"count": quotes.len(), "quotes": quotes}))
        }
        "kline" => {
            let map = a::object("kline", args, &["code", "period", "limit"])?;
            let code = a::req_code(map, "kline", "code")?;
            let period = a::opt_period(map, "kline")?;
            let limit = a::opt_u32(map, "kline", "limit", 120, 2, 250)? as usize;
            let bars = ctx.svc.kline(&code, period, limit)?;
            let count = bars.len();
            Ok(json!({
                "code": code,
                "period": period_label(period),
                "count": count,
                "bars": bars,
                "source": "eastmoney/tencent 前复权",
            }))
        }
        "intraday" => {
            let map = a::object("intraday", args, &["code"])?;
            let code = a::req_code(map, "intraday", "code")?;
            Ok(json!(ctx.svc.intraday(&code)?))
        }
        "ticks" => {
            let map = a::object("ticks", args, &["code", "limit"])?;
            let code = a::req_code(map, "ticks", "code")?;
            let limit = a::opt_u32(map, "ticks", "limit", 60, 1, 100)? as usize;
            Ok(json!(ctx.svc.ticks(&code, limit)?))
        }
        "auction" => {
            let map = a::object("auction", args, &["code"])?;
            let code = a::req_code(map, "auction", "code")?;
            Ok(json!(ctx.svc.auction(&code)?))
        }
        "northbound" => {
            a::object("northbound", args, &[])?;
            Ok(json!(ctx.svc.northbound()?))
        }
        "margin" => {
            let map = a::object("margin", args, &["code"])?;
            let code = a::opt_code(map, "margin", "code")?;
            let market = ctx.svc.margin_summary()?;
            if let Some(code) = code {
                Ok(json!({"market": market, "stock": ctx.svc.margin_stock(&code)?}))
            } else {
                Ok(json!({"market": market}))
            }
        }
        "indices" => {
            a::object("indices", args, &[])?;
            Ok(json!({"indices": ctx.svc.indices()?}))
        }
        "market_snapshot" => {
            let map = a::object("market_snapshot", args, &["limit"])?;
            let limit = a::opt_u32(map, "market_snapshot", "limit", 20, 1, 50)? as usize;
            let list = ctx.svc.universe()?;
            let up = list.iter().filter(|s| s.change_pct > 0.0).count();
            let down = list.iter().filter(|s| s.change_pct < 0.0).count();
            let amount: f64 = list.iter().map(|s| s.amount).sum();
            let mut sorted = list.clone();
            sorted.sort_by(|a, b| {
                b.amount
                    .partial_cmp(&a.amount)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            Ok(json!({
                "count": list.len(),
                "up": up,
                "down": down,
                "amount": amount,
                "limit": limit,
                "snippet": snippet(sorted, limit),
            }))
        }
        "limit_up" => {
            a::object("limit_up", args, &[])?;
            Ok(json!({"stocks": ctx.svc.limit_pools()?.limit_up}))
        }
        "limit_pools" => {
            a::object("limit_pools", args, &[])?;
            Ok(json!(ctx.svc.limit_pools()?))
        }
        "themes" => {
            a::object("themes", args, &[])?;
            Ok(json!({"themes": ctx.svc.themes()?}))
        }
        "boards" => {
            let map = a::object("boards", args, &["kind"])?;
            let kind = a::opt_enum(map, "boards", "kind", "", &["", "industry", "concept"])?;
            let mut boards = ctx.svc.boards()?;
            if !kind.is_empty() {
                boards.retain(|b| b.kind == kind);
            }
            Ok(json!({"count": boards.len(), "boards": boards}))
        }
        "money_flow" => {
            let map = a::object("money_flow", args, &["code"])?;
            let code = a::req_code(map, "money_flow", "code")?;
            Ok(json!(ctx.svc.money_flow(&code)?))
        }
        "lhb" => {
            let map = a::object("lhb", args, &["date"])?;
            let date = a::opt_date(map, "lhb", "date")?;
            Ok(json!({"items": ctx.svc.lhb(date.as_deref())?}))
        }
        "news" => {
            let map = a::object("news", args, &["code"])?;
            let code = a::opt_code(map, "news", "code")?;
            Ok(json!({"news": ctx.svc.news(code.as_deref())?}))
        }
        "fast_news" => {
            a::object("fast_news", args, &[])?;
            Ok(json!({"news": ctx.svc.fast_news()?}))
        }
        "announcements" => {
            let map = a::object("announcements", args, &["code"])?;
            let code = a::opt_code(map, "announcements", "code")?;
            Ok(json!({"announcements": ctx.svc.announcements(code.as_deref())?}))
        }
        "reports" => {
            let map = a::object("reports", args, &["code", "kind"])?;
            let code = a::opt_code(map, "reports", "code")?;
            let default_kind = if code.is_some() { "stock" } else { "industry" };
            let kind = a::opt_enum(
                map,
                "reports",
                "kind",
                default_kind,
                &["stock", "industry", "macro"],
            )?;
            if kind == "stock" && code.is_none() {
                return Err("reports: kind=stock 需要提供 code 参数".into());
            }
            Ok(json!({"kind": kind, "reports": ctx.svc.reports(code.as_deref(), &kind)?}))
        }
        "f10" => {
            let map = a::object("f10", args, &["code"])?;
            let code = a::req_code(map, "f10", "code")?;
            Ok(json!(ctx.svc.f10(&code)?))
        }
        "pit_financials" => {
            // 注意：不提供 force；只读实例禁止 PIT 入库/写缓存，禁止主动同步。
            let map = a::object("pit_financials", args, &["code", "limit", "date"])?;
            let code = a::req_code(map, "pit_financials", "code")?;
            let limit = a::opt_u32(map, "pit_financials", "limit", 8, 1, 20)? as usize;
            let date = a::opt_date(map, "pit_financials", "date")?;
            let mut reports = ctx.svc.pit_financials(&code, false)?;
            if let Some(asof_date) = date.as_deref() {
                // PIT as-of：仅保留该日期当日已公告可见的报告，避免回传未来财报。
                reports.retain(|r| {
                    let notice = if r.notice_date.is_empty() {
                        &r.report_date
                    } else {
                        &r.notice_date
                    };
                    notice.as_str() <= asof_date
                });
            }
            reports.sort_by(|a, b| b.report_date.cmp(&a.report_date));
            let total = reports.len();
            let asof = reports.first().cloned();
            let reports: Vec<PitFinancial> = reports.into_iter().take(limit).collect();
            Ok(json!({
                "code": code,
                "total_reports": total,
                "count": reports.len(),
                "reports": reports,
                "asof": asof,
            }))
        }
        "search" => {
            let map = a::object("search", args, &["q"])?;
            let q = a::req_str_bounded(map, "search", "q", 1, 64)?;
            Ok(json!({"results": ctx.svc.search_stocks(&q)?}))
        }
        "indicators" => {
            let map = a::object("indicators", args, &["code"])?;
            let code = a::req_code(map, "indicators", "code")?;
            let kline = ctx.svc.kline(&code, Period::Daily, 260)?;
            let ind = compute_snapshot(&kline);
            Ok(json!({"code": code, "indicators": ind, "bars": kline.len()}))
        }
        "signal" => {
            let map = a::object("signal", args, &["code", "sensitivity"])?;
            let code = a::req_code(map, "signal", "code")?;
            let sensitivity = a::opt_sensitivity(map, "signal")?;
            let stock = ctx.svc.stock_context(&code, sensitivity)?;
            Ok(json!({"code": code, "signal": stock.signal}))
        }
        "dashboard" => {
            let map = a::object("dashboard", args, &["code", "sensitivity"])?;
            let code = a::req_code(map, "dashboard", "code")?;
            let sensitivity = a::opt_sensitivity(map, "dashboard")?;
            let stock = ctx.svc.stock_context(&code, sensitivity)?;
            Ok(json!({
                "code": code,
                "dashboard": stock.dashboard,
                "signal": stock.signal,
                "fundamentals": stock.fundamentals,
            }))
        }
        "screen" => {
            let map = a::object("screen", args, &["strategy"])?;
            let strategy = a::opt_str_bounded(map, "screen", "strategy", 2, 32)?
                .unwrap_or_else(|| "balanced_alpha".into());
            if !valid_screen_strategy(&strategy) {
                return Err(format!("未知选股策略：{strategy}；请使用有效策略 ID"));
            }
            let (picks, summary) = workflows::screen_live(ctx.svc, &strategy)?;
            Ok(json!({"summary": summary, "picks": picks}))
        }
        "strategies" => {
            a::object("strategies", args, &[])?;
            Ok(json!(crate::backtest::strategy_catalog()))
        }
        "factors" => {
            a::object("factors", args, &[])?;
            let factors: Vec<Value> = crate::catalog::factor_catalog()
                .into_iter()
                .map(|(name, category, description)| json!({"name": name, "category": category, "description": description}))
                .collect();
            Ok(json!({"count": factors.len(), "factors": factors}))
        }
        "factor_lab" => {
            let map = a::object("factor_lab", args, &["code", "sensitivity"])?;
            let code = a::req_code(map, "factor_lab", "code")?;
            let sensitivity = a::opt_sensitivity(map, "factor_lab")?;
            let stock = ctx.svc.stock_context(&code, sensitivity)?;
            let rows = crate::factor_lab::compute_factors(&stock);
            Ok(json!({
                "code": code,
                "name": stock.quote.name,
                "count": rows.len(),
                "factors": rows,
            }))
        }
        "factor_eval" => {
            let map = a::object("factor_eval", args, &["liquid_count", "horizon"])?;
            let pool = a::opt_u32(map, "factor_eval", "liquid_count", 20, 5, 50)? as usize;
            let horizon = a::opt_u32(map, "factor_eval", "horizon", 5, 1, 20)? as usize;
            let report = workflows::factor_eval_live(ctx.svc, &[], false, pool, horizon)?;
            Ok(json!(report))
        }
        "backtest" => {
            let map = a::object(
                "backtest",
                args,
                &["strategy", "liquid_count", "initial_cash"],
            )?;
            let strategy = a::opt_str_bounded(map, "backtest", "strategy", 2, 32)?
                .unwrap_or_else(|| "vq01".into());
            if !valid_backtest_strategy(&strategy) {
                return Err(format!(
                    "未知回测策略：{strategy}；请先调用 strategies 查看策略 ID"
                ));
            }
            let liquid = a::opt_u32(map, "backtest", "liquid_count", 12, 5, 30)? as usize;
            let cash = a::opt_f64(
                map,
                "backtest",
                "initial_cash",
                AGENT_DEFAULT_INITIAL_CASH,
                1000.0,
                1_000_000_000.0,
            )?;
            let config = BacktestConfig {
                strategy_id: strategy,
                initial_cash: cash,
                ..Default::default()
            };
            let report = workflows::backtest_live(ctx.svc, &config, &[], false, liquid)?;
            Ok(json!(report))
        }
        "walk_forward" => {
            let map = a::object(
                "walk_forward",
                args,
                &["strategy", "liquid_count", "initial_cash", "windows"],
            )?;
            let strategy = a::opt_str_bounded(map, "walk_forward", "strategy", 2, 32)?
                .unwrap_or_else(|| "vq01".into());
            if !valid_backtest_strategy(&strategy) {
                return Err(format!(
                    "未知回测策略：{strategy}；请先调用 strategies 查看策略 ID"
                ));
            }
            let liquid = a::opt_u32(map, "walk_forward", "liquid_count", 12, 5, 30)? as usize;
            let cash = a::opt_f64(
                map,
                "walk_forward",
                "initial_cash",
                AGENT_DEFAULT_INITIAL_CASH,
                1000.0,
                1_000_000_000.0,
            )?;
            let windows = a::opt_u32(map, "walk_forward", "windows", 4, 2, 8)? as usize;
            let config = BacktestConfig {
                strategy_id: strategy,
                initial_cash: cash,
                ..Default::default()
            };
            let report =
                workflows::walk_forward_live(ctx.svc, &config, &[], false, liquid, windows)?;
            Ok(json!(report))
        }
        "rl" => {
            let map = a::object("rl", args, &["episodes"])?;
            let episodes = a::opt_u32(map, "rl", "episodes", 20, 5, 100)? as usize;
            let report = workflows::rl_live(ctx.svc, episodes, &[], false)?;
            Ok(json!(report))
        }
        "review" => {
            a::object("review", args, &[])?;
            Ok(json!(workflows::review_live(ctx.svc)?))
        }
        "kb_search" => {
            let map = a::object("kb_search", args, &["query", "limit"])?;
            let query = a::req_str_bounded(map, "kb_search", "query", 1, 200)?;
            let limit = a::opt_u32(map, "kb_search", "limit", 6, 1, 20)? as usize;
            let kb = ctx
                .store
                .kb_read_only()
                .map_err(|_| "知识库数据不可用：请先在 Vernier 中建立本地知识库".to_string())?;
            let stats = kb
                .stats()
                .map_err(|_| "知识库数据不可用：读取统计失败".to_string())?;
            let hits = kb
                .search(&query, limit)
                .map_err(|_| "知识库数据不可用：检索失败".to_string())?;
            // 不回传本地绝对路径，只暴露只读检索所需的统计与片段。
            Ok(json!({
                "stats": {"chunks": stats.chunks, "documents": stats.documents},
                "hits": hits,
            }))
        }
        "chip" => {
            let map = a::object("chip", args, &["code"])?;
            let code = a::req_code(map, "chip", "code")?;
            let bars = ctx.svc.kline(&code, Period::Daily, 640)?;
            build_chip_value(&code, &bars)
        }
        "data_brief" => {
            let map = a::object("data_brief", args, &["code", "sensitivity"])?;
            let code = a::req_code(map, "data_brief", "code")?;
            let sensitivity = a::opt_sensitivity(map, "data_brief")?;
            let stock = ctx.svc.stock_context(&code, sensitivity)?;
            let raw = render_data_brief(&stock);
            Ok(build_data_brief_value(&code, &raw))
        }
        "stock_context" => {
            let map = a::object("stock_context", args, &["code", "sensitivity"])?;
            let code = a::req_code(map, "stock_context", "code")?;
            let sensitivity = a::opt_sensitivity(map, "stock_context")?;
            let stock = ctx.svc.stock_context(&code, sensitivity)?;
            Ok(build_stock_context_value(
                &code,
                sensitivity.label(),
                &stock,
            ))
        }
        "agent_memory" => {
            let map = a::object("agent_memory", args, &["code", "query", "limit"])?;
            let code = a::opt_code(map, "agent_memory", "code")?;
            let query = a::opt_str_bounded(map, "agent_memory", "query", 1, 200)?;
            if code.is_none() && query.is_none() {
                return Err(
                    "agent_memory: 至少提供 `code` 或 `query` 参数；不提供 code 时仅按 query 检索知识库，不返回本地历史分析与决策"
                        .into(),
                );
            }
            let limit = a::opt_u32(map, "agent_memory", "limit", 6, 1, 20)? as usize;
            Ok(build_agent_memory_value(
                ctx.store,
                code.as_deref(),
                query.as_deref(),
                limit,
            ))
        }
        other => Err(format!("未知或未授权工具：{other}")),
    }
}

// 保留：确保结果统一经过长度上限与截断提示。
pub(super) fn finalize_result(value: Value) -> Value {
    limit::bounded_json(value)
}
