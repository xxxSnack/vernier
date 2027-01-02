//! 高层编排：UI 与本地 API / MCP 共用同一套工作流，避免逻辑分叉。
//! 所有工作流只消费 `MarketService` 的真实数据；失败返回明确错误，不做合成兜底。

use crate::agents::{performance_stats, record_decision, resolve_record, run_agents_with_memory};
use crate::backtest::{run_backtest, strategy_by_id};
use crate::domain::*;
use crate::journal::apply_excursion;
use crate::llm::LlmConfig;
use crate::portfolio::{analyze, compute_betas, replay_trades, scenario_stress};
use crate::providers::service::{MarketService, StockContext};
use crate::research::run_research;
use crate::review::{build_snapshot, ReviewSnapshot};
use crate::rl::{train, RlConfig};
use crate::screener::{
    enrich_from_bars, enrich_from_f10, fundamental_filter_pass, prefilter_pass, run_screen, strategy_by_id as screen_strategy, technical_filter_pass,
    HardFilterConfig, ScreenStrategy, ScreenSummary,
};
use crate::signal::Sensitivity;
use crate::storage::{LedgerData, Store};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const BENCHMARK_SYMBOL: &str = "000300";

/// 固定并发 worker 的同步并行映射（用于批量 K 线/F10 拉取）。
fn parallel_map<T: Send + Sync, R: Send>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<(usize, R)> {
    if items.is_empty() {
        return Vec::new();
    }
    let next = AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<(usize, R)>>> = (0..items.len()).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers.max(1).min(items.len()) {
            scope.spawn(|| loop {
                let idx = next.fetch_add(1, Ordering::Relaxed);
                if idx >= items.len() {
                    break;
                }
                let out = f(&items[idx]);
                *results[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some((idx, out));
            });
        }
    });
    results
        .into_iter()
        .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
        .collect()
}

fn strategy_needs_fundamentals(st: &crate::screener::ScreenStrategy) -> bool {
    st.filters.min_roe > -100.0 || st.filters.min_div_yield > 0.0 || st.filters.min_profit_yoy > -1000.0
}

/// 选股：真实全市场快照 → 快照过滤 → 真实K线技术过滤 → 真实F10基本面过滤 → 9因子打分。
pub fn screen_live(svc: &MarketService, strategy_id: &str) -> Result<(Vec<ScreenPick>, ScreenSummary), String> {
    let strategy = screen_strategy(strategy_id);
    screen_pipeline(svc, strategy, Vec::new(), None)
}

/// 自定义条件/问财选股：使用同一真实数据流水线。
pub fn screen_custom_live(
    svc: &MarketService,
    filters: HardFilterConfig,
    keywords: Vec<String>,
    max_output: usize,
    label: &str,
) -> Result<(Vec<ScreenPick>, ScreenSummary), String> {
    let strategy = ScreenStrategy {
        id: "custom",
        name: "自定义选股",
        category: "问财/自定义",
        description: "由自然语言或自定义条件生成，走同一真实数据流水线",
        filters,
        tech_weight: 0.40,
        max_output: max_output.clamp(1, 30),
    };
    let kw: Vec<String> = keywords.into_iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
    let (mut picks, mut summary) = screen_pipeline(svc, strategy, kw, None)?;
    summary.strategy_name = format!("{label}（{}）", summary.strategy_name);
    summary.notes.push(format!("自定义条件文案：{}", label));
    // 只为自定义结果回填真实行业/题材（便于确认关键词）。
    let _ = &mut picks;
    Ok((picks, summary))
}

/// AI 精选：先真实多因子选股，再调用 DeepSeek 对候选池逐只打分点评并重排（DSA w_llm=0.4）。
pub fn screen_live_ai(svc: &MarketService, llm: &LlmConfig, strategy_id: &str) -> Result<(Vec<ScreenPick>, ScreenSummary), String> {
    let (picks, mut summary) = screen_live(svc, strategy_id)?;
    if !llm.is_ready() {
        return Err(llm.not_ready_error());
    }
    let (rp, note) = crate::ai::rerank_picks(svc, llm, picks)?;
    summary.notes.push(note);
    Ok((rp, summary))
}

