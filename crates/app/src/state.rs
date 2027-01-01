//! 应用状态：按页面拆分（单一职责），共享真实行情服务与主题设置。

use crate::chart::{KlineGeom, KlineSub};
use gpui::prelude::*;
use gpui::{
    div, fill, point, px, relative, rgb, size, App, AppContext, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, ShapedLine, SharedString, Style, TextRun, UTF16Selection, Window,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::AtomicBool;

pub mod vernier_input {
    gpui::actions!(
        vernier_input,
        [
            InputBackspace,
            InputDelete,
            InputLeft,
            InputRight,
            InputHome,
            InputEnd,
            InputSelectAll,
            InputPaste,
            InputCopy,
            InputCut,
            InputSubmit,
        ]
    );
}

pub mod vernier_app {
    gpui::actions!(vernier_app, [FocusSearch]);
}
use vernier_core::ai::{ChatTurn, NlScreenPlan};
use vernier_core::alert::{AlertEvent, AlertRule};
use vernier_core::config::Settings;
use vernier_core::domain::*;
use vernier_core::factor_eval::{FactorEvalReport, FactorResearchReport};
use vernier_core::factor_lab::FactorRow;
use vernier_core::providers::service::{MarketService, StockContext};
use vernier_core::review::ReviewSnapshot;
use vernier_core::screener::ScreenSummary;
use vernier_core::storage::{JournalData, LedgerData, LocalApiInfo, Store};
use vernier_core::optimizer::OptimizerResult;
use vernier_core::kb::{KbChunk, RagAnswer};
use vernier_core::schedule::ScheduledTask;
use vernier_core::workflows::PortfolioCheck;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Stock,
    News,
    Screen,
    Ai,
    Signal,
    Quant,
    Agents,
    Research,
    Review,
    Portfolio,
    Settings,
}

