//! 多智能体投研引擎（TradingAgents-astock / TradingAgents-CN 有机结合 + DeepSeek V4 Flash）。
//!
//! 流程：7 位 A 股分析师（真实数据 + DeepSeek 并行分析，失败回退规则引擎）
//! -> 质量门禁（A~F）-> 多空辩论 -> 研究经理 -> 交易员提案 -> 三方风控辩论 -> 组合经理裁决。
//! 决策绩效：记录评级，5 个交易日后按真实价格结算方向准确率与相对沪深300超额收益。

use crate::decision::news_sentiment;
use crate::domain::*;
use crate::llm::{LlmConfig, LlmMode};
use crate::providers::service::StockContext;
use crate::util::{money, now_str, pct, round2};
use serde::Deserialize;

fn fin(x: f64) -> f64 {
    if x.is_finite() { x } else { 0.0 }
}

fn grade_report(points: &[String], missing: u32) -> (String, u32) {
    if points.is_empty() || points.iter().any(|p| p.contains("调用失败") || p.contains("获取失败")) {
        return ("F".into(), missing);
    }
    let g = if missing == 0 && points.len() >= 4 {
        "A"
    } else if missing <= 1 && points.len() >= 3 {
        "B"
    } else if missing <= 2 {
        "C"
    } else {
        "D"
    };
    (g.to_string(), missing)
}

fn make_report(role: &str, title: &str, stance: Stance, summary: String, points: Vec<String>, evidence: Vec<String>, missing: u32) -> AnalystReport {
    let (quality, missing_data) = grade_report(&points, missing);
    AnalystReport {
        role: role.into(),
        title: title.into(),
        stance,
        summary,
        points,
        evidence,
        quality,
        missing_data,
    }
}

fn parse_stance(s: &str) -> Stance {
    match s.trim().to_lowercase().as_str() {
        "bullish" | "看多" | "偏多" | "buy" => Stance::Bullish,
        "bearish" | "看空" | "偏空" | "sell" => Stance::Bearish,
        _ => Stance::Neutral,
    }
}

fn rating_cn_to_en(cn: &str) -> &'static str {
    if cn.contains("买入") || cn.contains("强烈") {
        "Buy"
    } else if cn.contains("增持") || cn.contains("超配") {
        "Overweight"
    } else if cn.contains("减持") || cn.contains("低配") {
        "Underweight"
    } else if cn.contains("卖出") {
        "Sell"
    } else {
        "Hold"
    }
}