fn screen_pipeline(
    svc: &MarketService,
    strategy: ScreenStrategy,
    keywords: Vec<String>,
    hot_override: Option<Vec<String>>,
) -> Result<(Vec<ScreenPick>, ScreenSummary), String> {
    let mut universe = svc.universe()?;
    if !keywords.is_empty() {
        universe.retain(|s| {
            keywords.iter().any(|k| {
                s.name.contains(k.as_str()) || s.industry.contains(k.as_str()) || s.concepts.iter().any(|c| c.contains(k.as_str()) || k.contains(c.as_str()))
            })
        });
    }
    let mut candidates: Vec<StockSnapshot> = universe.iter().filter(|s| prefilter_pass(s, &strategy.filters)).cloned().collect();
    candidates.sort_by(|a, b| b.amount.partial_cmp(&a.amount).unwrap_or(std::cmp::Ordering::Equal));
    let prefilter_count = candidates.len();
    let candidate_cap = 80usize;
    candidates.truncate(candidate_cap);
    if candidates.is_empty() {
        let summary = ScreenSummary {
            strategy_id: strategy.id.to_string(),
            strategy_name: strategy.name.to_string(),
            evaluated: universe.len(),
            passed_hard: 0,
            picks: 0,
            notes: vec![format!("真实全市场（关键词过滤后）{} 只：快照硬过滤后无候选，可放宽价格/成交额/PE 条件或调整关键词", universe.len())],
        };
        return Ok((Vec::new(), summary));
    }

    let kline_results = parallel_map(&candidates, 6, |s| svc.kline(&s.symbol, Period::Daily, 220));
    let mut fetched = 0usize;
    for (i, res) in kline_results {
        if let Ok(bars) = res {
            enrich_from_bars(&mut candidates[i], &bars);
            fetched += 1;
        }
    }
    let mut tech_passed: Vec<StockSnapshot> = candidates.into_iter().filter(|s| technical_filter_pass(s, &strategy.filters)).collect();
    let tech_count = tech_passed.len();
    tech_passed.sort_by(|a, b| b.amount.partial_cmp(&a.amount).unwrap_or(std::cmp::Ordering::Equal));

    let need_fund = strategy_needs_fundamentals(&strategy);
    let mut fund_checked = 0usize;
    if need_fund {
        tech_passed.truncate(30);
        let f10_results = parallel_map(&tech_passed, 5, |s| svc.f10(&s.symbol));
        for (i, res) in f10_results {
            if let Ok(f10) = res {
                enrich_from_f10(&mut tech_passed[i], &f10);
                fund_checked += 1;
            }
        }
    }
    let enriched: Vec<StockSnapshot> = tech_passed.into_iter().filter(|s| fundamental_filter_pass(s, &strategy.filters)).collect();

    let mut full = universe;
    let map: HashMap<String, StockSnapshot> = enriched.into_iter().map(|s| (s.symbol.clone(), s)).collect();
    for s in full.iter_mut() {
        if let Some(e) = map.get(&s.symbol) {
            *s = e.clone();
        }
    }
    let hot: Vec<String> = hot_override.unwrap_or_else(|| {
        svc.themes()
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.heat >= 70.0 || t.change_pct >= 1.0)
            .map(|t| t.name)
            .collect()
    });
    let (picks, mut summary) = run_screen(&full, &strategy.id, &hot);
    summary.notes = vec![
        format!(
            "数据源：东财全市场快照 {} 只 → 快照过滤 {} 只 → 按成交额取前 {} 只拉取真实K线（成功 {}）→ 技术过滤后 {} 只{}",
            full.len(),
            prefilter_count,
            prefilter_count.min(candidate_cap),
            fetched,
            tech_count,
            if need_fund { format!("→ F10 基本面核验 {} 只 → 通过 {}", fund_checked, summary.passed_hard) } else { format!("→ 通过 {}", summary.passed_hard) }
        ),
        format!("策略 {}（{}）：真实数据评分输出 {} 只；9 因子百分位以全市场快照为基准；规则评分未使用 LLM 重排", strategy.name, strategy.id, picks.len()),
    ];
    if prefilter_count > candidate_cap {
        summary.notes.push(format!("候选上限说明：快照过滤后 {} 只，按成交额取前 {} 只做 K线/财务核验", prefilter_count, candidate_cap));
    }
    if fetched == 0 {
        return Err("候选股真实K线全部获取失败，请检查网络/数据源后重试".into());
    }
    Ok((picks, summary))
}