impl Page {
    pub const ALL: [Page; 12] = [
        Page::Dashboard,
        Page::Stock,
        Page::News,
        Page::Screen,
        Page::Ai,
        Page::Agents,
        Page::Research,
        Page::Quant,
        Page::Review,
        Page::Signal,
        Page::Portfolio,
        Page::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Dashboard => "行情总览",
            Page::Stock => "个股行情",
            Page::News => "资讯中心",
            Page::Screen => "智能选股",
            Page::Ai => "AI 助手",
            Page::Signal => "信号预警",
            Page::Quant => "量化工坊",
            Page::Agents => "多智能体",
            Page::Research => "深度研究",
            Page::Review => "短线复盘",
            Page::Portfolio => "持仓日志",
            Page::Settings => "系统设置",
        }
    }

    /// 侧边栏分组：行情 / 研究 / 量化 / 交易；设置固定在底部。
    pub fn group(self) -> &'static str {
        match self {
            Page::Dashboard | Page::Stock | Page::News => "行情",
            Page::Screen | Page::Ai | Page::Agents | Page::Research => "研究",
            Page::Quant => "量化",
            Page::Review | Page::Signal | Page::Portfolio => "交易",
            Page::Settings => "系统",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StockTab {
    Overview,
    Indicators,
    Flow,
    F10,
    News,
    Signals,
    Decisions,
    Microstructure,
}

impl StockTab {
    pub const ALL: [StockTab; 8] = [
        StockTab::Overview,
        StockTab::Indicators,
        StockTab::Flow,
        StockTab::F10,
        StockTab::News,
        StockTab::Signals,
        StockTab::Decisions,
        StockTab::Microstructure,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StockTab::Overview => "行情",
            StockTab::Indicators => "技术指标",
            StockTab::Flow => "资金筹码",
            StockTab::F10 => "财务",
            StockTab::News => "资讯研报",
            StockTab::Signals => "信号",
            StockTab::Decisions => "决策",
            StockTab::Microstructure => "逐笔/竞价",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuantTab {
    Backtest,
    Strategies,
    Factors,
    Rl,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NewsTab {
    Fast,
    Announcements,
    Reports,
    Lhb,
}

#[derive(Clone, Debug, Default)]
pub struct DashboardData {
    pub indices: Vec<Quote>,
    pub watch_quotes: Vec<Quote>,
    pub movers_up: Vec<StockSnapshot>,
    pub movers_down: Vec<StockSnapshot>,
    pub hot_amount: Vec<StockSnapshot>,
    pub pools: LimitPools,
    pub themes: Vec<ThemeInfo>,
    pub boards: Vec<BoardInfo>,
    pub news: Vec<NewsItem>,
    pub lhb: Vec<LhbItem>,
    pub emotion: EmotionSnapshot,
    pub up_count: u32,
    pub down_count: u32,
    pub flat_count: u32,
    pub total_amount: f64,
    pub updated_at: String,
    pub errors: Vec<String>,
    pub index_sparks: Vec<Vec<f64>>,
    pub watch_sparks: HashMap<String, Vec<f64>>,
    pub northbound: Option<NorthboundFlow>,
    pub margin: Option<MarginSummary>,
}

#[derive(Clone, Debug, Default)]
pub struct SignalItem {
    pub symbol: String,
    pub name: String,
    pub price: f64,
    pub change_pct: f64,
    pub signal: SignalSummary,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct SignalState {
    pub items: Vec<SignalItem>,
    pub rules: Vec<AlertRule>,
    pub events: Vec<AlertEvent>,
    pub loading: bool,
    pub ran: bool,
    pub error: Option<String>,
    pub alert_kind: usize,
}

#[derive(Default)]
pub struct DashboardState {
    pub data: Option<DashboardData>,
    pub loading: bool,
    pub error: Option<String>,
    /// 自选股排序：(列, 是否升序)。None 表示默认顺序。
    pub watch_sort: Option<(usize, bool)>,
    /// 自选分组：0 全部 / 1 核心持仓 / 2 观察 / 3 短线
    pub watch_group: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawTool {
    Cursor,
    Trend,
    HLine,
    Fib,
    Rect,
    Text,
    Eraser,
}

impl DrawTool {
    pub const ALL: [DrawTool; 7] = [DrawTool::Cursor, DrawTool::Trend, DrawTool::HLine, DrawTool::Fib, DrawTool::Rect, DrawTool::Text, DrawTool::Eraser];

    pub fn label(self) -> &'static str {
        match self {
            DrawTool::Cursor => "十字光标",
            DrawTool::Trend => "趋势线",
            DrawTool::HLine => "水平线",
            DrawTool::Fib => "斐波那契",
            DrawTool::Rect => "矩形",
            DrawTool::Text => "文字标注",
            DrawTool::Eraser => "橡皮擦",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartDrawingKind {
    Trend,
    HLine,
    Fib,
    Rect,
    Text,
}

#[derive(Clone, Debug)]
pub struct ChartDrawing {
    pub kind: ChartDrawingKind,
    pub a_bar: f64,
    pub a_price: f64,
    pub b_bar: f64,
    pub b_price: f64,
    pub text: String,
}

#[derive(Default)]
pub struct AiStreamBuf {
    pub text: String,
    pub finished: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfirmAction {
    ClearChat,
    ClearTrades,
    ResetSettings,
}

#[derive(Clone, Debug)]
pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub danger: bool,
    pub action: ConfirmAction,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DrawerKind {
    Alerts,
    Shortcuts,
}

pub struct StockState {
    pub symbol: String,
    pub period: Period,
    pub ctx: Option<StockContext>,
    pub is_index: bool,
    pub index_quote: Option<Quote>,
    pub chart_bars: Vec<Bar>,
    pub chart_ma: (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>),
    pub chart_range: usize,
    pub chart_sub: KlineSub,
    pub chart_hover: Option<usize>,
    pub chart_geom: Arc<Mutex<KlineGeom>>,
    pub chart_loading: bool,
    pub live_refreshing: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub tab: StockTab,
    pub ai_comment: Option<String>,
    pub ai_loading: bool,
    pub ai_error: Option<String>,
    pub ma_visible: [bool; 4],
    pub chart_expanded: bool,
    pub chart_fullscreen: bool,
    pub chart_show_intraday: bool,
    pub chart_zoom: f32,
    pub chart_pan: usize,
    pub draw_tool: DrawTool,
    pub drawings: Vec<ChartDrawing>,
    pub draft: Option<ChartDrawing>,
    /// 拖拽平移状态：(起始 x, 起始 pan, 是否已移动)
    pub drag: Option<(f32, usize, bool)>,
    /// PIT 财务历史（公告日可用）
    pub pit_reports: Vec<PitFinancial>,
    pub ticks: Option<TickList>,
    pub auction: Option<AuctionData>,
    pub margin_stock: Option<MarginStock>,
    pub micro_loading: bool,
    pub micro_error: Option<String>,
}

impl Default for StockState {
    fn default() -> Self {
        Self {
            symbol: "600519".into(),
            period: Period::Daily,
            ctx: None,
            is_index: false,
            index_quote: None,
            chart_bars: Vec::new(),
            chart_ma: (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
            chart_range: 120,
            chart_sub: KlineSub::Macd,
            chart_hover: None,
            chart_geom: Arc::new(Mutex::new(KlineGeom::default())),
            chart_loading: false,
            live_refreshing: false,
            loading: false,
            error: None,
            tab: StockTab::Overview,
            ai_comment: None,
            ai_loading: false,
            ai_error: None,
            ma_visible: [true, true, true, true],
            chart_expanded: false,
            chart_fullscreen: false,
            chart_show_intraday: false,
            chart_zoom: 1.0,
            chart_pan: 0,
            draw_tool: DrawTool::Cursor,
            drawings: Vec::new(),
            draft: None,
            drag: None,
            pit_reports: Vec::new(),
            ticks: None,
            auction: None,
            margin_stock: None,
            micro_loading: false,
            micro_error: None,
        }
    }
}

#[derive(Default)]
pub struct ScreenState {
    pub strategy: String,
    pub picks: Vec<ScreenPick>,
    pub summary: Option<ScreenSummary>,
    pub running: bool,
    pub ran: bool,
    pub error: Option<String>,
    pub last_label: String,
    pub compact: bool,
    pub pending: bool,
    /// 多股对比选中代码（2–4 只）。
    pub compare: Vec<String>,
    /// 行业筛选（空 = 全部）。
    pub industry_filter: String,
}

#[derive(Default)]
pub struct QuantState {
    pub tab: Option<QuantTab>,
    pub strategy: String,
    pub use_watchlist: bool,
    pub liquid_count: usize,
    pub report: Option<BacktestReport>,
    pub running: bool,
    pub error: Option<String>,
    pub rl: Option<RlReport>,
    pub rl_running: bool,
    pub rl_error: Option<String>,
    pub episodes: u32,
    pub factor_rows: Vec<FactorRow>,
    pub factor_percentiles: Vec<(String, f64)>,
    pub factor_loading: bool,
    pub factor_error: Option<String>,
    pub factor_symbol: String,
    pub show_all_trades: bool,
    pub strategy_filter: String,
    pub eval_report: Option<FactorEvalReport>,
    pub eval_running: bool,
    pub eval_error: Option<String>,
    pub eval_pool: usize,
    pub eval_horizon: usize,
    pub eval_use_watchlist: bool,
    pub research: Option<FactorResearchReport>,
    pub research_running: bool,
    pub research_error: Option<String>,
    pub wf: Option<WalkForwardReport>,
    pub wf_running: bool,
    pub wf_error: Option<String>,
    pub wf_windows: usize,
}

pub struct AgentsState {
    pub symbol: String,
    pub analysis: Option<AgentAnalysis>,
    pub perf: Option<PerformanceStats>,
    pub history: Vec<AgentAnalysis>,
    pub running: bool,
    pub error: Option<String>,
    pub use_llm: bool,
    pub elapsed_ms: Option<u64>,
    pub started_at: Option<std::time::Instant>,
}

impl Default for AgentsState {
    fn default() -> Self {
        Self { symbol: "600519".into(), analysis: None, perf: None, history: Vec::new(), running: false, error: None, use_llm: true, elapsed_ms: None, started_at: None }
    }
}

pub struct ResearchState {
    pub symbol: String,
    pub report: Option<ResearchReport>,
    pub history: Vec<ResearchReport>,
    pub running: bool,
    pub error: Option<String>,
    pub use_llm: bool,
    pub kb_hits: Vec<KbChunk>,
    pub kb_answer: Option<RagAnswer>,
    pub kb_running: bool,
    pub kb_syncing: bool,
    pub kb_error: Option<String>,
}

impl Default for ResearchState {
    fn default() -> Self {
        Self { symbol: "600519".into(), report: None, history: Vec::new(), running: false, error: None, use_llm: true, kb_hits: Vec::new(), kb_answer: None, kb_running: false, kb_syncing: false, kb_error: None }
    }
}

pub struct ReviewState {
    pub tab: usize,
    pub snapshot: Option<ReviewSnapshot>,
    pub journal: JournalData,
    pub playbook_stats: Vec<(String, usize, f64, f64)>,
    pub sentiment_stats: Vec<(String, usize, f64)>,
    pub loading: bool,
    pub error: Option<String>,
    pub playbook_idx: usize,
    pub side_buy: bool,
    pub ai_comment: Option<String>,
    pub ai_running: bool,
    pub ai_error: Option<String>,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self {
            tab: 0,
            snapshot: None,
            journal: JournalData::default(),
            playbook_stats: Vec::new(),
            sentiment_stats: Vec::new(),
            loading: false,
            error: None,
            playbook_idx: 0,
            side_buy: true,
            ai_comment: None,
            ai_running: false,
            ai_error: None,
        }
    }
}

pub struct PortfolioState {
    pub tab: usize,
    pub check: Option<PortfolioCheck>,
    pub ledger: LedgerData,
    pub loading: bool,
    pub error: Option<String>,
    pub side_buy: bool,
    pub playbook_idx: usize,
    pub ai_comment: Option<String>,
    pub ai_running: bool,
    pub ai_error: Option<String>,
    pub opt: Option<OptimizerResult>,
    pub opt_running: bool,
    pub opt_error: Option<String>,
    pub opt_max_weight: f64,
}

impl Default for PortfolioState {
    fn default() -> Self {
        Self { tab: 0, check: None, ledger: LedgerData::default(), loading: false, error: None, side_buy: true, playbook_idx: 0, ai_comment: None, ai_running: false, ai_error: None, opt: None, opt_running: false, opt_error: None, opt_max_weight: 0.35 }
    }
}

#[derive(Default)]
pub struct NewsState {
    pub tab: Option<NewsTab>,
    pub category: String,
    pub only_watch: bool,
    pub fast: Vec<NewsItem>,
    pub announcements: Vec<NewsItem>,
    pub reports: Vec<ResearchReportItem>,
    pub lhb: Vec<LhbItem>,
    pub loading: bool,
    pub error: Option<String>,
    pub report_kind: String,
    pub reports_loaded_kind: String,
    pub starred: HashSet<String>,
    pub read: HashSet<String>,
    pub lhb_selected: Option<LhbItem>,
    pub lhb_seats: Vec<LhbSeat>,
    pub lhb_seats_loading: bool,
    pub lhb_seats_error: Option<String>,
    pub only_starred: bool,
}

pub struct AiState {
    pub messages: Vec<ChatTurn>,
    pub sending: bool,
    pub error: Option<String>,
    pub nl_plan: Option<NlScreenPlan>,
    pub nl_picks: Vec<ScreenPick>,
    pub nl_summary: Option<ScreenSummary>,
    pub nl_running: bool,
    pub nl_error: Option<String>,
    pub nl_ai_rerank: bool,
    pub nl_ran: bool,
    pub nl_generation: u64,
    pub chat_export_note: Option<String>,
    pub chat_generation: u64,
    pub stream_buf: Arc<Mutex<AiStreamBuf>>,
    pub cancel: Arc<AtomicBool>,
    pub stopped: bool,
}

impl Default for AiState {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            sending: false,
            error: None,
            nl_plan: None,
            nl_picks: Vec::new(),
            nl_summary: None,
            nl_running: false,
            nl_error: None,
            nl_ai_rerank: true,
            nl_ran: false,
            nl_generation: 0,
            chat_export_note: None,
            chat_generation: 0,
            stream_buf: Arc::new(Mutex::new(AiStreamBuf::default())),
            cancel: Arc::new(AtomicBool::new(false)),
            stopped: false,
        }
    }
}

#[derive(Default)]
pub struct SettingsState {
    pub tab: usize,
    pub testing_llm: bool,
    pub llm_test_result: Option<String>,
    pub llm_test_error: Option<String>,
    /// 设置页顶部草稿模式：未点击“保存”前不改变 `settings.llm.mode`。
    pub draft_llm_mode: vernier_core::llm::LlmMode,
    /// DSH 模型选择/允许开关草稿（显式保存时写入 `settings.llm.dsh`）。
    pub dsh_draft: vernier_core::llm::DshConfig,
    pub dsh_discovering: bool,
    pub dsh_probe_status: DshProbeStatus,
    pub dsh_probe_error: Option<String>,
    pub dsh_notice: Option<String>,
    pub dsh_discover_seq: u64,
    pub dsh_test_seq: u64,
    pub checking_sources: bool,
    pub source_message: Option<String>,
    pub show_key: bool,
    pub update_checking: bool,
    pub update_message: Option<String>,
    pub webhook_testing: bool,
    pub webhook_message: Option<String>,
    pub schedules: Vec<ScheduledTask>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DshProbeStatus {
    #[default]
    Idle,
    Discovering,
    Ready,
    Failed,
}

#[derive(Clone, Debug)]
pub enum InputEvent {
    Submit,
    Changed,
}

/// 轻量文本输入框实体（支持光标移动、选区全选、删除、粘贴、中文输入与回车提交）。
pub struct TextInput {
    pub value: String,
    pub placeholder: SharedString,
    pub password: bool,
    focus_handle: FocusHandle,
    id: u64,
    cursor: usize,
    select_all: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// 搜索框回车后把焦点交还给根节点，保证 1–9/0/-/= 全局快捷键可用。
    pub restore_focus: Option<FocusHandle>,
}

impl EventEmitter<InputEvent> for TextInput {}

static INPUT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, initial: impl Into<String>, password: bool, cx: &mut Context<Self>) -> Self {
        let value = initial.into();
        let cursor = value.len();
        Self {
            value,
            placeholder: placeholder.into(),
            password,
            focus_handle: cx.focus_handle(),
            id: INPUT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            cursor,
            select_all: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            restore_focus: None,
        }
    }

    pub fn text(&self) -> String {
        self.value.trim().to_string()
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.value = text.into();
        self.cursor = self.value.len();
        self.select_all = false;
        self.marked_range = None;
        cx.notify();
    }

    pub fn focus_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.cursor = self.value.len();
        self.select_all = false;
        cx.notify();
    }

    pub fn set_restore_focus(&mut self, handle: FocusHandle) {
        self.restore_focus = Some(handle);
    }

    pub fn toggle_password(&mut self, cx: &mut Context<Self>) {
        self.password = !self.password;
        cx.notify();
    }

    pub fn is_password(&self) -> bool {
        self.password
    }

    fn byte_to_utf16(&self, byte: usize) -> usize {
        let mut b = byte.min(self.value.len());
        while b > 0 && !self.value.is_char_boundary(b) {
            b -= 1;
        }
        self.value[..b].encode_utf16().count()
    }

    fn utf16_to_byte(&self, units: usize) -> usize {
        let mut acc = 0usize;
        for (byte, ch) in self.value.char_indices() {
            if acc >= units {
                return byte;
            }
            acc += ch.len_utf16();
        }
        self.value.len()
    }

    fn byte_range_from_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.utf16_to_byte(range.start)..self.utf16_to_byte(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.byte_to_utf16(range.start)..self.byte_to_utf16(range.end)
    }

    fn delete_selection_if_any(&mut self) -> bool {
        if self.select_all && !self.value.is_empty() {
            self.value.clear();
            self.cursor = 0;
            self.select_all = false;
            self.marked_range = None;
            return true;
        }
        false
    }

    fn insert_clipboard_text(&mut self, text: &str) {
        let clean: String = text.trim().chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        self.delete_selection_if_any();
        let pos = self.cursor_pos();
        self.value.insert_str(pos, &clean);
        self.cursor = pos + clean.len();
        self.marked_range = None;
    }

    fn on_backspace(&mut self, _: &vernier_input::InputBackspace, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection_if_any() {
            let pos = self.cursor_pos();
            if pos > 0 {
                let prev = self.prev_boundary(pos);
                self.value.drain(prev..pos);
                self.cursor = prev;
            }
        }
        self.marked_range = None;
        cx.notify();
        cx.emit(InputEvent::Changed);
    }

    fn on_delete(&mut self, _: &vernier_input::InputDelete, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection_if_any() {
            let pos = self.cursor_pos();
            if pos < self.value.len() {
                let next = self.next_boundary(pos);
                self.value.drain(pos..next);
                self.cursor = pos;
            }
        }
        self.marked_range = None;
        cx.notify();
        cx.emit(InputEvent::Changed);
    }

    fn on_left(&mut self, _: &vernier_input::InputLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor = self.prev_boundary(self.cursor_pos());
        self.select_all = false;
        cx.notify();
    }

    fn on_right(&mut self, _: &vernier_input::InputRight, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor = self.next_boundary(self.cursor_pos());
        self.select_all = false;
        cx.notify();
    }

    fn on_home(&mut self, _: &vernier_input::InputHome, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor = 0;
        self.select_all = false;
        cx.notify();
    }

    fn on_end(&mut self, _: &vernier_input::InputEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor = self.value.len();
        self.select_all = false;
        cx.notify();
    }

    fn on_select_all(&mut self, _: &vernier_input::InputSelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all = !self.value.is_empty();
        self.cursor = self.value.len();
        cx.notify();
    }

    fn on_paste(&mut self, _: &vernier_input::InputPaste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.insert_clipboard_text(&text);
            cx.notify();
            cx.emit(InputEvent::Changed);
        }
    }

    fn on_copy(&mut self, _: &vernier_input::InputCopy, _: &mut Window, cx: &mut Context<Self>) {
        if self.select_all && !self.value.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.value.clone()));
        }
    }

    fn on_cut(&mut self, _: &vernier_input::InputCut, _: &mut Window, cx: &mut Context<Self>) {
        if self.select_all && !self.value.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.value.clone()));
            self.value.clear();
            self.cursor = 0;
            self.select_all = false;
            self.marked_range = None;
            cx.notify();
            cx.emit(InputEvent::Changed);
        }
    }

    fn on_submit(&mut self, _: &vernier_input::InputSubmit, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Submit);
        if let Some(handle) = self.restore_focus.clone() {
            handle.focus(window, cx);
        }
        cx.notify();
    }

    fn cursor_pos(&self) -> usize {
        let mut c = self.cursor.min(self.value.len());
        while !self.value.is_char_boundary(c) {
            c -= 1;
        }
        c
    }

    fn prev_boundary(&self, idx: usize) -> usize {
        self.value[..idx].char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    }

    fn next_boundary(&self, idx: usize) -> usize {
        self.value[idx..].chars().next().map(|c| idx + c.len_utf8()).unwrap_or(self.value.len())
    }

}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(&mut self, range_utf16: Range<usize>, adjusted_range: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.byte_range_from_utf16(range_utf16);
        *adjusted_range = Some(self.range_to_utf16(&range));
        self.value.get(range).map(|s| s.to_string())
    }

    fn selected_text_range(&mut self, _ignore_disabled_input: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let range = if self.select_all {
            0..self.byte_to_utf16(self.value.len())
        } else {
            let c = self.byte_to_utf16(self.cursor_pos());
            c..c
        };
        Some(UTF16Selection { range, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range_utf16: Option<Range<usize>>, new_text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = match range_utf16 {
            Some(r) => self.byte_range_from_utf16(r),
            None if self.select_all => 0..self.value.len(),
            None if self.marked_range.is_some() => self.marked_range.clone().unwrap(),
            None => {
                let c = self.cursor_pos();
                c..c
            }
        };
        let clean: String = new_text.chars().filter(|c| !c.is_control()).collect();
        let mut end = range.start.min(self.value.len());
        let mut start = range.start.min(self.value.len());
        while start > 0 && !self.value.is_char_boundary(start) {
            start -= 1;
        }
        end = self.value.len().max(start).min(range.end.max(start));
        while end < self.value.len() && !self.value.is_char_boundary(end) {
            end += 1;
        }
        if start > end {
            return;
        }
        self.value.replace_range(start..end, &clean);
        self.cursor = start + clean.len();
        self.select_all = false;
        self.marked_range = None;
        cx.notify();
        cx.emit(InputEvent::Changed);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = match range_utf16 {
            Some(r) => self.byte_range_from_utf16(r),
            None if self.select_all => 0..self.value.len(),
            None if self.marked_range.is_some() => self.marked_range.clone().unwrap(),
            None => {
                let c = self.cursor_pos();
                c..c
            }
        };
        let mut start = range.start.min(self.value.len());
        while start > 0 && !self.value.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = range.end.min(self.value.len()).max(start);
        while end < self.value.len() && !self.value.is_char_boundary(end) {
            end += 1;
        }
        let clean: String = new_text.chars().filter(|c| !c.is_control()).collect();
        self.value.replace_range(start..end, &clean);
        self.cursor = start + clean.len();
        self.select_all = false;
        self.marked_range = if clean.is_empty() { None } else { Some(start..self.cursor) };
        cx.notify();
        cx.emit(InputEvent::Changed);
    }

    fn bounds_for_range(&mut self, _range_utf16: Range<usize>, _element_bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    fn character_index_for_point(&mut self, _point: gpui::Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

struct TextPrepaint {
    line: ShapedLine,
    cursor: Option<gpui::PaintQuad>,
    selection: Option<gpui::PaintQuad>,
}

struct TextElement {
    input: Entity<TextInput>,
    theme: crate::theme::Theme,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = TextPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let display: SharedString = if input.password {
            "•".repeat(input.value.chars().count()).into()
        } else {
            input.value.clone().into()
        };
        let focused = input.focus_handle.is_focused(window);
        let placeholder = display.is_empty();
        let shown: SharedString = if placeholder { input.placeholder.clone() } else { display.clone() };
        let style = window.text_style();
        let color = if placeholder { rgb(self.theme.muted) } else { rgb(self.theme.text) };
        let run = TextRun {
            len: shown.len(),
            font: style.font(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(shown, font_size, &[run], None);
        let cursor = if focused && !placeholder {
            let cursor_byte = if input.password {
                input.value[..input.cursor_pos()].chars().count() * "•".len()
            } else {
                input.cursor_pos()
            };
            let x = line.x_for_index(cursor_byte.min(display.len()));
            Some(fill(
                Bounds::new(point(bounds.left() + x, bounds.top() + px(1.)), size(px(1.5), bounds.bottom() - bounds.top() - px(2.))),
                rgb(self.theme.accent),
            ))
        } else if focused && placeholder {
            Some(fill(
                Bounds::new(point(bounds.left(), bounds.top() + px(1.)), size(px(1.5), bounds.bottom() - bounds.top() - px(2.))),
                rgb(self.theme.accent),
            ))
        } else {
            None
        };
        let selection = if focused && input.select_all && !placeholder {
            let w = line.x_for_index(display.len());
            Some(fill(
                Bounds::new(point(bounds.left(), bounds.top()), size(w, bounds.bottom() - bounds.top())),
                rgb(self.theme.accent_soft),
            ))
        } else {
            None
        };
        TextPrepaint { line, cursor, selection }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        let line = std::mem::replace(&mut prepaint.line, window.text_system().shape_line("".into(), px(12.), &[], None));
        let _ = line.paint(bounds.origin, window.line_height(), gpui::TextAlign::Left, None, window, cx);
        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl gpui::Render for TextInput {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let theme = cx.try_global::<crate::theme::ThemeGlobal>().map(|g| g.0).unwrap_or_else(crate::theme::Theme::dark);
        let focused = self.focus_handle.is_focused(_window);
        div()
            .id(SharedString::from(format!("ti-{}", self.id)))
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .w_full()
            .px(px(9.))
            .py(px(5.5))
            .rounded(px(8.))
            .bg(rgb(if focused { theme.surface } else { theme.surface2 }))
            .border_1()
            .border_color(rgb(if focused { theme.accent } else { theme.border_soft }))
            .text_size(px(12.))
            .text_color(rgb(theme.text))
            .overflow_hidden()
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.cursor = this.value.len();
                this.select_all = false;
                cx.notify();
            }))
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_submit))
            .child(TextElement { input: cx.entity(), theme })
    }
}


pub struct VernierApp {
    pub store: Arc<Store>,
    pub svc: Arc<MarketService>,
    pub settings: Settings,
    pub page: Page,
    pub nav_seq: u64,
    pub _subscriptions: Vec<gpui::Subscription>,
    pub toast: Option<String>,
    pub api_info: Option<LocalApiInfo>,
    pub service_started: bool,
    pub dash: DashboardState,
    pub signal: SignalState,
    pub stock: StockState,
    pub screen: ScreenState,
    pub quant: QuantState,
    pub agents: AgentsState,
    pub research: ResearchState,
    pub review: ReviewState,
    pub portfolio: PortfolioState,
    pub news: NewsState,
    pub ai: AiState,
    pub settings_state: SettingsState,
    pub tick_seconds: i64,
    pub source_statuses: Vec<SourceStatus>,
    pub history_status: vernier_core::db::HistorySyncStatus,
    pub sync_poll_ticks: u32,
    // 输入框
    pub root_focus: FocusHandle,
    pub search_input: Entity<TextInput>,
    pub stock_input: Entity<TextInput>,
    pub kb_input: Entity<TextInput>,
    pub agents_input: Entity<TextInput>,
    pub research_input: Entity<TextInput>,
    pub journal_symbol_input: Entity<TextInput>,
    pub journal_plan_input: Entity<TextInput>,
    pub trade_symbol_input: Entity<TextInput>,
    pub trade_price_input: Entity<TextInput>,
    pub trade_qty_input: Entity<TextInput>,
    pub llm_base_input: Entity<TextInput>,
    pub llm_key_input: Entity<TextInput>,
    pub llm_model_input: Entity<TextInput>,
    pub llm_fallback_input: Entity<TextInput>,
    pub llm_proxy_input: Entity<TextInput>,
    pub llm_dsh_exec_input: Entity<TextInput>,
    pub dsh_models_scroll: gpui::ScrollHandle,
    pub proxy_input: Entity<TextInput>,
    pub webhook_url_input: Entity<TextInput>,
    pub refresh_input: Entity<TextInput>,
    pub history_days_input: Entity<TextInput>,
    pub api_port_input: Entity<TextInput>,
    pub alert_symbol_input: Entity<TextInput>,
    pub alert_threshold_input: Entity<TextInput>,
    pub ai_input: Entity<TextInput>,
    pub nl_input: Entity<TextInput>,
    pub factor_input: Entity<TextInput>,
    pub strategy_input: Entity<TextInput>,
    pub trade_csv_input: Entity<TextInput>,
    pub screen_pe_max_input: Entity<TextInput>,
    pub screen_cap_min_input: Entity<TextInput>,
    pub screen_chg_min_input: Entity<TextInput>,
    pub system_dark: bool,
    pub search_suggest: Vec<StockSnapshot>,
    pub search_seq: u64,
    pub sensitivity: vernier_core::signal::Sensitivity,
    pub sidebar_collapsed: bool,
    pub confirm: Option<ConfirmDialog>,
    pub drawer: Option<DrawerKind>,
    pub settings_search_input: Entity<TextInput>,
    pub scroll_handle: gpui::ScrollHandle,
    pub schedule_running: std::collections::HashSet<String>,
}

pub fn make_input(cx: &mut Context<VernierApp>, placeholder: &str, initial: &str, password: bool) -> Entity<TextInput> {
    let placeholder = placeholder.to_string();
    let initial = initial.to_string();
    cx.new(move |cx| TextInput::new(placeholder, initial, password, cx))
}
