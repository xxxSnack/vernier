//! 真实行情服务：按能力分链 + TTL 内存缓存 + 关键数据磁盘缓存 + 统一上下文构建。
//!
//! 不包含任何合成/演示兜底：所有数据源失败时返回明确错误，由界面展示重试提示。

use crate::db::{DbStats, HistorySyncStatus, MarketDb};
use crate::decision::{build_dashboard, DecisionInput};
use crate::domain::*;
use crate::indicators::{chip_distribution, compute_snapshot, sma};
use crate::providers::cache;
use crate::providers::DataHub;
use crate::signal::{evaluate, Sensitivity};
use crate::util::normalize_symbol;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Default)]
pub struct StockContext {
    pub quote: Quote,
    pub bars: Vec<Bar>,
    pub indicators: IndicatorSnapshot,
    pub chip: ChipDistribution,
    pub signal: SignalSummary,
    pub dashboard: DecisionDashboard,
    pub news: Vec<NewsItem>,
    pub sensitivity: Sensitivity,
    pub fundamentals: Option<Fundamentals>,
    pub f10: Option<F10Snapshot>,
    pub flow: Option<MoneyFlow>,
    pub intraday: Option<Intraday>,
    pub reports: Vec<ResearchReportItem>,
    pub announcements: Vec<NewsItem>,
    pub lhb: Option<LhbItem>,
}

pub struct MarketService {
    hub: DataHub,
    db: MarketDb,
    cache_dir: PathBuf,
    proxy: Option<String>,
    read_only: bool,
    quote_cache: Mutex<HashMap<String, (i64, Quote)>>,
    kline_cache: Mutex<HashMap<String, (i64, Vec<Bar>)>>,
    intraday_cache: Mutex<HashMap<String, (i64, Intraday)>>,
    universe_cache: Mutex<Option<(i64, Vec<StockSnapshot>)>>,
    pool_cache: Mutex<Option<(i64, LimitPools)>>,
    board_cache: Mutex<Option<(i64, Vec<BoardInfo>)>>,
    theme_cache: Mutex<Option<(i64, Vec<ThemeInfo>)>>,
    news_cache: Mutex<HashMap<String, (i64, Vec<NewsItem>)>>,
    fast_news_cache: Mutex<Option<(i64, Vec<NewsItem>)>>,
    report_cache: Mutex<HashMap<String, (i64, Vec<ResearchReportItem>)>>,
    lhb_cache: Mutex<HashMap<String, (i64, Vec<LhbItem>)>>,
    f10_cache: Mutex<HashMap<String, (i64, F10Snapshot)>>,
    flow_cache: Mutex<HashMap<String, (i64, MoneyFlow)>>,
    trade_date_cache: Mutex<Option<(i64, String)>>,
    pit_cache: Mutex<HashMap<String, (i64, Vec<PitFinancial>)>>,
    ticks_cache: Mutex<HashMap<String, (i64, TickList)>>,
    auction_cache: Mutex<HashMap<String, (i64, AuctionData)>>,
    north_cache: Mutex<Option<(i64, NorthboundFlow)>>,
    margin_cache: Mutex<Option<(i64, MarginSummary)>>,
    margin_stock_cache: Mutex<HashMap<String, (i64, MarginStock)>>,
    history_status: Mutex<HistorySyncStatus>,
}

const KLINE_FULL: usize = 640;
const UNIVERSE_TTL: i64 = 120;
const POOL_TTL: i64 = 60;
const BOARD_TTL: i64 = 60;
const NEWS_TTL: i64 = 90;
const F10_TTL: i64 = 6 * 3600;
const FLOW_TTL: i64 = 60;
const REPORT_TTL: i64 = 1800;
const LHB_TTL: i64 = 300;
const PIT_TTL: i64 = 6 * 3600;
const TICKS_TTL: i64 = 10;
const AUCTION_TTL: i64 = 20;
const NORTH_TTL: i64 = 60;
const MARGIN_TTL: i64 = 300;

fn tail_bars(bars: &[Bar], n: usize) -> Vec<Bar> {
    if bars.len() <= n {
        bars.to_vec()
    } else {
        bars[bars.len() - n..].to_vec()
    }
}


fn trailing_dividend_per_share(dividends: &[DividendRecord]) -> f64 {
    let today = chrono::Local::now().date_naive();
    let mut ttm = 0.0;
    for d in dividends {
        if d.cash_per_10 <= 0.0 {
            continue;
        }
        if let Ok(ex) = chrono::NaiveDate::parse_from_str(&d.ex_date, "%Y-%m-%d") {
            if ex <= today && (today - ex).num_days() <= 365 {
                ttm += d.cash_per_10 / 10.0;
            }
        } else {
            ttm += d.cash_per_10 / 10.0;
        }
    }
    ttm
}

fn merge_quote_into_fundamentals(f: &mut Fundamentals, q: &Quote) {
    if f.cap <= 0.0 {
        f.cap = q.market_cap;
    }
    if f.float_cap <= 0.0 {
        f.float_cap = q.float_cap;
    }
    if f.pe == 0.0 {
        f.pe = q.pe;
    }
    if f.pb == 0.0 {
        f.pb = q.pb;
    }
    if f.industry.is_empty() {
        f.industry = q.industry.clone();
    }
    if f.ps <= 0.0 && f.cap > 0.0 && f.revenue_ttm > 0.0 {
        f.ps = f.cap / f.revenue_ttm;
    }
    if f.pcf <= 0.0 && f.cap > 0.0 && f.ocf_ttm > 0.0 {
        f.pcf = f.cap / f.ocf_ttm;
    }
}

impl MarketService {
    pub fn new(proxy: Option<&str>, data_dir: &Path) -> Self {
        let cache_dir = data_dir.join("cache");
        let db_path = data_dir.join("vernier.db");
        let db = MarketDb::open(&db_path).unwrap_or_else(|e| {
            eprintln!("打开历史行情数据库失败({}): {e}，回退内存数据库", db_path.display());
            MarketDb::open_in_memory().expect("初始化内存 SQLite 失败")
        });
        Self::with_db(proxy, db, cache_dir, false)
    }

    /// 面向智能体只读工具构建独立数据服务实例：使用独立内存 SQLite 与独立缓存，
    /// 禁止任何磁盘写入（磁盘缓存、K 线 upsert、PIT 入库、历史同步与清理），
    /// 仅允许内存缓存与内存合并。原实例的缓存、数据库与状态完全不受影响。
    pub fn agent_read_only(&self) -> MarketService {
        let db = MarketDb::open_in_memory().expect("初始化内存 SQLite 失败");
        Self::with_db(self.proxy.as_deref(), db, PathBuf::new(), true)
    }