/// 将真实数据压缩成给 LLM 的结构化事实摘要（只包含真实抓取字段）。
pub fn data_brief(ctx: &StockContext) -> String {
    let q = &ctx.quote;
    let ind = &ctx.indicators;
    let dash = &ctx.dashboard;
    let mut s = String::new();
    s.push_str(&format!(
        "【行情】{} {} 最新 {:.2} 涨跌 {:+.2}% 开 {:.2} 高 {:.2} 低 {:.2} 昨收 {:.2} 成交量 {:.0}股 成交额 {} 换手 {:.2}% 量比 {:.2} 振幅 {:.2}% PE {:.2} PB {:.2} 总市值 {} 流通市值 {} 行业 {} 涨停 {:.2} 跌停 {:.2} 均价 {:.2} 数据源 {} 更新时间 {}\n",
        q.symbol, q.name, q.price, q.change_pct, q.open, q.high, q.low, q.prev_close, q.volume, money(q.amount), q.turnover, q.volume_ratio, q.amplitude, q.pe, q.pb, money(q.market_cap), money(q.float_cap), if q.industry.is_empty() { "未知" } else { &q.industry }, q.high_limit, q.low_limit, q.avg_price, q.source, q.updated_at
    ));
    if let Some(ob) = &q.order_book {
        let bid = ob.bids.first().map(|b| format!("{:.2}/{:.0}股", b.price, b.volume)).unwrap_or_default();
        let ask = ob.asks.first().map(|a| format!("{:.2}/{:.0}股", a.price, a.volume)).unwrap_or_default();
        s.push_str(&format!("【盘口】买一 {} 卖一 {} 外盘 {:.0}股 内盘 {:.0}股\n", bid, ask, ob.outer_vol, ob.inner_vol));
    }
    s.push_str(&format!(
        "【技术】K线 {} 根（{}~{}）MA5 {:.2} MA10 {:.2} MA20 {:.2} MA60 {:.2} RSI14 {:.1} MACD柱 {:.3} KDJ {:.1}/{:.1} BOLL上 {:.2} 下 {:.2} ATR14 {:.2} 趋势 {} 评分 {:.1} 支撑 {:.2} 压力 {:.2}\n",
        ctx.bars.len(),
        ctx.bars.first().map(|b| b.date.as_str()).unwrap_or(""),
        ctx.bars.last().map(|b| b.date.as_str()).unwrap_or(""),
        ind.ma5, ind.ma10, ind.ma20, ind.ma60, ind.rsi14, ind.macd_hist, ind.kdj_k, ind.kdj_d, ind.boll_upper, ind.boll_lower, ind.atr14, dash.ma_alignment, dash.sentiment_score, dash.support, dash.resistance
    ));
    s.push_str(&format!(
        "【筹码】获利盘 {:.1}% 平均成本 {:.2} 90%成本 {:.2}~{:.2} 集中度 {:.1}%\n",
        ctx.chip.profit_ratio, ctx.chip.avg_cost, ctx.chip.cost90_low, ctx.chip.cost90_high, ctx.chip.concentration90
    ));
    s.push_str(&format!(
        "【19路信号】买入 {} 卖出 {} 结论：{}；触发买入：{}；触发卖出：{}\n",
        ctx.signal.buy_score,
        ctx.signal.sell_score,
        ctx.signal.verdict,
        ctx.signal.buy_routes.iter().filter(|r| r.triggered).map(|r| r.name.clone()).collect::<Vec<_>>().join("、"),
        ctx.signal.sell_routes.iter().filter(|r| r.triggered).map(|r| r.name.clone()).collect::<Vec<_>>().join("、")
    ));
    if let Some(f) = &ctx.fundamentals {
        s.push_str(&format!(
            "【财务 F10】{} {} EPS {:.3} BVPS {:.2} ROE {:.2}% 毛利率 {:.2}% 净利率 {:.2}% 营收TTM {} 营收同比 {:.2}% 净利同比 {:.2}% 单季营收同比 {:.2}% 单季净利同比 {:.2}% 经营现金流TTM {} OCF Margin {:.2}% 资产负债率 {:.2}% 股息率 {:.2}% PS {:.2} PCF {:.2} 总股本 {:.0}\n",
            f.report_date, f.report_type, f.eps, f.bvps, f.roe, f.gross_margin, f.net_margin, money(f.revenue_ttm), f.sales_yoy, f.profit_yoy, f.q_sales_yoy, f.q_profit_yoy, money(f.ocf_ttm), f.ocf_margin, if f.assets > 0.0 { f.liabilities / f.assets * 100.0 } else { 0.0 }, f.div_yield, f.ps, f.pcf, f.total_shares
        ));
    } else {
        s.push_str("【财务 F10】数据缺失\n");
    }
    if let Some(p) = ctx.f10.as_ref().and_then(|f| f.profile.as_ref()) {
        s.push_str(&format!(
            "【公司】{} 成立 {} 上市 {} 董事长 {} 实控人 {} 员工 {:.0} 主营：{} 概念：{}\n",
            p.full_name, p.found_date, p.listing_date, p.chairman, p.control_holder, p.employees,
            p.main_business.chars().take(120).collect::<String>(),
            p.concepts.iter().take(12).cloned().collect::<Vec<_>>().join("、")
        ));
    }
    if let Some(f10) = &ctx.f10 {
        if !f10.holders.is_empty() {
            s.push_str("【十大股东】");
            for h in f10.holders.iter().take(5) {
                s.push_str(&format!("{}({:.2}%,{}) ", h.name, h.hold_ratio, h.change));
            }
            s.push('\n');
        }
        if !f10.dividends.is_empty() {
            s.push_str("【分红】");
            for d in f10.dividends.iter().take(4) {
                s.push_str(&format!("{} {}({}) ", d.ex_date, d.plan, d.progress));
            }
            s.push('\n');
        }
        if !f10.lockups.is_empty() {
            s.push_str("【解禁】");
            for l in f10.lockups.iter().take(5) {
                s.push_str(&format!("{} {} {:.2}万股 占比{:.2}% ", l.free_date, l.stock_type, l.shares / 1e4, l.ratio));
            }
            s.push('\n');
        }
        if !f10.core_themes.is_empty() {
            s.push_str("【核心题材】");
            for t in f10.core_themes.iter().take(8) {
                s.push_str(&format!("{}({}) ", t.name, t.reason.chars().take(40).collect::<String>()));
            }
            s.push('\n');
        }
    }
    if let Some(flow) = &ctx.flow {
        s.push_str(&format!(
            "【资金流】最新 {} 主力净流入 {} 超大单 {} 大单 {} 中单 {} 小单 {}；近5日主力：{}\n",
            flow.latest.date,
            money(flow.latest.main),
            money(flow.latest.super_large),
            money(flow.latest.large),
            money(flow.latest.medium),
            money(flow.latest.small),
            flow.history.iter().take(5).map(|f| format!("{}:{}", f.date, money(f.main))).collect::<Vec<_>>().join(" ")
        ));
    }
    if let Some(l) = &ctx.lhb {
        s.push_str(&format!("【龙虎榜】{} 净买入 {} 买入 {} 卖出 {} 换手 {:.2}% 原因：{} 解读：{}\n", l.date, money(l.net_buy), money(l.buy), money(l.sell), l.turnover, l.reason, l.explanation));
    }
    if !ctx.reports.is_empty() {
        s.push_str("【券商研报】");
        for r in ctx.reports.iter().take(6) {
            s.push_str(&format!("{} {} {} 评级{} {}年EPS预测{:.2} PE{:.2}；", r.publish_date, r.org, r.title, r.rating, r.publish_date.chars().take(4).collect::<String>(), r.eps_this_year, r.pe_this_year));
        }
        s.push('\n');
    }
    let mut news = ctx.news.clone();
    news.sort_by(|a, b| b.time.cmp(&a.time));
    if !news.is_empty() {
        s.push_str("【新闻/公告】\n");
        for n in news.iter().take(12) {
            s.push_str(&format!("- [{}] {} {}\n", n.time, n.title, n.summary.chars().take(80).collect::<String>()));
        }
    }
    if s.len() > 12000 {
        let mut cut = 12000;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

#[derive(Debug, Deserialize, Default)]
struct LlmAnalystOut {
    #[serde(default)]
    stance: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    points: Vec<String>,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    missing: Option<u32>,
}

#[derive(Debug, Deserialize, Default)]
struct LlmVerdictOut {
    #[serde(default)]
    rating: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    thesis: String,
    #[serde(default)]
    horizon: String,
    #[serde(default)]
    confidence: String,
    #[serde(default)]
    actions: Vec<String>,
    #[serde(default)]
    risks: Vec<String>,
}

const ROLE_PROMPTS: [(&str, &str, &str); 7] = [
    ("market", "市场技术分析师", "只依据技术指标、量价、筹码与信号评估趋势、位置、波动与关键位"),
    ("fundamentals", "基本面分析师", "只依据F10财报、估值、分红与股东数据评估盈利质量、成长与估值"),
    ("news", "新闻舆情分析师", "只依据真实新闻、公告与研报评估催化与风险，标注信息缺失"),
    ("policy", "政策分析师", "从新闻/研报中识别政策动向，给出方向、力度与影响窗口；无证据就写数据缺失"),
    ("hot_money", "游资资金分析师", "依据资金流、龙虎榜、量比与换手判断短线资金态度"),
    ("lockup", "解禁减持观察员", "依据解禁表、公告、股东变化评估供给压力"),
    ("sentiment", "筹码情绪分析师", "依据筹码分布与量价结构评估市场情绪与套牢盘"),
];

fn llm_analyst(cfg: &LlmConfig, brief: &str, _role: &str, title: &str, focus: &str) -> Result<LlmAnalystOut, String> {
    let system = format!(
        "你是A股{title}。{focus}。只能使用用户提供的真实数据，禁止编造任何数字；缺失字段在points中写“数据缺失：xxx”。请输出严格JSON对象：{{\"stance\":\"bullish|neutral|bearish\",\"summary\":\"80字以内结论\",\"points\":[\"3-5条要点，每条包含具体数字或明确缺失\"],\"evidence\":[\"引用的数据字段/来源\"],\"missing\":缺失字段数量整数}}。使用中文。"
    );
    let user = format!("以下是该股票的真实数据摘要：\n{brief}\n请以{title}身份输出 JSON。");
    cfg.complete_json::<LlmAnalystOut>(&system, &user)
}

fn llm_text(cfg: &LlmConfig, system: &str, user: &str) -> Result<String, String> {
    cfg.complete(system, user).map(|s| s.trim().to_string())
}

fn llm_verdict(cfg: &LlmConfig, role: &str, brief: &str, digest: &str, extra: &str) -> Result<LlmVerdictOut, String> {
    let system = format!(
        "你是A股投研流程中的{role}。只依据提供的真实数据与分析师结论，不编造数据、不承诺收益。输出严格JSON：{{\"rating\":\"买入|增持|持有|减持|卖出\",\"summary\":\"100字内结论\",\"thesis\":\"核心逻辑与关键观察位\",\"horizon\":\"操作/观察周期\",\"confidence\":\"高|中|低\",\"actions\":[\"2-4条具体行动/观察条件\"],\"risks\":[\"2-4条风险或失效条件\"]}}。使用中文。"
    );
    let user = format!("真实数据摘要：\n{brief}\n\n7位分析师结论：\n{digest}\n\n补充材料：\n{extra}\n请输出JSON。");
    cfg.complete_json::<LlmVerdictOut>(&system, &user)
}

fn join_worker_results(
    handles: Vec<std::thread::ScopedJoinHandle<'_, Result<LlmAnalystOut, String>>>,
) -> Vec<(usize, Result<LlmAnalystOut, String>)> {
    handles
        .into_iter()
        .enumerate()
        .map(|(i, handle)| (i, handle.join().unwrap_or_else(|_| Err("LLM 线程异常".into()))))
        .collect()
}

/// 运行完整的多智能体工作流（无历史记忆）。
pub fn run_agents(ctx: &StockContext, llm: Option<&LlmConfig>) -> AgentAnalysis {
    run_agents_with_memory(ctx, llm, "")
}

/// 运行完整的多智能体工作流，并把历史决策反思 / 知识库摘要作为记忆注入提示词。
pub fn run_agents_with_memory(ctx: &StockContext, llm: Option<&LlmConfig>, memory: &str) -> AgentAnalysis {
    let llm_brand = llm.map(|c| c.short_label()).unwrap_or("LLM");
    let q = &ctx.quote;
    let ind = &ctx.indicators;
    let dash = &ctx.dashboard;
    let sig = &ctx.signal;
    let chip = &ctx.chip;
    let bars = &ctx.bars;
    let name = if q.name.is_empty() { q.symbol.clone() } else { q.name.clone() };
    let price = if q.price > 0.0 { q.price } else { bars.last().map(|b| b.close).unwrap_or(0.0) };
    let atr_pct = if price > 0.0 && ind.atr14.is_finite() { ind.atr14 / price * 100.0 } else { 2.0 };
    let (news_score, catalysts, news_risks) = news_sentiment(&ctx.news);
    let mut analysts = Vec::new();

    // 1. 市场/技术面
    let tech_stance = if dash.sentiment_score >= 60.0 {
        Stance::Bullish
    } else if dash.sentiment_score <= 38.0 {
        Stance::Bearish
    } else {
        Stance::Neutral
    };
    let tech_points = vec![
        format!("均线：{}，MA5 {:.2} / MA10 {:.2} / MA20 {:.2}，现价 {:.2}", dash.ma_alignment, fin(ind.ma5), fin(ind.ma10), fin(ind.ma20), price),
        format!("动量：RSI14 {:.1}，MACD 柱 {:.3}，KDJ K {:.1} / D {:.1}", fin(ind.rsi14), fin(ind.macd_hist), fin(ind.kdj_k), fin(ind.kdj_d)),
        format!("波动：ATR14 {:.2}（{:.2}%），BOLL 上轨 {:.2} / 下轨 {:.2}", fin(ind.atr14), atr_pct, fin(ind.boll_upper), fin(ind.boll_lower)),
        format!("19 路信号：买入 {} / 卖出 {}，{}", sig.buy_score, sig.sell_score, sig.verdict),
    ];
    analysts.push(make_report(
        "market",
        "市场技术分析师",
        tech_stance,
        format!("{}，趋势评分 {:.0}，{}。", dash.ma_alignment, dash.trend_score, if dash.is_bullish { "技术面偏多" } else { "技术面谨慎" }),
        tech_points,
        vec![format!("真实K线 {} 根（{}）", bars.len(), q.source)],
        0,
    ));

    // 2. 基本面（真实 F10）
    let mut fund_missing = 0u32;
    let mut fund_points = Vec::new();
    let fund_stance = if let Some(f) = &ctx.fundamentals {
        let debt = if f.assets > 0.0 { f.liabilities / f.assets * 100.0 } else { 0.0 };
        fund_points.push(format!("{}（{}）：EPS {:.3}，BVPS {:.2}，ROE {:.2}%，毛利率 {:.2}%，净利率 {:.2}%", f.report_date, f.report_type, f.eps, f.bvps, f.roe, f.gross_margin, f.net_margin));
        fund_points.push(format!("成长：营收同比 {:+.2}%，归母净利同比 {:+.2}%，单季营收/净利同比 {:+.2}% / {:+.2}%", f.sales_yoy, f.profit_yoy, f.q_sales_yoy, f.q_profit_yoy));
        fund_points.push(format!("现金流与杠杆：经营现金流 TTM {}，OCF Margin {:.2}%，资产负债率 {:.2}%", money(f.ocf_ttm), f.ocf_margin, debt));
        fund_points.push(format!("估值与回报：PE {:.2} / PB {:.2} / PS {:.2} / PCF {:.2}，股息率 {:.2}%", q.pe, q.pb, f.ps, f.pcf, f.div_yield));
        if let Some(p) = ctx.f10.as_ref().and_then(|x| x.profile.as_ref()) {
            if !p.main_business.is_empty() {
                fund_points.push(format!("主营：{}", p.main_business.chars().take(70).collect::<String>()));
            }
        }
        if f.roe >= 10.0 && f.profit_yoy > 0.0 && q.pe > 0.0 && q.pe < 45.0 {
            Stance::Bullish
        } else if f.roe < 0.0 || f.profit_yoy < -20.0 || (q.pe > 80.0 && q.pe > 0.0) {
            Stance::Bearish
        } else {
            Stance::Neutral
        }
    } else {
        fund_missing = 1;
        fund_points.push("财务数据缺失：东财 F10 主指标未获取".into());
        fund_points.push(format!("估值快照：PE {:.2}，PB {:.2}，总市值 {}", q.pe, q.pb, money(q.market_cap)));
        fund_points.push(format!("交易特征：换手 {:.2}%，量比 {:.2}，振幅 {:.2}%", q.turnover, q.volume_ratio, q.amplitude));
        Stance::Neutral
    };
    analysts.push(make_report(
        "fundamentals",
        "基本面分析师",
        fund_stance,
        if ctx.fundamentals.is_some() {
            let f = ctx.fundamentals.as_ref().unwrap();
            format!("ROE {:.1}%、营收同比 {:+.1}%、净利同比 {:+.1}%；PE {:.1}x / PB {:.1}x 属于{}估值。", f.roe, f.sales_yoy, f.profit_yoy, q.pe, q.pb, if fund_stance == Stance::Bullish { "合理偏低" } else if fund_stance == Stance::Bearish { "偏贵或基本面走弱" } else { "中性" })
        } else {
            "缺少完整财报字段，仅基于估值快照维持中性并标记数据缺口".into()
        },
        fund_points,
        vec!["东方财富 F10：RPT_PCF10_FINANCEMAINFINADATA / RPT_F10_QTR_MAINFINADATA / DUPONT / CASHFLOW / 分红".into()],
        fund_missing,
    ));

    // 3. 新闻/舆情
    let news_stance = if news_score >= 1.0 {
        Stance::Bullish
    } else if news_score <= -1.0 {
        Stance::Bearish
    } else {
        Stance::Neutral
    };
    let news_points = vec![
        format!("新闻{}条 / 公告{}条 / 研报{}条；情绪得分 {:.1}", ctx.news.len(), ctx.announcements.len(), ctx.reports.len(), news_score),
        if catalysts.is_empty() { "正面催化：暂无明确关键词命中".into() } else { format!("正面催化：{}", catalysts.join("；")) },
        if news_risks.is_empty() { "风险事件：暂无明确负面关键词命中".into() } else { format!("风险事件：{}", news_risks.join("；")) },
        ctx.reports.first().map(|r| format!("最新研报：{} {}《{}》评级 {}（{}年EPS预测 {:.2}）", r.publish_date, r.org, r.title, r.rating, r.publish_date.chars().take(4).collect::<String>(), r.eps_this_year)).unwrap_or_else(|| "最新研报：未获取".into()),
    ];
    analysts.push(make_report(
        "news",
        "新闻舆情分析师",
        news_stance,
        format!("舆情{}，命中 {} 条催化 / {} 条风险；研报 {} 篇。", if news_stance == Stance::Bullish { "偏正面" } else if news_stance == Stance::Bearish { "偏负面" } else { "中性" }, catalysts.len(), news_risks.len(), ctx.reports.len()),
        news_points,
        vec!["东财7x24/个股新闻/公告/研报接口".into()],
        if ctx.news.is_empty() && ctx.announcements.is_empty() { 1 } else { 0 },
    ));

    // 4. 政策分析师
    let policy_hits: Vec<&str> = ctx
        .news
        .iter()
        .filter(|n| {
            let t = format!("{} {}", n.title, n.summary);
            ["政策", "监管", "央行", "国务院", "部委", "补贴", "限购", "降准", "降息", "专项债", "新质生产力", "反内卷", "规划", "意见"].iter().any(|k| t.contains(k))
        })
        .map(|n| n.title.as_str())
        .collect();
    let policy_stance = if policy_hits.is_empty() { Stance::Neutral } else if news_score > 0.0 { Stance::Bullish } else { Stance::Neutral };
    let policy_points = vec![
        if policy_hits.is_empty() { "政策线索：新闻/公告中未检索到直接政策催化".into() } else { format!("政策线索：{}", policy_hits.iter().take(4).cloned().collect::<Vec<_>>().join("；")) },
        format!("行业归属：{}；政策敏感度需结合所处行业与公司主营判断", if q.industry.is_empty() { "未知" } else { &q.industry }),
        "强度判断：部委通知 < 国务院文件 < 法律法规；影响窗口以正式文件与执行细则为准".into(),
    ];
    analysts.push(make_report(
        "policy",
        "政策分析师",
        policy_stance,
        if policy_hits.is_empty() { "政策面无直接增量信息，维持中性并标记覆盖有限。".into() } else { format!("检索到 {} 条政策相关线索，需结合落地力度评估。", policy_hits.len()) },
        policy_points,
        vec!["真实新闻/公告关键词检索".into()],
        if policy_hits.is_empty() { 1 } else { 0 },
    ));

    // 5. 游资/资金（真实资金流 + 龙虎榜）
    let mut hot_points = Vec::new();
    if let Some(flow) = &ctx.flow {
        hot_points.push(format!("资金流（{}）：主力净流入 {}，超大单 {}，大单 {}，中单 {}，小单 {}", flow.latest.date, money(flow.latest.main), money(flow.latest.super_large), money(flow.latest.large), money(flow.latest.medium), money(flow.latest.small)));
        hot_points.push(format!("近5日主力净流入：{}", flow.history.iter().take(5).map(|f| format!("{} {}", &f.date[f.date.len().saturating_sub(5)..], money(f.main))).collect::<Vec<_>>().join("；")));
    } else {
        hot_points.push("资金流数据缺失（东财 fflow 未获取）".into());
    }
    hot_points.push(format!("量价：量比 {:.2}，换手 {:.2}%，涨跌幅 {}", q.volume_ratio, q.turnover, pct(q.change_pct)));
    if let Some(l) = &ctx.lhb {
        hot_points.push(format!("龙虎榜（{}）：净买入 {}，原因：{}", l.date, money(l.net_buy), l.reason));
    }
    let hot_stance = if let Some(flow) = &ctx.flow {
        if flow.latest.main > 0.0 && q.change_pct > 0.0 {
            Stance::Bullish
        } else if flow.latest.main < 0.0 && q.change_pct < 0.0 {
            Stance::Bearish
        } else {
            Stance::Neutral
        }
    } else if q.volume_ratio >= 1.5 && q.change_pct > 0.0 {
        Stance::Bullish
    } else if q.change_pct < -3.0 {
        Stance::Bearish
    } else {
        Stance::Neutral
    };
    analysts.push(make_report(
        "hot_money",
        "游资资金分析师",
        hot_stance,
        format!(
            "{}{}",
            if hot_stance == Stance::Bullish { "主力资金净流入配合，短线关注度提升" } else if hot_stance == Stance::Bearish { "主力资金净流出，短线偏谨慎" } else { "资金面中性" },
            if ctx.lhb.is_some() { "；已查看龙虎榜席位净额。" } else { "；当日未上龙虎榜。" }
        ),
        hot_points,
        vec!["东财 fflow/daykline + 龙虎榜 RPT_DAILYBILLBOARD_DETAILSNEW".into()],
        if ctx.flow.is_none() { 1 } else { 0 },
    ));

    // 6. 解禁/减持观察员（真实解禁表 + 公告）
    let lock_words = ctx
        .news
        .iter()
        .filter(|n| {
            let t = format!("{} {}", n.title, n.summary);
            ["解禁", "减持", "定增", "股权激励", "回购"].iter().any(|k| t.contains(k))
        })
        .map(|n| n.title.clone())
        .collect::<Vec<_>>();
    let mut lock_points = Vec::new();
    let mut lock_missing = 0u32;
    if let Some(f10) = &ctx.f10 {
        if f10.lockups.is_empty() {
            lock_points.push("未来解禁：东财 RPT_LIFT_STAGE 无近期记录或数据为空".into());
            lock_missing += 1;
        } else {
            for l in f10.lockups.iter().take(4) {
                lock_points.push(format!("解禁 {} {} {:.2}万股，占流通/总股本 {:.2}%", l.free_date, l.stock_type, l.shares / 1e4, l.ratio));
            }
        }
        if !f10.holders.is_empty() {
            lock_points.push(format!("前三大股东：{}", f10.holders.iter().take(3).map(|h| format!("{}({:.2}%,{})", h.name, h.hold_ratio, h.change)).collect::<Vec<_>>().join("；")));
        }
    } else {
        lock_points.push("十大股东/解禁数据缺失".into());
        lock_missing += 1;
    }
    if !lock_words.is_empty() {
        lock_points.push(format!("股本相关公告/新闻：{}", lock_words.join("；")));
    }
    let lock_stance = if lock_words.iter().any(|t| t.contains("减持") || t.contains("解禁")) {
        Stance::Bearish
    } else if lock_words.iter().any(|t| t.contains("回购")) {
        Stance::Bullish
    } else {
        Stance::Neutral
    };
    analysts.push(make_report(
        "lockup",
        "解禁减持观察员",
        lock_stance,
        if lock_words.is_empty() && lock_missing > 0 { "未发现减持/解禁公告且解禁表缺失，标记为数据缺口。".into() } else { format!("发现 {} 条股本事件线索，已核对解禁表与股东变化。", lock_words.len()) },
        lock_points,
        vec!["东财 RPT_LIFT_STAGE / RPT_F10_EH_FREEHOLDERS + 公告新闻".into()],
        lock_missing,
    ));

    // 7. 情绪/筹码
    let chip_stance = if chip.profit_ratio >= 65.0 && dash.ma_alignment == "多头排列" {
        Stance::Bullish
    } else if chip.profit_ratio > 0.0 && chip.profit_ratio < 25.0 {
        Stance::Bearish
    } else {
        Stance::Neutral
    };
    let chip_points = vec![
        format!("获利盘：{:.1}%，平均成本 {:.2}（现价 {:.2}）", chip.profit_ratio, chip.avg_cost, price),
        format!("90% 成本区间 {:.2} ~ {:.2}，集中度 {:.1}%", chip.cost90_low, chip.cost90_high, chip.concentration90),
        format!("筹码健康度：{}", dash.chip_health),
    ];
    analysts.push(make_report(
        "sentiment",
        "筹码情绪分析师",
        chip_stance,
        format!("获利盘 {:.1}%，{}。", chip.profit_ratio, dash.chip_health),
        chip_points,
        vec!["本地 CYQ（真实 OHLC + 换手率）".into()],
        if chip.histogram.is_empty() { 1 } else { 0 },
    ));

    let mut brief = data_brief(ctx);
    if !memory.trim().is_empty() {
        brief.push_str(&format!("\n【历史决策记忆与本地知识库（仅作校准，不可编造）】\n{}\n", memory.trim()));
    }
    let mut quality_notes = Vec::new();
    let mut llm_roles_ok = 0usize;

    // DeepSeek：7 个角色并行分析，覆盖规则结论（失败保留规则结论并记录）。
    if let Some(cfg) = llm.filter(|c| c.is_ready()) {
        let results: Vec<(usize, Result<LlmAnalystOut, String>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = ROLE_PROMPTS
                .iter()
                .enumerate()
                .map(|(i, (_, title, focus))| {
                    let role = ROLE_PROMPTS[i].0;
                    let brief = brief.as_str();
                    scope.spawn(move || {
                        let role = role.to_string();
                        let title = title.to_string();
                        let focus = focus.to_string();
                        llm_analyst(cfg, brief, &role, &title, &focus)
                    })
                })
                .collect();
            join_worker_results(handles)
        });
        for (i, res) in results {
            let (role, _, _) = ROLE_PROMPTS[i];
            match res {
                Ok(out) if !out.summary.trim().is_empty() && !out.points.is_empty() => {
                    if let Some(a) = analysts.iter_mut().find(|a| a.role == role) {
                        let old_points = std::mem::take(&mut a.points);
                        let mut pts = out.points.into_iter().filter(|p| !p.trim().is_empty()).collect::<Vec<_>>();
                        if pts.len() < 2 {
                            pts.extend(old_points.into_iter().take(2));
                        }
                        let evidence = if out.evidence.is_empty() { a.evidence.clone() } else { out.evidence };
                        let missing = out.missing.unwrap_or(a.missing_data);
                        *a = make_report(role, &a.title.clone(), parse_stance(&out.stance), out.summary, pts, evidence, missing);
                        llm_roles_ok += 1;
                    }
                }
                Ok(_) => quality_notes.push(format!("{} LLM 返回内容不完整，保留规则结论", ROLE_PROMPTS[i].1)),
                Err(e) => quality_notes.push(format!("{} {} 调用失败（{}），回退规则引擎", ROLE_PROMPTS[i].1, llm_brand, e.chars().take(80).collect::<String>())),
            }
        }
    }

    // 质量门禁
    let mut total_missing = 0;
    let mut any_fail = false;
    for a in &analysts {
        total_missing += a.missing_data;
        if a.quality == "F" {
            any_fail = true;
            quality_notes.push(format!("{} 报告质量 F，已降权", a.title));
        } else if a.quality == "D" {
            quality_notes.push(format!("{} 报告质量 D（数据缺口 {}）", a.title, a.missing_data));
        }
        if a.points.iter().any(|p| p.len() < 8) {
            quality_notes.push(format!("{} 存在过短论点", a.title));
        }
    }
    let quality_grade = if any_fail {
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
    quality_notes.push(format!("7 位分析师评分完成；数据缺口计数 {}；{} 成功角色 {}/7", total_missing, llm_brand, llm_roles_ok));

    // 多空辩论（规则基稿；LLM 可用时覆盖内容）
    let bull_pts: Vec<String> = analysts.iter().filter(|a| a.stance == Stance::Bullish).flat_map(|a| a.points.iter().take(2).cloned()).collect();
    let bear_pts: Vec<String> = analysts.iter().filter(|a| a.stance == Stance::Bearish).flat_map(|a| a.points.iter().take(2).cloned()).collect();
    let mut debate = Vec::new();
    let bull_content = if bull_pts.is_empty() {
        format!("多方：当前缺少强多头论据，仅依据评分 {:.0} 与支撑位 {:.2} 防守。", dash.sentiment_score, dash.support)
    } else {
        format!("多方：{}。核心支撑 {:.2}，止损 {:.2}。", bull_pts.join("；"), dash.support, dash.stop_loss)
    };
    debate.push(DebateTurn { round: 1, speaker: "多方研究员".into(), stance: Stance::Bullish, content: bull_content });
    let bear_content = if bear_pts.is_empty() && dash.risk_warnings.is_empty() {
        format!("空方：未发现明确利空，但需警惕量能不足（量比 {:.2}）与大盘系统性风险。", q.volume_ratio)
    } else {
        let mut pts = bear_pts;
        pts.extend(dash.risk_warnings.iter().take(2).cloned());
        format!("空方：{}。若跌破 {:.2} 则逻辑破坏。", pts.join("；"), dash.stop_loss)
    };
    debate.push(DebateTurn { round: 1, speaker: "空方研究员".into(), stance: Stance::Bearish, content: bear_content.clone() });
    debate.push(DebateTurn {
        round: 2,
        speaker: "多方研究员".into(),
        stance: Stance::Bullish,
        content: format!(
            "多方回应：情绪分 {:.1}、技术信号 {}，在支撑 {:.2} 上方维持多头结构；只要不跌破止损 {:.2}，回撤属于正常波动。",
            dash.sentiment_score, sig.verdict, dash.support, dash.stop_loss
        ),
    });
    debate.push(DebateTurn {
        round: 2,
        speaker: "空方研究员".into(),
        stance: Stance::Bearish,
        content: format!(
            "空方回应：ATR {:.2}%（波动 {}），筹码获利盘 {:.1}%，上方压力 {:.2}；若放量跌破 MA20（{:.2}）应降低暴露。",
            atr_pct, if atr_pct > 4.0 { "偏高" } else { "可控" }, chip.profit_ratio, dash.resistance, fin(ind.ma20)
        ),
    });

    // 研究经理 / 交易员（规则基稿）
    let (rating, rating_cn) = rating_from_score(dash.sentiment_score, sig.buy_score, sig.sell_score);
    let mut research_plan = Verdict {
        rating: rating_cn.to_string(),
        summary: format!("综合评分 {:.1}（{}），{}；建议{}。", dash.sentiment_score, dash.decision_type, sig.verdict, rating_cn),
        thesis: format!("趋势 {}，量能状态{}，筹码获利盘 {:.1}%；核心矛盾在于 {:.2} 压力能否放量突破。", dash.ma_alignment, dash.volume_status, chip.profit_ratio, dash.resistance),
        horizon: if dash.is_bullish { "短线 5-10 个交易日" } else { "观察期 3-5 个交易日" }.into(),
        confidence: dash.confidence.clone(),
        strategic_actions: vec![
            format!("观察买点 {:.2} / 次级 {:.2}", dash.ideal_buy, dash.secondary_buy),
            format!("止损纪律 {:.2}，止盈参考 {:.2}", dash.stop_loss, dash.take_profit),
        ],
        risk_alerts: dash.risk_warnings.clone(),
    };
    let mut trader = Verdict {
        rating: if rating >= 2 { "买入".into() } else if rating <= -1 { "卖出".into() } else { "持有观望".into() },
        summary: format!("{}：{}", research_plan.rating, dash.entry_plan),
        thesis: format!("执行计划：{}；{}", dash.entry_plan, dash.risk_control),
        horizon: research_plan.horizon.clone(),
        confidence: research_plan.confidence.clone(),
        strategic_actions: vec![format!("仓位建议：{}", dash.position_advice), format!("风控：{}", dash.risk_control)],
        risk_alerts: dash.risk_warnings.clone(),
    };

    // 三方风控辩论基稿
    let mut risk_debate = Vec::new();
    risk_debate.push(DebateTurn {
        round: 1,
        speaker: "激进风控".into(),
        stance: Stance::Bullish,
        content: format!(
            "若放量突破 {:.2}，可按 {} 仓位参与，止损 {:.2} 控制单笔回撤约 {:.1}%。",
            dash.resistance, dash.position_advice, dash.stop_loss, if price > 0.0 { (price - dash.stop_loss) / price * 100.0 } else { 0.0 }
        ),
    });
    risk_debate.push(DebateTurn {
        round: 1,
        speaker: "保守风控".into(),
        stance: Stance::Bearish,
        content: format!(
            "ATR {:.2}%，量比 {:.2}，{}；建议先用不超过 1/3 计划仓位试探，跌破 {:.2} 无条件离场。",
            atr_pct, q.volume_ratio, if dash.volume_status == "缩量" { "缩量反弹持续性存疑" } else { "波动仍需观察" }, dash.stop_loss
        ),
    });
    risk_debate.push(DebateTurn {
        round: 1,
        speaker: "中性风控".into(),
        stance: Stance::Neutral,
        content: format!("以 MA20（{:.2}）为多空分界，站上且量能回升再加仓；组合层面单票不超过 20%，行业集中度不超过 35%。", fin(ind.ma20)),
    });

    // 最终裁决基稿
    let mut final_decision = Verdict {
        rating: format!("{}（{}）", research_plan.rating, rating_cn_to_en(&research_plan.rating)),
        summary: format!(
            "{}；{}",
            dash.one_sentence,
            if rating >= 2 { "研究经理与风控三方倾向于分批做多，但必须遵守止损纪律" } else if rating <= -1 { "风控建议降低暴露，等待趋势修复" } else { "维持观望，等待方向选择" }
        ),
        thesis: format!(
            "多头逻辑：{}；空头风险：{}；关键观察位：{:.2}（突破）/ {:.2}（跌破）。",
            if bull_pts.is_empty() { "暂无强催化".into() } else { bull_pts[0].clone() },
            if dash.risk_warnings.is_empty() { "量能与系统性风险".into() } else { dash.risk_warnings[0].clone() },
            dash.resistance,
            dash.stop_loss
        ),
        horizon: research_plan.horizon.clone(),
        confidence: dash.confidence.clone(),
        strategic_actions: vec![
            format!("支撑 {:.2} / 压力 {:.2}", dash.support, dash.resistance),
            format!("止损 {:.2} / 止盈 {:.2}", dash.stop_loss, dash.take_profit),
            dash.position_advice.clone(),
        ],
        risk_alerts: {
            let mut v = dash.risk_warnings.clone();
            if v.is_empty() {
                v.push("市场系统性风险与流动性风险".into());
            }
            v
        },
    };

    // DeepSeek：辩论 / 研究经理 / 交易员 / 三方风控 / 组合经理。
    let mut llm_note = None;
    if let Some(cfg) = llm.filter(|c| c.is_ready()) {
        let brand = cfg.short_label();
        let digest: String = analysts
            .iter()
            .map(|a| format!("- {}（{}，质量{}）：{} | {}", a.title, a.stance.label(), a.quality, a.summary, a.points.join("；")))
            .collect::<Vec<_>>()
            .join("\n");
        let bull_prompt = format!("你是A股多方研究员，基于真实数据与分析结论提出2-4条最有说服力的多头论据与关键验证位，120字内，不编造。");
        let bear_prompt = format!("你是A股空方研究员，基于真实数据与分析结论提出2-4条最有杀伤力的空头风险与失效条件，120字内，不编造。");
        let risk_prompt = "你是A股风控官，从资金/波动/基本面/事件风险给出明确风控意见与仓位上限，100字内，不编造。";
        let debate_input = format!("真实数据摘要：\n{brief}\n\n分析师结论：\n{digest}\n\n请用中文回答，直接给结论正文。");
        let (bull_r, bear_r, ra_r, rc_r, rn_r) = std::thread::scope(|scope| {
            let h1 = scope.spawn(|| llm_text(cfg, &bull_prompt, &format!("{debate_input}\n当前多方核心：{}", debate[0].content)));
            let h2 = scope.spawn(|| llm_text(cfg, &bear_prompt, &format!("{debate_input}\n当前空方核心：{}", debate[1].content)));
            let h3 = scope.spawn(|| llm_text(cfg, &format!("{risk_prompt}你是激进风控，侧重机会与执行条件。"), &debate_input));
            let h4 = scope.spawn(|| llm_text(cfg, &format!("{risk_prompt}你是保守风控，侧重回撤与失效条件。"), &debate_input));
            let h5 = scope.spawn(|| llm_text(cfg, &format!("{risk_prompt}你是中性风控，侧重仓位纪律与观察位。"), &debate_input));
            (
                h1.join().unwrap_or_else(|_| Err("线程异常".into())),
                h2.join().unwrap_or_else(|_| Err("线程异常".into())),
                h3.join().unwrap_or_else(|_| Err("线程异常".into())),
                h4.join().unwrap_or_else(|_| Err("线程异常".into())),
                h5.join().unwrap_or_else(|_| Err("线程异常".into())),
            )
        });
        if let Ok(t) = bull_r {
            debate[0].content = format!("多方（{brand}）：{t}");
        }
        if let Ok(t) = bear_r {
            debate[1].content = format!("空方（{brand}）：{t}");
            debate[3].content = format!("空方追问：{}", bear_content);
        }
        if let Ok(t) = ra_r {
            risk_debate[0].content = format!("激进风控（{brand}）：{t}");
        }
        if let Ok(t) = rc_r {
            risk_debate[1].content = format!("保守风控（{brand}）：{t}");
        }
        if let Ok(t) = rn_r {
            risk_debate[2].content = format!("中性风控（{brand}）：{t}");
        }
        let extra = format!("多方：{}\n空方：{}\n风控：{}\n{}\n{}", debate[0].content, debate[1].content, risk_debate.iter().map(|r| r.content.clone()).collect::<Vec<_>>().join(" | "), research_plan.summary, trader.summary);
        let (mgr_r, trd_r) = std::thread::scope(|scope| {
            let h1 = scope.spawn(|| llm_verdict(cfg, "研究经理", &brief, &digest, &extra));
            let h2 = scope.spawn(|| llm_verdict(cfg, "交易员", &brief, &digest, &extra));
            (
                h1.join().unwrap_or_else(|_| Err("线程异常".into())),
                h2.join().unwrap_or_else(|_| Err("线程异常".into())),
            )
        });
        if let Ok(v) = mgr_r {
            if !v.summary.trim().is_empty() {
                if !v.rating.trim().is_empty() {
                    research_plan.rating = v.rating.trim().to_string();
                }
                research_plan.summary = format!("{}（{brand} 研究经理）", v.summary.trim());
                if !v.thesis.trim().is_empty() {
                    research_plan.thesis = v.thesis.trim().to_string();
                }
                if !v.horizon.trim().is_empty() {
                    research_plan.horizon = v.horizon.trim().to_string();
                }
                if !v.confidence.trim().is_empty() {
                    research_plan.confidence = v.confidence.trim().to_string();
                }
                if !v.actions.is_empty() {
                    research_plan.strategic_actions = v.actions;
                }
                if !v.risks.is_empty() {
                    research_plan.risk_alerts = v.risks;
                }
            }
        }
        if let Ok(v) = trd_r {
            if !v.summary.trim().is_empty() {
                if !v.rating.trim().is_empty() {
                    trader.rating = v.rating.trim().to_string();
                }
                trader.summary = format!("{}（{brand} 交易员）", v.summary.trim());
                if !v.thesis.trim().is_empty() {
                    trader.thesis = v.thesis.trim().to_string();
                }
                if !v.actions.is_empty() {
                    trader.strategic_actions = v.actions;
                }
                if !v.risks.is_empty() {
                    trader.risk_alerts = v.risks;
                }
                if !v.horizon.trim().is_empty() {
                    trader.horizon = v.horizon.trim().to_string();
                }
            }
        }
        let pm_extra = format!("{extra}\n研究经理：{}（{}）\n交易员：{}（{}）", research_plan.summary, research_plan.rating, trader.summary, trader.rating);
        match llm_verdict(cfg, "组合经理", &brief, &digest, &pm_extra) {
            Ok(v) if !v.summary.trim().is_empty() => {
                let cn = if v.rating.trim().is_empty() { research_plan.rating.clone() } else { v.rating.trim().to_string() };
                final_decision.rating = format!("{}（{}）", cn, rating_cn_to_en(&cn));
                final_decision.summary = format!("{}（{brand} 组合经理）", v.summary.trim());
                if !v.thesis.trim().is_empty() {
                    final_decision.thesis = v.thesis.trim().to_string();
                }
                if !v.horizon.trim().is_empty() {
                    final_decision.horizon = v.horizon.trim().to_string();
                }
                if !v.confidence.trim().is_empty() {
                    final_decision.confidence = v.confidence.trim().to_string();
                }
                if !v.actions.is_empty() {
                    final_decision.strategic_actions = v.actions;
                }
                if !v.risks.is_empty() {
                    final_decision.risk_alerts = v.risks;
                }
                llm_note = Some(format!("{}｜{}", final_decision.rating, final_decision.summary));
            }
            Ok(_) => quality_notes.push("组合经理 LLM 返回为空，保留规则裁决".into()),
            Err(e) => quality_notes.push(format!("组合经理 {brand} 调用失败（{}），保留规则裁决", e.chars().take(80).collect::<String>())),
        }
        if llm_note.is_none() && llm_roles_ok > 0 {
            llm_note = Some(format!("{brand} 完成 {}/7 位分析师分析，裁决保留规则结论", llm_roles_ok));
        }
    }

    let trace = vec![
        AgentTraceStep {
            stage: "行情与K线".into(),
            tool: format!("quote({}) + kline", q.source),
            status: "ok".into(),
            detail: format!("{} 根日K，现价 {:.2}，涨跌 {:+.2}%", bars.len(), q.price, q.change_pct),
        },
        AgentTraceStep {
            stage: "19路信号/技术面".into(),
            tool: "signal::evaluate + indicators".into(),
            status: "ok".into(),
            detail: format!("买入 {} / 卖出 {}，{}", sig.buy_score, sig.sell_score, sig.verdict),
        },
        AgentTraceStep {
            stage: "资金与龙虎榜".into(),
            tool: "money_flow/lhb".into(),
            status: if ctx.flow.is_some() || ctx.lhb.is_some() { "ok".into() } else { "missing".into() },
            detail: format!("资金流 {}，龙虎榜 {}", if ctx.flow.is_some() { "可用" } else { "缺失" }, if ctx.lhb.is_some() { "可用" } else { "缺失" }),
        },
        AgentTraceStep {
            stage: "财务F10/PIT".into(),
            tool: "f10 + financial_reports".into(),
            status: if ctx.fundamentals.is_some() { "ok".into() } else { "missing".into() },
            detail: ctx.fundamentals.as_ref().map(|f| format!("报告期 {} {}", f.report_date, f.report_type)).unwrap_or_else(|| "未获取".into()),
        },
        AgentTraceStep {
            stage: "多角色LLM".into(),
            tool: match llm.map(|c| c.mode) {
                Some(LlmMode::Dsh) => "dsh::query".into(),
                _ => "chat/completions".into(),
            },
            status: if llm_roles_ok > 0 { "ok".into() } else if llm.map(|c| c.is_ready()).unwrap_or(false) { "fallback".into() } else { "skipped".into() },
            detail: format!("LLM 覆盖 {}/7 角色；记忆 {} 字", llm_roles_ok, memory.chars().count()),
        },
        AgentTraceStep {
            stage: "辩论与裁决".into(),
            tool: "rule_engine + llm_verdict".into(),
            status: "ok".into(),
            detail: format!("最终评级 {}，质量 {}", final_decision.rating, quality_grade),
        },
    ];
    AgentAnalysis {
        symbol: q.symbol.clone(),
        name,
        generated_at: now_str(),
        mode: if llm_roles_ok > 0 || llm_note.is_some() { format!("{} 多角色协同 + 规则校验", llm.map(|c| c.engine_label()).unwrap_or_else(|| "DeepSeek".into())) } else { "规则引擎（真实数据）".into() },
        trace,
        analysts,
        debate,
        research_plan: Some(research_plan),
        trader: Some(trader),
        risk_debate,
        final_decision,
        quality_grade,
        quality_notes,
        llm_note,
        llm_roles_ok,
    }
}

/// 0-100 分映射到评级刻度：>=80 强烈买入，>=62 增持，>=45 持有，>=28 减持，否则卖出。
fn rating_from_score(score: f64, buy: u32, sell: u32) -> (i32, &'static str) {
    let s = score + (buy as f64 - sell as f64) * 1.5;
    if s >= 80.0 {
        (2, "买入")
    } else if s >= 62.0 {
        (1, "增持")
    } else if s >= 45.0 {
        (0, "持有")
    } else if s >= 28.0 {
        (-1, "减持")
    } else {
        (-2, "卖出")
    }
}

/// 记录一次决策（用于绩效跟踪）。
pub fn record_decision(analysis: &AgentAnalysis, price: f64) -> DecisionRecord {
    DecisionRecord {
        date: crate::util::today_str(),
        symbol: analysis.symbol.clone(),
        name: analysis.name.clone(),
        rating: analysis.final_decision.rating.clone(),
        price: round2(price),
        forward_5d_return: None,
        alpha_5d: None,
        resolved_date: None,
        reflection: String::new(),
    }
}

/// 用最新收盘价结算 5 日后的决策（`price_lookup` 返回 (T+5 收盘, 基准同期涨跌幅 %)）。
pub fn resolve_record(rec: &mut DecisionRecord, today: &str, price_lookup: impl FnOnce(&str, &str) -> Option<(f64, f64)>) -> bool {
    if rec.forward_5d_return.is_some() {
        return false;
    }
    let day_diff = chrono::NaiveDate::parse_from_str(today, "%Y-%m-%d")
        .ok()
        .and_then(|t| chrono::NaiveDate::parse_from_str(&rec.date, "%Y-%m-%d").ok().map(|d| (t - d).num_days()))
        .unwrap_or(0);
    if day_diff < 5 {
        return false;
    }
    if let Some((close, bench_pct)) = price_lookup(&rec.symbol, &rec.date) {
        if rec.price > 0.0 && close > 0.0 {
            let ret = (close / rec.price - 1.0) * 100.0;
            rec.forward_5d_return = Some(round2(ret));
            rec.alpha_5d = Some(round2(ret - bench_pct));
            rec.resolved_date = Some(today.to_string());
            let bullish = rec.rating.contains("买入") || rec.rating.contains("增持") || rec.rating.contains("Buy") || rec.rating.contains("Overweight");
            let bearish = rec.rating.contains("卖出") || rec.rating.contains("减持") || rec.rating.contains("Sell") || rec.rating.contains("Underweight");
            let verdict = if bullish && ret > 0.0 || bearish && ret < 0.0 {
                "方向判断正确：该评级在本次窗口有效，但需继续检验样本外稳定性"
            } else if !bullish && !bearish {
                "持有评级未获得方向收益；需结合趋势与量能再判断"
            } else {
                "方向判断错误：需复盘当时趋势/量能/事件权重是否失衡，避免重复同类错误"
            };
            rec.reflection = format!(
                "{} 评级 {} 于 {} 入场 {:.2}，5 日后收益 {:+.2}%，相对沪深300超额 {:+.2}%；{}。",
                rec.date, rec.rating, rec.symbol, rec.price, ret, ret - bench_pct, verdict
            );
            return true;
        }
    }
    false
}

/// 决策绩效统计（对应 TradingAgents-astock performance.py）。
pub fn performance_stats(records: &[DecisionRecord]) -> PerformanceStats {
    let resolved: Vec<&DecisionRecord> = records.iter().filter(|r| r.forward_5d_return.is_some()).collect();
    let mut stats = PerformanceStats { total_decisions: records.len() as u32, resolved: resolved.len() as u32, records: records.to_vec(), ..Default::default() };
    if resolved.is_empty() {
        stats.warning = Some("尚无已结算决策（需等待 5 个交易日）".into());
        return stats;
    }
    let is_hold = |rating: &str| rating.contains("持有") || rating.contains("Hold");
    let directional: Vec<&&DecisionRecord> = resolved.iter().filter(|r| !is_hold(&r.rating)).collect();
    if !directional.is_empty() {
        let correct = directional
            .iter()
            .filter(|r| {
                let ret = r.forward_5d_return.unwrap_or(0.0);
                if r.rating.contains("卖出") || r.rating.contains("减持") || r.rating.contains("Sell") || r.rating.contains("Underweight") {
                    ret < 0.0
                } else {
                    ret > 0.0
                }
            })
            .count() as f64;
        stats.direction_accuracy = correct / directional.len() as f64 * 100.0;
    }
    stats.up_rate = resolved.iter().filter(|r| r.forward_5d_return.unwrap_or(0.0) > 0.0).count() as f64 / resolved.len() as f64 * 100.0;
    stats.outperform_rate = resolved.iter().filter(|r| r.alpha_5d.unwrap_or(0.0) > 0.0).count() as f64 / resolved.len() as f64 * 100.0;
    stats.avg_return_5d = resolved.iter().map(|r| r.forward_5d_return.unwrap_or(0.0)).sum::<f64>() / resolved.len() as f64;
    stats.avg_alpha_5d = resolved.iter().map(|r| r.alpha_5d.unwrap_or(0.0)).sum::<f64>() / resolved.len() as f64;
    let avg_for = |pred: &dyn Fn(&str) -> bool| -> Option<f64> {
        let xs: Vec<f64> = resolved.iter().filter(|r| pred(&r.rating)).map(|r| r.forward_5d_return.unwrap_or(0.0)).collect();
        if xs.is_empty() { None } else { Some(xs.iter().sum::<f64>() / xs.len() as f64) }
    };
    let buy = avg_for(&|r| r.contains("买入") || r.contains("增持") || r.contains("Buy") || r.contains("Overweight"));
    let hold = avg_for(&|r| r.contains("持有") || r.contains("Hold"));
    let sell = avg_for(&|r| r.contains("卖出") || r.contains("减持") || r.contains("Sell") || r.contains("Underweight"));
    let mut monotonic = true;
    if let (Some(b), Some(h)) = (buy, hold) {
        if b < h {
            monotonic = false;
        }
    }
    if let (Some(h), Some(s)) = (hold, sell) {
        if h < s {
            monotonic = false;
        }
    }
    stats.monotonic = monotonic;
    if resolved.len() < 20 {
        stats.warning = Some(format!("样本量 {} < 20，统计结果仅供参考", resolved.len()));
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::sample_stock_context;

    #[test]
    fn worker_panic_is_attributed_to_correct_index() {
        let results = std::thread::scope(|scope| {
            join_worker_results(vec![
                scope.spawn(|| Ok(LlmAnalystOut::default())),
                scope.spawn(|| panic!("worker panic")),
            ])
        });
        assert!(matches!(results[0], (0, Ok(_))));
        assert_eq!(results[1].0, 1);
        assert!(results[1].1.is_err());
    }

    #[test]
    fn agents_workflow_is_complete_and_bounded() {
        let ctx = sample_stock_context();
        let out = run_agents(&ctx, None);
        assert_eq!(out.analysts.len(), 7);
        assert!(!out.trace.is_empty());
        assert!(out.trace.iter().any(|t| t.stage == "多角色LLM"));
        assert!(out.debate.len() >= 4);
        assert!(out.research_plan.is_some());
        assert!(out.trader.is_some());
        assert_eq!(out.risk_debate.len(), 3);
        assert!(!out.final_decision.rating.is_empty());
        assert!(["A", "B", "C", "D"].contains(&out.quality_grade.as_str()));
        for a in &out.analysts {
            assert!(!a.points.is_empty());
            assert!(["A", "B", "C", "D", "F"].contains(&a.quality.as_str()));
        }
        let rec = record_decision(&out, ctx.quote.price);
        assert_eq!(rec.symbol, "600519");
        let stats = performance_stats(&[rec.clone()]);
        assert_eq!(stats.total_decisions, 1);
        assert!(stats.warning.is_some());
        let mut rec2 = rec;
        rec2.forward_5d_return = Some(3.0);
        rec2.alpha_5d = Some(1.5);
        rec2.rating = "买入（Buy）".into();
        let stats2 = performance_stats(&[rec2]);
        assert_eq!(stats2.resolved, 1);
        assert_eq!(stats2.direction_accuracy, 100.0);
    }

    #[test]
    fn rating_scale_is_monotonic() {
        let low = rating_from_score(20.0, 0, 5).0;
        let mid = rating_from_score(50.0, 0, 0).0;
        let high = rating_from_score(85.0, 9, 0).0;
        assert!(low < mid && mid < high);
    }

    #[test]
    fn data_brief_contains_real_fields() {
        let ctx = sample_stock_context();
        let brief = data_brief(&ctx);
        assert!(brief.contains("【行情】"));
        assert!(brief.contains("【财务 F10】"));
        assert!(brief.contains("【资金流】"));
    }

    #[test]
    fn data_brief_truncates_across_chinese_boundary() {
        let mut ctx = sample_stock_context();
        for prefix in ["", "a", "aa"] {
            ctx.news = vec![NewsItem {
                title: format!("{prefix}{}", "中".repeat(4000)),
                ..Default::default()
            }];
            let brief = data_brief(&ctx);
            assert!((11998..=12000).contains(&brief.len()));
            assert!(brief.ends_with('中'));
        }
    }
}