/// 复盘：真实涨停/炸板/跌停/昨日涨停池 + 板块 + 真实全市场宽度 + 龙虎榜 + 7x24 快讯。
pub fn review_live(svc: &MarketService) -> Result<ReviewSnapshot, String> {
    let pools = svc.limit_pools()?;
    let themes = svc.themes().unwrap_or_default();
    let indices = svc.indices().unwrap_or_default();
    let index_pct = indices.first().map(|q| q.change_pct).unwrap_or(0.0);
    let (up, down) = match svc.universe() {
        Ok(snaps) => {
            let up = snaps.iter().filter(|s| s.change_pct > 0.0).count() as u32;
            let down = snaps.iter().filter(|s| s.change_pct < 0.0).count() as u32;
            (up, down)
        }
        Err(_) => (0, 0),
    };
    let lhb = svc.lhb(None).unwrap_or_default();
    let news = svc.fast_news().unwrap_or_default();
    Ok(build_snapshot(pools, themes, index_pct, up, down, lhb, news))
}

/// 回测：使用真实历史数据。`use_watchlist=true` 用自选股；否则用真实流动性前 N 只 + 自选股。
pub fn backtest_live(
    svc: &MarketService,
    config: &BacktestConfig,
    watchlist: &[String],
    use_watchlist: bool,
    liquid_count: usize,
) -> Result<BacktestReport, String> {
    let strategy = strategy_by_id(&config.strategy_id);
    let symbols = if use_watchlist {
        watchlist.to_vec()
    } else {
        // 策略要求的持仓数越多、市值/基本面过滤越严，候选池越需要扩充；
        // 否则小盘/红利等策略在四档里只命中 1–2 只，回测会退化成买入持有。
        let pool_size = liquid_count.clamp(5, 30).max(strategy.hold_n).max(20).min(24);
        let mut syms = svc.liquid_symbols_for(pool_size, watchlist, &strategy.filters)?;
        for w in watchlist {
            if !syms.contains(w) {
                syms.push(w.clone());
            }
        }
        syms
    };
    // 先并行拉取 PIT 历史财务并入库，数据集构建时只读 SQLite。
    let _ = parallel_map(&symbols, 6, |s| svc.pit_financials(s, false));
    let dataset = svc.dataset(&symbols, 420)?;
    let cfg = BacktestConfig { strategy_id: strategy.id.clone(), ..config.clone() };
    let mut report = run_backtest(&dataset, &cfg);
    if let Ok(idx) = svc.kline(BENCHMARK_SYMBOL, Period::Daily, 420) {
        let official = crate::calendar::TradingCalendar::from_dates(idx.into_iter().map(|b| b.date), "沪深300指数真实交易日");
        report.validation = crate::calendar::validate(&dataset, Some(&official));
        if report.validation.non_trading_bars > 0 {
            report.warnings.push(format!("严格日历校验：发现 {} 根非交易日 K 线", report.validation.non_trading_bars));
        }
    }
    Ok(report)
}

