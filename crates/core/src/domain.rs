//! Vernier 统一领域模型。
//!
//! 所有数据源通过 `Quote` / `Bar` 进入系统，所有研究模块共享同一套模型：
//! 行情 -> 指标 -> 信号/决策 -> 选股 -> 回测/RL -> 多智能体/深度研究 -> 组合/复盘。
//! 接口保持统一，下游模块不感知数据来源。

use serde::{Deserialize, Serialize};

pub type Symbol = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Board {
    #[default]
    Main,
    Gem,
    Star,
    Bse,
}

impl Board {
    pub fn label(self) -> &'static str {
        match self {
            Board::Main => "主板",
            Board::Gem => "创业板",
            Board::Star => "科创板",
            Board::Bse => "北交所",
        }
    }

    pub fn from_symbol(symbol: &str) -> Self {
        let s = symbol;
        if s.starts_with("300") || s.starts_with("301") {
            Board::Gem
        } else if s.starts_with("688") || s.starts_with("689") {
            Board::Star
        } else if s.starts_with("43") || s.starts_with("83") || s.starts_with("87") || s.starts_with("92") {
            Board::Bse
        } else {
            Board::Main
        }
    }

    pub fn lot_size(self) -> u32 {
        match self {
            Board::Star => 200,
            _ => 100,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    #[default]
    Daily,
    Weekly,
    Monthly,
    Min5,
    Min15,
    Min30,
    Min60,
}

impl Period {
    pub const CHART_PERIODS: [Period; 7] = [
        Period::Daily,
        Period::Weekly,
        Period::Monthly,
        Period::Min60,
        Period::Min30,
        Period::Min15,
        Period::Min5,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Period::Daily => "日K",
            Period::Weekly => "周K",
            Period::Monthly => "月K",
            Period::Min5 => "5分",
            Period::Min15 => "15分",
            Period::Min30 => "30分",
            Period::Min60 => "60分",
        }
    }

    pub fn klt(self) -> u32 {
        match self {
            Period::Daily => 101,
            Period::Weekly => 102,
            Period::Monthly => 103,
            Period::Min5 => 5,
            Period::Min15 => 15,
            Period::Min30 => 30,
            Period::Min60 => 60,
        }
    }

    /// 数据库/缓存中的稳定周期键。
    pub fn db_key(self) -> &'static str {
        match self {
            Period::Daily => "daily",
            Period::Weekly => "weekly",
            Period::Monthly => "monthly",
            Period::Min5 => "m5",
            Period::Min15 => "m15",
            Period::Min30 => "m30",
            Period::Min60 => "m60",
        }
    }

    pub fn is_minute(self) -> bool {
        matches!(self, Period::Min5 | Period::Min15 | Period::Min30 | Period::Min60)
    }
}

/// 实时/延时行情快照（统一所有数据源与子模块）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Quote {
    pub symbol: Symbol,
    pub name: String,
    pub price: f64,
    pub prev_close: f64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub change: f64,
    pub change_pct: f64,
    pub volume: f64,
    pub amount: f64,
    pub turnover: f64,
    pub amplitude: f64,
    pub pe: f64,
    pub pb: f64,
    pub market_cap: f64,
    pub float_cap: f64,
    pub volume_ratio: f64,
    pub high_limit: f64,
    pub low_limit: f64,
    pub is_index: bool,
    pub source: String,
    pub updated_at: String,
    /// 所属行业（东财快照提供，腾讯实时行情为空）。
    #[serde(default)]
    pub industry: String,
    /// 五档盘口与均价（腾讯实时行情提供）。
    #[serde(default)]
    pub order_book: Option<OrderBook>,
    #[serde(default)]
    pub avg_price: f64,
}

impl Quote {
    /// A 股习惯：涨为红、跌为绿。
    pub fn is_up(&self) -> bool {
        self.change_pct >= 0.0
    }

    pub fn name_or_code(&self) -> String {
        if self.name.is_empty() {
            self.symbol.clone()
        } else {
            format!("{} {}", self.symbol, self.name)
        }
    }
}

/// K 线（前复权）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Bar {
    pub date: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub amount: f64,
    pub turnover: f64,
    pub change_pct: f64,
    /// 振幅（%）= (最高-最低)/昨收。
    #[serde(default)]
    pub amplitude: f64,
    /// 日量比 = 当日成交量 / 前 5 日平均成交量。
    #[serde(default)]
    pub volume_ratio: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct NewsItem {
    pub title: String,
    pub summary: String,
    pub source: String,
    pub time: String,
    pub url: String,
    pub symbol: Option<String>,
}

/// 连板涨停池个股（对应东财涨停池 + 题材/封单增强字段）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LimitUpStock {
    pub symbol: Symbol,
    pub name: String,
    pub price: f64,
    pub change_pct: f64,
    pub streak: u32,
    pub first_time: String,
    pub last_time: String,
    pub open_times: u32,
    pub industry: String,
    pub reason: String,
    pub seal_amount: f64,
    pub turnover: f64,
    pub market_cap: f64,
    #[serde(default)]
    pub days: u32,
    #[serde(default)]
    pub boards: String,
    #[serde(default)]
    pub amount: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ThemeInfo {
    pub name: String,
    pub change_pct: f64,
    pub heat: f64,
    pub up_count: u32,
    pub leader: String,
    pub stage: String,
    pub reason: String,
}