    fn with_db(proxy: Option<&str>, db: MarketDb, cache_dir: PathBuf, read_only: bool) -> Self {
        let history_status = db.build_status(365);
        Self {
            hub: DataHub::new(proxy),
            db,
            cache_dir,
            proxy: proxy.map(|p| p.to_string()),
            read_only,
            quote_cache: Mutex::new(HashMap::new()),
            kline_cache: Mutex::new(HashMap::new()),
            intraday_cache: Mutex::new(HashMap::new()),
            universe_cache: Mutex::new(None),
            pool_cache: Mutex::new(None),
            board_cache: Mutex::new(None),
            theme_cache: Mutex::new(None),
            news_cache: Mutex::new(HashMap::new()),
            fast_news_cache: Mutex::new(None),
            report_cache: Mutex::new(HashMap::new()),
            lhb_cache: Mutex::new(HashMap::new()),
            f10_cache: Mutex::new(HashMap::new()),
            flow_cache: Mutex::new(HashMap::new()),
            trade_date_cache: Mutex::new(None),
            pit_cache: Mutex::new(HashMap::new()),
            ticks_cache: Mutex::new(HashMap::new()),
            auction_cache: Mutex::new(HashMap::new()),
            north_cache: Mutex::new(None),
            margin_cache: Mutex::new(None),
            margin_stock_cache: Mutex::new(HashMap::new()),
            history_status: Mutex::new(history_status),
        }
    }

