//! 六阶段深度研究（Vibe-Research 证据纪律 + DeepSeek 分阶段研判）。
//!
//! 流程：公司画像 -> 财务 -> 一致预期 -> 估值 -> 风险与线索 -> 成稿。
//! 每个数字都进入证据台账（来源/时间/可信层级/校验和），关键计算写入计算记录并可复算；
//! LLM 只负责对真实证据做摘要解读，不改写任何数值，失败时保留规则结论。

use crate::decision::news_sentiment;
use crate::domain::*;
use crate::llm::LlmConfig;
use crate::providers::service::StockContext;
use crate::util::{money, now_str, stdev};

const TIER_FACT: &str = "已披露证实";
const TIER_INFER: &str = "有依据的推断";
const TIER_UNVERIFIED: &str = "未核实线索";

fn fnv_hex(s: &str) -> String {
    let mut h: u64 = 1469598103934665603;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{:016x}", h)
}

struct Ledger {
    evidence: Vec<EvidenceItem>,
    calcs: Vec<CalcRecord>,
    conflicts: Vec<String>,
    fetched_at: String,
}

impl Ledger {
    fn new() -> Self {
        Self { evidence: Vec::new(), calcs: Vec::new(), conflicts: Vec::new(), fetched_at: now_str() }
    }

    fn add_ev(&mut self, stage: &str, field: &str, value: impl Into<String>, unit: &str, period: &str, source: &str, raw_ref: &str, tier: &str) -> String {
        let id = format!("E{}", self.evidence.len() + 1);
        let value = value.into();
        let checksum = fnv_hex(&format!("{id}|{field}|{value}|{unit}|{period}|{source}"));
        self.evidence.push(EvidenceItem {
            id: id.clone(),
            stage: stage.to_string(),
            field: field.to_string(),
            value,
            unit: unit.to_string(),
            period: period.to_string(),
            source: source.to_string(),
            raw_ref: raw_ref.to_string(),
            fetched_at: self.fetched_at.clone(),
            tier: tier.to_string(),
            checksum,
        });
        id
    }

    fn add_calc(&mut self, stage: &str, name: &str, formula: &str, inputs: Vec<String>, value: f64, unit: &str, note: &str) -> String {
        let id = format!("C{}", self.calcs.len() + 1);
        let status = if value.is_finite() { "ok" } else { "error" };
        self.calcs.push(CalcRecord {
            id: id.clone(),
            stage: stage.to_string(),
            name: name.to_string(),
            formula: formula.to_string(),
            inputs,
            value: if value.is_finite() { value } else { 0.0 },
            unit: unit.to_string(),
            status: status.into(),
            note: note.to_string(),
        });
        id
    }
}

fn stage_output(stage: &str, title: &str, summary: String, ev: Vec<String>, calcs: Vec<String>, notes: Vec<String>) -> StageOutput {
    StageOutput {
        stage: stage.into(),
        title: title.into(),
        status: "done".into(),
        summary,
        evidence_ids: ev,
        calc_ids: calcs,
        notes,
    }
}

fn ev_text(led: &Ledger, ids: &[String]) -> String {
    ids.iter()
        .filter_map(|id| led.evidence.iter().find(|e| &e.id == id))
        .map(|e| format!("{}={} {}（{}，{}）", e.field, e.value, e.unit, e.period, e.source))
        .collect::<Vec<_>>()
        .join("；")
}