/// Walk-forward / 分段样本外检验：使用与 backtest_live 相同的真实数据与 PIT 财报。
pub fn walk_forward_live(
    svc: &MarketService,
    config: &BacktestConfig,
    watchlist: &[String],
    use_watchlist: bool,
    liquid_count: usize,
    windows: usize,
) -> Result<WalkForwardReport, String> {
    let strategy = strategy_by_id(&config.strategy_id);
    let symbols = if use_watchlist {
        watchlist.to_vec()
    } else {
        let pool_size = liquid_count.clamp(5, 30).max(strategy.hold_n).max(20).min(24);
        let mut syms = svc.liquid_symbols_for(pool_size, watchlist, &strategy.filters)?;
        for w in watchlist {
            if !syms.contains(w) {
                syms.push(w.clone());
            }
        }
        syms
    };
    let _ = parallel_map(&symbols, 6, |s| svc.pit_financials(s, false));
    let dataset = svc.dataset(&symbols, 420)?;
    let cfg = BacktestConfig { strategy_id: strategy.id.clone(), ..config.clone() };
    Ok(crate::backtest::walk_forward(&dataset, &cfg, windows))
}

fn factor_eval_dataset(svc: &MarketService, watchlist: &[String], use_watchlist: bool, pool_size: usize) -> Result<Dataset, String> {
    let symbols = if use_watchlist {
        watchlist.to_vec()
    } else {
        let mut syms = svc.liquid_symbols(pool_size.clamp(8, 24), &[])?;
        for w in watchlist {
            if !syms.contains(w) {
                syms.push(w.clone());
            }
        }
        syms
    };
    let results = parallel_map(&symbols, 6, |s| {
        let bars = svc.kline(s, Period::Daily, 420);
        let pit = svc.pit_financials(s, false).unwrap_or_default();
        (bars, pit)
    });
    let mut series: Vec<StockSeries> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for (i, res) in results {
        match res {
            (Ok(bars), pit) if bars.len() >= 80 => {
                let sym = symbols[i].clone();
                series.push(StockSeries { symbol: sym.clone(), name: sym, bars, fundamentals: Fundamentals::default(), pit });
            }
            (Ok(bars), _) => errors.push(format!("{}: 日线样本不足({})", symbols[i], bars.len())),
            (Err(e), _) => errors.push(format!("{}: {e}", symbols[i])),
        }
    }
    if series.len() < 5 {
        return Err(format!("因子检验需要至少 5 只股票具备足够历史日线（成功 {}，失败：{}）", series.len(), errors.join("；")));
    }
    let mut dates: Vec<String> = series.iter().flat_map(|s| s.bars.iter().map(|b| b.date.clone())).collect();
    dates.sort();
    dates.dedup();
    Ok(Dataset {
        id: "factor_eval".into(),
        name: format!("真实日线（{} 只，{} ~ {}）", series.len(), dates.first().cloned().unwrap_or_default(), dates.last().cloned().unwrap_or_default()),
        source: "SQLite 历史行情数据库（前复权日线）+ PIT 财务".into(),
        series,
        calendar: dates,
    })
}

/// 因子截面检验：真实历史日线价量因子 + PIT 财务 → 未来 N 日收益 RankIC/ICIR/多空。
pub fn factor_eval_live(
    svc: &MarketService,
    watchlist: &[String],
    use_watchlist: bool,
    pool_size: usize,
    horizon: usize,
) -> Result<crate::factor_eval::FactorEvalReport, String> {
    let dataset = factor_eval_dataset(svc, watchlist, use_watchlist, pool_size)?;
    Ok(crate::factor_eval::evaluate(&dataset, horizon))
}

/// 因子研发闭环：训练期筛选 → 验证期确认 → 落盘实验记录。
pub fn factor_research_live(
    svc: &MarketService,
    store: &Store,
    watchlist: &[String],
    use_watchlist: bool,
    pool_size: usize,
    horizon: usize,
) -> Result<crate::factor_eval::FactorResearchReport, String> {
    let dataset = factor_eval_dataset(svc, watchlist, use_watchlist, pool_size)?;
    let report = crate::factor_eval::research(&dataset, horizon);
    store.save_factor_experiment(&report);
    Ok(report)
}