    pub fn provider_names(&self) -> Vec<&'static str> {
        let mut v = self.hub.quote.names();
        v.extend(self.hub.kline.names());
        v.extend(self.hub.market.names());
        v.extend(self.hub.news.names());
        v.extend(self.hub.fundamentals.names());
        v.sort_unstable();
        v.dedup();
        v
    }

    pub fn data_status(&self) -> Vec<SourceStatus> {
        self.hub.all_statuses()
    }

    pub fn clear_disk_cache(&self) -> Result<usize, String> {
        if self.read_only {
            return Err("只读数据服务禁止清理磁盘缓存".into());
        }
        let n = self.db.cache_clear()?;
        self.quote_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.kline_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.intraday_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.f10_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.flow_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.pit_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.ticks_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.auction_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.north_cache.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.margin_cache.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.margin_stock_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        Ok(n)
    }

    fn disk_get<T: DeserializeOwned>(&self, key: &str) -> Option<(i64, T)> {
        self.db.cache_get(key)
    }

    fn disk_put<T: Serialize>(&self, key: &str, ts: i64, data: &T) {
        if self.read_only {
            return;
        }
        let _ = self.db.cache_put(key, ts, data);
    }

    // ------------------------------------------------------------- 实时行情
    pub fn quotes(&self, symbols: &[String]) -> Result<Vec<Quote>, String> {
        let now = crate::util::now_ts();
        let ttl = cache::quote_ttl();
        let mut requested: Vec<String> = symbols.iter().map(|s| normalize_symbol(s)).filter(|s| !s.is_empty()).collect();
        if requested.is_empty() {
            return Err("股票代码为空".into());
        }
        let mut missing: Vec<String> = Vec::new();
        {
            let cache = self.quote_cache.lock().unwrap_or_else(|e| e.into_inner());
            for s in &requested {
                match cache.get(s) {
                    Some((ts, _)) if now - *ts < ttl => {}
                    _ => missing.push(s.clone()),
                }
            }
        }
        if !missing.is_empty() {
            missing.sort();
            missing.dedup();
            let fetched = self.hub.quote.call(|p| p.quotes(&missing))?;
            let mut cache = self.quote_cache.lock().unwrap_or_else(|e| e.into_inner());
            for q in fetched {
                cache.insert(q.symbol.clone(), (now, q));
            }
        }
        // 按请求顺序返回；缺失的标的不生成任何合成值，仅省略。
        let cache = self.quote_cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for s in requested.drain(..) {
            if !seen.insert(s.clone()) {
                continue;
            }
            if let Some((ts, q)) = cache.get(&s) {
                if now - *ts <= ttl + 5 {
                    out.push(q.clone());
                }
            }
        }
        if out.is_empty() {
            return Err("实时行情源未返回任何标的数据".into());
        }
        Ok(out)
    }

    pub fn quote(&self, symbol: &str) -> Result<Quote, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        self.quotes(std::slice::from_ref(&s))?.into_iter().next().ok_or_else(|| "未获取到该股票行情".to_string())
    }

    pub fn indices(&self) -> Result<Vec<Quote>, String> {
        self.hub.quote.call(|p| p.indices())
    }

    // ------------------------------------------------------------- K 线 / 分时
    /// 指数行情（按代码在指数列表里匹配；避免 000001 与平安银行混淆）。
    pub fn index_quote(&self, code: &str) -> Result<Quote, String> {
        let s = normalize_symbol(code);
        let list = self.indices()?;
        list.into_iter()
            .find(|q| (q.symbol == s && q.is_index) || (q.name.contains(&s) && !s.is_empty()))
            .ok_or_else(|| format!("未找到指数 {code}"))
    }

    pub fn index_kline(&self, code: &str, period: Period, limit: usize) -> Result<Vec<Bar>, String> {
        let s = normalize_symbol(code);
        let key = format!("idx:{}:{:?}:{}", s, period, limit);
        let now = crate::util::now_ts();
        {
            let cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, bars)) = cache.get(&key) {
                if now - *ts < 60 {
                    return Ok(bars.clone());
                }
            }
        }
        let bars = self.hub.kline.call(|p| p.index_kline(&s, period, limit))?;
        let mut cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(key, (now, bars.clone()));
        Ok(bars)
    }

    /// 始终拉取 640 根完整历史并整体缓存（内存 + 磁盘），调用方按需取尾部 limit 根。
    pub fn kline(&self, symbol: &str, period: Period, limit: usize) -> Result<Vec<Bar>, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let want = limit.clamp(2, KLINE_FULL);
        let pkey = period.db_key();
        let key = format!("{s}:{pkey}");
        let now = crate::util::now_ts();
        let ttl = cache::kline_ttl();
        {
            let cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, bars)) = cache.get(&key) {
                if now - *ts < ttl {
                    return Ok(tail_bars(bars, want));
                }
            }
        }
        // 数据库优先：日线在 TTL 内直接返回（保留窗口内的回测/因子/图表都读数据库）；
        // 周/月线需确认根数足够，不足时按需拉取完整历史。
        if let Ok(Some(meta)) = self.db.series_meta(&s, pkey) {
            let sufficient = match period {
                Period::Daily => meta.bar_count > 0,
                _ => meta.bar_count >= want,
            };
            if now - meta.updated_ts < ttl && sufficient {
                if let Ok(bars) = self.db.load_bars(&s, pkey, KLINE_FULL) {
                    if !bars.is_empty() {
                        let mut cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
                        cache.insert(key.clone(), (now, bars.clone()));
                        return Ok(tail_bars(&bars, want));
                    }
                }
            }
        }
        // 网络拉新后与数据库旧历史合并，再按主键 upsert 入库。
        match self.hub.kline.call(|p| p.kline(&s, period, KLINE_FULL)) {
            Ok(fetched) => {
                let fresh = cache::normalize_bars(fetched);
                if fresh.is_empty() {
                    return Err("K线返回为空".into());
                }
                if self.read_only {
                    // 只读实例不落盘也不写数据库：仅与内存中已有的旧 K 线合并后留在内存缓存。
                    let old = {
                        let cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
                        cache.get(&key).map(|(_, bars)| bars.clone()).unwrap_or_default()
                    };
                    let have: std::collections::HashSet<String> = fresh.iter().map(|b| b.date.clone()).collect();
                    let mut merged: Vec<Bar> = old.into_iter().filter(|b| !have.contains(&b.date)).collect();
                    merged.extend(fresh);
                    let result_bars = cache::normalize_bars(merged);
                    {
                        let mut cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
                        cache.insert(key, (now, result_bars.clone()));
                    }
                    return Ok(tail_bars(&result_bars, want));
                }
                let mut merged = Vec::new();
                if let Ok(old) = self.db.load_bars(&s, pkey, KLINE_FULL) {
                    let have: std::collections::HashSet<String> = fresh.iter().map(|b| b.date.clone()).collect();
                    merged.extend(old.into_iter().filter(|b| !have.contains(&b.date)));
                }
                merged.extend(fresh);
                let bars = cache::normalize_bars(merged);
                if let Err(e) = self.db.upsert_bars(&s, pkey, &bars, "eastmoney/tencent") {
                    eprintln!("写入历史行情数据库失败 {s}/{pkey}: {e}");
                }
                let result_bars = self.db.load_bars(&s, pkey, KLINE_FULL).unwrap_or(bars);
                {
                    let mut cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.insert(key, (now, result_bars.clone()));
                }
                Ok(tail_bars(&result_bars, want))
            }
            Err(e) => {
                // 只读实例网络失败时可用内存中已有 K 线回退（不读写磁盘历史库）。
                if self.read_only {
                    let cached = {
                        let cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
                        cache.get(&key).map(|(_, bars)| bars.clone())
                    };
                    if let Some(bars) = cached {
                        if !bars.is_empty() {
                            return Ok(tail_bars(&bars, want));
                        }
                    }
                }
                // 网络失败时以 SQLite 中真实历史数据只读回退。
                if let Ok(bars) = self.db.load_bars(&s, pkey, KLINE_FULL) {
                    if !bars.is_empty() {
                        let mut cache = self.kline_cache.lock().unwrap_or_else(|e| e.into_inner());
                        cache.insert(key, (now, bars.clone()));
                        return Ok(tail_bars(&bars, want));
                    }
                }
                Err(e)
            }
        }
    }

    pub fn intraday(&self, symbol: &str) -> Result<Intraday, String> {
        let s = normalize_symbol(symbol);
        let now = crate::util::now_ts();
        {
            let cache = self.intraday_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.get(&s) {
                if now - *ts < cache::intraday_ttl() {
                    return Ok(data.clone());
                }
            }
        }
        let mut data = self.hub.intraday.call(|p| p.intraday(&s))?;
        if data.prev_close <= 0.0 {
            if let Ok(q) = self.quote(&s) {
                data.prev_close = q.prev_close;
            }
        }
        let mut cache = self.intraday_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(s, (now, data.clone()));
        Ok(data)
    }

    // ------------------------------------------------------------- 全市场 / 板块 / 涨停池
    pub fn universe(&self) -> Result<Vec<StockSnapshot>, String> {
        let now = crate::util::now_ts();
        {
            let cache = self.universe_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, list)) = cache.as_ref() {
                if now - *ts < UNIVERSE_TTL {
                    return Ok(list.clone());
                }
            }
        }
        let disk_cached = self.disk_get::<Vec<StockSnapshot>>("universe_v2");
        if let Some((ts, list)) = &disk_cached {
            if now - *ts < UNIVERSE_TTL {
                let mut cache = self.universe_cache.lock().unwrap_or_else(|e| e.into_inner());
                *cache = Some((*ts, list.clone()));
                return Ok(list.clone());
            }
        }
        let list = match self.hub.market.call(|p| p.universe()) {
            Ok(list) => list,
            Err(e) => {
                if let Some((_, list)) = disk_cached {
                    if !list.is_empty() {
                        let mut cache = self.universe_cache.lock().unwrap_or_else(|e| e.into_inner());
                        *cache = Some((now, list.clone()));
                        return Ok(list);
                    }
                }
                return Err(e);
            }
        };
        {
            let mut cache = self.universe_cache.lock().unwrap_or_else(|e| e.into_inner());
            *cache = Some((now, list.clone()));
        }
        self.disk_put("universe_v2", now, &list);
        Ok(list)
    }

    pub fn market_snapshot(&self) -> Result<Vec<StockSnapshot>, String> {
        self.universe()
    }

    pub fn limit_pools(&self) -> Result<LimitPools, String> {
        let now = crate::util::now_ts();
        {
            let cache = self.pool_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.as_ref() {
                if now - *ts < POOL_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let mut data = self.hub.market.call(|p| p.limit_pools())?;
        // 用真实全市场快照计算跌停家数等（池子缺失字段补全，不构造数据）。
        if data.date.is_empty() {
            data.date = self.trade_date().unwrap_or_default();
        }
        let mut cache = self.pool_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((now, data.clone()));
        Ok(data)
    }

    pub fn limit_up_pool(&self) -> Result<Vec<LimitUpStock>, String> {
        self.limit_pools().map(|p| p.limit_up)
    }

    pub fn boards(&self) -> Result<Vec<BoardInfo>, String> {
        let now = crate::util::now_ts();
        {
            let cache = self.board_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.as_ref() {
                if now - *ts < BOARD_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.boards.call(|p| p.boards())?;
        let mut cache = self.board_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((now, data.clone()));
        Ok(data)
    }

    pub fn themes(&self) -> Result<Vec<ThemeInfo>, String> {
        let now = crate::util::now_ts();
        {
            let cache = self.theme_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.as_ref() {
                if now - *ts < BOARD_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.boards.call(|p| p.themes())?;
        let mut cache = self.theme_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((now, data.clone()));
        Ok(data)
    }

    // ------------------------------------------------------------- 资金流 / 龙虎榜
    pub fn money_flow(&self, symbol: &str) -> Result<MoneyFlow, String> {
        let s = normalize_symbol(symbol);
        let now = crate::util::now_ts();
        {
            let cache = self.flow_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.get(&s) {
                if now - *ts < FLOW_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.flow.call(|p| p.money_flow(&s))?;
        let mut cache = self.flow_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(s, (now, data.clone()));
        Ok(data)
    }

    pub fn lhb_seats(&self, symbol: &str, date: &str) -> Result<Vec<LhbSeat>, String> {
        let s = normalize_symbol(symbol);
        let d = date.chars().take(10).collect::<String>();
        self.hub.news.call(|p| p.lhb_seats(&s, &d))
    }

    pub fn lhb(&self, date: Option<&str>) -> Result<Vec<LhbItem>, String> {
        let key = date.unwrap_or("latest").to_string();
        let now = crate::util::now_ts();
        {
            let cache = self.lhb_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.get(&key) {
                if now - *ts < LHB_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.market.call(|p| p.lhb(date))?;
        let mut cache = self.lhb_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(key, (now, data.clone()));
        Ok(data)
    }

    // ------------------------------------------------------------- 新闻 / 公告 / 研报
    pub fn fast_news(&self) -> Result<Vec<NewsItem>, String> {
        let now = crate::util::now_ts();
        {
            let cache = self.fast_news_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.as_ref() {
                if now - *ts < NEWS_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.news.call(|p| p.fast_news())?;
        let mut cache = self.fast_news_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((now, data.clone()));
        Ok(data)
    }

    pub fn news(&self, symbol: Option<&str>) -> Result<Vec<NewsItem>, String> {
        let key = symbol.map(normalize_symbol).unwrap_or_else(|| "*".into());
        let now = crate::util::now_ts();
        {
            let cache = self.news_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.get(&key) {
                if now - *ts < NEWS_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.news.call(|p| p.news(symbol))?;
        let mut cache = self.news_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(key, (now, data.clone()));
        Ok(data)
    }

    pub fn announcements(&self, symbol: Option<&str>) -> Result<Vec<NewsItem>, String> {
        self.hub.news.call(|p| p.announcements(symbol))
    }

    pub fn reports(&self, symbol: Option<&str>, kind: &str) -> Result<Vec<ResearchReportItem>, String> {
        let key = format!("{}:{}", kind, symbol.unwrap_or("*"));
        let now = crate::util::now_ts();
        {
            let cache = self.report_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.get(&key) {
                if now - *ts < REPORT_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let data = self.hub.news.call(|p| p.reports(symbol, kind))?;
        let mut cache = self.report_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(key, (now, data.clone()));
        Ok(data)
    }

    // ------------------------------------------------------------- F10 / 搜索
    pub fn f10(&self, symbol: &str) -> Result<F10Snapshot, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let now = crate::util::now_ts();
        {
            let cache = self.f10_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, data)) = cache.get(&s) {
                if now - *ts < F10_TTL {
                    return Ok(data.clone());
                }
            }
        }
        let disk_cached = self.disk_get::<F10Snapshot>(&format!("f10_{s}"));
        if let Some((ts, snapshot)) = &disk_cached {
            if now - *ts < F10_TTL {
                let mut cache = self.f10_cache.lock().unwrap_or_else(|e| e.into_inner());
                cache.insert(s.clone(), (*ts, snapshot.clone()));
                return Ok(snapshot.clone());
            }
        }
        let mut data = match self.hub.fundamentals.call(|p| p.f10(&s)) {
            Ok(data) => data,
            Err(e) => {
                if let Some((_, snapshot)) = disk_cached {
                    let mut cache = self.f10_cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.insert(s.clone(), (now, snapshot.clone()));
                    return Ok(snapshot);
                }
                return Err(e);
            }
        };
        if let Some(f) = data.fundamentals.as_mut() {
            if f.cap <= 0.0 || f.pe == 0.0 || f.pb == 0.0 || f.div_yield <= 0.0 {
                if let Ok(q) = self.quote(&s) {
                    merge_quote_into_fundamentals(f, &q);
                    if f.div_yield <= 0.0 && q.price > 0.0 {
                        let dps = trailing_dividend_per_share(&data.dividends);
                        if dps > 0.0 {
                            f.div_yield = dps / q.price * 100.0;
                        }
                    }
                }
            }
        }
        self.disk_put(&format!("f10_{s}"), now, &data);
        {
            let mut cache = self.f10_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.insert(s, (now, data.clone()));
        }
        Ok(data)
    }

    pub fn fundamentals(&self, symbol: &str) -> Result<Fundamentals, String> {
        self.f10(symbol)?.fundamentals.ok_or_else(|| "F10 未返回基本面数据".to_string())
    }

    // ------------------------------------------------------------- PIT 财务 / 逐笔 / 竞价 / 北向 / 两融
    /// 历史财务报告（PIT）：SQLite 优先，缺失或过期时从东财拉取并入库。
    pub fn pit_financials(&self, symbol: &str, force: bool) -> Result<Vec<PitFinancial>, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let now = crate::util::now_ts();
        if !force {
            if let Some((ts, data)) = self.pit_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&s).cloned() {
                if now - ts < PIT_TTL {
                    return Ok(data);
                }
            }
            if let Some((ts, data)) = self.disk_get::<Vec<PitFinancial>>(&format!("pit_v1_{s}")) {
                if now - ts < PIT_TTL * 4 {
                    self.pit_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(s.clone(), (now, data.clone()));
                    return Ok(data);
                }
            }
            let stored = self.db.load_pit_financials(&s, 60).unwrap_or_default();
            if !stored.is_empty() {
                self.pit_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(s.clone(), (now - PIT_TTL + 120, stored.clone()));
                return Ok(stored);
            }
        }
        let fetched = self.hub.fundamentals.call(|p| p.financial_history(&s, 40))?;
        if !self.read_only {
            let _ = self.db.upsert_pit_financials(&s, &fetched);
        }
        self.disk_put(&format!("pit_v1_{s}"), now, &fetched);
        self.pit_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(s.clone(), (now, fetched.clone()));
        Ok(fetched)
    }

    /// 只读 SQLite 的 PIT 财务（不发起网络），用于回测数据集构建。
    pub fn pit_financials_cached(&self, symbol: &str) -> Vec<PitFinancial> {
        let s = normalize_symbol(symbol);
        if let Some((_, data)) = self.pit_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&s).cloned() {
            if !data.is_empty() {
                return data;
            }
        }
        self.db.load_pit_financials(&s, 60).unwrap_or_default()
    }

    /// 时点查询：返回 date 当日可见的最新财务报告。
    pub fn pit_asof(&self, symbol: &str, date: &str) -> Result<Option<PitFinancial>, String> {
        let s = normalize_symbol(symbol);
        let reports = self.db.load_pit_financials(&s, 80)?;
        Ok(reports
            .into_iter()
            .filter(|r| {
                let notice = if r.notice_date.is_empty() { &r.report_date } else { &r.notice_date };
                notice.as_str() <= date
            })
            .max_by(|a, b| a.report_date.cmp(&b.report_date)))
    }

    /// 当日逐笔成交（最新 limit 笔）。
    pub fn ticks(&self, symbol: &str, limit: usize) -> Result<TickList, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let now = crate::util::now_ts();
        if let Some((ts, data)) = self.ticks_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&s).cloned() {
            if now - ts < TICKS_TTL && data.ticks.len() >= limit.min(10000) {
                let mut trimmed = data;
                let start = trimmed.ticks.len().saturating_sub(limit.max(1));
                trimmed.ticks = trimmed.ticks[start..].to_vec();
                return Ok(trimmed);
            }
        }
        let data = self.hub.market.call(|p| p.ticks(&s, limit))?;
        let start = data.ticks.len().saturating_sub(limit.max(1));
        let cached = data.clone();
        let result = TickList { ticks: data.ticks[start..].to_vec(), ..data };
        self.ticks_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(s, (now, cached));
        Ok(result)
    }

    /// 当日集合竞价快照（09:15-09:25）。
    pub fn auction(&self, symbol: &str) -> Result<AuctionData, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let now = crate::util::now_ts();
        if let Some((ts, data)) = self.auction_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&s).cloned() {
            if now - ts < AUCTION_TTL {
                return Ok(data);
            }
        }
        let data = self.hub.market.call(|p| p.auction(&s))?;
        self.auction_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(s, (now, data.clone()));
        Ok(data)
    }

    /// 北向资金（沪股通 + 深股通实时净流入与历史明细）。
    pub fn northbound(&self) -> Result<NorthboundFlow, String> {
        let now = crate::util::now_ts();
        if let Some((ts, data)) = self.north_cache.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            if now - ts < NORTH_TTL {
                return Ok(data);
            }
        }
        let data = self.hub.market.call(|p| p.northbound())?;
        *self.north_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, data.clone()));
        Ok(data)
    }

    /// 全市场两融汇总。
    pub fn margin_summary(&self) -> Result<MarginSummary, String> {
        let now = crate::util::now_ts();
        if let Some((ts, data)) = self.margin_cache.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            if now - ts < MARGIN_TTL {
                return Ok(data);
            }
        }
        let data = self.hub.market.call(|p| p.margin_market())?;
        *self.margin_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, data.clone()));
        Ok(data)
    }

    /// 个股两融数据。
    pub fn margin_stock(&self, symbol: &str) -> Result<MarginStock, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let now = crate::util::now_ts();
        if let Some((ts, data)) = self.margin_stock_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&s).cloned() {
            if now - ts < MARGIN_TTL {
                return Ok(data);
            }
        }
        let data = self.hub.market.call(|p| p.margin_stock(&s))?;
        self.margin_stock_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(s, (now, data.clone()));
        Ok(data)
    }

    pub fn search_stocks(&self, query: &str) -> Result<Vec<StockSnapshot>, String> {
        let q = query.trim();
        let qn = normalize_symbol(q);
        let mut local = Vec::new();
        if let Ok(list) = self.universe() {
            local = list
                .into_iter()
                .filter(|s| s.symbol.contains(qn.as_str()) && !qn.is_empty() || s.name.contains(q))
                .take(15)
                .collect();
        }
        if !local.is_empty() {
            return Ok(local);
        }
        self.hub.market.call(|p| p.search_stocks(query))
    }

    // ------------------------------------------------------------- 历史行情数据库
    pub fn db_stats(&self) -> Result<DbStats, String> {
        self.db.stats()
    }

    pub fn history_sync_status(&self, history_days: u32) -> HistorySyncStatus {
        let st = self.history_status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if st.running {
            return st;
        }
        self.db.build_status(history_days)
    }

    /// 全市场历史日 K 同步入 SQLite。`history_days` 为保留自然日数，已当日同步且天数一致时跳过。
    pub fn sync_history(&self, history_days: u32, force: bool) -> Result<HistorySyncStatus, String> {
        if self.read_only {
            return Err("只读数据服务禁止同步历史行情".into());
        }
        let days = history_days.clamp(30, 3650);
        let today = cache::today_prefix();
        // 一次性迁移旧版 JSON 月缓存并清理旧 JSON 缓存文件。
        let _ = self.db.import_legacy_cache_dir(&self.cache_dir);
        {
            let st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
            if st.running {
                return Err("历史行情同步中".into());
            }
        }
        if !force {
            let last_at = self.db.meta_get("history_updated_at").unwrap_or_default();
            let last_days = self.db.meta_get("history_days").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let existing = self.db.stats().unwrap_or_default();
            if last_at.starts_with(&today) && last_days == days && existing.daily_bars > 0 {
                return Ok(self.db.build_status(days));
            }
        }
        {
            let mut st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
            st.running = true;
            st.total = 0;
            st.done = 0;
            st.ok = 0;
            st.failed = 0;
            st.history_days = days;
            st.updated_at = String::new();
            st.message = "正在获取全市场股票列表…".into();
        }
        let universe = match self.universe() {
            Ok(v) => v,
            Err(e) => {
                let mut st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
                st.running = false;
                st.message = format!("全市场列表获取失败：{e}");
                return Err(e);
            }
        };
        let mut symbols: Vec<String> = universe.into_iter().map(|s| s.symbol).filter(|s| !s.is_empty()).collect();
        symbols.sort();
        symbols.dedup();
        let total = symbols.len();
        {
            let mut st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
            st.total = total;
            st.message = format!("同步全市场历史日K 0/{total}");
        }
        let cutoff = cache::retention_cutoff(days);
        let fetch_limit = cache::fetch_limit_for_days(days);
        let workers = 12usize;
        let chunk = ((total + workers - 1) / workers).max(1);
        std::thread::scope(|scope| {
            for w in 0..workers {
                let start = w * chunk;
                if start >= symbols.len() {
                    break;
                }
                let end = (start + chunk).min(symbols.len());
                let slice = &symbols[start..end];
                let cutoff_ref = cutoff.as_str();
                scope.spawn(move || {
                    for sym in slice {
                        let res = self.hub.kline.call(|p| p.kline(sym, Period::Daily, fetch_limit));
                        let ok = match res {
                            Ok(bars) => {
                                let rows = cache::normalize_bars(
                                    bars.into_iter().filter(|b| b.date.as_str() >= cutoff_ref).collect(),
                                );
                                if rows.is_empty() {
                                    false
                                } else {
                                    self.db.upsert_bars(sym, "daily", &rows, "eastmoney/tencent").is_ok()
                                }
                            }
                            Err(_) => false,
                        };
                        let mut st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
                        st.done += 1;
                        if ok {
                            st.ok += 1;
                        } else {
                            st.failed += 1;
                        }
                        if st.done % 25 == 0 || st.done == st.total {
                            st.message = format!("同步全市场历史日K {}/{}", st.done, st.total);
                        }
                    }
                });
            }
        });
        // 日线按保留天数清理超出窗口的数据；周/月线数据量小，保留全部可得历史。
        let _ = self.db.delete_bars_before("daily", &cutoff);
        let stats = self.db.stats().unwrap_or_default();
        let (failed, succeeded) = {
            let st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
            (st.failed, st.ok)
        };
        if succeeded == 0 && total > 0 {
            let mut st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
            st.message = "全市场历史日K同步失败：数据源不可用".into();
            return Err(st.message.clone());
        }
        let now_text = crate::util::now_str();
        if stats.daily_bars == 0 {
            let mut st = self.history_status.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
            st.message = "未获取到历史日K数据".into();
            return Err("未获取到历史日K数据".into());
        }
        let _ = self.db.meta_set("history_updated_at", &now_text);
        let _ = self.db.meta_set("history_days", &days.to_string());
        let _ = self.db.meta_set("history_total", &total.to_string());
        let _ = self.db.meta_set("history_ok", &stats.stock_count.to_string());
        let _ = self.db.meta_set("history_failed", &failed.to_string());
        self.db.checkpoint();
        let mut st = self.db.build_status(days);
        st.running = false;
        st.total = total;
        st.done = total;
        st.ok = stats.stock_count;
        st.failed = failed;
        st.updated_at = now_text;
        st.history_days = days;
        st.message = if failed > 0 {
            format!("已入库 {} 只股票、{} 条日K（{} 只失败/无数据）", stats.stock_count, stats.daily_bars, failed)
        } else {
            format!("已入库 {} 只股票、{} 条日K（保留 {} 天）", stats.stock_count, stats.daily_bars, days)
        };
        *self.history_status.lock().unwrap_or_else(|e| e.into_inner()) = st.clone();
        Ok(st)
    }

    pub fn trade_date(&self) -> Result<String, String> {
        let now = crate::util::now_ts();
        {
            let cache = self.trade_date_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, d)) = cache.as_ref() {
                if now - *ts < 300 {
                    return Ok(d.clone());
                }
            }
        }
        let d = self.hub.market.call(|p| p.trade_date())?;
        let mut cache = self.trade_date_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((now, d.clone()));
        Ok(d)
    }

    // ------------------------------------------------------------- 统一上下文
    /// 构建统一分析上下文：实时行情 + 真实K线 + 指标 + 筹码 + 信号 + 决策 + F10/资金/分时/新闻公告研报。
    /// 各子请求并行，主行情失败则整体失败；辅助数据失败以 None/空列表显式呈现。
    pub fn stock_context(&self, symbol: &str, sensitivity: Sensitivity) -> Result<StockContext, String> {
        let s = normalize_symbol(symbol);
        if s.is_empty() {
            return Err("无效股票代码".into());
        }
        let (quote_res, bars_res, f10_res, flow_res, intra_res, news_res, ann_res, rep_res, lhb_res) = std::thread::scope(|scope| {
            let h1 = scope.spawn(|| self.quote(&s));
            let h2 = scope.spawn(|| self.kline(&s, Period::Daily, KLINE_FULL));
            let h3 = scope.spawn(|| self.f10(&s));
            let h4 = scope.spawn(|| self.money_flow(&s));
            let h5 = scope.spawn(|| self.intraday(&s));
            let h6 = scope.spawn(|| self.hub.news.call(|p| p.stock_news(&s)));
            let h7 = scope.spawn(|| self.announcements(Some(&s)));
            let h8 = scope.spawn(|| self.reports(Some(&s), "stock"));
            let h9 = scope.spawn(|| self.lhb(None));
            (
                h1.join().unwrap_or_else(|_| Err("行情线程异常".into())),
                h2.join().unwrap_or_else(|_| Err("K线线程异常".into())),
                h3.join().unwrap_or_else(|_| Err("F10 线程异常".into())),
                h4.join().unwrap_or_else(|_| Err("资金流线程异常".into())),
                h5.join().unwrap_or_else(|_| Err("分时线程异常".into())),
                h6.join().unwrap_or_else(|_| Err("新闻线程异常".into())),
                h7.join().unwrap_or_else(|_| Err("公告线程异常".into())),
                h8.join().unwrap_or_else(|_| Err("研报线程异常".into())),
                h9.join().unwrap_or_else(|_| Err("龙虎榜线程异常".into())),
            )
        });
        let quote = quote_res?;
        let bars = bars_res?;
        if bars.len() < 20 {
            return Err(format!("{} K线样本仅 {} 根，无法计算技术指标", s, bars.len()));
        }
        let indicators = compute_snapshot(&bars);
        let chip = chip_distribution(&bars, 120);
        let name = if quote.name.is_empty() { s.clone() } else { quote.name.clone() };
        let signal = evaluate(&bars, &s, &name, sensitivity);
        let mut news = news_res.unwrap_or_default();
        let announcements = ann_res.unwrap_or_default();
        for a in &announcements {
            if !news.iter().any(|n| n.title == a.title) {
                news.push(a.clone());
            }
        }
        news.sort_by(|a, b| b.time.cmp(&a.time));
        let f10 = f10_res.ok();
        let mut fundamentals = f10.as_ref().and_then(|f| f.fundamentals.clone());
        if let Some(f) = fundamentals.as_mut() {
            merge_quote_into_fundamentals(f, &quote);
        }
        let dashboard = build_dashboard(DecisionInput {
            quote: &quote,
            bars: &bars,
            ind: &indicators,
            chip: &chip,
            signal: &signal,
            news: &news,
        });
        let mut intraday = intra_res.ok();
        if let Some(i) = intraday.as_mut() {
            if i.prev_close <= 0.0 {
                i.prev_close = quote.prev_close;
            }
        }
        let lhb = lhb_res.ok().and_then(|list| list.into_iter().find(|x| x.symbol == s));
        Ok(StockContext {
            quote,
            bars,
            indicators,
            chip,
            signal,
            dashboard,
            news,
            sensitivity,
            fundamentals,
            f10,
            flow: flow_res.ok(),
            intraday,
            reports: rep_res.unwrap_or_default(),
            announcements,
            lhb,
        })
    }


    /// 盘中轻量刷新：仅更新行情、日 K、分时并重算指标/信号/仪表盘，复用已缓存的 F10/新闻/研报。
    pub fn quick_refresh(&self, existing: &StockContext, sensitivity: Sensitivity) -> Result<StockContext, String> {
        let s = existing.quote.symbol.clone();
        let (quote_res, bars_res, intra_res) = std::thread::scope(|scope| {
            let h1 = scope.spawn(|| self.quote(&s));
            let h2 = scope.spawn(|| self.kline(&s, Period::Daily, KLINE_FULL));
            let h3 = scope.spawn(|| self.intraday(&s));
            (
                h1.join().unwrap_or_else(|_| Err("行情线程异常".into())),
                h2.join().unwrap_or_else(|_| Err("K线线程异常".into())),
                h3.join().unwrap_or_else(|_| Err("分时线程异常".into())),
            )
        });
        let mut ctx = existing.clone();
        if let Ok(q) = quote_res {
            if q.symbol == ctx.quote.symbol && q.price > 0.0 {
                ctx.quote = q;
            }
        }
        if let Ok(bars) = bars_res {
            if bars.len() >= 2 {
                ctx.bars = bars;
                ctx.indicators = compute_snapshot(&ctx.bars);
                ctx.chip = chip_distribution(&ctx.bars, 120);
                let name = if ctx.quote.name.is_empty() { s.clone() } else { ctx.quote.name.clone() };
                ctx.signal = evaluate(&ctx.bars, &s, &name, sensitivity);
                ctx.dashboard = build_dashboard(DecisionInput {
                    quote: &ctx.quote,
                    bars: &ctx.bars,
                    ind: &ctx.indicators,
                    chip: &ctx.chip,
                    signal: &ctx.signal,
                    news: &ctx.news,
                });
            }
        }
        if let Ok(mut intraday) = intra_res {
            if intraday.prev_close <= 0.0 {
                intraday.prev_close = ctx.quote.prev_close;
            }
            ctx.intraday = Some(intraday);
        }
        ctx.sensitivity = sensitivity;
        Ok(ctx)
    }

    /// 并行构建多只股票上下文（自选信号矩阵、组合行业补全等）。
    pub fn stock_contexts(&self, symbols: &[String], sensitivity: Sensitivity) -> Vec<(String, Result<StockContext, String>)> {
        let mut syms: Vec<String> = symbols.iter().map(|s| normalize_symbol(s)).filter(|s| !s.is_empty()).collect();
        syms.sort();
        syms.dedup();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for s in &syms {
                let s = s.clone();
                handles.push(scope.spawn(move || {
                    let r = self.stock_context(&s, sensitivity);
                    (s, r)
                }));
            }
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        })
    }

    /// 由真实 K 线 + 真实 F10 构造回测/RL 数据集（并行拉取）。
    pub fn dataset(&self, symbols: &[String], bars_limit: usize) -> Result<Dataset, String> {
        let mut syms: Vec<String> = symbols.iter().map(|s| normalize_symbol(s)).filter(|s| !s.is_empty()).collect();
        syms.sort();
        syms.dedup();
        if syms.len() < 2 {
            return Err("回测至少需要 2 只标的的真实历史数据".into());
        }
        let limit = bars_limit.clamp(120, 640);
        let results: Vec<Result<StockSeries, String>> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for sym in &syms {
                let sym = sym.clone();
                handles.push(scope.spawn(move || -> Result<StockSeries, String> {
                    let bars = self.kline(&sym, Period::Daily, limit)?;
                    if bars.len() < 60 {
                        return Err(format!("{sym}: K线样本不足({})", bars.len()));
                    }
                    let f10 = self.f10(&sym)?;
                    let mut fundamentals = f10.fundamentals.ok_or_else(|| format!("{sym}: 无基本面数据"))?;
                    if let Ok(q) = self.quote(&sym) {
                        merge_quote_into_fundamentals(&mut fundamentals, &q);
                    }
                    let name = f10.profile.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| sym.clone());
                    if fundamentals.industry.is_empty() {
                        fundamentals.industry = f10.profile.as_ref().map(|p| p.industry.clone()).unwrap_or_default();
                    }
                    let pit = self.pit_financials_cached(&sym);
                    let series_symbol = sym;
                    Ok(StockSeries { symbol: series_symbol, name, bars, fundamentals, pit })
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("数据线程异常".into()))).collect()
        });
        let mut series: Vec<StockSeries> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for r in results {
            match r {
                Ok(s) => series.push(s),
                Err(e) => errors.push(e),
            }
        }
        if series.len() < 2 {
            return Err(format!("真实历史数据不足（成功 {}，失败：{}）", series.len(), errors.join("；")));
        }
        let mut dates: Vec<String> = series.iter().flat_map(|s| s.bars.iter().map(|b| b.date.clone())).collect();
        dates.sort();
        dates.dedup();
        let first = series[0].bars.first().map(|b| b.date.clone()).unwrap_or_default();
        let last = series[0].bars.last().map(|b| b.date.clone()).unwrap_or_default();
        Ok(Dataset {
            id: "real".into(),
            name: format!("真实行情（{} 只，{} ~ {}，前复权日K，F10 最新报告）", series.len(), first, last),
            source: "SQLite 历史行情数据库（eastmoney/tencent 实时增量）".into(),
            series,
            calendar: dates,
        })
    }

    /// 回测/RL 标的池：按流通市值四档（大盘/中盘/小盘/微盘）分层，各取流动性最好的标的轮转，
    /// 兼顾小市值、低波、质量等不同风格策略的真实可交易样本。
    pub fn liquid_symbols(&self, n: usize, exclude: &[String]) -> Result<Vec<String>, String> {
        let universe = self.universe()?;
        let active: Vec<StockSnapshot> = universe
            .into_iter()
            .filter(|s| s.price > 0.0 && s.amount > 20_000_000.0 && !s.st && !exclude.contains(&s.symbol))
            .collect();
        if active.len() < 2 {
            return Err("全市场快照中可交易股票不足".into());
        }
        let tiers: [Box<dyn Fn(&StockSnapshot) -> bool>; 4] = [
            Box::new(|s| s.float_cap > 5e10),
            Box::new(|s| s.float_cap > 1.5e10 && s.float_cap <= 5e10),
            Box::new(|s| s.float_cap > 5e9 && s.float_cap <= 1.5e10),
            Box::new(|s| s.float_cap > 0.0 && s.float_cap <= 5e9),
        ];
        let mut buckets: Vec<Vec<StockSnapshot>> = Vec::new();
        for pred in &tiers {
            let mut b: Vec<StockSnapshot> = active.iter().filter(|s| pred(s)).cloned().collect();
            b.sort_by(|x, y| y.amount.partial_cmp(&x.amount).unwrap_or(std::cmp::Ordering::Equal));
            buckets.push(b);
        }
        let target = n.max(2);
        let mut picked: Vec<String> = Vec::new();
        let mut idx = [0usize; 4];
        while picked.len() < target {
            let mut progressed = false;
            for b in 0..4 {
                if picked.len() >= target {
                    break;
                }
                while idx[b] < buckets[b].len() {
                    let cand = buckets[b][idx[b]].symbol.clone();
                    idx[b] += 1;
                    if !picked.contains(&cand) {
                        picked.push(cand);
                        progressed = true;
                        break;
                    }
                }
            }
            if !progressed {
                break;
            }
        }
        if picked.len() < target {
            let mut rest: Vec<StockSnapshot> = active.into_iter().filter(|s| !picked.contains(&s.symbol)).collect();
            rest.sort_by(|x, y| y.amount.partial_cmp(&x.amount).unwrap_or(std::cmp::Ordering::Equal));
            for s in rest {
                if picked.len() >= target {
                    break;
                }
                picked.push(s.symbol);
            }
        }
        if picked.len() < 2 {
            return Err("全市场快照中可交易股票不足".into());
        }
        Ok(picked)
    }

    /// 回测标的池：若策略带市值/板块硬过滤，先在全市场快照里按该过滤条件取流动性最好的 N 只，
    /// 避免四档分层池只命中 1–2 只小盘/红利股而让策略退化为买入持有；无硬过滤时沿用分层池。
    pub fn liquid_symbols_for(&self, n: usize, exclude: &[String], filters: &[FilterRule]) -> Result<Vec<String>, String> {
        let mut min_cap: Option<f64> = None;
        let mut max_cap: Option<f64> = None;
        let mut min_float: Option<f64> = None;
        let mut max_float: Option<f64> = None;
        let mut main_only = false;
        let mut gem_only = false;
        let mut exclude_st = false;
        let mut exclude_loss = false;
        for f in filters {
            match f {
                FilterRule::MinCap(v) => min_cap = Some(min_cap.map(|x: f64| x.max(*v)).unwrap_or(*v)),
                FilterRule::MinFloatCap(v) => min_float = Some(min_float.map(|x: f64| x.max(*v)).unwrap_or(*v)),
                FilterRule::MaxCap(v) => max_cap = Some(max_cap.map(|x: f64| x.min(*v)).unwrap_or(*v)),
                FilterRule::MaxFloatCap(v) => max_float = Some(max_float.map(|x: f64| x.min(*v)).unwrap_or(*v)),
                FilterRule::BoardMainOnly => main_only = true,
                FilterRule::BoardGemOnly => gem_only = true,
                FilterRule::ExcludeSt => exclude_st = true,
                FilterRule::ExcludeLoss => exclude_loss = true,
                _ => {}
            }
        }
        if min_cap.is_none() && max_cap.is_none() && min_float.is_none() && max_float.is_none() && !main_only && !gem_only && !exclude_st && !exclude_loss {
            return self.liquid_symbols(n, exclude);
        }
        let universe = self.universe()?;
        let mut active: Vec<StockSnapshot> = universe
            .into_iter()
            .filter(|s| {
                let board = Board::from_symbol(&s.symbol);
                s.price > 0.0
                    && s.amount > 20_000_000.0
                    && !exclude.contains(&s.symbol)
                    && !(exclude_st && s.st)
                    && (!exclude_loss || (s.pe > 0.0 && s.pe.is_finite()))
                    && min_cap.map(|v| s.market_cap >= v).unwrap_or(true)
                    && max_cap.map(|v| s.market_cap > 0.0 && s.market_cap <= v).unwrap_or(true)
                    && min_float.map(|v| s.float_cap >= v).unwrap_or(true)
                    && max_float.map(|v| s.float_cap > 0.0 && s.float_cap <= v).unwrap_or(true)
                    && (!main_only || board == Board::Main)
                    && (!gem_only || board == Board::Gem)
            })
            .collect();
        active.sort_by(|x, y| y.amount.partial_cmp(&x.amount).unwrap_or(std::cmp::Ordering::Equal));
        active.truncate(n.max(2));
        if active.len() < 2 {
            return Err("按策略硬过滤后，可交易股票不足 2 只".into());
        }
        Ok(active.into_iter().map(|s| s.symbol).collect())
    }

    pub fn sma_of(&self, bars: &[Bar], n: usize) -> Vec<f64> {
        sma(&bars.iter().map(|b| b.close).collect::<Vec<_>>(), n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{MarketDataProvider, ProviderChain};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct StubKline {
        calls: Arc<AtomicUsize>,
        bars: Vec<Bar>,
    }

    impl MarketDataProvider for StubKline {
        fn name(&self) -> &'static str {
            "stub-kline"
        }

        fn kline(&self, _symbol: &str, _period: Period, _limit: usize) -> Result<Vec<Bar>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.bars.clone())
        }
    }

    struct StubPit {
        calls: Arc<AtomicUsize>,
        reports: Vec<PitFinancial>,
    }

    impl MarketDataProvider for StubPit {
        fn name(&self) -> &'static str {
            "stub-pit"
        }

        fn financial_history(&self, _symbol: &str, _limit: usize) -> Result<Vec<PitFinancial>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.reports.clone())
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vernier_service_{tag}_{}_{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sample_bar(date: &str, close: f64) -> Bar {
        Bar {
            date: date.into(),
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: close * 100.0,
            turnover: 0.0,
            change_pct: 0.0,
            amplitude: 0.0,
            volume_ratio: 0.0,
        }
    }

    fn snapshot_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for entry in rd.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, &mut out);
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    #[test]
    fn agent_read_only_has_no_disk_writes_and_keeps_original_isolated() {
        let dir = temp_dir("readonly");
        let normal = MarketService::new(None, &dir);
        let mut ro = normal.agent_read_only();
        // 原实例可正常写缓存；只读实例忽略磁盘缓存写入且看不到原实例数据。
        normal.disk_put("probe_key", 123, &vec![1, 2, 3]);
        assert!(normal.db.cache_get::<Vec<i32>>("probe_key").is_some());
        assert!(ro.db.cache_get::<Vec<i32>>("probe_key").is_none());
        ro.disk_put("probe_key", 456, &vec![9]);
        assert!(ro.db.cache_get::<Vec<i32>>("probe_key").is_none());
        assert_eq!(normal.db.cache_get::<Vec<i32>>("probe_key").unwrap().0, 123);
        assert!(ro.clear_disk_cache().is_err());
        assert!(normal.db.cache_get::<Vec<i32>>("probe_key").is_some());
        assert!(ro.sync_history(365, true).is_err());
        drop(normal);

        // 后续所有只读实例操作均不得改变数据目录中的任何文件。
        let before = snapshot_files(&dir);
        let klines = Arc::new(AtomicUsize::new(0));
        ro.hub.kline = ProviderChain::new(
            "kline",
            vec![Box::new(StubKline { calls: klines.clone(), bars: vec![sample_bar("2026-12-25", 10.5)] })],
        );
        let pit = Arc::new(AtomicUsize::new(0));
        ro.hub.fundamentals = ProviderChain::new(
            "fundamentals",
            vec![Box::new(StubPit {
                calls: pit.clone(),
                reports: vec![PitFinancial {
                    symbol: "600519".into(),
                    report_date: "2026-09-30".into(),
                    notice_date: "2026-10-25".into(),
                    revenue: 100.0,
                    ..Default::default()
                }],
            })],
        );
        assert_eq!(ro.kline("600519", Period::Daily, 10).unwrap().len(), 1);
        assert_eq!(ro.pit_financials("600519", false).unwrap().len(), 1);
        assert!(ro.pit_financials_cached("600519").len() == 1);
        assert!(ro.pit_asof("600519", "2026-12-31").unwrap().is_none());
        assert!(ro.sync_history(365, true).is_err());
        assert!(ro.clear_disk_cache().is_err());
        assert_eq!(klines.load(Ordering::SeqCst), 1);
        assert_eq!(pit.load(Ordering::SeqCst), 1);
        drop(ro);
        assert_eq!(snapshot_files(&dir), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_read_only_kline_merges_in_memory_without_upsert() {
        let dir = temp_dir("kline");
        let normal = MarketService::new(None, &dir);
        let mut ro = normal.agent_read_only();
        let calls = Arc::new(AtomicUsize::new(0));
        ro.hub.kline = ProviderChain::new(
            "kline",
            vec![Box::new(StubKline { calls: calls.clone(), bars: vec![sample_bar("2026-12-25", 10.5)] })],
        );
        // 模拟内存中已有但已过期的旧 K 线，验证只读实例会合并而非写入数据库。
        ro.kline_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("600519:daily".into(), (0, vec![sample_bar("2026-12-24", 10.0)]));
        let bars = ro.kline("600519", Period::Daily, 10).unwrap();
        let dates: Vec<&str> = bars.iter().map(|b| b.date.as_str()).collect();
        assert_eq!(dates, vec!["2026-12-24", "2026-12-25"]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(ro.db.load_bars("600519", "daily", KLINE_FULL).unwrap().is_empty());
        assert!(normal.db.load_bars("600519", "daily", KLINE_FULL).unwrap().is_empty());
        // 第二次命中内存缓存，不再拉取。
        assert_eq!(ro.kline("600519", Period::Daily, 10).unwrap().len(), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(ro);
        drop(normal);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normal_path_still_upserts_kline_and_pit() {
        let dir = temp_dir("normal");
        let mut normal = MarketService::new(None, &dir);
        let kline_calls = Arc::new(AtomicUsize::new(0));
        normal.hub.kline = ProviderChain::new(
            "kline",
            vec![Box::new(StubKline { calls: kline_calls.clone(), bars: vec![sample_bar("2026-12-25", 10.5)] })],
        );
        let pit_calls = Arc::new(AtomicUsize::new(0));
        normal.hub.fundamentals = ProviderChain::new(
            "fundamentals",
            vec![Box::new(StubPit {
                calls: pit_calls.clone(),
                reports: vec![PitFinancial {
                    symbol: "600519".into(),
                    report_date: "2026-09-30".into(),
                    notice_date: "2026-10-25".into(),
                    revenue: 100.0,
                    ..Default::default()
                }],
            })],
        );
        assert_eq!(normal.kline("600519", Period::Daily, 10).unwrap().len(), 1);
        assert_eq!(normal.db.load_bars("600519", "daily", KLINE_FULL).unwrap().len(), 1);
        assert_eq!(normal.pit_financials("600519", false).unwrap().len(), 1);
        assert_eq!(normal.db.load_pit_financials("600519", 60).unwrap().len(), 1);
        assert!(normal.db.cache_get::<Vec<PitFinancial>>("pit_v1_600519").is_some());
        drop(normal);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