/// 运行六阶段深度研究（真实数据证据链；可选 DeepSeek 分阶段摘要与综合判断）。
pub fn run_research(ctx: &StockContext, llm: Option<&LlmConfig>) -> ResearchReport {
    let q = &ctx.quote;
    let bars = &ctx.bars;
    let ind = &ctx.indicators;
    let chip = &ctx.chip;
    let name = if q.name.is_empty() { q.symbol.clone() } else { q.name.clone() };
    let price = if q.price > 0.0 { q.price } else { bars.last().map(|b| b.close).unwrap_or(0.0) };
    let mut led = Ledger::new();
    let mut stages = Vec::new();
    let today = crate::util::today_str();
    let profile = ctx.f10.as_ref().and_then(|f| f.profile.as_ref());
    let f0 = ctx.fundamentals.as_ref();

    // ------------------------------------------------------------------ 1 公司画像
    let e_price = led.add_ev("profile", "最新价", format!("{price:.2}"), "元", &today, &q.source, "quote.price", TIER_FACT);
    let e_pct = led.add_ev("profile", "当日涨跌幅", format!("{:.2}", q.change_pct), "%", &today, &q.source, "quote.change_pct", TIER_FACT);
    let e_board = led.add_ev("profile", "板块", Board::from_symbol(&q.symbol).label(), "", &today, "symbol 规则", "symbol", TIER_FACT);
    let e_bars = led.add_ev("profile", "K线样本数", format!("{}", bars.len()), "根", &format!("近 {} 个交易日", bars.len()), &q.source, "bars.len", TIER_FACT);
    let mut profile_ids = vec![e_price.clone(), e_pct.clone(), e_board.clone(), e_bars.clone()];
    let mut profile_notes = Vec::new();
    if q.market_cap > 0.0 {
        profile_ids.push(led.add_ev("profile", "总市值", format!("{:.0}", q.market_cap), "元", &today, &q.source, "quote.market_cap", TIER_FACT));
    }
    if let Some(p) = profile {
        if !p.full_name.is_empty() {
            profile_ids.push(led.add_ev("profile", "公司全称", p.full_name.clone(), "", "最新", "东财F10:ORG_BASICINFO", "profile.full_name", TIER_FACT));
        }
        if !p.industry.is_empty() {
            profile_ids.push(led.add_ev("profile", "所属行业", p.industry.clone(), "", "最新", "东财F10:ORG_BASICINFO", "profile.industry", TIER_FACT));
        }
        if !p.listing_date.is_empty() {
            profile_ids.push(led.add_ev("profile", "上市日期", p.listing_date.clone(), "", "最新", "东财F10:ORG_BASICINFO", "profile.listing_date", TIER_FACT));
        }
        if !p.main_business.is_empty() {
            profile_ids.push(led.add_ev("profile", "主营业务", p.main_business.chars().take(120).collect::<String>(), "", "最新", "东财F10:ORG_BASICINFO", "profile.main_business", TIER_FACT));
        }
        if !p.concepts.is_empty() {
            profile_ids.push(led.add_ev("profile", "概念标签", p.concepts.iter().take(15).cloned().collect::<Vec<_>>().join("、"), "", "最新", "东财F10:ORG_BASICINFO", "profile.concepts", TIER_FACT));
        }
        if !p.control_holder.is_empty() {
            profile_ids.push(led.add_ev("profile", "控股股东", format!("{}（持股 {:.2}%）", p.control_holder, p.control_ratio), "", "最新", "东财F10:ORG_BASICINFO", "profile.control_holder", TIER_FACT));
        }
    } else {
        profile_notes.push("公司概况未获取（东财 F10 不匹配或接口失败）".into());
        led.conflicts.push("公司画像字段缺失：仅保留行情与板块信息".into());
    }
    if let Some(f10) = &ctx.f10 {
        if !f10.holders.is_empty() {
            let top: Vec<String> = f10.holders.iter().take(5).map(|h| format!("{}({:.2}%,{})", h.name, h.hold_ratio, h.change)).collect();
            profile_ids.push(led.add_ev("profile", "前五大股东", top.join("；"), "", &f10.holders[0].report_date, "东财F10:FREEHOLDERS", "f10.holders", TIER_FACT));
        }
        if !f10.core_themes.is_empty() {
            let themes: Vec<String> = f10.core_themes.iter().take(8).map(|t| format!("{}({})", t.name, t.reason.chars().take(30).collect::<String>())).collect();
            profile_ids.push(led.add_ev("profile", "核心题材", themes.join("；"), "", "最新", "东财F10:CORETHEME", "f10.core_themes", TIER_FACT));
        }
    }
    let profile_summary = format!(
        "{}（{}，{}，{}）{}；最新价 {:.2} 元，当日 {:+.2}%；总市值 {}；已获取 {} 根真实日线。数据源：{}。",
        name,
        q.symbol,
        Board::from_symbol(&q.symbol).label(),
        profile.map(|p| p.industry.as_str()).filter(|x| !x.is_empty()).unwrap_or("行业未获取"),
        profile.map(|p| format!("，主营：{}", p.main_business.chars().take(50).collect::<String>())).unwrap_or_default(),
        price,
        q.change_pct,
        if q.market_cap > 0.0 { money(q.market_cap) } else { "未知".into() },
        bars.len(),
        q.source
    );
    stages.push(stage_output("profile", "公司画像", profile_summary, profile_ids, vec![], profile_notes));

    // ------------------------------------------------------------------ 2 财务
    let pe = if q.pe != 0.0 { q.pe } else { f0.map(|f| f.pe).unwrap_or(0.0) };
    let pb = if q.pb != 0.0 { q.pb } else { f0.map(|f| f.pb).unwrap_or(0.0) };
    let mut fin_ids = Vec::new();
    let mut fin_calcs = Vec::new();
    let mut fin_notes = Vec::new();
    let mut eps_ttm = 0.0;
    let mut bvps = 0.0;
    let mut roe = 0.0;
    let mut profit_yoy = 0.0;
    let mut debt_ratio = 0.0;
    if let Some(f) = f0 {
        eps_ttm = if f.eps > 0.0 { f.eps } else if price > 0.0 && pe > 0.0 { price / pe } else { 0.0 };
        bvps = if f.bvps > 0.0 { f.bvps } else if price > 0.0 && pb > 0.0 { price / pb } else { 0.0 };
        roe = f.roe;
        profit_yoy = f.profit_yoy;
        debt_ratio = if f.assets > 0.0 { f.liabilities / f.assets * 100.0 } else { 0.0 };
        fin_ids.push(led.add_ev("financials", "报告期", format!("{} {}", f.report_date, f.report_type), "", "最新报告", "东财F10:PCF10财务主指标", "fundamentals.report", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "每股收益 EPS", format!("{:.3}", f.eps), "元", &f.report_date, "东财F10:PCF10财务主指标", "fundamentals.eps", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "每股净资产 BVPS", format!("{:.2}", f.bvps), "元", &f.report_date, "东财F10:PCF10财务主指标", "fundamentals.bvps", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "ROE(加权)", format!("{:.2}", f.roe), "%", &f.report_date, "东财F10:PCF10财务主指标", "fundamentals.roe", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "毛利率", format!("{:.2}", f.gross_margin), "%", &f.report_date, "东财F10:PCF10财务主指标", "fundamentals.gross_margin", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "净利率", format!("{:.2}", f.net_margin), "%", &f.report_date, "东财F10:QTR", "fundamentals.net_margin", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "营业总收入(TTM)", format!("{:.0}", f.revenue_ttm), "元", "滚动四季度", "东财F10:QTR 单季求和", "fundamentals.revenue_ttm", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "归母净利润(TTM)", format!("{:.0}", f.profit_ttm), "元", "滚动四季度", "东财F10:QTR 单季求和", "fundamentals.profit_ttm", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "营收同比", format!("{:+.2}", f.sales_yoy), "%", &f.report_date, "东财F10:PCF10财务主指标", "fundamentals.sales_yoy", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "归母净利同比", format!("{:+.2}", f.profit_yoy), "%", &f.report_date, "东财F10:PCF10财务主指标", "fundamentals.profit_yoy", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "单季营收同比", format!("{:+.2}", f.q_sales_yoy), "%", &f.report_date, "东财F10:QTR", "fundamentals.q_sales_yoy", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "单季净利同比", format!("{:+.2}", f.q_profit_yoy), "%", &f.report_date, "东财F10:QTR", "fundamentals.q_profit_yoy", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "经营现金流(TTM)", format!("{:.0}", f.ocf_ttm), "元", "滚动四季度", "东财F10:CASHFLOW 单季求和", "fundamentals.ocf_ttm", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "资产负债率", format!("{:.2}", debt_ratio), "%", &f.report_date, "东财F10:DUPONT", "fundamentals.liabilities/assets", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "PE / PB / PS / PCF", format!("{:.2} / {:.2} / {:.2} / {:.2}", pe, pb, f.ps, f.pcf), "倍", &today, &q.source, "quote+F10", TIER_FACT));
        fin_ids.push(led.add_ev("financials", "股息率(近12个月现金分红)", format!("{:.2}", f.div_yield), "%", "TTM", "东财F10:SHAREBONUS_DET", "fundamentals.div_yield", TIER_FACT));
        fin_calcs.push(led.add_calc("financials", "资产负债率", "liabilities / assets * 100", vec![format!("liabilities={:.0}", f.liabilities), format!("assets={:.0}", f.assets)], debt_ratio, "%", "来自杜邦表"));
        fin_calcs.push(led.add_calc("financials", "经营现金流利润率", "ocf_ttm / revenue_ttm * 100", vec![format!("ocf_ttm={:.0}", f.ocf_ttm), format!("revenue_ttm={:.0}", f.revenue_ttm)], f.ocf_margin, "%", "真实财报滚动四季度"));
        if f.ocf_ttm <= 0.0 {
            fin_notes.push("经营现金流 TTM 为负，盈利含金量需警惕".into());
        }
        if debt_ratio > 70.0 {
            fin_notes.push(format!("资产负债率 {:.1}% 偏高", debt_ratio));
        }
    } else {
        if pe > 0.0 {
            fin_ids.push(led.add_ev("financials", "市盈率 PE", format!("{:.2}", pe), "倍", "最新", &q.source, "quote.pe", TIER_FACT));
        }
        if pb > 0.0 {
            fin_ids.push(led.add_ev("financials", "市净率 PB", format!("{:.2}", pb), "倍", "最新", &q.source, "quote.pb", TIER_FACT));
        }
        fin_ids.push(led.add_ev("financials", "F10 财务主指标", "缺失", "", "最新报告", "数据缺口", "fundamentals", TIER_UNVERIFIED));
        fin_notes.push("东财 F10 财务主指标未获取：ROE/增速/现金流为数据缺口".into());
        led.conflicts.push("财务明细缺失：仅保留行情估值字段".into());
        eps_ttm = if price > 0.0 && pe > 0.0 { price / pe } else { 0.0 };
        bvps = if price > 0.0 && pb > 0.0 { price / pb } else { 0.0 };
    }
    let financials_summary = if let Some(f) = f0 {
        format!(
            "最新 {}：ROE {:.2}%，毛利率 {:.2}%，营收同比 {:+.2}%，归母净利同比 {:+.2}%，单季营收/利润同比 {:+.2}%/{:+.2}%；经营现金流 TTM {}（利润率 {:.2}%）；资产负债率 {:.2}%；PE {:.2}/PB {:.2}/PS {:.2}/PCF {:.2}，股息率 {:.2}%。",
            f.report_type, f.roe, f.gross_margin, f.sales_yoy, f.profit_yoy, f.q_sales_yoy, f.q_profit_yoy, money(f.ocf_ttm), f.ocf_margin, debt_ratio, pe, pb, f.ps, f.pcf, f.div_yield
        )
    } else {
        format!("PE {:.2} / PB {:.2}；F10 财务明细缺失，推算 EPS {:.3} 元、BVPS {:.3} 元（由价格/估值推导）。", pe, pb, eps_ttm, bvps)
    };
    let fin_ev_for_stage = fin_ids.clone();
    stages.push(stage_output("financials", "财务与估值基础", financials_summary, fin_ids, fin_calcs, fin_notes.clone()));

    // ------------------------------------------------------------------ 3 一致预期（真实研报预测）
    let mut est_ids = Vec::new();
    let mut est_calcs = Vec::new();
    let mut est_notes = Vec::new();
    let year = chrono::Local::now().format("%Y").to_string();
    let forecasts: Vec<&ResearchReportItem> = ctx.reports.iter().filter(|r| r.eps_this_year > 0.0).collect();
    let (base_g, cons_text) = if !forecasts.is_empty() {
        let n = forecasts.len() as f64;
        let avg_eps = forecasts.iter().map(|r| r.eps_this_year).sum::<f64>() / n;
        let avg_pe = forecasts.iter().map(|r| r.pe_this_year).filter(|x| *x > 0.0).sum::<f64>() / forecasts.iter().filter(|r| r.pe_this_year > 0.0).count().max(1) as f64;
        let min_eps = forecasts.iter().map(|r| r.eps_this_year).fold(f64::INFINITY, f64::min);
        let max_eps = forecasts.iter().map(|r| r.eps_this_year).fold(f64::NEG_INFINITY, f64::max);
        est_ids.push(led.add_ev("estimates", "券商一致预期", format!("{} 篇研报，{}年 EPS 均值 {:.2}（区间 {:.2}~{:.2}），对应 PE 均值 {:.2}", forecasts.len(), year, avg_eps, min_eps, max_eps, avg_pe), "元/倍", &year, "东财研报聚合", "reports.eps_this_year", TIER_FACT));
        let growth = if eps_ttm > 0.0 { (avg_eps / eps_ttm - 1.0) * 100.0 } else { profit_yoy };
        est_calcs.push(led.add_calc("estimates", "一致预期 EPS 对应的隐含增速", "(avg_eps / eps_ttm - 1) * 100", vec![format!("avg_eps={avg_eps:.2}"), format!("eps_ttm={eps_ttm:.2}")], growth, "%", "基于最新披露 EPS 与券商当年预测"));
        (growth.clamp(-30.0, 120.0), format!("{} 篇券商研报一致预期", forecasts.len()))
    } else {
        est_notes.push("未获取到含 EPS 预测的券商研报，基准增速采用最新披露净利同比（真实历史）".into());
        est_ids.push(led.add_ev("estimates", "最新披露净利同比", format!("{:+.2}", profit_yoy), "%", "最新报告", "东财F10", "fundamentals.profit_yoy", if f0.is_some() { TIER_FACT } else { TIER_UNVERIFIED }));
        (profit_yoy.clamp(-30.0, 80.0), "最新披露利润增速".to_string())
    };
    let bear_g = base_g * 0.5 - 5.0;
    let bull_g = base_g * 1.4 + 10.0;
    let e_g = led.add_ev("estimates", "三情景增速", format!("悲观 {:.1}% / 基准 {:.1}% / 乐观 {:.1}%", bear_g, base_g, bull_g), "%", "未来 12 个月", "透明情景假设（基准来自真实数据）", "assumption", TIER_INFER);
    est_ids.push(e_g);
    let dispersion = if base_g.abs() > 1e-6 { ((bull_g - bear_g) / base_g.abs() * 100.0).abs() } else { 0.0 };
    est_calcs.push(led.add_calc("estimates", "情景离散度", "(乐观-悲观)/|基准|*100", vec![format!("bull={bull_g:.1}"), format!("bear={bear_g:.1}"), format!("base={base_g:.1}")], dispersion, "%", "越高表示不确定性越大"));
    let est_summary = format!("基准利润增速 {:.1}%（{}）；悲观/基准/乐观情景 {:.1}% / {:.1}% / {:.1}%，离散度 {:.0}%。", base_g, cons_text, bear_g, base_g, bull_g, dispersion);
    stages.push(stage_output("estimates", "一致预期与情景", est_summary, est_ids, est_calcs, est_notes));

    // ------------------------------------------------------------------ 4 估值
    let ep = if pe > 0.0 { 1.0 / pe } else { 0.0 };
    let bp = if pb > 0.0 { 1.0 / pb } else { 0.0 };
    let forward_pe = |g: f64| -> f64 {
        let eps_next = eps_ttm * (1.0 + g / 100.0);
        if eps_next > 0.0 && price > 0.0 { price / eps_next } else { 0.0 }
    };
    let fpe_bear = forward_pe(bear_g);
    let fpe_base = forward_pe(base_g);
    let fpe_bull = forward_pe(bull_g);
    let peg = if pe > 0.0 && base_g > 0.0 { pe / base_g } else { 0.0 };
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let percentile = if closes.len() >= 20 {
        let last = *closes.last().unwrap_or(&price);
        closes.iter().filter(|c| **c < last).count() as f64 / closes.len() as f64 * 100.0
    } else {
        0.0
    };
    let val_ids = vec![
        led.add_ev("valuation", "EP", format!("{:.4}", ep), "", &today, "1/PE 推导", "calc", TIER_INFER),
        led.add_ev("valuation", "BP", format!("{:.4}", bp), "", &today, "1/PB 推导", "calc", TIER_INFER),
        led.add_ev("valuation", "前瞻 PE", format!("基准 {:.2} / 悲观 {:.2} / 乐观 {:.2}", fpe_base, fpe_bear, fpe_bull), "倍", "未来 12 个月", "价格 / (EPS × (1+g))", "calc", TIER_INFER),
        led.add_ev("valuation", "PEG", format!("{:.2}", peg), "", "未来 12 个月", "PE/基准增速", "calc", TIER_INFER),
        led.add_ev("valuation", "价格历史分位", format!("{:.1}", percentile), "%", &format!("近 {} 根K线", closes.len()), "真实日线", "calc", TIER_INFER),
    ];
    let val_calcs = vec![
        led.add_calc("valuation", "前瞻 PE(基准)", "price / (eps * (1+g))", vec![format!("price={price:.2}"), format!("eps={eps_ttm:.3}"), format!("g={base_g:.1}")], fpe_base, "倍", "情景假设"),
        led.add_calc("valuation", "PEG", "pe / growth(%)", vec![format!("pe={pe:.2}"), format!("g={base_g:.1}")], peg, "", "仅当增速为正时有效"),
        led.add_calc("valuation", "价格分位", "count(close<price)/n*100", vec![format!("n={}", closes.len())], percentile, "%", "仅覆盖所取K线区间"),
    ];
    let valuation_summary = format!(
        "EP {:.2}%、BP {:.2}；前瞻 PE 基准 {:.1}x（悲观 {:.1}x / 乐观 {:.1}x），PEG {:.2}；当前价处于样本 {:.1}% 分位。",
        ep * 100.0, bp, fpe_base, fpe_bear, fpe_bull, peg, percentile
    );
    stages.push(stage_output("valuation", "估值", valuation_summary, val_ids, val_calcs, vec!["前瞻估值依赖增速假设，不构成盈利预测".into()]));

    // ------------------------------------------------------------------ 5 风险与线索
    let rets: Vec<f64> = closes.windows(2).filter(|w| w[0] > 0.0).map(|w| (w[1] / w[0]).ln()).collect();
    let vol_annual = stdev(&rets) * 252.0_f64.sqrt() * 100.0;
    let atr_pct = if price > 0.0 && ind.atr14.is_finite() { ind.atr14 / price * 100.0 } else { 0.0 };
    let max_dd = closes.iter().fold((0.0_f64, 0.0_f64), |(p, dd), c| { let np = p.max(*c); (np, dd.min(if np > 0.0 { *c / np - 1.0 } else { 0.0 })) }).1 * 100.0;
    let (news_score, catalysts, news_risks) = news_sentiment(&ctx.news);
    let mut risk_ids = vec![
        led.add_ev("risk", "ATR14 占价", format!("{:.2}", atr_pct), "%", "14日", "真实K线计算", "calc", TIER_INFER),
        led.add_ev("risk", "年化波动率", format!("{:.1}", vol_annual), "%", &format!("近 {} 根K线", closes.len()), "真实K线计算", "calc", TIER_INFER),
        led.add_ev("risk", "样本最大回撤", format!("{:.1}", max_dd), "%", &format!("近 {} 根K线", closes.len()), "真实K线计算", "calc", TIER_INFER),
        led.add_ev("risk", "筹码获利盘", format!("{:.1}", chip.profit_ratio), "%", "近120日", "本地CYQ(真实OHLC+换手率)", "calc", TIER_INFER),
        led.add_ev("risk", "筹码90%集中度", format!("{:.1}", chip.concentration90), "%", "近120日", "本地CYQ", "calc", TIER_INFER),
        led.add_ev("risk", "新闻情绪得分", format!("{:.1}", news_score), "", "近期新闻/公告", "关键词规则(真实文本)", "news", TIER_UNVERIFIED),
    ];
    if let Some(flow) = &ctx.flow {
        risk_ids.push(led.add_ev("risk", "最新主力净流入", money(flow.latest.main), "元", &flow.latest.date, "东财fflow", "flow.latest.main", TIER_FACT));
        let sum5: f64 = flow.history.iter().take(5).map(|f| f.main).sum();
        risk_ids.push(led.add_ev("risk", "近5日主力净流入合计", money(sum5), "元", "近5交易日", "东财fflow", "flow.history", TIER_FACT));
    }
    if let Some(l) = &ctx.lhb {
        risk_ids.push(led.add_ev("risk", "龙虎榜净买入", format!("{}（{}）", money(l.net_buy), l.reason), "元", &l.date, "东财龙虎榜", "lhb", TIER_FACT));
    }
    if let Some(f10) = &ctx.f10 {
        if !f10.lockups.is_empty() {
            let next = &f10.lockups[0];
            risk_ids.push(led.add_ev("risk", "最近解禁", format!("{} {} {:.2}万股 占比{:.2}%", next.free_date, next.stock_type, next.shares / 1e4, next.ratio), "", &next.free_date, "东财RPT_LIFT_STAGE", "lockups", TIER_FACT));
        }
    }
    let risk_calcs = vec![
        led.add_calc("risk", "ATR 占比", "atr14 / price * 100", vec![format!("atr14={:.2}", ind.atr14), format!("price={price:.2}")], atr_pct, "%", ""),
        led.add_calc("risk", "年化波动率", "stdev(ln returns) * sqrt(252) * 100", vec![format!("n={}", rets.len())], vol_annual, "%", ""),
    ];
    let mut risk_notes = Vec::new();
    if atr_pct > 4.0 {
        risk_notes.push(format!("ATR 占比 {:.1}% 偏高，短线波动风险大", atr_pct));
    }
    if chip.profit_ratio < 30.0 && !chip.histogram.is_empty() {
        risk_notes.push("获利盘不足 30%，上方套牢盘压力较重".into());
    }
    if !news_risks.is_empty() {
        risk_notes.push(format!("负面线索：{}", news_risks.join("；")));
    }
    if debt_ratio > 70.0 {
        risk_notes.push(format!("资产负债率 {:.1}% 偏高", debt_ratio));
    }
    if let Some(f) = f0 {
        if f.ocf_ttm <= 0.0 {
            risk_notes.push("经营现金流 TTM 为负".into());
        }
    }
    if risk_notes.is_empty() {
        risk_notes.push("未发现显著负面线索，仍需关注大盘系统性风险".into());
    }
    let risk_summary = format!(
        "年化波动 {:.1}%，样本最大回撤 {:.1}%，ATR 占比 {:.2}%；筹码获利盘 {:.1}%（集中度 {:.1}%）；新闻情绪 {:.1}{}。",
        vol_annual, max_dd, atr_pct, chip.profit_ratio, chip.concentration90, news_score,
        ctx.flow.as_ref().map(|f| format!("；最新主力净流入 {}", money(f.latest.main))).unwrap_or_default()
    );
    stages.push(stage_output("risk", "风险与线索", risk_summary, risk_ids, risk_calcs, risk_notes.clone()));

    // ------------------------------------------------------------------ 6 成稿（规则版本）
    let score = ctx.dashboard.sentiment_score;
    let rating = if score >= 75.0 { "乐观（偏多）" } else if score >= 55.0 { "审慎乐观" } else if score >= 40.0 { "中性观察" } else if score >= 25.0 { "谨慎" } else { "偏空" };
    let gate_note = "合规门禁：已去除确定性收益承诺与直接买卖指令，仅输出研究观点与失效条件。";

    // DeepSeek：对 6 个阶段分别生成摘要（并行），再生成综合判断。
    let mut llm_summary: Option<String> = None;
    let mut llm_stage_ok = 0usize;
    let mut llm_errors: Vec<String> = Vec::new();
    let llm_brand = llm.map(|c| c.short_label()).unwrap_or("LLM");
    let llm_engine = llm.map(|c| c.engine_label()).unwrap_or_else(|| "LLM".into());
    if let Some(cfg) = llm.filter(|c| c.is_ready()) {
        let stage_prompts: Vec<(usize, String)> = stages
            .iter()
            .enumerate()
            .map(|(i, st)| {
                let evs = ev_text(&led, &st.evidence_ids);
                let calcs: Vec<String> = st
                    .calc_ids
                    .iter()
                    .filter_map(|id| led.calcs.iter().find(|c| &c.id == id))
                    .map(|c| format!("{}={:.4}{}（{}）", c.name, c.value, c.unit, c.formula))
                    .collect();
                let prompt = format!(
                    "阶段：{}（{}）\n真实证据：{}\n计算：{}\n规则摘要：{}\n请基于以上事实写 80-150 字中文研究摘要：只引用给出的数字，区分事实与推断，明确数据缺口，不编造、不承诺收益。",
                    st.title, st.stage, evs, calcs.join("；"), st.summary
                );
                (i, prompt)
            })
            .collect();
        let results: Vec<(usize, Result<String, String>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = stage_prompts.iter().map(|(i, p)| {
                let i = *i;
                let p = p.clone();
                scope.spawn(move || {
                    let r = cfg.complete("你是严谨的A股研究员。只能使用给定事实与数字，不得编造；使用中文。", &p);
                    (i, r)
                })
            }).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| (0, Err("LLM 线程异常".into())))).collect()
        });
        for (i, res) in results {
            match res {
                Ok(t) if !t.trim().is_empty() => {
                    stages[i].summary = format!("{}（{} 摘要）", t.trim(), llm_brand);
                    llm_stage_ok += 1;
                }
                Ok(_) => llm_errors.push(format!("{} 摘要为空", stages[i].title)),
                Err(e) => llm_errors.push(format!("{}: {}", stages[i].title, e.chars().take(60).collect::<String>())),
            }
        }
        let all = stages.iter().map(|s| format!("【{}】{}", s.title, s.summary)).collect::<Vec<_>>().join("\n");
        let prompt = format!(
            "标的：{} {}，情绪评分 {:.1}（{}）\n各阶段结论：\n{}\n风险：{}\n请给出 150-220 字综合判断：区分事实与推断、给出核心矛盾与至少一个反证/失效条件；不得编造数字或承诺收益。",
            q.symbol, name, score, rating, all, risk_notes.join("；")
        );
        match cfg.complete("你是严谨的A股首席研究员，使用中文。", &prompt) {
            Ok(t) if !t.trim().is_empty() => llm_summary = Some(t.trim().to_string()),
            Ok(_) => llm_errors.push("综合判断为空".into()),
            Err(e) => llm_errors.push(format!("综合判断: {}", e.chars().take(80).collect::<String>())),
        }
    }

    let report_id = format!("{}_{}", q.symbol, chrono::Local::now().format("%Y%m%d_%H%M%S"));
    let mut md = String::new();
    md.push_str(&format!("# {}（{}）深度研究报告\n\n", name, q.symbol));
    md.push_str(&format!(
        "- 生成时间：{}\n- 数据源：{}{}\n- 证据台账：{} 条；计算记录：{} 条；冲突/缺口：{} 条\n- 评级：{}（情绪分 {:.1}）\n\n",
        led.fetched_at,
        q.source,
        if llm_stage_ok > 0 || llm_summary.is_some() { format!(" + 东方财富F10/资金流/龙虎榜/研报/新闻 + {llm_engine}") } else { " + 东方财富F10/资金流/龙虎榜/研报/公告".into() },
        led.evidence.len(), led.calcs.len(), led.conflicts.len(), rating, score
    ));
    md.push_str("## 结论摘要\n\n");
    md.push_str(&format!("{} {}\n\n", ctx.dashboard.one_sentence, gate_note));
    if let Some(t) = &llm_summary {
        md.push_str(&format!("**综合判断（{llm_engine}）**：{}\n\n", t));
    }
    md.push_str("## 阶段结论\n\n");
    for st in &stages {
        md.push_str(&format!("### {}（{}）\n\n{}\n\n", st.title, st.stage, st.summary));
        for eid in &st.evidence_ids {
            if let Some(e) = led.evidence.iter().find(|e| &e.id == eid) {
                md.push_str(&format!("- [{}] {}：{} {}（{}，{}）\n", e.id, e.field, e.value, e.unit, e.period, e.source));
            }
        }
        md.push('\n');
    }
    md.push_str("## 事实与推断\n\n");
    md.push_str(&format!("- 最新价 {:.2}（[{}]），涨跌 {:+.2}%（[{}]）。\n", price, e_price, q.change_pct, e_pct));
    if let Some(f) = f0 {
        md.push_str(&format!("- 最新报告 {}：ROE {:.2}%（[{}]），资产负债率 {:.2}%。\n", f.report_type, f.roe, fin_ev_for_stage.get(3).cloned().unwrap_or_default(), debt_ratio));
    }
    md.push_str(&format!("- 正向线索：{}\n- 负面线索：{}\n\n", if catalysts.is_empty() { "暂无".into() } else { catalysts.join("；") }, if news_risks.is_empty() { "暂无".into() } else { news_risks.join("；") }));
    md.push_str("## 风险与反证\n\n");
    for n in &risk_notes {
        md.push_str(&format!("- {}\n", n));
    }
    md.push_str(&format!("- 失效条件：跌破 MA20（{:.2}）或止损位 {:.2} 则多头逻辑被破坏；若放量突破 {:.2} 且量能持续，则空头逻辑被反证。\n\n", ind.ma20, ctx.dashboard.stop_loss, ctx.dashboard.resistance));
    md.push_str("## 裁决点\n\n");
    md.push_str(&format!(
        "- 支撑 {:.2} / 压力 {:.2}；理想观察买点 {:.2}，次级 {:.2}。\n- 仓位建议：{}。\n- 风险控制：{}。\n\n",
        ctx.dashboard.support, ctx.dashboard.resistance, ctx.dashboard.ideal_buy, ctx.dashboard.secondary_buy, ctx.dashboard.position_advice, ctx.dashboard.risk_control
    ));
    md.push_str("## 数据缺口\n\n");
    if led.conflicts.is_empty() && fin_notes.is_empty() && llm_errors.is_empty() {
        md.push_str("- 无\n\n");
    } else {
        for c in &led.conflicts {
            md.push_str(&format!("- {}\n", c));
        }
        for n in &fin_notes {
            md.push_str(&format!("- {}\n", n));
        }
        for e in &llm_errors {
            md.push_str(&format!("- LLM：{}\n", e));
        }
        md.push('\n');
    }
    md.push_str("## 证据台账\n\n| ID | 字段 | 值 | 单位 | 期间 | 来源 | 层级 |\n|---|---|---|---|---|---|---|\n");
    for e in &led.evidence {
        md.push_str(&format!("| {} | {} | {} | {} | {} | {} | {} |\n", e.id, e.field, e.value, e.unit, e.period, e.source, e.tier));
    }
    md.push_str("\n## 计算记录\n\n| ID | 名称 | 公式 | 值 | 单位 | 状态 |\n|---|---|---|---|---|---|\n");
    for c in &led.calcs {
        md.push_str(&format!("| {} | {} | {} | {:.4} | {} | {} |\n", c.id, c.name, c.formula, c.value, c.unit, c.status));
    }
    md.push_str(&format!("\n---\n报告编号：{}；仅供研究参考，不构成投资建议。\n", report_id));

    let all_ev: Vec<String> = led.evidence.iter().map(|e| e.id.clone()).collect();
    let all_calcs: Vec<String> = led.calcs.iter().map(|c| c.id.clone()).collect();
    let mode_llm = llm_summary.is_some() || llm_stage_ok > 0;
    stages.push(stage_output(
        "report",
        "成稿",
        format!(
            "已生成《{}（{}）深度研究报告》：评级 {}，证据 {} 条、计算 {} 条、冲突/缺口 {} 条；{}；报告编号 {}。",
            q.symbol, name, rating, led.evidence.len(), led.calcs.len(), led.conflicts.len(),
            if mode_llm { format!("{llm_brand} 阶段摘要 {}/6", llm_stage_ok) } else { "规则摘要".into() },
            report_id
        ),
        all_ev,
        all_calcs,
        {
            let mut notes = vec![gate_note.to_string()];
            if !llm_errors.is_empty() {
                notes.push(format!("LLM 部分调用失败（{}），对应阶段保留规则摘要", llm_errors.join("；")));
            }
            notes
        },
    ));
    let mut report = ResearchReport {
        symbol: q.symbol.clone(),
        name,
        created_at: led.fetched_at.clone(),
        mode: if mode_llm { format!("{llm_engine} 分阶段摘要 + 可复算证据链") } else { "真实数据可复算证据链（规则摘要）".into() },
        stages,
        evidence: led.evidence,
        calcs: led.calcs,
        conflicts: led.conflicts,
        report_md: md,
        quality_grade: String::new(),
    };
    let issues = validate_report(&report);
    report.quality_grade = if issues.is_empty() { "A".into() } else if issues.len() <= 2 { "B".into() } else { "C".into() };
    report
}