/// 市场情绪快照（easy-stock 公式：35% 热度 + 40% 赚钱效应 + 25% 结构 − 跌停压力）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct EmotionSnapshot {
    pub date: String,
    pub limit_up: u32,
    pub limit_down: u32,
    pub broken: u32,
    pub max_streak: u32,
    pub first_board: u32,
    pub promotion_rate: f64,
    pub heat: f64,
    pub profit_effect: f64,
    pub structure: f64,
    pub limit_down_pressure: f64,
    pub score: f64,
    pub phase: String,
    pub index_pct: f64,
    pub up_count: u32,
    pub down_count: u32,
    #[serde(default)]
    pub yesterday_premium: f64,
    #[serde(default)]
    pub broken_rate: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct IndexQuote {
    pub symbol: String,
    pub name: String,
    pub price: f64,
    pub change_pct: f64,
    pub change: f64,
    pub amount: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StockSnapshot {
    pub symbol: Symbol,
    pub name: String,
    pub price: f64,
    pub change_pct: f64,
    pub volume: f64,
    pub amount: f64,
    pub turnover: f64,
    pub volume_ratio: f64,
    pub pe: f64,
    pub pb: f64,
    pub ps: f64,
    pub market_cap: f64,
    pub float_cap: f64,
    pub change_60d: f64,
    pub change_20d: f64,
    #[serde(default)]
    pub change_5d: f64,
    #[serde(default)]
    pub main_net: f64,
    #[serde(default)]
    pub main_ratio: f64,
    pub high_20d: f64,
    pub low_20d: f64,
    pub ma5: f64,
    pub ma10: f64,
    pub ma20: f64,
    pub ma60: f64,
    pub rsi14: f64,
    pub macd_hist: f64,
    pub board: Board,
    pub industry: String,
    pub concepts: Vec<String>,
    pub st: bool,
    pub div_yield: f64,
    pub roe: f64,
    pub sales_yoy: f64,
    pub profit_yoy: f64,
    pub net_margin: f64,
}

/// 九因子选股评分（daily_stock_analysis 体系）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct FactorScores {
    pub value: f64,
    pub liquidity: f64,
    pub momentum: f64,
    pub reversal: f64,
    pub activity: f64,
    pub stability: f64,
    pub size: f64,
    pub theme_heat: f64,
    pub topic_alignment: f64,
}

impl FactorScores {
    pub fn weighted(&self, weights: &FactorWeights) -> f64 {
        weights.value * self.value
            + weights.liquidity * self.liquidity
            + weights.momentum * self.momentum
            + weights.reversal * self.reversal
            + weights.activity * self.activity
            + weights.stability * self.stability
            + weights.size * self.size
            + weights.theme_heat * self.theme_heat
            + weights.topic_alignment * self.topic_alignment
    }