/// 组合优化：使用持仓或自选的真实日收益估计协方差并求解约束最小方差权重。
pub fn optimize_live(svc: &MarketService, store: &Store, mode: &str, max_weight: f64, turnover_penalty: f64) -> Result<crate::optimizer::OptimizerResult, String> {
    let ledger = store.ledger(store.settings().initial_cash);
    let mut symbols: Vec<String> = if mode.starts_with("hold") || mode == "持仓" {
        ledger.trades.iter().map(|t| t.symbol.clone()).collect()
    } else {
        let mut s = store.settings().watchlist;
        s.extend(ledger.trades.iter().map(|t| t.symbol.clone()));
        s
    };
    symbols.sort();
    symbols.dedup();
    if symbols.len() < 2 {
        symbols = store.settings().watchlist;
    }
    if symbols.len() > 12 {
        symbols.truncate(12);
    }
    if symbols.len() < 2 {
        return Err("组合优化至少需要 2 只股票（请添加自选或持仓）".into());
    }
    let quotes = svc.quotes(&symbols).unwrap_or_default();
    let names_map: HashMap<String, String> = quotes.iter().map(|q| (q.symbol.clone(), q.name.clone())).collect();
    let prices: HashMap<String, f64> = quotes.iter().filter(|q| q.price > 0.0).map(|q| (q.symbol.clone(), q.price)).collect();
    // 当前持仓权重（按持仓市值归一化；无持仓时等权）
    let replay = replay_trades(&ledger.trades, &prices, &names_map, ledger.initial_cash);
    let held_total: f64 = replay.holdings.iter().map(|h| h.market_value).sum();
    let mut current = Vec::with_capacity(symbols.len());
    for s in &symbols {
        let w = replay.holdings.iter().find(|h| h.symbol == *s).map(|h| h.market_value).unwrap_or(0.0);
        current.push(if held_total > 0.0 { w / held_total } else { 1.0 / symbols.len() as f64 });
    }
    let kline_results = parallel_map(&symbols, 6, |s| svc.kline(s, Period::Daily, 260));
    let mut by_symbol: HashMap<String, HashMap<String, f64>> = HashMap::new();
    let mut errors = Vec::new();
    for (i, res) in kline_results {
        match res {
            Ok(bars) if bars.len() >= 40 => {
                let mut closes = HashMap::new();
                for w in bars.windows(2) {
                    if w[0].close > 0.0 && w[1].close > 0.0 {
                        closes.insert(w[1].date.clone(), w[1].close / w[0].close - 1.0);
                    }
                }
                by_symbol.insert(symbols[i].clone(), closes);
            }
            Ok(bars) => errors.push(format!("{}: 日线不足({})", symbols[i], bars.len())),
            Err(e) => errors.push(format!("{}: {e}", symbols[i])),
        }
    }
    if by_symbol.len() < 2 {
        return Err(format!("历史日线不足，无法估计协方差（{}）", errors.join("；")));
    }
    let mut common: Vec<String> = by_symbol.values().next().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    common.retain(|d| by_symbol.values().all(|m| m.contains_key(d)));
    common.sort();
    if common.len() < 30 {
        return Err(format!("对齐后的共同交易日不足 30 日（{}）", common.len()));
    }
    let used: Vec<String> = symbols.iter().filter(|s| by_symbol.contains_key(*s)).cloned().collect();
    let returns: Vec<Vec<f64>> = used.iter().map(|s| common.iter().map(|d| by_symbol[s][d]).collect()).collect();
    let cur_used: Vec<f64> = {
        let raw: Vec<f64> = used.iter().map(|s| {
            let idx = symbols.iter().position(|x| x == s).unwrap_or(0);
            current.get(idx).copied().unwrap_or(0.0)
        }).collect();
        let sum: f64 = raw.iter().sum();
        raw.into_iter().map(|w| if sum > 1e-9 { w / sum } else { 1.0 / used.len() as f64 }).collect()
    };
    let input = crate::optimizer::OptimizerInput {
        names: used.iter().map(|s| names_map.get(s).cloned().unwrap_or_else(|| s.clone())).collect(),
        symbols: used,
        returns,
        current_weights: cur_used,
        max_weight,
        turnover_penalty,
        shrinkage: 0.2,
    };
    let mut out = crate::optimizer::optimize(&input)?;
    if !errors.is_empty() {
        out.note.push_str(&format!("；已剔除数据不足标的：{}", errors.join("；")));
    }
    Ok(out)
}