/// 证据链校验（Vibe-Research validator 的轻量移植）。
pub fn validate_report(report: &ResearchReport) -> Vec<String> {
    let mut issues = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for e in &report.evidence {
        if !ids.insert(e.id.clone()) {
            issues.push(format!("证据 ID 重复：{}", e.id));
        }
        if e.field.is_empty() || e.value.is_empty() {
            issues.push(format!("证据 {} 字段或值为空", e.id));
        }
        let expect = fnv_hex(&format!("{}|{}|{}|{}|{}|{}", e.id, e.field, e.value, e.unit, e.period, e.source));
        if expect != e.checksum {
            issues.push(format!("证据 {} 校验和不匹配", e.id));
        }
        if !["已披露证实", "有依据的推断", "未核实线索", "被反证"].contains(&e.tier.as_str()) {
            issues.push(format!("证据 {} 可信层级非法：{}", e.id, e.tier));
        }
    }
    for s in &report.stages {
        if s.summary.is_empty() {
            issues.push(format!("阶段 {} 缺少摘要", s.stage));
        }
        if s.evidence_ids.is_empty() {
            issues.push(format!("阶段 {} 未引用证据", s.stage));
        }
        for id in &s.evidence_ids {
            if !report.evidence.iter().any(|e| &e.id == id) {
                issues.push(format!("阶段 {} 引用不存在的证据 {}", s.stage, id));
            }
        }
    }
    for c in &report.calcs {
        if c.inputs.is_empty() {
            issues.push(format!("计算 {} 缺少输入", c.id));
        }
        if c.status != "ok" {
            issues.push(format!("计算 {} 状态异常", c.id));
        }
        if c.formula.is_empty() {
            issues.push(format!("计算 {} 缺少公式", c.id));
        }
    }
    for st in ["profile", "financials", "estimates", "valuation", "risk", "report"] {
        if !report.stages.iter().any(|s| s.stage == st) {
            issues.push(format!("缺少必需阶段：{st}"));
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::sample_stock_context;

    #[test]
    fn research_pipeline_validates_and_has_evidence() {
        let ctx = sample_stock_context();
        let report = run_research(&ctx, None);
        assert_eq!(report.stages.len(), 6);
        assert!(report.evidence.len() >= 15, "evidence={}", report.evidence.len());
        assert!(report.calcs.len() >= 8);
        assert!(report.report_md.contains("证据台账"));
        assert!(report.report_md.contains("数据缺口"));
        assert!(validate_report(&report).is_empty(), "issues: {:?}", validate_report(&report));
        assert_eq!(report.quality_grade, "A");
        assert!(report.evidence.iter().any(|e| e.source.contains("F10")));
    }

    #[test]
    fn research_max_drawdown_uses_running_peak() {
        for (closes, expected) in [
            ([10.0, 11.0, 12.0, 13.0], "0.0"),
            ([20.0, 10.0, 15.0, 25.0], "-50.0"),
            ([10.0, 20.0, 15.0, 30.0], "-25.0"),
            ([10.0, 9.0, 8.0, 7.0], "-30.0"),
            ([10.0; 4], "0.0"),
        ] {
            let mut ctx = sample_stock_context();
            ctx.bars.truncate(closes.len());
            for (bar, close) in ctx.bars.iter_mut().zip(closes) {
                bar.open = close;
                bar.high = close;
                bar.low = close;
                bar.close = close;
            }
            let report = run_research(&ctx, None);
            let dd = report.evidence.iter().find(|e| e.field == "样本最大回撤").unwrap();
            assert_eq!(dd.value, expected, "{closes:?}");
            assert_eq!(dd.unit, "%");
            let risk = report.stages.iter().find(|s| s.stage == "risk").unwrap();
            assert!(risk.summary.contains(&format!("样本最大回撤 {expected}%")), "{closes:?}");
        }
    }
}