    pub fn as_pairs(&self) -> Vec<(String, f64)> {
        vec![
            ("价值".into(), self.value),
            ("流动性".into(), self.liquidity),
            ("动量".into(), self.momentum),
            ("反转".into(), self.reversal),
            ("活跃度".into(), self.activity),
            ("稳定性".into(), self.stability),
            ("规模".into(), self.size),
            ("题材热度".into(), self.theme_heat),
            ("热点契合".into(), self.topic_alignment),
        ]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactorWeights {
    pub value: f64,
    pub liquidity: f64,
    pub momentum: f64,
    pub reversal: f64,
    pub activity: f64,
    pub stability: f64,
    pub size: f64,
    pub theme_heat: f64,
    pub topic_alignment: f64,
}

impl Default for FactorWeights {
    fn default() -> Self {
        // tech_w = 0.35 时与 DSA 默认一致；未参与权重时为 0。
        Self {
            value: 0.65 * 0.50,
            liquidity: 0.65 * 0.25,
            momentum: 0.35 * 0.55,
            reversal: 0.0,
            activity: 0.35 * 0.45,
            stability: 0.65 * 0.25,
            size: 0.0,
            theme_heat: 0.0,
            topic_alignment: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ScreenPick {
    pub rank: usize,
    pub symbol: Symbol,
    pub name: String,
    pub price: f64,
    pub change_pct: f64,
    pub final_score: f64,
    pub screen_score: f64,
    pub factor_scores: FactorScores,
    pub risk_penalty: f64,
    pub risk_level: String,
    pub risk_flags: Vec<String>,
    pub thesis: String,
    pub industry: String,
    pub board: Board,
    /// 估值与规模快照，供筛选器/多股对比使用。
    #[serde(default)]
    pub pe: f64,
    #[serde(default)]
    pub market_cap: f64,
    /// AI 精选（DeepSeek）评分与点评；未启用 AI 时保持 0/空。
    #[serde(default)]
    pub llm_score: f64,
    #[serde(default)]
    pub llm_thesis: String,
    #[serde(default)]
    pub llm_risks: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SentimentGauge {
    pub score: f64,
    pub band: String,
    pub action: String,
}

/// 个股决策仪表盘（daily_stock_analysis 结构，字段统一）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DecisionDashboard {
    pub symbol: Symbol,
    pub name: String,
    pub price: f64,
    pub generated_at: String,
    pub sentiment_score: f64,
    pub operation_advice: String,
    pub decision_type: String,
    pub confidence: String,
    pub one_sentence: String,
    pub ma_alignment: String,
    pub trend_score: f64,
    pub is_bullish: bool,
    pub ma5: f64,
    pub ma10: f64,
    pub ma20: f64,
    pub bias_ma5: f64,
    pub support: f64,
    pub resistance: f64,
    pub volume_status: String,
    pub volume_ratio: f64,
    pub turnover: f64,
    pub chip_profit_ratio: f64,
    pub chip_avg_cost: f64,
    pub chip_concentration: f64,
    pub chip_health: String,
    pub ideal_buy: f64,
    pub secondary_buy: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub position_advice: String,
    pub entry_plan: String,
    pub risk_control: String,
    pub checklist: Vec<String>,
    pub watch_conditions: Vec<String>,
    pub risk_warnings: Vec<String>,
    pub catalysts: Vec<String>,
    pub key_points: Vec<String>,
    pub data_sources: Vec<String>,
}

/// go-stock 风格 15+ 路买卖点信号（5 组，可配置阈值）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SignalRoute {
    pub group: u8,
    pub name: String,
    pub side: String,
    pub triggered: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SignalSummary {
    pub symbol: Symbol,
    pub name: String,
    pub buy_routes: Vec<SignalRoute>,
    pub sell_routes: Vec<SignalRoute>,
    pub buy_score: u32,
    pub sell_score: u32,
    pub buy_groups: u32,
    pub verdict: String,
    pub level: String,
    pub note: String,
}

/// 筹码分布（本地 CYQ 推断）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChipDistribution {
    pub profit_ratio: f64,
    pub avg_cost: f64,
    pub cost90_low: f64,
    pub cost90_high: f64,
    pub concentration90: f64,
    pub cost70_low: f64,
    pub cost70_high: f64,
    pub concentration70: f64,
    /// 价格档位 -> 筹码占比（用于绘制筹码峰）。
    pub histogram: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct IndicatorSnapshot {
    pub ma5: f64,
    pub ma10: f64,
    pub ma20: f64,
    pub ma60: f64,
    pub ema12: f64,
    pub ema26: f64,
    pub macd_dif: f64,
    pub macd_dea: f64,
    pub macd_hist: f64,
    pub rsi6: f64,
    pub rsi14: f64,
    pub kdj_k: f64,
    pub kdj_d: f64,
    pub kdj_j: f64,
    pub boll_upper: f64,
    pub boll_mid: f64,
    pub boll_lower: f64,
    pub atr14: f64,
    pub cci14: f64,
    pub bias5: f64,
    pub bias10: f64,
    pub bias20: f64,
    pub mfi14: f64,
    pub cmf20: f64,
    pub adx14: f64,
    pub trix: f64,
    pub tema: f64,
    pub bbi: f64,
    pub vwap: f64,
    pub supertrend: f64,
    pub supertrend_up: bool,
    pub smi: f64,
    pub volume_ratio5: f64,
}

// ---------------------------------------------------------------------------
// 多智能体研究
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stance {
    Bullish,
    Neutral,
    Bearish,
}

impl Stance {
    pub fn label(self) -> &'static str {
        match self {
            Stance::Bullish => "偏多",
            Stance::Neutral => "中性",
            Stance::Bearish => "偏空",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AnalystReport {
    pub role: String,
    pub title: String,
    pub stance: Stance,
    pub summary: String,
    pub points: Vec<String>,
    pub evidence: Vec<String>,
    pub quality: String,
    pub missing_data: u32,
}

impl Default for Stance {
    fn default() -> Self {
        Stance::Neutral
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DebateTurn {
    pub round: u32,
    pub speaker: String,
    pub stance: Stance,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Verdict {
    pub rating: String,
    pub summary: String,
    pub thesis: String,
    pub horizon: String,
    pub confidence: String,
    pub strategic_actions: Vec<String>,
    pub risk_alerts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AgentAnalysis {
    pub symbol: Symbol,
    pub name: String,
    pub generated_at: String,
    pub mode: String,
    pub analysts: Vec<AnalystReport>,
    pub debate: Vec<DebateTurn>,
    pub research_plan: Option<Verdict>,
    pub trader: Option<Verdict>,
    pub risk_debate: Vec<DebateTurn>,
    pub final_decision: Verdict,
    pub quality_grade: String,
    pub quality_notes: Vec<String>,
    pub llm_note: Option<String>,
    /// 工具/数据调用轨迹（真实数据源与阶段状态）。
    #[serde(default)]
    pub trace: Vec<AgentTraceStep>,
    /// 多智能体分析师 LLM 成功次数（显式计数；旧持久化记录缺省为 0）。
    #[serde(default)]
    pub llm_roles_ok: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AgentTraceStep {
    pub stage: String,
    pub tool: String,
    pub status: String,
    #[serde(default)]
    pub detail: String,
}

/// 决策绩效记录（对应 TradingAgents-astock performance）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DecisionRecord {
    pub date: String,
    pub symbol: Symbol,
    pub name: String,
    pub rating: String,
    pub price: f64,
    pub forward_5d_return: Option<f64>,
    pub alpha_5d: Option<f64>,
    pub resolved_date: Option<String>,
    /// 结算后的规则化反思，后续多智能体分析会作为记忆注入。
    #[serde(default)]
    pub reflection: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PerformanceStats {
    pub total_decisions: u32,
    pub resolved: u32,
    pub direction_accuracy: f64,
    pub up_rate: f64,
    pub outperform_rate: f64,
    pub avg_return_5d: f64,
    pub avg_alpha_5d: f64,
    pub monotonic: bool,
    pub warning: Option<String>,
    pub records: Vec<DecisionRecord>,
}

// ---------------------------------------------------------------------------
// 深度研究（六阶段 + 证据台账）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct EvidenceItem {
    pub id: String,
    pub stage: String,
    pub field: String,
    pub value: String,
    pub unit: String,
    pub period: String,
    pub source: String,
    pub raw_ref: String,
    pub fetched_at: String,
    pub tier: String,
    /// 校验哈希（对应 Vibe-Research 的 ledger sha256 思路，轻量版）。
    pub checksum: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CalcRecord {
    pub id: String,
    pub stage: String,
    pub name: String,
    pub formula: String,
    pub inputs: Vec<String>,
    pub value: f64,
    pub unit: String,
    pub status: String,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StageOutput {
    pub stage: String,
    pub title: String,
    pub status: String,
    pub summary: String,
    pub evidence_ids: Vec<String>,
    pub calc_ids: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ResearchReport {
    pub symbol: Symbol,
    pub name: String,
    pub created_at: String,
    pub mode: String,
    pub stages: Vec<StageOutput>,
    pub evidence: Vec<EvidenceItem>,
    pub calcs: Vec<CalcRecord>,
    pub conflicts: Vec<String>,
    pub report_md: String,
    pub quality_grade: String,
}

// ---------------------------------------------------------------------------
// 组合 / 日志 / 复盘
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeSide {
    Buy,
    Sell,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TradeRecord {
    pub id: String,
    pub date: String,
    pub symbol: Symbol,
    pub name: String,
    pub side: TradeSide,
    pub price: f64,
    pub qty: f64,
    pub fee: f64,
    pub playbook: String,
    pub note: String,
}

impl Default for TradeSide {
    fn default() -> Self {
        TradeSide::Buy
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Holding {
    pub symbol: Symbol,
    pub name: String,
    pub qty: f64,
    pub avg_cost: f64,
    pub price: f64,
    pub market_value: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    pub weight: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LedgerSummary {
    pub holdings: Vec<Holding>,
    pub cash: f64,
    pub total_asset: f64,
    pub realized_pnl: f64,
    pub total_fees: f64,
    pub bad_rows: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PortfolioMetrics {
    pub total_return: f64,
    pub twr: f64,
    pub xirr: f64,
    pub annual_vol: f64,
    pub max_drawdown: f64,
    pub var95: f64,
    pub es95: f64,
    pub var99: f64,
    pub es99: f64,
    pub hhi: f64,
    pub top3_weight: f64,
    pub risk_contributions: Vec<(String, f64)>,
    pub industry_exposure: Vec<(String, f64)>,
    pub correlation: Vec<Vec<f64>>,
    pub symbols: Vec<String>,
    pub gaps: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ScenarioResult {
    pub name: String,
    pub start: String,
    pub end: String,
    pub portfolio_return: f64,
    pub max_drawdown: f64,
    pub worst_day: f64,
    pub benchmark_return: f64,
    pub coverage: f64,
    pub per_symbol: Vec<(String, f64)>,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct VerificationItem {
    pub id: String,
    pub date: String,
    pub symbol: Symbol,
    pub name: String,
    pub direction: String,
    pub condition: String,
    pub base_rate: Option<f64>,
    pub status: String,
    pub resolved_date: Option<String>,
    pub actual_pct: Option<f64>,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct JournalEntry {
    pub id: String,
    pub date: String,
    pub symbol: Symbol,
    pub name: String,
    pub side: String,
    pub playbook: String,
    pub sentiment_tag: String,
    pub board_pos: String,
    pub plan: String,
    pub review: String,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub max_gain_pct: f64,
    pub max_drawdown_pct: f64,
}

// ---------------------------------------------------------------------------
// 量化回测 / RL
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Fundamentals {
    pub cap: f64,
    pub float_cap: f64,
    pub pe: f64,
    pub pb: f64,
    pub ps: f64,
    pub pcf: f64,
    pub div_yield: f64,
    pub roe: f64,
    pub gross_margin: f64,
    pub net_margin: f64,
    pub sales_yoy: f64,
    pub profit_yoy: f64,
    pub q_sales_yoy: f64,
    pub q_profit_yoy: f64,
    pub ocf_margin: f64,
    pub assets: f64,
    pub liabilities: f64,
    pub profit_ttm: f64,
    pub ocf_ttm: f64,
    pub profit_growth242: f64,
    pub ocf_growth242: f64,
    pub industry: String,
    pub st: bool,
    pub board: Board,
    #[serde(default)]
    pub report_date: String,
    #[serde(default)]
    pub report_type: String,
    #[serde(default)]
    pub eps: f64,
    #[serde(default)]
    pub bvps: f64,
    #[serde(default)]
    pub revenue_ttm: f64,
    #[serde(default)]
    pub net_profit: f64,
    #[serde(default)]
    pub deducted_profit: f64,
    #[serde(default)]
    pub total_shares: f64,
    #[serde(default)]
    pub float_shares: f64,
}

/// 时点（Point-in-Time）财务报告：`notice_date` 为公告日，只能在该日之后用于因子/估值。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PitFinancial {
    pub symbol: String,
    pub report_date: String,
    pub notice_date: String,
    pub report_type: String,
    pub revenue: f64,
    pub net_profit: f64,
    pub deducted_profit: f64,
    pub eps: f64,
    pub bvps: f64,
    pub roe: f64,
    pub gross_margin: f64,
    pub net_margin: f64,
    pub debt_ratio: f64,
    pub revenue_yoy: f64,
    pub profit_yoy: f64,
    pub ocf_ps: f64,
    pub total_shares: f64,
    pub float_shares: f64,
    #[serde(default)]
    pub source: String,
}

impl PitFinancial {
    /// 将 PIT 报告覆盖到静态快照上；静态快照仅提供行业等非报告字段。
    pub fn apply_to(&self, base: &Fundamentals) -> Fundamentals {
        let mut f = base.clone();
        f.report_date = self.report_date.clone();
        f.report_type = self.report_type.clone();
        f.revenue_ttm = self.revenue;
        f.net_profit = self.net_profit;
        f.deducted_profit = self.deducted_profit;
        f.profit_ttm = self.net_profit;
        f.eps = self.eps;
        f.bvps = self.bvps;
        f.roe = self.roe;
        f.gross_margin = self.gross_margin;
        f.net_margin = self.net_margin;
        f.sales_yoy = self.revenue_yoy;
        f.profit_yoy = self.profit_yoy;
        if self.total_shares > 0.0 {
            f.total_shares = self.total_shares;
        }
        if self.float_shares > 0.0 {
            f.float_shares = self.float_shares;
        }
        if self.total_shares > 0.0 && self.ocf_ps != 0.0 {
            f.ocf_ttm = self.ocf_ps * self.total_shares;
            if self.revenue > 0.0 {
                f.ocf_margin = f.ocf_ttm / self.revenue * 100.0;
            }
        }
        if self.debt_ratio > 0.0 && f.assets > 0.0 {
            f.liabilities = f.assets * self.debt_ratio / 100.0;
        }
        f
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StockSeries {
    pub symbol: Symbol,
    pub name: String,
    pub bars: Vec<Bar>,
    pub fundamentals: Fundamentals,
    /// 按公告日排序的 PIT 财务报告；因子/回测按 K 线日期取 as-of 报告。
    #[serde(default)]
    pub pit: Vec<PitFinancial>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Dataset {
    pub id: String,
    pub name: String,
    pub source: String,
    pub series: Vec<StockSeries>,
    pub calendar: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorField {
    Close,
    Cap,
    FloatCap,
    Pe,
    Pb,
    Ps,
    Pcf,
    DivYield,
    Roe,
    GrossMargin,
    NetMargin,
    SalesYoy,
    ProfitYoy,
    QSalesYoy,
    QProfitYoy,
    OcfMargin,
    Ret5,
    Ret20,
    Ret60,
    Ret120,
    Ret250,
    Vol20,
    Vol60,
    Turn20,
    TurnStd20,
    TurnLag7,
    VolumeRatio,
    Bias5,
    Bias20,
    Bias60,
    PvCorr60,
    TurnCorr20,
    Ep,
    Bp,
    CashYield,
    Leverage,
    ProfitAssets,
    OcfAssets,
    Amount20,
    ProfitGrowth242,
    OcfGrowth242,
    PctRank,
}

impl FactorField {
    pub fn label(self) -> &'static str {
        match self {
            FactorField::Close => "收盘价",
            FactorField::Cap => "总市值",
            FactorField::FloatCap => "流通市值",
            FactorField::Pe => "市盈率",
            FactorField::Pb => "市净率",
            FactorField::Ps => "市销率",
            FactorField::Pcf => "市现率",
            FactorField::DivYield => "股息率",
            FactorField::Roe => "ROE",
            FactorField::GrossMargin => "毛利率",
            FactorField::NetMargin => "净利率",
            FactorField::SalesYoy => "营收同比",
            FactorField::ProfitYoy => "利润同比",
            FactorField::QSalesYoy => "单季营收同比",
            FactorField::QProfitYoy => "单季利润同比",
            FactorField::OcfMargin => "经营现金流率",
            FactorField::Ret5 => "5日收益",
            FactorField::Ret20 => "20日收益",
            FactorField::Ret60 => "60日收益",
            FactorField::Ret120 => "120日收益",
            FactorField::Ret250 => "250日收益",
            FactorField::Vol20 => "20日波动",
            FactorField::Vol60 => "60日波动",
            FactorField::Turn20 => "20日换手",
            FactorField::TurnStd20 => "20日换手波动",
            FactorField::TurnLag7 => "7日前换手",
            FactorField::VolumeRatio => "量比",
            FactorField::Bias5 => "BIAS5",
            FactorField::Bias20 => "BIAS20",
            FactorField::Bias60 => "BIAS60",
            FactorField::PvCorr60 => "量价相关60",
            FactorField::TurnCorr20 => "换手相关20",
            FactorField::Ep => "EP(1/PE)",
            FactorField::Bp => "BP(1/PB)",
            FactorField::CashYield => "现金收益率",
            FactorField::Leverage => "资产负债率",
            FactorField::ProfitAssets => "利润/资产",
            FactorField::OcfAssets => "经营现金流/资产",
            FactorField::Amount20 => "20日成交额",
            FactorField::ProfitGrowth242 => "利润增长242",
            FactorField::OcfGrowth242 => "现金流增长242",
            FactorField::PctRank => "分位排名",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum FilterRule {
    ExcludeSt,
    ExcludeLoss,
    PositiveOcf,
    MinPrice(f64),
    MaxPrice(f64),
    MinCap(f64),
    MaxCap(f64),
    MinFloatCap(f64),
    MaxFloatCap(f64),
    MinDivYield(f64),
    MinOcfMargin(f64),
    MinSalesYoy(f64),
    MinProfitYoy(f64),
    MinQSalesYoy(f64),
    MinQProfitYoy(f64),
    MinProfitGrowth242(f64),
    MinOcfGrowth242(f64),
    MinRoe(f64),
    MaxPe(f64),
    MaxPb(f64),
    MaxLeverage(f64),
    MinTurn20(f64),
    MaxTurn20(f64),
    MinAmount20(f64),
    MaxTurnStd20(f64),
    MinClose(f64),
    BoardMainOnly,
    BoardGemOnly,
    ExcludeGemStar,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StrategySpec {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub rebalance_days: usize,
    pub hold_n: usize,
    pub ranks: Vec<(FactorField, bool)>,
    pub filters: Vec<FilterRule>,
    pub timing: Option<FactorField>,
    pub keep_buffer: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BacktestConfig {
    pub strategy_id: String,
    pub initial_cash: f64,
    pub commission_rate: f64,
    pub min_commission: f64,
    pub stamp_tax: f64,
    pub slippage: f64,
    pub start: Option<String>,
    pub end: Option<String>,
}

impl Default for BacktestConfig {
    fn default() -> Self {
        Self {
            strategy_id: "vq01".into(),
            initial_cash: 100_000.0,
            commission_rate: 0.0003,
            min_commission: 5.0,
            stamp_tax: 0.0005,
            slippage: 0.0005,
            start: None,
            end: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct EquityPoint {
    pub date: String,
    pub nav: f64,
    pub benchmark: f64,
    pub drawdown: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SimTrade {
    pub date: String,
    pub symbol: String,
    pub name: String,
    pub side: String,
    pub price: f64,
    pub qty: f64,
    pub amount: f64,
    pub fee: f64,
    pub reason: String,
    pub pnl: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BacktestMetrics {
    pub total_return: f64,
    pub annual_return: f64,
    pub max_drawdown: f64,
    pub sharpe: f64,
    pub sortino: f64,
    pub calmar: f64,
    pub benchmark_return: f64,
    pub fees: f64,
    pub trade_count: usize,
    pub win_rate: f64,
    pub profit_factor: f64,
    pub avg_win: f64,
    pub avg_loss: f64,
    pub worst_day: f64,
    pub best_day: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BacktestReport {
    pub strategy_id: String,
    pub strategy_name: String,
    pub dataset_name: String,
    pub source: String,
    pub start: String,
    pub end: String,
    pub initial_cash: f64,
    pub final_value: f64,
    pub metrics: BacktestMetrics,
    pub curve: Vec<EquityPoint>,
    pub trades: Vec<SimTrade>,
    pub positions: Vec<(String, String, f64, f64)>, // (symbol, name, qty, value)
    pub unfilled: Vec<String>,
    pub warnings: Vec<String>,
    pub monthly: Vec<(String, f64)>,
    /// 严格交易日历校验结果。
    #[serde(default)]
    pub validation: crate::calendar::CalendarValidation,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct WalkForwardFold {
    pub index: usize,
    pub test_start: String,
    pub test_end: String,
    pub return_pct: f64,
    pub benchmark_pct: f64,
    pub excess_pct: f64,
    pub max_drawdown_pct: f64,
    pub trades: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct WalkForwardReport {
    pub strategy_id: String,
    pub strategy_name: String,
    pub windows: usize,
    pub folds: Vec<WalkForwardFold>,
    /// 各折收益复利后的样本外总收益（%）。
    pub oos_return_pct: f64,
    pub oos_benchmark_pct: f64,
    pub oos_excess_pct: f64,
    pub positive_folds: usize,
    pub worst_fold_pct: f64,
    pub note: String,
}

/// 时点逐笔成交（东财 details，f55=1 买 / 2 卖 / 4 集合竞价）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Tick {
    pub time: String,
    pub price: f64,
    /// 股数（原始手数 × 100）。
    pub volume: f64,
    /// 估算成交额 = 价格 × 股数（交易所字段未单列成交额）。
    pub amount: f64,
    /// "buy" | "sell" | "neutral"
    pub side: String,
    /// 笔数（东财 f54）。
    #[serde(default)]
    pub trades: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TickList {
    pub symbol: String,
    pub date: String,
    pub pre_close: f64,
    pub ticks: Vec<Tick>,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AuctionData {
    pub symbol: String,
    pub date: String,
    /// 09:15-09:25 集合竞价虚拟撮合快照（原始 f55=4）。
    pub ticks: Vec<Tick>,
    /// 09:25 最终竞价撮合价与量。
    pub final_price: f64,
    pub final_volume: f64,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct NorthboundFlow {
    pub date: String,
    /// 沪股通净流入（万元，东财 kamt 原始单位）。
    pub hk2sh: f64,
    /// 深股通净流入（万元）。
    pub hk2sz: f64,
    /// 北向合计（万元）。
    pub total: f64,
    #[serde(default)]
    pub hk2sh_balance: f64,
    #[serde(default)]
    pub hk2sz_balance: f64,
    #[serde(default)]
    pub hk2sh_threshold: f64,
    #[serde(default)]
    pub hk2sz_threshold: f64,
    #[serde(default)]
    pub history: Vec<NorthboundDay>,
    #[serde(default)]
    pub history_note: String,
    pub source: String,
    pub fetched_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct NorthboundDay {
    pub date: String,
    pub fund_inflow: f64,
    pub net_deal_amt: f64,
    pub buy_amt: f64,
    pub sell_amt: f64,
    #[serde(default)]
    pub hold_market_cap: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct MarginSummary {
    pub date: String,
    /// 融资余额（元）。
    pub financing_balance: f64,
    /// 融资买入额（元）。
    pub financing_buy: f64,
    /// 融券余额（元）。
    pub securities_lending_balance: f64,
    /// 融资融券余额（元）。
    pub total_balance: f64,
    #[serde(default)]
    pub buy_amount: f64,
    #[serde(default)]
    pub lending_volume: f64,
    #[serde(default)]
    pub financing_net_buy: f64,
    #[serde(default)]
    pub balance_change_pct: f64,
    pub source: String,
    pub fetched_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct MarginStock {
    pub symbol: String,
    pub name: String,
    pub date: String,
    /// 融资余额（元）。
    pub financing_balance: f64,
    /// 融资买入额（元）。
    pub financing_buy: f64,
    /// 融资净买入（元）。
    pub financing_net_buy: f64,
    /// 融资余额占流通市值比（%）。
    pub financing_balance_ratio: f64,
    /// 融券余额（元）。
    pub securities_lending_balance: f64,
    /// 两融余额（元）。
    pub total_balance: f64,
    #[serde(default)]
    pub close: f64,
    #[serde(default)]
    pub change_pct: f64,
    #[serde(default)]
    pub market: String,
    pub source: String,
    pub fetched_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RlReport {
    pub episodes: u32,
    pub train_curve: Vec<f64>,
    pub equity_curve: Vec<EquityPoint>,
    pub metrics: BacktestMetrics,
    pub policy: Vec<f64>,
    pub feature_names: Vec<String>,
    pub note: String,
}

// ---------------------------------------------------------------------------
// 真实数据增强模型（盘口/分时/板块/资金/龙虎榜/资讯/F10）
// ---------------------------------------------------------------------------

/// 指数列表（顺序即行情/复盘展示顺序）。
pub const INDEX_SYMBOLS: [&str; 8] = ["000001", "399001", "399006", "000688", "000300", "000905", "000852", "000016"];

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct OrderBookLevel {
    pub price: f64,
    /// 数量（股）
    pub volume: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct OrderBook {
    pub bids: Vec<OrderBookLevel>,
    pub asks: Vec<OrderBookLevel>,
    pub outer_vol: f64,
    pub inner_vol: f64,
    pub avg_price: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct MinutePoint {
    pub time: String,
    pub price: f64,
    pub avg_price: f64,
    pub volume: f64,
    pub amount: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Intraday {
    pub symbol: String,
    pub date: String,
    pub prev_close: f64,
    pub points: Vec<MinutePoint>,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BoardInfo {
    pub code: String,
    pub name: String,
    /// "industry" | "concept"
    pub kind: String,
    pub value: f64,
    pub change_pct: f64,
    pub change_5d: f64,
    pub change_20d: f64,
    pub turnover: f64,
    pub up_count: u32,
    pub down_count: u32,
    pub leader: String,
    pub leader_code: String,
    pub leader_pct: f64,
    pub main_net: f64,
    pub main_ratio: f64,
    #[serde(default)]
    pub heat: f64,
    #[serde(default)]
    pub stage: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LimitPools {
    pub date: String,
    pub limit_up: Vec<LimitUpStock>,
    pub broken: Vec<LimitUpStock>,
    pub limit_down: Vec<LimitUpStock>,
    pub yesterday_limit_up: Vec<LimitUpStock>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct FlowPoint {
    pub date: String,
    pub main: f64,
    pub small: f64,
    pub medium: f64,
    pub large: f64,
    pub super_large: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct MoneyFlow {
    pub symbol: String,
    pub latest: FlowPoint,
    /// 最近若干日历史资金流（东财 fflow/daykline）。
    pub history: Vec<FlowPoint>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LhbItem {
    pub symbol: String,
    pub name: String,
    pub date: String,
    pub close: f64,
    pub change_pct: f64,
    pub net_buy: f64,
    pub buy: f64,
    pub sell: f64,
    pub amount: f64,
    pub turnover: f64,
    pub reason: String,
    pub explanation: String,
    #[serde(default)]
    pub d1_pct: f64,
    #[serde(default)]
    pub d5_pct: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LhbSeat {
    pub symbol: String,
    pub date: String,
    pub name: String,
    pub buy: f64,
    pub sell: f64,
    pub net: f64,
    pub side: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ResearchReportItem {
    pub title: String,
    pub stock_name: String,
    pub stock_code: String,
    pub org: String,
    pub publish_date: String,
    pub rating: String,
    pub prev_rating: String,
    pub industry: String,
    pub researcher: String,
    pub info_code: String,
    pub url: String,
    pub eps_this_year: f64,
    pub pe_this_year: f64,
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CompanyProfile {
    pub symbol: String,
    pub name: String,
    pub full_name: String,
    pub industry: String,
    pub region: String,
    pub profile: String,
    pub main_business: String,
    pub business_scope: String,
    pub chairman: String,
    pub control_holder: String,
    pub control_ratio: f64,
    pub listing_date: String,
    pub found_date: String,
    pub reg_capital: f64,
    pub address: String,
    pub website: String,
    pub employees: f64,
    pub concepts: Vec<String>,
    #[serde(default)]
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct HolderItem {
    pub report_date: String,
    pub name: String,
    pub hold_num: f64,
    pub hold_ratio: f64,
    pub change: String,
    pub rank: u32,
    pub holder_type: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DividendRecord {
    pub report_date: String,
    pub ex_date: String,
    pub notice_date: String,
    pub plan: String,
    #[serde(default)]
    pub cash_per_10: f64,
    pub progress: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CoreTheme {
    pub code: String,
    pub name: String,
    pub reason: String,
    pub rank: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LockupItem {
    pub free_date: String,
    pub stock_type: String,
    pub shares: f64,
    pub ratio: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct FundamentalHistory {
    pub report_date: String,
    pub report_type: String,
    pub revenue: f64,
    pub net_profit: f64,
    pub ocf: f64,
    pub roe: f64,
    pub gross_margin: f64,
    pub debt_ratio: f64,
    pub sales_yoy: f64,
    pub profit_yoy: f64,
}

/// 东财财报/公告/研报等原始数据的统一快照（F10 页使用）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct F10Snapshot {
    pub symbol: String,
    pub fundamentals: Option<Fundamentals>,
    pub history: Vec<FundamentalHistory>,
    pub profile: Option<CompanyProfile>,
    pub holders: Vec<HolderItem>,
    pub dividends: Vec<DividendRecord>,
    pub core_themes: Vec<CoreTheme>,
    #[serde(default)]
    pub lockups: Vec<LockupItem>,
    pub source: String,
    pub fetched_at: String,
}

/// 数据源健康状况（设置页展示）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SourceStatus {
    pub name: String,
    pub capability: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub last_ok: String,
    pub last_error: String,
}

/// 本地 API / MCP 工具描述。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ToolInfo {
    pub name: String,
    pub domain: String,
    pub description: String,
    pub tier: String,
    pub params: Vec<String>,
}

/// 项目能力映射（关于页/文档用）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ProjectFeature {
    pub project: String,
    pub origin: String,
    pub modules: Vec<String>,
    pub integrated: String,
}