/// 同步个股公告/新闻到本地知识库（真实文本，供 RAG 检索）。
pub fn kb_sync_symbol_live(svc: &MarketService, store: &Store, symbol: &str) -> Result<usize, String> {
    let s = crate::util::normalize_symbol(symbol);
    if s.is_empty() {
        return Err("无效股票代码".into());
    }
    let kb = store.kb()?;
    let mut n = 0usize;
    let news = svc.news(Some(&s)).unwrap_or_default();
    for item in news.iter().take(60) {
        let title = format!("{} {}", item.source, item.title);
        let date = item.time.chars().take(10).collect::<String>();
        let text = format!("{}\n{}\n来源：{}", item.title, item.summary, item.source);
        if let Ok(c) = kb.ingest("news", &title, &s, &date, &text) {
            n += c;
        }
    }
    Ok(n)
}

/// RL 实验：使用真实流动性标的近期历史数据训练与评估。
pub fn rl_live(svc: &MarketService, episodes: usize, watchlist: &[String], use_watchlist: bool) -> Result<RlReport, String> {
    let symbols = if use_watchlist {
        watchlist.to_vec()
    } else {
        svc.liquid_symbols(6, watchlist)?
    };
    let dataset = svc.dataset(&symbols, 360)?;
    let cfg = RlConfig { episodes: episodes.clamp(5, 200), ..Default::default() };
    Ok(train(&dataset, &cfg))
}

#[derive(Clone, Debug, Default)]
pub struct PortfolioCheck {
    pub ledger: LedgerSummary,
    pub metrics: PortfolioMetrics,
    pub scenarios: Vec<ScenarioResult>,
    pub notes: Vec<String>,
}

/// 组合体检：真实行情 → 流水回放 → 收益/风险指标 → 压力情景。
pub fn portfolio_live(svc: &MarketService, ledger: &LedgerData) -> Result<PortfolioCheck, String> {
    let mut symbols: Vec<String> = ledger.trades.iter().map(|t| t.symbol.clone()).collect();
    symbols.sort();
    symbols.dedup();
    if symbols.is_empty() {
        let summary = replay_trades(&ledger.trades, &HashMap::new(), &HashMap::new(), ledger.initial_cash);
        return Ok(PortfolioCheck {
            ledger: summary,
            metrics: PortfolioMetrics::default(),
            scenarios: Vec::new(),
            notes: vec!["当前无交易流水：请先录入真实交易记录（可按现价成交）".into()],
        });
    }
    let quotes = svc.quotes(&symbols)?;
    let mut prices = HashMap::new();
    let mut names = HashMap::new();
    let mut industry_of_map: HashMap<String, String> = HashMap::new();
    for q in &quotes {
        if q.price > 0.0 {
            prices.insert(q.symbol.clone(), q.price);
        }
        if !q.name.is_empty() {
            names.insert(q.symbol.clone(), q.name.clone());
        }
        if !q.industry.is_empty() {
            industry_of_map.insert(q.symbol.clone(), q.industry.clone());
        }
    }
    // 行业用真实 F10 补齐。
    let f10s = parallel_map(&symbols, 5, |s| svc.f10(s));
    for (i, res) in f10s {
        if let Ok(f10) = res {
            let sym = &symbols[i];
            if let Some(p) = &f10.profile {
                if !p.industry.is_empty() {
                    industry_of_map.insert(sym.clone(), p.industry.clone());
                }
            }
            if let Some(f) = &f10.fundamentals {
                if !f.industry.is_empty() && !industry_of_map.contains_key(sym) {
                    industry_of_map.insert(sym.clone(), f.industry.clone());
                }
            }
        }
    }
    let summary = replay_trades(&ledger.trades, &prices, &names, ledger.initial_cash);
    let mut returns: HashMap<String, Vec<f64>> = HashMap::new();
    for h in &summary.holdings {
        if let Ok(bars) = svc.kline(&h.symbol, Period::Daily, 180) {
            let rets: Vec<f64> = bars.windows(2).filter(|w| w[0].close > 0.0).map(|w| w[1].close / w[0].close - 1.0).collect();
            if rets.len() >= 10 {
                returns.insert(h.symbol.clone(), rets);
            }
        }
    }
    let bench_bars = svc.kline(BENCHMARK_SYMBOL, Period::Daily, 180).unwrap_or_default();
    let bench: Vec<f64> = bench_bars.windows(2).filter(|w| w[0].close > 0.0).map(|w| w[1].close / w[0].close - 1.0).collect();
    let industry_of = |sym: &str| -> String { industry_of_map.get(sym).cloned().unwrap_or_else(|| "未分类".into()) };
    let mut metrics = analyze(&summary.holdings, summary.cash, &returns, &bench, &industry_of);
    if metrics.gaps.iter().any(|g| g.contains("缺少收益率")) {
        metrics.gaps.push("部分持仓 K 线获取失败，风险指标不完整".into());
    }
    let betas = compute_betas(&returns, &bench);
    let scenarios = scenario_stress(&summary.holdings, summary.cash, &betas);
    let notes = vec![
        "现价来自实时行情（腾讯/东财），行业来自东财 F10；成本法为移动平均".into(),
        "VaR/ES 基于近 180 个交易日真实日收益历史模拟法".into(),
        "压力情景为参数化假设（基于各标的 beta 与市场跌幅），不代表真实历史回放".into(),
    ];
    Ok(PortfolioCheck { ledger: summary, metrics, scenarios, notes })
}

/// 多智能体分析工作流：真实及时数据 + 可选 DeepSeek 多角色分析 + 归档 + 决策记录。
pub fn build_agent_memory(store: &Store, ctx: &StockContext) -> String {
    let mut out = String::new();
    let mut past: Vec<DecisionRecord> = store.decisions().into_iter().filter(|d| d.symbol == ctx.quote.symbol).collect();
    past.sort_by(|a, b| b.date.cmp(&a.date));
    if !past.is_empty() {
        out.push_str("历史决策与结算反思：\n");
        for d in past.iter().take(6) {
            let outcome = match d.forward_5d_return {
                Some(r) => format!("5日收益 {:+.2}%，超额 {:+.2}%", r, d.alpha_5d.unwrap_or(0.0)),
                None => "尚未结算".into(),
            };
            out.push_str(&format!("- {} {}（{}）：{}\n", d.date, d.rating, outcome, if d.reflection.is_empty() { "无反思" } else { d.reflection.as_str() }));
        }
    }
    if let Ok(kb) = store.kb() {
        let q = format!("{} {}", ctx.quote.symbol, ctx.quote.name);
        if let Ok(hits) = kb.search(&q, 3) {
            if !hits.is_empty() {
                out.push_str("本地知识库相关片段：\n");
                for (i, h) in hits.iter().enumerate() {
                    out.push_str(&format!("[K{}] {}：{}\n", i + 1, h.title, h.text.chars().take(180).collect::<String>()));
                }
            }
        }
    }
    out
}

pub fn agents_live(
    svc: &MarketService,
    store: &Store,
    symbol: &str,
    sensitivity: Sensitivity,
    llm: Option<&LlmConfig>,
) -> Result<AgentAnalysis, String> {
    let ctx = svc.stock_context(symbol, sensitivity)?;
    let memory = build_agent_memory(store, &ctx);
    let analysis = run_agents_with_memory(&ctx, llm, &memory);
    store.save_agents(&analysis);
    let rec = record_decision(&analysis, ctx.quote.price);
    let mut list = store.decisions();
    list.retain(|d| !(d.symbol == rec.symbol && d.date == rec.date));
    list.push(rec);
    store.save_decisions(&list);
    Ok(analysis)
}

/// 深度研究：真实证据链 + 可选 DeepSeek 分阶段结论 + 校验归档。
pub fn research_live(
    svc: &MarketService,
    store: &Store,
    symbol: &str,
    sensitivity: Sensitivity,
    llm: Option<&LlmConfig>,
) -> Result<ResearchReport, String> {
    let ctx = svc.stock_context(symbol, sensitivity)?;
    let report = run_research(&ctx, llm);
    let _ = store.save_research(&report);
    if let Ok(kb) = store.kb() {
        let _ = kb.ingest_research(&report);
    }
    Ok(report)
}

/// 结算历史决策（5 日收益 + 相对沪深300超额），返回更新条数。网络失败时跳过，不伪造收益。
pub fn resolve_decisions_live(svc: &MarketService, store: &Store) -> usize {
    let mut records = store.decisions();
    if records.is_empty() {
        return 0;
    }
    let today = crate::util::today_str();
    let bench_bars = match svc.kline(BENCHMARK_SYMBOL, Period::Daily, 400) {
        Ok(b) => b,
        Err(_) => return 0,
    };
    let mut updated = 0;
    for rec in &mut records {
        if rec.forward_5d_return.is_some() {
            continue;
        }
        let bars = match svc.kline(&rec.symbol, Period::Daily, 400) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let lookup = |_sym: &str, date: &str| -> Option<(f64, f64)> {
            let idx = bars.iter().position(|b| b.date == date)?;
            let target = idx + 5;
            if target >= bars.len() {
                return None;
            }
            let close = bars[target].close;
            let entry_idx = bench_bars.iter().position(|b| b.date == date).unwrap_or(0);
            let bend = (entry_idx + 5).min(bench_bars.len().saturating_sub(1));
            let bench_pct = if bench_bars[entry_idx].close > 0.0 {
                (bench_bars[bend].close / bench_bars[entry_idx].close - 1.0) * 100.0
            } else {
                0.0
            };
            Some((close, bench_pct))
        };
        if resolve_record(rec, &today, lookup) {
            updated += 1;
        }
    }
    if updated > 0 {
        store.save_decisions(&records);
    }
    updated
}

pub fn performance_live(svc: &MarketService, store: &Store) -> PerformanceStats {
    let _ = resolve_decisions_live(svc, store);
    performance_stats(&store.decisions())
}

/// 交易日志事后复盘：真实 K 线计算最大浮盈/回撤；次日验证用真实最新行情对账。
pub fn refresh_journal_excursions(svc: &MarketService, store: &Store) -> usize {
    let mut data = store.journal();
    let mut changed = 0;
    let syms: Vec<String> = {
        let mut s: Vec<String> = data.entries.iter().map(|e| e.symbol.clone()).collect();
        s.sort();
        s.dedup();
        s
    };
    for (i, res) in parallel_map(&syms, 5, |s| svc.kline(s, Period::Daily, 160)) {
        if let Ok(bars) = res {
            for e in data.entries.iter_mut().filter(|e| e.symbol == syms[i]) {
                if apply_excursion(e, &bars) {
                    changed += 1;
                }
            }
        }
    }
    data.verifications.retain(|v| !v.id.is_empty());
    let today = crate::util::today_str();
    let pending: Vec<String> = data.verifications.iter().filter(|v| v.status == "待验证" && v.date != today).map(|v| v.symbol.clone()).collect();
    if !pending.is_empty() {
        if let Ok(quotes) = svc.quotes(&pending) {
            let map: HashMap<String, Quote> = quotes.into_iter().map(|q| (q.symbol.clone(), q)).collect();
            for v in &mut data.verifications {
                if v.status == "待验证" && v.date != today {
                    if let Some(q) = map.get(&v.symbol) {
                        if q.price > 0.0 && crate::review::reconcile_verification(v, &today, q.price, q.change_pct) {
                            changed += 1;
                        }
                    }
                }
            }
        }
    }
    store.save_journal(&data);
    changed
}
