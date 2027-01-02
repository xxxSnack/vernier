//! 应用外壳：状态初始化、后台任务（真实数据）、导航与根视图渲染。

use crate::icons::{icon, Icon};
use crate::state::*;
use vernier_core::kb;
use vernier_core::schedule as sched;
use crate::theme::{Theme, ThemeGlobal};
use crate::widgets::*;
use gpui::prelude::*;
use gpui_component::avatar::Avatar;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui::{div, img, linear_color_stop, linear_gradient, px, rgb, Animation, AnimationExt, AppContext, ClickEvent, Context, Div, FontWeight, Image, ImageFormat, PathPromptOptions, SharedString, Window, WindowAppearance};
use vernier_core::ai::{self, ChatTurn};
use vernier_core::alert::{self, AlertKind, AlertRule};
use vernier_core::config::{data_dir, Settings};
use vernier_core::domain::*;
use vernier_core::factor_lab::{self, FactorRow};
use vernier_core::indicators::sma;
use vernier_core::journal::create_entry;
use vernier_core::llm::{LlmConfig, LlmMode};
use vernier_core::providers::cache;
use vernier_core::providers::service::MarketService;
use vernier_core::review::{create_verification, ReviewSnapshot};
use vernier_core::signal::{evaluate, Sensitivity};
use vernier_core::storage::{import_trades_file, Store};
use vernier_core::util::{normalize_symbol, now_str, now_ts, today_str};
use vernier_core::workflows::{self, PortfolioCheck};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

fn app_icon() -> Arc<Image> {
    static ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../assets/vernier-icon.png").to_vec(),
        ))
    });
    ICON.clone()
}

fn sync_gc_theme(cx: &mut gpui::App, t: Theme, font_scale: f32, density: f32) {
    use gpui_component::{Theme as GcTheme, ThemeMode as GcMode};
    GcTheme::change(if t.is_dark() { GcMode::Dark } else { GcMode::Light }, None, cx);
    GcTheme::update(cx, |theme| {
        theme.font_family = "Manrope".into();
        theme.mono_font_family = "JetBrains Mono".into();
        theme.font_size = px(13.0 * font_scale);
        theme.mono_font_size = px(11.5 * font_scale);
        theme.radius = px(8.0 * density);
        theme.radius_lg = px(12.0 * density);
        theme.colors.background = rgb(t.bg).into();
        theme.colors.foreground = rgb(t.text).into();
        theme.colors.border = rgb(t.border).into();
        theme.colors.primary = rgb(t.accent).into();
        theme.colors.primary_foreground = rgb(0xFFFFFF).into();
        theme.colors.primary_hover = rgb(t.accent_hover).into();
        theme.colors.primary_active = rgb(t.accent).into();
        theme.colors.muted = rgb(t.surface2).into();
        theme.colors.muted_foreground = rgb(t.muted).into();
        theme.colors.secondary = rgb(t.surface2).into();
        theme.colors.secondary_foreground = rgb(t.text).into();
        theme.colors.danger = rgb(t.up).into();
        theme.colors.success = rgb(t.good).into();
        theme.colors.warning = rgb(t.warn).into();
        theme.colors.skeleton = rgb(t.surface3).into();
        theme.colors.ring = rgb(t.accent).into();
    });
}

fn make_service(settings: &Settings) -> Arc<MarketService> {
    let proxy = settings.proxy.trim();
    let proxy_opt = if proxy.is_empty() { None } else { Some(proxy) };
    Arc::new(MarketService::new(proxy_opt, &data_dir()))
}

impl VernierApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let root = data_dir();
        let store = Arc::new(Store::new(&root));
        let (mut settings, allow_env_key, corrupt_settings) = store.settings_with_env_policy();
        // 环境变量 DEEPSEEK_API_KEY 仅补充“正常配置且显式 API 模式、模型非空、Key 为空”的初始 Key；
        // 损坏配置、DSH 模式、空 API 模型均不吸收环境变量，也不会静默切回 API。
        if allow_env_key && settings.llm.mode == LlmMode::Api && settings.llm.api_key.trim().is_empty() {
            if let Ok(key) = std::env::var("DEEPSEEK_API_KEY") {
                if !key.trim().is_empty() {
                    settings.llm.api_key = key.trim().to_string();
                    store.save_settings(&settings);
                }
            }
        }
        let svc = make_service(&settings);
        let history_status = svc.history_sync_status(settings.history_days.clamp(30, 3650));
        let mut theme = Theme::for_dark(settings.is_theme_dark());
        if !settings.red_up {
            std::mem::swap(&mut theme.up, &mut theme.down);
            std::mem::swap(&mut theme.up_soft, &mut theme.down_soft);
        }
        cx.set_global(ThemeGlobal(theme));
        sync_gc_theme(cx, theme, settings.font_scale_factor(), settings.density_factor());
        let sensitivity = match settings.sensitivity.as_str() {
            "sensitive" => Sensitivity::Sensitive,
            "strict" => Sensitivity::Strict,
            _ => Sensitivity::Standard,
        };
        let journal_data = store.journal();
        let ledger = store.ledger(settings.initial_cash);
        let watch_first = settings.watchlist.first().cloned().unwrap_or_else(|| "600519".into());
        let stock_symbol = "600519".to_string();
        let llm_ready = settings.llm_with_proxy().is_ready();

        let root_focus = cx.focus_handle();
        let search_input = make_input(cx, "搜索代码 / 名称 / 拼音", "", false);
        let restore = root_focus.clone();
        search_input.update(cx, |input, cx| {
            input.set_restore_focus(restore);
            cx.notify();
        });
        let stock_input = make_input(cx, "股票代码 / 名称", &stock_symbol, false);
        let kb_input = make_input(cx, "问本地知识库：如 茅台 ROE 现金流", "", false);
        let agents_input = make_input(cx, "输入股票代码，如 600519 或 300750", &stock_symbol, false);
        let research_input = make_input(cx, "输入股票代码，如 600519 或 300750", &stock_symbol, false);
        let journal_symbol_input = make_input(cx, "股票代码", &stock_symbol, false);
        let journal_plan_input = make_input(cx, "交易计划 / 复盘笔记", "", false);
        let trade_symbol_input = make_input(cx, "股票代码", &watch_first, false);
        let trade_price_input = make_input(cx, "成交价（留空=现价）", "", false);
        let trade_qty_input = make_input(cx, "数量（股）", "100", false);
        let llm_base_input = make_input(cx, "Base URL", &settings.llm.base_url, false);
        let llm_key_input = make_input(cx, "API Key（sk-...）", &settings.llm.api_key, true);
        let llm_model_input = make_input(cx, "模型名（deepseek-flash）", &settings.llm.model, false);
        let llm_fallback_input = make_input(cx, "备用模型（可选，主模型失败后自动重试）", &settings.llm.fallback_model, false);
        let llm_proxy_input = make_input(cx, "LLM 代理（可留空）", &settings.llm.proxy, false);
        let llm_dsh_exec_input = make_input(cx, "dsh（默认命令或本地可执行文件路径）", &settings.llm.dsh.executable, false);
        let agent_dsh_exec_input = make_input(cx, "dsh（独立助手默认命令或本地可执行文件路径）", &settings.agent_dsh().executable, false);
        let proxy_input = make_input(cx, "HTTP 代理（如 http://127.0.0.1:7890，留空直连）", &settings.proxy, false);
        let webhook_url_input = make_input(cx, "Webhook URL（飞书 / 企业微信 / 钉钉 / 自定义）", &settings.webhook_url, false);
        let refresh_input = make_input(cx, "自动刷新秒数（0=关闭）", &settings.refresh_secs.to_string(), false);
        let history_days_input = make_input(cx, "历史K线保留天数（30-3650）", &settings.history_days.to_string(), false);
        let api_port_input = make_input(cx, "端口", &settings.api_port.to_string(), false);
        let alert_symbol_input = make_input(cx, "代码，如 600519", &watch_first, false);
        let alert_threshold_input = make_input(cx, "阈值（价格/百分比/量比/路数）", "", false);
        let ai_input = make_input(cx, "问：分析贵州茅台 / 今天涨停和主线板块如何？", "", false);
        let nl_input = make_input(cx, "如：PE < 20、ROE > 10% 的消费股", "", false);
        let factor_input = make_input(cx, "计算因子的股票代码", &stock_symbol, false);
        let strategy_input = make_input(cx, "回测策略 ID，如 vq01", "vq01", false);
        let trade_csv_input = make_input(cx, "同花顺导出成交记录 CSV 路径，例如 D:\\成交.xlsx.csv", "", false);
        let screen_pe_max_input = make_input(cx, "如 30", "", false);
        let screen_cap_min_input = make_input(cx, "如 100", "", false);
        let screen_chg_min_input = make_input(cx, "如 0", "", false);
        let settings_search_input = make_input(cx, "搜索设置", "", false);

        let chat = store.chat();
        let agent_history = store.list_agents();
        let mut signal_state = SignalState::default();
        signal_state.rules = store.alerts();
        signal_state.events = store.alert_events();

        let schedules_init = store.schedules();
        let dsh_probe_status = if settings.llm.dsh.models.is_empty() { DshProbeStatus::Idle } else { DshProbeStatus::Ready };
        let agent_dsh_init = settings.agent_dsh().clone();
        let agent_dsh_probe_status = if agent_dsh_init.models.is_empty() {
            DshProbeStatus::Idle
        } else {
            DshProbeStatus::Ready
        };
        let settings_state = SettingsState {
            schedules: schedules_init,
            draft_llm_mode: settings.llm.mode,
            dsh_draft: settings.llm.dsh.clone(),
            dsh_probe_status,
            agent_dsh_draft: agent_dsh_init,
            agent_dsh_probe_status,
            ..Default::default()
        };
        let mut app = Self {
            store,
            svc,
            settings,
            page: Page::Dashboard,
            nav_seq: 0,
            _subscriptions: Vec::new(),
            toast: None,
            api_info: None,
            service_started: false,
            dash: DashboardState::default(),
            signal: signal_state,
            stock: StockState { symbol: stock_symbol, ..Default::default() },
            screen: ScreenState { strategy: "balanced_alpha".into(), ..Default::default() },
            quant: QuantState {
                tab: Some(QuantTab::Backtest),
                strategy: "vq01".into(),
                use_watchlist: false,
                liquid_count: 12,
                episodes: 50,
                eval_pool: 20,
                eval_horizon: 5,
                wf_windows: 4,
                ..Default::default()
            },
            agents: AgentsState { analysis: None, history: agent_history, use_llm: llm_ready, view: SubPageView::Home, ..Default::default() },
            research: ResearchState { use_llm: llm_ready, view: SubPageView::Home, ..Default::default() },
            review: ReviewState { journal: journal_data, ..Default::default() },
            portfolio: PortfolioState { ledger, ..Default::default() },
            news: NewsState { report_kind: "industry".into(), ..Default::default() },
            ai: AiState { messages: chat, ..Default::default() },
            dsh: crate::dsh_ui::DshUiState::new(cx),
            settings_state,
            tick_seconds: 0,
            source_statuses: Vec::new(),
            history_status,
            sync_poll_ticks: 0,
            root_focus,
            search_input,
            stock_input,
            kb_input,
            agents_input,
            research_input,
            journal_symbol_input,
            journal_plan_input,
            trade_symbol_input,
            trade_price_input,
            trade_qty_input,
            llm_base_input,
            llm_key_input,
            llm_model_input,
            llm_fallback_input,
            llm_proxy_input,
            llm_dsh_exec_input,
            dsh_models_scroll: gpui::ScrollHandle::new(),
            agent_dsh_exec_input,
            agent_dsh_models_scroll: gpui::ScrollHandle::new(),
            proxy_input,
            webhook_url_input,
            refresh_input,
            history_days_input,
            api_port_input,
            alert_symbol_input,
            alert_threshold_input,
            ai_input,
            nl_input,
            factor_input,
            strategy_input,
            trade_csv_input,
            screen_pe_max_input,
            screen_cap_min_input,
            screen_chg_min_input,
            system_dark: false,
            search_suggest: Vec::new(),
            search_seq: 0,
            sensitivity,
            sidebar_collapsed: false,
            confirm: None,
            drawer: None,
            settings_search_input,
            scroll_handle: gpui::ScrollHandle::new(),
            schedule_running: HashSet::new(),
        };
        if corrupt_settings {
            app.toast = Some("settings.json 解析失败：已安全停用 AI（DSH 未配置模式，不复用环境 Key）；请在设置中重新配置或导入设置".into());
        }
        let mut subs = Vec::new();
        subs.push(cx.subscribe(&app.search_input, |this, _, ev: &InputEvent, cx| match ev {
            InputEvent::Submit => this.on_search(cx),
            InputEvent::Changed => this.on_search_changed(cx),
        }));
        subs.push(cx.subscribe(&app.stock_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.on_load_stock_click(cx) }));
        subs.push(cx.subscribe(&app.agents_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.run_agents(cx) }));
        subs.push(cx.subscribe(&app.research_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.run_research(cx) }));
        subs.push(cx.subscribe(&app.kb_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.run_kb_answer(cx) }));
        subs.push(cx.subscribe(&app.ai_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.send_ai(cx) }));
        subs.push(cx.subscribe(&app.nl_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.run_nl_screen(cx) }));
        subs.push(cx.subscribe(&app.factor_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.load_factors(cx) }));
        subs.push(cx.subscribe(&app.strategy_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.run_backtest(cx) }));
        subs.push(cx.observe(&app.settings_search_input, |_this, _, cx| cx.notify()));
        for input in [&app.llm_base_input, &app.llm_key_input, &app.llm_model_input, &app.llm_fallback_input, &app.llm_proxy_input] {
            subs.push(cx.subscribe(input, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Changed) {
                    this.invalidate_llm_test_state();
                    cx.notify();
                }
            }));
        }
        subs.push(cx.subscribe(&app.llm_dsh_exec_input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                let draft = &mut this.settings_state.dsh_draft;
                let previous = draft.executable_path();
                draft.executable = this.llm_dsh_exec_input.read(cx).text();
                draft.normalize_executable();
                if draft.executable == previous {
                    return;
                }
                draft.allowed.clear();
                draft.apply_discovery(Vec::new());
                this.settings_state.dsh_notice = Some("DSH 路径已更改，请刷新模型并重新选择。".into());
                this.settings_state.dsh_discover_seq = this.settings_state.dsh_discover_seq.wrapping_add(1);
                this.settings_state.dsh_discovering = false;
                this.settings_state.dsh_probe_status = DshProbeStatus::Idle;
                this.settings_state.dsh_probe_error = None;
                this.invalidate_llm_test_state();
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&app.agent_dsh_exec_input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                let draft = &mut this.settings_state.agent_dsh_draft;
                let previous = draft.executable_path();
                draft.executable = this.agent_dsh_exec_input.read(cx).text();
                draft.normalize_executable();
                if draft.executable == previous {
                    return;
                }
                draft.allowed.clear();
                draft.apply_discovery(Vec::new());
                this.settings_state.agent_dsh_notice = Some("独立助手的 DSH 路径已更改，请刷新模型并重新选择。".into());
                this.settings_state.agent_dsh_discover_seq = this.settings_state.agent_dsh_discover_seq.wrapping_add(1);
                this.settings_state.agent_dsh_discovering = false;
                this.settings_state.agent_dsh_probe_status = DshProbeStatus::Idle;
                this.settings_state.agent_dsh_probe_error = None;
                cx.notify();
            }
        }));
        subs.push(cx.on_app_quit(|this, _cx| {
            this.dsh.shutdown();
            let _ = vernier_core::dsh::shutdown();
            async move {}
        }));
        subs.push(cx.observe(&app.screen_pe_max_input, |_this, _, cx| cx.notify()));
        subs.push(cx.observe(&app.screen_cap_min_input, |_this, _, cx| cx.notify()));
        subs.push(cx.observe(&app.screen_chg_min_input, |_this, _, cx| cx.notify()));
        subs.push(cx.subscribe(&app.history_days_input, |this, _, ev: &InputEvent, cx| if matches!(ev, InputEvent::Submit) { this.save_history_settings(cx) }));
        app._subscriptions = subs;
        crate::dsh_ui::init(&mut app, cx);
        app
    }

    pub fn effective_dark(&self) -> bool {
        match self.settings.theme.as_str() {
            "dark" => true,
            "system" => self.system_dark,
            _ => false,
        }
    }

    pub fn theme(&self) -> Theme {
        let mut t = Theme::for_dark(self.effective_dark());
        if !self.settings.red_up {
            std::mem::swap(&mut t.up, &mut t.down);
            std::mem::swap(&mut t.up_soft, &mut t.down_soft);
        }
        t
    }

    pub fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let t = self.theme();
        cx.set_global(ThemeGlobal(t));
        sync_gc_theme(cx, t, self.settings.font_scale_factor(), self.settings.density_factor());
        cx.notify();
    }

    /// 跟随系统外观：窗口外观变化时只在 theme=system 下重新应用主题。
    pub fn observe_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_dark = matches!(window.appearance(), WindowAppearance::Dark);
        let sub = cx.observe_window_appearance(window, |this, window, cx| {
            let dark = matches!(window.appearance(), WindowAppearance::Dark);
            if this.system_dark != dark {
                this.system_dark = dark;
                if this.settings.theme == "system" {
                    this.apply_theme(cx);
                }
            }
        });
        self._subscriptions.push(sub);
        if self.settings.theme == "system" {
            self.apply_theme(cx);
        }
        self.root_focus.focus(window, cx);
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let msg = msg.into();
        self.toast = Some(msg.clone());
        cx.notify();
        let exec = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            exec.timer(Duration::from_millis(4000)).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_deref() == Some(msg.as_str()) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 启动时调用：加载首屏真实数据、启动本地 API 与自动刷新。
    pub fn bootstrap(&mut self, cx: &mut Context<Self>) {
        cx.set_global(ThemeGlobal(self.theme()));
        self.refresh_dashboard(cx);
        self.load_stock(self.stock.symbol.clone(), cx);
        self.load_review(cx);
        self.load_portfolio(cx);
        self.load_news(cx);
        if self.settings.auto_start_api {
            self.start_api(cx);
        }
        // 独立 AI 助手：启动时若开关已开启则与开关共用初始化启动本地运行时。
        crate::dsh_ui::on_settings_changed(self, cx);
        // 全市场历史日 K（SQLite）：启动即复用当日数据；缺失/跨日时后台按保留天数同步。
        let svc_bg = self.svc.clone();
        let history_days = self.settings.history_days.clamp(30, 3650);
        std::thread::spawn(move || {
            let _ = svc_bg.sync_history(history_days, false);
        });
        self.history_status = self.svc.history_sync_status(history_days);
        self.sync_poll_ticks = 24;
        // 自动刷新（盘中刷新行情/预警/自选信号；个股页盘中轻量更新当前价与日K）。
        let exec = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            exec.timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |this, cx| {
                // 历史同步进度/完成状态轮询。
                if this.history_status.running || this.sync_poll_ticks > 0 {
                    if this.sync_poll_ticks > 0 {
                        this.sync_poll_ticks -= 1;
                    }
                    let days = this.settings.history_days.clamp(30, 3650);
                    let fresh = this.svc.history_sync_status(days);
                    let changed = fresh.running != this.history_status.running
                        || fresh.done != this.history_status.done
                        || fresh.ok != this.history_status.ok
                        || fresh.latest != this.history_status.latest
                        || fresh.daily_bars != this.history_status.daily_bars
                        || fresh.updated_at != this.history_status.updated_at;
                    if changed {
                        if !fresh.running && fresh.daily_bars > 0 && !this.settings.onboarding_done {
                            this.settings.onboarding_done = true;
                            this.store.save_settings(&this.settings);
                        }
                        this.history_status = fresh;
                    }
                    if this.history_status.running || changed {
                        cx.notify();
                    }
                }
                if this.page == Page::Settings {
                    cx.notify();
                }
                this.maybe_run_scheduled_tasks(cx);
                let secs = this.settings.refresh_secs;
                if secs == 0 {
                    return;
                }
                this.tick_seconds += 5;
                if this.tick_seconds < secs as i64 {
                    return;
                }
                this.tick_seconds = 0;
                this.check_alerts(cx);
                if this.page == Page::Dashboard {
                    this.refresh_dashboard(cx);
                } else if this.page == Page::Signal && !this.signal.loading {
                    this.run_signal_monitor(cx);
                } else if this.page == Page::Stock && cache::is_trading_time() {
                    this.refresh_stock_live(cx);
                }
            });
        })
        .detach();
    }

    /// 手动同步全市场历史 K 线入 SQLite（后台执行，设置页展示进度）。
    pub fn sync_history_now(&mut self, cx: &mut Context<Self>) {
        let days = self.settings.history_days.clamp(30, 3650);
        if self.svc.history_sync_status(days).running {
            self.set_toast("历史行情数据库正在同步中", cx);
            return;
        }
        let svc = self.svc.clone();
        std::thread::spawn(move || {
            let _ = svc.sync_history(days, true);
        });
        self.sync_poll_ticks = 24;
        self.history_status = self.svc.history_sync_status(days);
        self.set_toast("已开始同步全市场历史日K到数据库", cx);
    }

    pub fn save_history_settings(&mut self, cx: &mut Context<Self>) {
        let parsed = self.history_days_input.read(cx).text().parse::<u32>().unwrap_or(self.settings.history_days);
        let days = parsed.clamp(30, 3650);
        self.settings.history_days = days;
        self.store.save_settings(&self.settings);
        self.history_days_input.update(cx, |i, cx| i.set_text(days.to_string(), cx));
        self.set_toast(format!("历史K线保留天数已设为 {days} 天（下次同步生效）"), cx);
        cx.notify();
    }

    pub fn start_api(&mut self, cx: &mut Context<Self>) {
        if self.service_started {
            return;
        }
        match vernier_core::api::start_api(self.svc.clone(), self.store.clone()) {
            Ok(info) => {
                self.api_info = Some(info);
                self.service_started = true;
                cx.notify();
            }
            Err(e) => {
                self.toast = Some(format!("本地 API 启动失败：{e}"));
                cx.notify();
            }
        }
    }

    pub fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.nav_seq = self.nav_seq.wrapping_add(1);
        self.search_suggest.clear();
        self.search_seq = self.search_seq.wrapping_add(1);
        self.scroll_handle.set_offset(gpui::point(px(0.), px(0.)));
        match page {
            Page::Dashboard => {
                if self.dash.data.is_none() && !self.dash.loading {
                    self.refresh_dashboard(cx);
                }
            }
            Page::Stock => {
                if !self.stock.is_index && self.stock.ctx.is_none() && !self.stock.loading {
                    self.load_stock(self.stock.symbol.clone(), cx);
                }
            }
            Page::News => {
                if self.news.fast.is_empty() && self.news.reports.is_empty() && !self.news.loading {
                    self.load_news(cx);
                }
            }
            Page::Screen => {
                if !self.screen.ran && !self.screen.running {
                    self.run_screen(cx, false);
                }
            }
            Page::Ai => {
                crate::dsh_ui::on_open_ai_page(self, cx);
            }
            Page::Signal => {
                if !self.signal.ran && !self.signal.loading {
                    self.run_signal_monitor(cx);
                }
            }
            Page::Quant => {
                if self.quant.report.is_none() && !self.quant.running {
                    self.run_backtest(cx);
                }
            }
            Page::Agents => {
                if self.settings.dsh_agent_enabled {
                    crate::dsh_team::on_open_agents_page(self, cx);
                }
                if self.agents.history.is_empty() {
                    self.agents.history = self.store.list_agents();
                }
                if !self.agents.running && self.dsh.team.busy.is_none() {
                    self.agents.view = SubPageView::Home;
                    self.agents.selected_analyst = None;
                }
                if self.agents.perf.is_none() {
                    self.load_performance(cx);
                }
            }
            Page::Research => {
                if self.research.history.is_empty() {
                    self.research.history = self.store.list_research();
                }
                if !self.research.running {
                    self.research.view = SubPageView::Home;
                }
            }
            Page::Review => {
                if !self.review.loading {
                    self.load_review(cx);
                }
            }
            Page::Portfolio => {
                if self.portfolio.check.is_none() && !self.portfolio.loading {
                    self.load_portfolio(cx);
                }
            }
            Page::Settings => {}
        }
        cx.notify();
    }

    // ----------------------------------------------------------------- 行情总览

    pub fn refresh_dashboard(&mut self, cx: &mut Context<Self>) {
        if self.dash.loading {
            return;
        }
        self.dash.loading = true;
        self.dash.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let watch = self.settings.watchlist.clone();
        let task = cx.background_spawn(async move {
            let mut errors = Vec::new();
            let indices = svc.indices().unwrap_or_else(|e| { errors.push(format!("指数：{e}")); Vec::new() });
            let watch_quotes = if watch.is_empty() { Vec::new() } else {
                svc.quotes(&watch).unwrap_or_else(|e| { errors.push(format!("自选行情：{e}")); Vec::new() })
            };
            let universe = svc.universe().unwrap_or_else(|e| { errors.push(format!("全市场快照：{e}")); Vec::new() });
            let pools = svc.limit_pools().unwrap_or_else(|e| { errors.push(format!("涨停池：{e}")); LimitPools::default() });
            let themes = svc.themes().unwrap_or_else(|e| { errors.push(format!("板块：{e}")); Vec::new() });
            let boards = svc.boards().unwrap_or_else(|_| Vec::new());
            let news = svc.fast_news().unwrap_or_else(|e| { errors.push(format!("快讯：{e}")); Vec::new() });
            let lhb = svc.lhb(None).unwrap_or_else(|e| { errors.push(format!("龙虎榜：{e}")); Vec::new() });
            let northbound = svc.northbound().ok();
            let margin = svc.margin_summary().ok();
            let up_count = universe.iter().filter(|s| s.change_pct > 0.0).count() as u32;
            let down_count = universe.iter().filter(|s| s.change_pct < 0.0).count() as u32;
            let flat_count = universe.iter().filter(|s| s.change_pct == 0.0).count() as u32;
            let total_amount = universe.iter().map(|s| s.amount).sum();
            let index_pct = indices.first().map(|q| q.change_pct).unwrap_or(0.0);
            let emotion = vernier_core::review::emotion_snapshot(&pools, index_pct, up_count, down_count);
            let mut movers_up = universe.clone();
            movers_up.sort_by(|a, b| b.change_pct.partial_cmp(&a.change_pct).unwrap_or(std::cmp::Ordering::Equal));
            movers_up.truncate(10);
            let mut movers_down = universe.clone();
            movers_down.sort_by(|a, b| a.change_pct.partial_cmp(&b.change_pct).unwrap_or(std::cmp::Ordering::Equal));
            movers_down.truncate(10);
            let mut hot_amount = universe;
            hot_amount.sort_by(|a, b| b.amount.partial_cmp(&a.amount).unwrap_or(std::cmp::Ordering::Equal));
            hot_amount.truncate(12);
            DashboardData {
                indices,
                watch_quotes,
                movers_up,
                movers_down,
                hot_amount,
                pools,
                themes,
                boards,
                news,
                lhb,
                emotion,
                up_count,
                down_count,
                flat_count,
                total_amount,
                updated_at: now_str(),
                errors,
                index_sparks: Vec::new(),
                watch_sparks: HashMap::new(),
                northbound,
                margin,
            }
        });
        cx.spawn(async move |this, cx| {
            let data = task.await;
            let _ = this.update(cx, |this, cx| {
                this.dash.error = if data.indices.is_empty() && data.hot_amount.is_empty() { Some(data.errors.join("；")) } else { None };
                if let Some(snap) = this.review.snapshot.as_mut() {
                    if snap.date == data.pools.date {
                        snap.emotion = data.emotion.clone();
                    }
                }
                this.dash.data = Some(data);
                this.dash.loading = false;
                this.spawn_dashboard_sparks(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 迷你走势在首屏数据之后异步补齐，不阻塞总览渲染。
    fn spawn_dashboard_sparks(&mut self, cx: &mut Context<Self>) {
        let svc = self.svc.clone();
        let index_syms: Vec<String> = self.dash.data.as_ref().map(|d| d.indices.iter().map(|q| q.symbol.clone()).collect()).unwrap_or_default();
        let watch = self.settings.watchlist.clone();
        let task = cx.background_spawn(async move {
            let index_sparks: Vec<Vec<f64>> = index_syms.iter().map(|s| {
                svc.index_kline(s, Period::Daily, 24).map(|bars| bars.iter().map(|b| b.close).collect()).unwrap_or_default()
            }).collect();
            let mut watch_sparks: HashMap<String, Vec<f64>> = HashMap::new();
            for sym in watch.iter().take(8) {
                if let Ok(bars) = svc.kline(sym, Period::Daily, 24) {
                    watch_sparks.insert(sym.clone(), bars.iter().map(|b| b.close).collect());
                }
            }
            (index_sparks, watch_sparks)
        });
        cx.spawn(async move |this, cx| {
            let (index_sparks, watch_sparks) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = this.dash.data.as_mut() {
                    if d.index_sparks.len() == index_sparks.len() {
                        d.index_sparks = index_sparks;
                    }
                    for (k, v) in watch_sparks {
                        d.watch_sparks.insert(k, v);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 个股

    pub fn load_stock(&mut self, symbol: String, cx: &mut Context<Self>) {
        let sym = normalize_symbol(&symbol);
        if sym.is_empty() {
            self.set_toast("请输入有效的股票代码 / 名称", cx);
            return;
        }
        self.stock.symbol = sym.clone();
        self.stock.is_index = false;
        self.stock.index_quote = None;
        self.stock.loading = true;
        self.stock.error = None;
        self.stock.ai_comment = None;
        self.stock.ai_error = None;
        self.stock.ticks = None;
        self.stock.auction = None;
        self.stock.margin_stock = None;
        self.stock.micro_error = None;
        self.stock.pit_reports.clear();
        // 切换标的时立即清空旧上下文，避免显示上一只股票的数据造成误读。
        self.stock.ctx = None;
        self.stock.chart_bars.clear();
        self.stock.chart_ma = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        self.stock.chart_hover = None;
        self.record_recent(&sym);
        cx.notify();
        let svc = self.svc.clone();
        let sens = self.sensitivity;
        let task = cx.background_spawn(async move {
            let ctx = svc.stock_context(&sym, sens);
            let pit = svc.pit_financials(&sym, false).unwrap_or_default();
            (ctx, pit)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    (Ok(ctx), pit) => {
                        this.stock.pit_reports = pit;
                        this.stock.symbol = ctx.quote.symbol.clone();
                        let bars = ctx.bars.clone();
                        let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
                        this.stock.chart_ma = (sma(&closes, 5), sma(&closes, 10), sma(&closes, 20), sma(&closes, 60));
                        this.stock.chart_bars = bars;
                        this.stock.chart_hover = None;
                        this.stock.ctx = Some(ctx);
                        this.stock.error = None;
                    }
                    (Err(e), pit) => {
                        this.stock.pit_reports = pit;
                        this.stock.ctx = None;
                        this.stock.chart_bars.clear();
                        this.stock.error = Some(e);
                    }
                }
                this.stock.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn record_recent(&mut self, sym: &str) {
        let s = normalize_symbol(sym);
        if s.is_empty() {
            return;
        }
        self.settings.recent_symbols.retain(|x| x != &s);
        self.settings.recent_symbols.insert(0, s);
        self.settings.recent_symbols.truncate(8);
        self.store.save_settings(&self.settings);
    }

    /// 打开指数 K 线视图（000001 等指数代码与个股重名，单独走指数行情能力）。
    pub fn open_index(&mut self, code: String, cx: &mut Context<Self>) {
        let sym = normalize_symbol(&code);
        self.page = Page::Stock;
        self.nav_seq = self.nav_seq.wrapping_add(1);
        self.scroll_handle.set_offset(gpui::point(px(0.), px(0.)));
        self.stock.is_index = true;
        self.stock.symbol = sym.clone();
        self.stock.period = Period::Daily;
        self.stock.tab = StockTab::Overview;
        self.stock.ctx = None;
        self.stock.index_quote = None;
        self.stock.loading = true;
        self.stock.error = None;
        self.stock.chart_bars.clear();
        self.stock.chart_ma = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        self.stock.chart_hover = None;
        cx.notify();
        let svc = self.svc.clone();
        let task = cx.background_spawn(async move {
            let q = svc.index_quote(&sym)?;
            let bars_res = svc.index_kline(&q.symbol, Period::Daily, 640);
            let (bars, ma, err) = match bars_res {
                Ok(bars) => {
                    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
                    let ma = (sma(&closes, 5), sma(&closes, 10), sma(&closes, 20), sma(&closes, 60));
                    (bars, ma, None)
                }
                Err(e) => (Vec::new(), (Vec::new(), Vec::new(), Vec::new(), Vec::new()), Some(format!("指数 K 线加载失败：{e}"))),
            };
            Ok::<(Quote, Vec<Bar>, (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>), Option<String>), String>((q, bars, ma, err))
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok((q, bars, ma, err)) => {
                        this.stock.index_quote = Some(q);
                        this.stock.chart_bars = bars;
                        this.stock.chart_ma = ma;
                        this.stock.error = err;
                    }
                    Err(e) => this.stock.error = Some(e),
                }
                this.stock.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_chart(&mut self, period: Period, cx: &mut Context<Self>) {
        self.stock.period = period;
        self.stock.chart_loading = true;
        self.stock.chart_hover = None;
        cx.notify();
        let svc = self.svc.clone();
        let sym = self.stock.symbol.clone();
        let is_index = self.stock.is_index;
        let task = cx.background_spawn(async move {
            let bars = if is_index { svc.index_kline(&sym, period, 640) } else { svc.kline(&sym, period, 640) }?;
            let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
            let ma = (sma(&closes, 5), sma(&closes, 10), sma(&closes, 20), sma(&closes, 60));
            Ok::<(Vec<Bar>, (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>)), String>((bars, ma))
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok((bars, ma)) => {
                        this.stock.chart_bars = bars;
                        this.stock.chart_ma = ma;
                        this.stock.error = None;
                    }
                    Err(e) => this.stock.error = Some(format!("K线加载失败：{e}")),
                }
                this.stock.chart_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// 盘中轻量刷新个股：更新最新价、日K、分时与信号，不打断当前标签与 AI 结果。
    pub fn refresh_stock_live(&mut self, cx: &mut Context<Self>) {
        if self.stock.live_refreshing || self.stock.loading || self.stock.is_index || self.stock.ctx.is_none() {
            return;
        }
        let Some(existing) = self.stock.ctx.clone() else { return };
        self.stock.live_refreshing = true;
        let svc = self.svc.clone();
        let sens = self.sensitivity;
        let task = cx.background_spawn(async move { svc.quick_refresh(&existing, sens) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(ctx) = res {
                    this.stock.symbol = ctx.quote.symbol.clone();
                    if this.stock.period == Period::Daily {
                        let bars = ctx.bars.clone();
                        let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
                        this.stock.chart_ma = (sma(&closes, 5), sma(&closes, 10), sma(&closes, 20), sma(&closes, 60));
                        this.stock.chart_bars = bars;
                    }
                    this.stock.ctx = Some(ctx);
                    this.stock.error = None;
                }
                this.stock.live_refreshing = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn stock_ai_comment(&mut self, cx: &mut Context<Self>) {
        if self.stock.ai_loading {
            return;
        }
        let sym = self.stock.symbol.clone();
        self.stock.ai_loading = true;
        self.stock.ai_error = None;
        self.stock.ai_comment = None;
        cx.notify();
        let svc = self.svc.clone();
        let settings = self.settings.clone();
        let task = cx.background_spawn(async move { ai::stock_comment(&svc, &settings, &sym) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(t) => this.stock.ai_comment = Some(t),
                    Err(e) => this.stock.ai_error = Some(e),
                }
                this.stock.ai_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 选股 / 问财

    pub fn run_screen(&mut self, cx: &mut Context<Self>, ai_mode: bool) {
        if self.screen.running {
            // 运行中切换策略：记为待重跑，当前结果作废。
            self.screen.pending = true;
            return;
        }
        self.screen.running = true;
        self.screen.error = None;
        self.screen.last_label = if ai_mode { "AI 精选重排".into() } else { "规则多因子".into() };
        cx.notify();
        let svc = self.svc.clone();
        let strategy = self.screen.strategy.clone();
        let strategy_cmp = strategy.clone();
        let settings = self.settings.clone();
        let task = cx.background_spawn(async move {
            if ai_mode {
                workflows::screen_live_ai(&svc, &settings.llm_with_proxy(), &strategy)
            } else {
                workflows::screen_live(&svc, &strategy)
            }
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                let stale = this.screen.strategy != strategy_cmp;
                let rerun = this.screen.pending || stale;
                this.screen.running = false;
                if rerun {
                    this.screen.pending = false;
                    this.screen.picks.clear();
                    this.screen.summary = None;
                    this.screen.ran = false;
                    cx.notify();
                    this.run_screen(cx, false);
                    return;
                }
                match res {
                    Ok((picks, summary)) => {
                        this.screen.picks = picks;
                        this.screen.summary = Some(summary);
                        this.screen.error = None;
                    }
                    Err(e) => this.screen.error = Some(e),
                }
                this.screen.ran = true;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_nl_screen(&mut self, cx: &mut Context<Self>) {
        if self.ai.nl_running {
            return;
        }
        let query = self.nl_input.read(cx).text();
        if query.is_empty() {
            self.set_toast("请输入自然语言选股需求，例如：市盈率低于20、ROE大于10%、市值100亿以上", cx);
            return;
        }
        if !self.settings.llm_with_proxy().is_ready() {
            self.ai.nl_error = Some(format!("{}；也可先用「智能选股」的 12 个规则策略。", self.settings.llm_with_proxy().not_ready_error()));
            cx.notify();
            return;
        }
        let generation = self.ai.nl_generation.wrapping_add(1);
        self.ai.nl_generation = generation;
        self.ai.nl_running = true;
        self.ai.nl_error = None;
        self.ai.nl_ran = false;
        cx.notify();
        let svc = self.svc.clone();
        let settings = self.settings.clone();
        let rerank = self.ai.nl_ai_rerank;
        let task = cx.background_spawn(async move { ai::nl_screen(&svc, &settings, &query, rerank) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.ai.nl_generation != generation {
                    return;
                }
                match res {
                    Ok((plan, picks, summary)) => {
                        this.ai.nl_plan = Some(plan);
                        this.ai.nl_picks = picks;
                        this.ai.nl_summary = Some(summary);
                        this.ai.nl_error = None;
                        this.ai.nl_ran = true;
                    }
                    Err(e) => this.ai.nl_error = Some(e),
                }
                this.ai.nl_running = false;
                cx.notify();
            });
        })
        .detach();
        let exec = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            exec.timer(Duration::from_secs(25)).await;
            let _ = this.update(cx, |this, cx| {
                if this.ai.nl_running && this.ai.nl_generation == generation {
                    this.ai.nl_generation = this.ai.nl_generation.wrapping_add(1);
                    this.ai.nl_running = false;
                    this.ai.nl_error = Some("问财解析超时（25 秒）：可关闭「AI 精选」后重试，或检查网络/代理设置。".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 信号与预警

    pub fn run_signal_monitor(&mut self, cx: &mut Context<Self>) {
        if self.signal.loading {
            return;
        }
        self.signal.loading = true;
        self.signal.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let syms = self.settings.watchlist.clone();
        let sens = self.sensitivity;
        let task = cx.background_spawn(async move {
            let contexts = svc.stock_contexts(&syms, sens);
            let mut items = Vec::new();
            let mut errors = Vec::new();
            for (sym, res) in contexts {
                match res {
                    Ok(ctx) => items.push(SignalItem {
                        symbol: ctx.quote.symbol.clone(),
                        name: ctx.quote.name.clone(),
                        price: ctx.quote.price,
                        change_pct: ctx.quote.change_pct,
                        signal: ctx.signal.clone(),
                        error: None,
                    }),
                    Err(e) => {
                        errors.push(format!("{sym}: {}", e.chars().take(60).collect::<String>()));
                        items.push(SignalItem { symbol: sym, error: Some(e), ..Default::default() });
                    }
                }
            }
            (items, errors)
        });
        cx.spawn(async move |this, cx| {
            let (items, errors) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.signal.items = items;
                this.signal.loading = false;
                this.signal.ran = true;
                this.signal.error = if errors.is_empty() { None } else { Some(errors.join("；")) };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn alert_kinds() -> [AlertKind; 6] {
        [AlertKind::PriceAbove, AlertKind::PriceBelow, AlertKind::PctAbove, AlertKind::PctBelow, AlertKind::VolumeRatioAbove, AlertKind::SignalBuy]
    }

    pub fn cycle_alert_kind(&mut self, cx: &mut Context<Self>) {
        self.signal.alert_kind = (self.signal.alert_kind + 1) % Self::alert_kinds().len();
        cx.notify();
    }

    pub fn add_alert(&mut self, cx: &mut Context<Self>) {
        let sym = normalize_symbol(&self.alert_symbol_input.read(cx).text());
        if sym.is_empty() {
            self.set_toast("请填写预警股票代码", cx);
            return;
        }
        let threshold: f64 = match self.alert_threshold_input.read(cx).text().parse() {
            Ok(v) if v > 0.0 => v,
            _ => {
                self.set_toast("请填写大于 0 的预警阈值", cx);
                return;
            }
        };
        let kind = Self::alert_kinds()[self.signal.alert_kind % Self::alert_kinds().len()].clone();
        let name = self.stock.ctx.as_ref().filter(|c| c.quote.symbol == sym).map(|c| c.quote.name.clone()).unwrap_or_default();
        let rule = AlertRule {
            id: format!("a_{}", now_ts()),
            symbol: sym.clone(),
            name,
            kind,
            threshold,
            enabled: true,
            triggered: false,
            triggered_at: String::new(),
            created_at: now_str(),
            note: String::new(),
            cooldown_secs: 300,
            last_triggered_ts: 0,
        };
        self.signal.rules.push(rule);
        self.store.save_alerts(&self.signal.rules);
        self.alert_threshold_input.update(cx, |i, cx| i.set_text("", cx));
        self.set_toast("预警规则已保存，将在自动刷新时用真实行情检测", cx);
        self.check_alerts(cx);
    }

    pub fn delete_alert(&mut self, id: String, cx: &mut Context<Self>) {
        self.signal.rules.retain(|r| r.id != id);
        self.store.save_alerts(&self.signal.rules);
        cx.notify();
    }

    pub fn reset_alert(&mut self, id: String, cx: &mut Context<Self>) {
        for r in &mut self.signal.rules {
            if r.id == id {
                r.triggered = false;
                r.triggered_at.clear();
                r.last_triggered_ts = 0;
            }
        }
        self.store.save_alerts(&self.signal.rules);
        self.set_toast("已重置该预警规则，将在下一次检查时重新监测", cx);
    }

    pub fn clear_alert_events(&mut self, cx: &mut Context<Self>) {
        self.signal.events.clear();
        self.store.save_alert_events(&self.signal.events);
        cx.notify();
    }

    /// 用真实行情 + 真实信号检查预警规则。
    pub fn check_alerts(&mut self, cx: &mut Context<Self>) {
        let rules = self.store.alerts();
        self.signal.rules = rules.clone();
        self.signal.events = self.store.alert_events();
        if rules.is_empty() {
            return;
        }
        let svc = self.svc.clone();
        let rules_for_task = rules.clone();
        let task = cx.background_spawn(async move {
            let mut symbols: Vec<String> = rules_for_task.iter().map(|r| r.symbol.clone()).collect();
            symbols.sort();
            symbols.dedup();
            let quotes = svc.quotes(&symbols).unwrap_or_default();
            let qmap: HashMap<String, Quote> = quotes.into_iter().map(|q| (q.symbol.clone(), q)).collect();
            let mut sig_syms: Vec<String> = rules_for_task.iter().filter(|r| r.kind.needs_signal()).map(|r| r.symbol.clone()).collect();
            sig_syms.sort();
            sig_syms.dedup();
            let mut signals = HashMap::new();
            for sym in sig_syms {
                if let Ok(bars) = svc.kline(&sym, Period::Daily, 220) {
                    let name = qmap.get(&sym).map(|q| q.name.clone()).unwrap_or_else(|| sym.clone());
                    signals.insert(sym.clone(), evaluate(&bars, &sym, &name, Sensitivity::Standard));
                }
            }
            (rules_for_task, qmap, signals)
        });
        cx.spawn(async move |this, cx| {
            let (mut rules, qmap, signals) = task.await;
            let events = alert::check_rules(&mut rules, &qmap, &signals, &now_str());
            let _ = this.update(cx, |this, cx| {
                let notifications = this.settings.notifications_enabled && this.settings.notify_popup;
                let notify_price = this.settings.notify_price;
                let notify_ratio = this.settings.notify_ratio;
                let notify_signal = this.settings.notify_signal;
                let mut popup_msg: Vec<String> = Vec::new();
                if notifications {
                    for e in &events {
                        let allowed = rules.iter().find(|r| r.id == e.rule_id).map(|r| match r.kind {
                            AlertKind::PriceAbove | AlertKind::PriceBelow => notify_price,
                            AlertKind::PctAbove | AlertKind::PctBelow | AlertKind::VolumeRatioAbove => notify_ratio,
                            AlertKind::SignalBuy => notify_signal,
                        }).unwrap_or(true);
                        if allowed {
                            popup_msg.push(e.message.clone());
                        }
                    }
                }
                this.store.save_alerts(&rules);
                this.signal.rules = rules;
                if !events.is_empty() {
                    let webhook_text = events.iter().map(|e| format!("{} {}", e.time, e.message)).collect::<Vec<_>>().join("\n");
                    let webhook_enabled = this.settings.webhook_enabled;
                    let webhook_url = this.settings.webhook_url.trim().to_string();
                    let webhook_kind = this.settings.webhook_kind.clone();
                    let webhook_proxy = if this.settings.proxy.trim().is_empty() { this.settings.llm.proxy.clone() } else { this.settings.proxy.clone() };
                    let mut all = events;
                    all.extend(this.store.alert_events());
                    all.truncate(100);
                    this.store.save_alert_events(&all);
                    this.signal.events = all;
                    if webhook_enabled && !webhook_url.is_empty() && !webhook_text.is_empty() {
                        std::thread::spawn(move || {
                            let _ = vernier_core::notify::send_webhook(&webhook_url, &webhook_kind, "Vernier 预警触发", &webhook_text, &webhook_proxy);
                        });
                    }
                    if !popup_msg.is_empty() {
                        this.set_toast(format!("预警触发：{}", popup_msg.join("；")), cx);
                    } else {
                        cx.notify();
                    }
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 量化

    pub fn run_backtest(&mut self, cx: &mut Context<Self>) {
        if self.quant.running {
            return;
        }
        self.quant.running = true;
        self.quant.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let typed = self.strategy_input.read(cx).text();
        if !typed.is_empty() {
            self.quant.strategy = typed.to_lowercase();
        }
        let strategy = self.quant.strategy.clone();
        let watch = self.settings.watchlist.clone();
        let use_watch = self.quant.use_watchlist;
        let liquid = self.quant.liquid_count.max(5);
        let cash = self.settings.initial_cash;
        let task = cx.background_spawn(async move {
            let cfg = BacktestConfig { strategy_id: strategy, initial_cash: cash, ..Default::default() };
            workflows::backtest_live(&svc, &cfg, &watch, use_watch, liquid)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(report) => {
                        this.quant.report = Some(report);
                        this.quant.error = None;
                    }
                    Err(e) => this.quant.error = Some(e),
                }
                this.quant.running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_rl(&mut self, cx: &mut Context<Self>) {
        if self.quant.rl_running {
            return;
        }
        self.quant.rl_running = true;
        self.quant.rl_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let episodes = self.quant.episodes as usize;
        let watch = self.settings.watchlist.clone();
        let use_watch = self.quant.use_watchlist;
        let task = cx.background_spawn(async move { workflows::rl_live(&svc, episodes, &watch, use_watch) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(report) => {
                        this.quant.rl = Some(report);
                        this.quant.rl_error = None;
                    }
                    Err(e) => this.quant.rl_error = Some(e),
                }
                this.quant.rl_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_factor_eval(&mut self, cx: &mut Context<Self>) {
        if self.quant.eval_running {
            return;
        }
        self.quant.eval_running = true;
        self.quant.eval_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let watch = self.settings.watchlist.clone();
        let use_watch = self.quant.eval_use_watchlist;
        let pool = self.quant.eval_pool.clamp(8, 24);
        let horizon = self.quant.eval_horizon.clamp(1, 20);
        let task = cx.background_spawn(async move { workflows::factor_eval_live(&svc, &watch, use_watch, pool, horizon) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(report) => {
                        this.quant.eval_report = Some(report);
                        this.quant.eval_error = None;
                    }
                    Err(e) => this.quant.eval_error = Some(e),
                }
                this.quant.eval_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_microstructure(&mut self, cx: &mut Context<Self>) {
        if self.stock.micro_loading {
            return;
        }
        self.stock.micro_loading = true;
        self.stock.micro_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let sym = self.stock.symbol.clone();
        let task = cx.background_spawn(async move {
            let ticks = svc.ticks(&sym, 200).ok();
            let auction = svc.auction(&sym).ok();
            let margin = svc.margin_stock(&sym).ok();
            (ticks, auction, margin)
        });
        cx.spawn(async move |this, cx| {
            let (ticks, auction, margin) = task.await;
            let _ = this.update(cx, |this, cx| {
                let mut errs = Vec::new();
                if let Some(t) = ticks { this.stock.ticks = Some(t); } else { errs.push("逐笔成交暂不可用"); }
                if let Some(a) = auction { this.stock.auction = Some(a); } else { errs.push("集合竞价暂不可用（非交易日或尚未开始）"); }
                if let Some(m) = margin { this.stock.margin_stock = Some(m); } else { errs.push("个股两融数据暂不可用"); }
                this.stock.micro_error = if this.stock.ticks.is_some() || this.stock.auction.is_some() || this.stock.margin_stock.is_some() { None } else { Some(errs.join("；")) };
                this.stock.micro_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_factor_research(&mut self, cx: &mut Context<Self>) {
        if self.quant.research_running {
            return;
        }
        self.quant.research_running = true;
        self.quant.research_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let watch = self.settings.watchlist.clone();
        let use_watch = self.quant.eval_use_watchlist;
        let pool = self.quant.eval_pool.clamp(8, 24);
        let horizon = self.quant.eval_horizon.clamp(1, 20);
        let task = cx.background_spawn(async move { workflows::factor_research_live(&svc, &store, &watch, use_watch, pool, horizon) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(r) => { this.quant.research = Some(r); this.quant.research_error = None; }
                    Err(e) => this.quant.research_error = Some(e),
                }
                this.quant.research_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_walk_forward(&mut self, cx: &mut Context<Self>) {
        if self.quant.wf_running {
            return;
        }
        let id = self.strategy_input.read(cx).text().trim().to_string();
        if !id.is_empty() { self.quant.strategy = id.clone(); }
        self.quant.wf_running = true;
        self.quant.wf_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let watch = self.settings.watchlist.clone();
        let use_watch = self.quant.use_watchlist;
        let liquid = self.quant.liquid_count;
        let windows = self.quant.wf_windows.clamp(2, 6);
        let cfg = BacktestConfig { strategy_id: self.quant.strategy.clone(), initial_cash: self.settings.initial_cash, ..Default::default() };
        let task = cx.background_spawn(async move { workflows::walk_forward_live(&svc, &cfg, &watch, use_watch, liquid, windows) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(r) => { this.quant.wf = Some(r); this.quant.wf_error = None; }
                    Err(e) => this.quant.wf_error = Some(e),
                }
                this.quant.wf_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_optimize(&mut self, cx: &mut Context<Self>) {
        if self.portfolio.opt_running {
            return;
        }
        self.portfolio.opt_running = true;
        self.portfolio.opt_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let max_w = self.portfolio.opt_max_weight;
        let task = cx.background_spawn(async move { workflows::optimize_live(&svc, &store, "holdings", max_w, 0.02) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(r) => { this.portfolio.opt = Some(r); this.portfolio.opt_error = None; }
                    Err(e) => this.portfolio.opt_error = Some(e),
                }
                this.portfolio.opt_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_kb_answer(&mut self, cx: &mut Context<Self>) {
        if self.research.kb_running {
            return;
        }
        let q = self.kb_input.read(cx).text().trim().to_string();
        if q.is_empty() {
            self.set_toast("请输入知识库问题", cx);
            return;
        }
        self.research.kb_running = true;
        self.research.kb_error = None;
        cx.notify();
        let store = self.store.clone();
        let task = cx.background_spawn(async move {
            let kb = store.kb()?;
            let cfg = store.settings().llm_with_proxy();
            let llm = if cfg.is_ready() { Some(cfg) } else { None };
            kb::answer(&kb, llm.as_ref(), &q)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(ans) => {
                        this.research.kb_hits = ans.citations.clone();
                        this.research.kb_answer = Some(ans);
                        this.research.kb_error = None;
                    }
                    Err(e) => this.research.kb_error = Some(e),
                }
                this.research.kb_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sync_kb_symbol(&mut self, cx: &mut Context<Self>) {
        if self.research.kb_syncing {
            return;
        }
        self.research.kb_syncing = true;
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let sym = if self.research.symbol.trim().is_empty() { self.stock.symbol.clone() } else { self.research.symbol.clone() };
        let task = cx.background_spawn(async move { workflows::kb_sync_symbol_live(&svc, &store, &sym) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.research.kb_syncing = false;
                match res {
                    Ok(n) => { this.research.kb_error = None; this.set_toast(format!("已同步 {n} 个真实文本片段到本地知识库"), cx); }
                    Err(e) => this.research.kb_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_schedule_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut tasks = self.store.schedules();
        if let Some(on) = sched::toggle(&mut tasks, id) {
            self.store.save_schedules(&tasks);
            self.settings_state.schedules = tasks;
            self.set_toast(format!("定时任务已{}", if on { "开启" } else { "关闭" }), cx);
            cx.notify();
        }
    }

    pub fn run_schedule_now(&mut self, id: &str, cx: &mut Context<Self>) {
        self.spawn_schedule_task(id.to_string(), cx, true);
    }

    pub fn maybe_run_scheduled_tasks(&mut self, cx: &mut Context<Self>) {
        let tasks = self.store.schedules();
        let due = sched::due_tasks(&tasks, now_ts());
        for id in due {
            if !self.schedule_running.contains(&id) {
                self.spawn_schedule_task(id, cx, false);
            }
        }
    }

    fn spawn_schedule_task(&mut self, id: String, cx: &mut Context<Self>, manual: bool) {
        if self.schedule_running.contains(&id) {
            if manual {
                self.set_toast("任务正在运行中", cx);
            }
            return;
        }
        let Some(task) = self.store.schedules().into_iter().find(|t| t.id == id) else { return; };
        self.schedule_running.insert(id.clone());
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let days = self.settings.history_days.clamp(30, 3650);
        let kind = task.kind.clone();
        let future = cx.background_spawn(async move {
            let started = std::time::Instant::now();
            let res: Result<String, String> = match kind.as_str() {
                "resolve_decisions" => {
                    let n = workflows::resolve_decisions_live(&svc, &store);
                    Ok(format!("结算 {n} 条历史决策"))
                }
                "review_refresh" => workflows::review_live(&svc).map(|snap| format!("复盘快照已刷新（{}）", snap.date)),
                "history_sync" => svc.sync_history(days, false).map(|st| format!("历史日线同步完成：{} 只", st.ok)),
                _ => Err(format!("未知任务类型：{kind}")),
            };
            (res, started.elapsed().as_millis() as u64)
        });
        cx.spawn(async move |this, cx| {
            let (res, ms) = future.await;
            let _ = this.update(cx, |this, cx| {
                let mut tasks = this.store.schedules();
                match res {
                    Ok(msg) => {
                        sched::record_run(&mut tasks, &id, "ok", &msg, now_ts(), ms);
                        if manual || this.page == Page::Settings {
                            this.set_toast(msg, cx);
                        }
                    }
                    Err(e) => {
                        sched::record_run(&mut tasks, &id, "error", &e, now_ts(), ms);
                        if manual || this.page == Page::Settings {
                            this.set_toast(format!("定时任务失败：{e}"), cx);
                        }
                    }
                }
                this.store.save_schedules(&tasks);
                this.settings_state.schedules = tasks;
                this.schedule_running.remove(&id);
                if manual && this.page == Page::Review {
                    this.load_review(cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn load_factors(&mut self, cx: &mut Context<Self>) {
        if self.quant.factor_loading {
            return;
        }
        let sym = normalize_symbol(&self.factor_input.read(cx).text());
        if sym.is_empty() {
            self.set_toast("请填写要计算因子的股票代码", cx);
            return;
        }
        self.quant.factor_loading = true;
        self.quant.factor_error = None;
        self.quant.factor_symbol = sym.clone();
        cx.notify();
        let svc = self.svc.clone();
        let sens = self.sensitivity;
        let task = cx.background_spawn(async move {
            let ctx = svc.stock_context(&sym, sens)?;
            let rows = factor_lab::compute_factors(&ctx);
            // 全市场横截面分位（估值/规模类因子）。
            let mut percentiles: Vec<(String, f64)> = Vec::new();
            if let Ok(universe) = svc.universe() {
                let pct = |vals: &[f64], v: f64| -> f64 {
                    if vals.is_empty() || !v.is_finite() {
                        return f64::NAN;
                    }
                    let below = vals.iter().filter(|x| **x < v).count() as f64;
                    below / vals.len() as f64 * 100.0
                };
                let series = |f: &dyn Fn(&StockSnapshot) -> f64, valid: &dyn Fn(f64) -> bool| -> (Vec<f64>, Option<f64>) {
                    let vals: Vec<f64> = universe.iter().map(|s| f(s)).filter(|v| v.is_finite() && valid(*v)).collect();
                    let me = universe.iter().find(|s| s.symbol == sym).map(|s| f(s));
                    (vals, me)
                };
                for (name, f, valid) in [
                    ("pe", &(|s: &StockSnapshot| s.pe) as &dyn Fn(&StockSnapshot) -> f64, &(|v: f64| v > 0.0 && v < 500.0) as &dyn Fn(f64) -> bool),
                    ("pb", &(|s: &StockSnapshot| s.pb), &(|v: f64| v > 0.0 && v < 50.0)),
                    ("ps", &(|s: &StockSnapshot| s.ps), &(|v: f64| v > 0.0 && v < 100.0)),
                    ("cap", &(|s: &StockSnapshot| s.market_cap), &(|v: f64| v > 0.0)),
                    ("float_cap", &(|s: &StockSnapshot| s.float_cap), &(|v: f64| v > 0.0)),
                    ("div_yield", &(|s: &StockSnapshot| s.div_yield), &(|v: f64| v > 0.0)),
                    ("roe", &(|s: &StockSnapshot| s.roe), &(|v: f64| v != 0.0)),
                ] {
                    let (vals, me) = series(f, valid);
                    if let Some(v) = me {
                        let p = pct(&vals, v);
                        if p.is_finite() {
                            percentiles.push((name.to_string(), p));
                        }
                    }
                }
            }
            Ok::<(String, Vec<FactorRow>, Vec<(String, f64)>), String>((format!("{} {}", ctx.quote.symbol, ctx.quote.name), rows, percentiles))
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok((label, rows, percentiles)) => {
                        this.quant.factor_symbol = label;
                        this.quant.factor_rows = rows;
                        this.quant.factor_percentiles = percentiles;
                        this.quant.factor_error = None;
                    }
                    Err(e) => this.quant.factor_error = Some(e),
                }
                this.quant.factor_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 多智能体 / 深度研究

    pub fn load_performance(&mut self, cx: &mut Context<Self>) {
        let svc = self.svc.clone();
        let store = self.store.clone();
        let task = cx.background_spawn(async move { workflows::performance_live(&svc, &store) });
        cx.spawn(async move |this, cx| {
            let perf = task.await;
            let _ = this.update(cx, |this, cx| {
                this.agents.perf = Some(perf);
                this.agents.history = this.store.list_agents();
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_agents(&mut self, cx: &mut Context<Self>) {
        if self.settings.dsh_agent_enabled {
            // 独立开关开启时接管多智能体页：由 DSH 自定义团队运行；原模式状态与回调完全隔离。
            self.run_dsh_team(cx);
            return;
        }
        if self.agents.running {
            return;
        }
        let symbol = normalize_symbol(&self.agents_input.read(cx).text());
        if symbol.is_empty() {
            self.set_toast("请输入有效的股票代码", cx);
            return;
        }
        self.agents.symbol = symbol.clone();
        self.agents.running = true;
        self.agents.error = None;
        self.agents.elapsed_ms = None;
        self.agents.started_at = Some(std::time::Instant::now());
        self.agents.generation = self.agents.generation.wrapping_add(1);
        let generation = self.agents.generation;
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let sens = self.sensitivity;
        let llm = if self.agents.use_llm { let c = self.settings.llm_with_proxy(); if c.is_ready() { Some(c) } else { None } } else { None };
        let task = cx.background_spawn(async move {
            let analysis = workflows::agents_live(&svc, &store, &symbol, sens, llm.as_ref())?;
            let perf = workflows::performance_live(&svc, &store);
            Ok::<(AgentAnalysis, PerformanceStats), String>((analysis, perf))
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                // 过期回调（例如已切换到 DSH 团队模式）不得覆盖当前状态或忙碌标记。
                if this.agents.generation != generation || this.settings.dsh_agent_enabled {
                    return;
                }
                match res {
                    Ok((analysis, perf)) => {
                        this.agents.analysis = Some(analysis);
                        this.agents.perf = Some(perf);
                        this.agents.history = this.store.list_agents();
                        this.agents.selected_analyst = None;
                        this.agents.view = SubPageView::Report;
                        this.agents.error = None;
                    }
                    Err(e) => this.agents.error = Some(e),
                }
                this.agents.elapsed_ms = this.agents.started_at.take().map(|t| t.elapsed().as_millis() as u64);
                this.agents.running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_research(&mut self, cx: &mut Context<Self>) {
        if self.research.running {
            return;
        }
        let symbol = normalize_symbol(&self.research_input.read(cx).text());
        if symbol.is_empty() {
            self.set_toast("请输入有效的股票代码", cx);
            return;
        }
        self.research.symbol = symbol.clone();
        self.research.running = true;
        self.research.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let sens = self.sensitivity;
        let llm = if self.research.use_llm { let c = self.settings.llm_with_proxy(); if c.is_ready() { Some(c) } else { None } } else { None };
        let task = cx.background_spawn(async move {
            let report = workflows::research_live(&svc, &store, &symbol, sens, llm.as_ref())?;
            let history = store.list_research();
            Ok::<(ResearchReport, Vec<ResearchReport>), String>((report, history))
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok((report, history)) => {
                        this.research.report = Some(report);
                        this.research.history = history;
                        this.research.view = SubPageView::Report;
                        this.research.error = None;
                    }
                    Err(e) => this.research.error = Some(e),
                }
                this.research.running = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 复盘 / 持仓 / 资讯

    pub fn load_review(&mut self, cx: &mut Context<Self>) {
        if self.review.loading {
            return;
        }
        self.review.loading = true;
        self.review.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let store = self.store.clone();
        let task = cx.background_spawn(async move {
            let snap: Result<ReviewSnapshot, String> = workflows::review_live(&svc);
            let _ = workflows::refresh_journal_excursions(&svc, &store);
            let data = store.journal();
            let pb = vernier_core::journal::playbook_stats(&data.entries);
            let ss = vernier_core::journal::sentiment_stats(&data.entries);
            (snap, data, pb, ss)
        });
        cx.spawn(async move |this, cx| {
            let (res, data, pb, ss) = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(snap) => {
                        if let Some(d) = this.dash.data.as_mut() {
                            if d.pools.date == snap.date {
                                d.emotion = snap.emotion.clone();
                            }
                        }
                        this.review.snapshot = Some(snap);
                        this.review.error = None;
                    }
                    Err(e) => this.review.error = Some(e),
                }
                this.review.journal = data;
                this.review.playbook_stats = pb;
                this.review.sentiment_stats = ss;
                this.review.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_review_ai(&mut self, cx: &mut Context<Self>) {
        if self.review.ai_running {
            return;
        }
        self.review.ai_running = true;
        self.review.ai_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let settings = self.settings.clone();
        let task = cx.background_spawn(async move { ai::review_comment(&svc, &settings) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(t) => this.review.ai_comment = Some(t),
                    Err(e) => this.review.ai_error = Some(e),
                }
                this.review.ai_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_portfolio(&mut self, cx: &mut Context<Self>) {
        if self.portfolio.loading {
            return;
        }
        self.portfolio.loading = true;
        self.portfolio.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let ledger = self.portfolio.ledger.clone();
        let task = cx.background_spawn(async move { workflows::portfolio_live(&svc, &ledger) });
        cx.spawn(async move |this, cx| {
            let res: Result<PortfolioCheck, String> = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(check) => {
                        this.portfolio.check = Some(check);
                        this.portfolio.error = None;
                    }
                    Err(e) => this.portfolio.error = Some(e),
                }
                this.portfolio.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_portfolio_ai(&mut self, cx: &mut Context<Self>) {
        if self.portfolio.ai_running {
            return;
        }
        self.portfolio.ai_running = true;
        self.portfolio.ai_error = None;
        cx.notify();
        let svc = self.svc.clone();
        let settings = self.settings.clone();
        let ledger = self.portfolio.ledger.clone();
        let task = cx.background_spawn(async move { ai::portfolio_comment(&svc, &settings, &ledger) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(t) => this.portfolio.ai_comment = Some(t),
                    Err(e) => this.portfolio.ai_error = Some(e),
                }
                this.portfolio.ai_running = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_news(&mut self, cx: &mut Context<Self>) {
        if self.news.loading {
            return;
        }
        self.news.loading = true;
        self.news.error = None;
        cx.notify();
        let svc = self.svc.clone();
        let kind = if self.news.report_kind.is_empty() { "industry".to_string() } else { self.news.report_kind.clone() };
        let task = cx.background_spawn(async move {
            let mut errors = Vec::new();
            let fast = svc.fast_news().unwrap_or_else(|e| { errors.push(format!("快讯：{e}")); Vec::new() });
            let announcements = svc.announcements(None).unwrap_or_else(|e| { errors.push(format!("公告：{e}")); Vec::new() });
            let lhb = svc.lhb(None).unwrap_or_else(|e| { errors.push(format!("龙虎榜：{e}")); Vec::new() });
            let reports = svc.reports(None, &kind).unwrap_or_else(|e| { errors.push(format!("研报：{e}")); Vec::new() });
            (fast, announcements, reports, lhb, kind, errors)
        });
        cx.spawn(async move |this, cx| {
            let (fast, announcements, reports, lhb, kind, errors) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.news.fast = fast;
                this.news.announcements = announcements;
                this.news.reports = reports;
                this.news.lhb = lhb;
                this.news.reports_loaded_kind = kind;
                this.news.loading = false;
                this.news.error = if errors.len() == 4 { Some(errors.join("；")) } else { None };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_reports_kind(&mut self, kind: &str, cx: &mut Context<Self>) {
        let kind_owned = kind.to_string();
        self.news.report_kind = kind_owned.clone();
        if self.news.reports_loaded_kind == kind_owned {
            return;
        }
        let svc = self.svc.clone();
        let k = kind_owned.clone();
        let task = cx.background_spawn(async move { svc.reports(None, &k) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(r) => {
                        this.news.reports = r;
                        this.news.reports_loaded_kind = kind_owned.clone();
                        this.news.error = None;
                    }
                    Err(e) => this.news.error = Some(format!("研报：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- AI 助手

    pub fn send_ai(&mut self, cx: &mut Context<Self>) {
        // 独立 DSH 助手开启时左栏已切换；禁止旧输入框/快捷键/旧回调误触发旧 AI 调用。
        if self.settings.dsh_agent_enabled {
            return;
        }
        if self.ai.sending {
            return;
        }
        let text = self.ai_input.read(cx).text();
        if text.is_empty() {
            self.set_toast("请输入问题", cx);
            return;
        }
        if !self.settings.llm_with_proxy().is_ready() {
            self.ai.error = Some(self.settings.llm_with_proxy().not_ready_error());
            cx.notify();
            return;
        }
        let generation = self.ai.chat_generation.wrapping_add(1);
        self.ai.chat_generation = generation;
        // 流式状态初始化
        {
            let mut buf = self.ai.stream_buf.lock().unwrap_or_else(|e| e.into_inner());
            *buf = AiStreamBuf::default();
        }
        self.ai.cancel.store(false, Ordering::Relaxed);
        self.ai.stopped = false;
        let user_turn = ChatTurn { role: "user".into(), content: text, time: now_str() };
        let mut history = self.ai.messages.clone();
        history.push(user_turn.clone());
        self.ai.messages.push(user_turn);
        self.ai.messages.push(ChatTurn { role: "assistant".into(), content: String::new(), time: now_str() });
        self.store.save_chat(&self.ai.messages);
        self.ai.sending = true;
        self.ai.error = None;
        self.ai.chat_export_note = None;
        self.ai_input.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();

        let svc = self.svc.clone();
        let settings = self.settings.clone();
        let buf = self.ai.stream_buf.clone();
        let cancel = self.ai.cancel.clone();
        std::thread::spawn(move || {
            let buf_delta = buf.clone();
            let mut on_delta = move |delta: &str| {
                if let Ok(mut b) = buf_delta.lock() {
                    b.text.push_str(delta);
                }
            };
            let res = ai::chat_stream(&svc, &settings, &history, &mut on_delta, &cancel);
            let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
            if b.text.trim().is_empty() {
                match res {
                    Ok(text) => b.text = text,
                    Err(e) => {
                        if !cancel.load(Ordering::Relaxed) {
                            b.error = Some(e);
                        }
                    }
                }
            }
            b.finished = true;
        });

        let buf = self.ai.stream_buf.clone();
        let exec = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                exec.timer(Duration::from_millis(60)).await;
                let (text, finished, error) = {
                    let b = buf.lock().unwrap_or_else(|e| e.into_inner());
                    (b.text.clone(), b.finished, b.error.clone())
                };
                let done = this
                    .update(cx, |this, cx| {
                        if this.ai.chat_generation != generation {
                            return true;
                        }
                        if let Some(last) = this.ai.messages.last_mut() {
                            if last.role == "assistant" {
                                last.content = text.clone();
                            }
                        }
                        this.ai.sending = !finished;
                        if finished {
                            let was_stopped = this.ai.stopped;
                            if was_stopped {
                                this.ai.error = None;
                            } else if let Some(e) = error {
                                this.ai.error = Some(e);
                            }
                            if let Some(last) = this.ai.messages.last_mut() {
                                if last.role == "assistant" && last.content.trim().is_empty() {
                                    last.content = if was_stopped { "（已停止生成）".into() } else { "（未返回内容）".into() };
                                }
                            }
                            this.ai.stopped = false;
                            this.store.save_chat(&this.ai.messages);
                        }
                        cx.notify();
                        finished
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn stop_ai(&mut self, cx: &mut Context<Self>) {
        if !self.ai.sending {
            return;
        }
        self.ai.cancel.store(true, Ordering::Relaxed);
        self.ai.stopped = true;
        self.set_toast("已停止生成", cx);
        cx.notify();
    }

    pub fn open_confirm(&mut self, dialog: ConfirmDialog, cx: &mut Context<Self>) {
        self.confirm = Some(dialog);
        cx.notify();
    }

    pub fn run_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.confirm.take() else {
            return;
        };
        match d.action {
            ConfirmAction::ClearChat => self.clear_ai(cx),
            ConfirmAction::ClearTrades => self.clear_trades(cx),
            ConfirmAction::ResetSettings => self.reset_settings(cx),
        }
        cx.notify();
    }

    pub fn export_chat(&mut self, cx: &mut Context<Self>) {
        if self.ai.messages.is_empty() {
            self.set_toast("暂无对话可导出", cx);
            return;
        }
        let dir = self.store.root().join("exports");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(format!("vernier-chat-{}.md", now_ts()));
        let mut md = String::from("# Vernier·微尔 AI 投研对话导出\n\n");
        for m in &self.ai.messages {
            let who = if m.role == "user" { "用户".to_string() } else { format!("Vernier / {}", self.settings.llm_with_proxy().display_brand()) };
            md.push_str(&format!("## {} · {}\n\n{}\n\n", who, m.time, m.content));
        }
        match std::fs::write(&file, md) {
            Ok(_) => {
                self.ai.chat_export_note = Some(file.to_string_lossy().to_string());
                self.set_toast(format!("已导出对话：{}", file.display()), cx);
            }
            Err(e) => self.set_toast(format!("导出失败：{e}"), cx),
        }
        cx.notify();
    }

    pub fn clear_ai(&mut self, cx: &mut Context<Self>) {
        self.ai.chat_generation = self.ai.chat_generation.wrapping_add(1);
        self.ai.cancel.store(true, Ordering::Relaxed);
        self.ai.messages.clear();
        self.ai.sending = false;
        self.ai.stopped = false;
        self.store.save_chat(&self.ai.messages);
        self.ai.error = None;
        self.ai.chat_export_note = None;
        cx.notify();
    }

    pub fn display_name(&self, sym: &str) -> String {
        let s = normalize_symbol(sym);
        if let Some(ctx) = &self.stock.ctx {
            if ctx.quote.symbol == s {
                return ctx.quote.name.clone();
            }
        }
        if let Some(d) = &self.dash.data {
            // 自选/快照优先于指数（000001 既可能是上证指数，也可能是平安银行）。
            for q in d.watch_quotes.iter() {
                if q.symbol == s {
                    return q.name.clone();
                }
            }
            for x in d.movers_up.iter().chain(d.movers_down.iter()).chain(d.hot_amount.iter()) {
                if x.symbol == s {
                    return x.name.clone();
                }
            }
            for x in d.lhb.iter() {
                if x.symbol == s {
                    return x.name.clone();
                }
            }
        }
        s
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |i, cx| i.focus_now(window, cx));
        cx.notify();
    }

    pub fn select_lhb(&mut self, item: LhbItem, cx: &mut Context<Self>) {
        let sym = item.symbol.clone();
        let date = item.date.clone();
        self.news.lhb_selected = Some(item);
        self.news.lhb_seats.clear();
        self.news.lhb_seats_error = None;
        self.news.lhb_seats_loading = true;
        cx.notify();
        let svc = self.svc.clone();
        let task = cx.background_spawn(async move { svc.lhb_seats(&sym, &date) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(seats) => this.news.lhb_seats = seats,
                    Err(e) => this.news.lhb_seats_error = Some(e),
                }
                this.news.lhb_seats_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_news_star(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.news.starred.remove(key) {
            self.news.starred.insert(key.to_string());
        }
        cx.notify();
    }

    pub fn mark_news_read(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.news.read.insert(key.to_string()) {
            cx.notify();
        }
    }

    pub fn import_trades(&mut self, cx: &mut Context<Self>) {
        let path = self.trade_csv_input.read(cx).text();
        if path.is_empty() {
            self.set_toast("请填写同花顺/券商导出的成交 CSV 路径", cx);
            return;
        }
        match import_trades_file(&path) {
            Ok(rows) => {
                let n = rows.len();
                self.portfolio.ledger.trades.extend(rows);
                self.store.save_ledger(&self.portfolio.ledger);
                self.trade_csv_input.update(cx, |i, cx| i.set_text("", cx));
                self.set_toast(format!("已导入 {n} 笔成交记录"), cx);
                self.load_portfolio(cx);
            }
            Err(e) => self.set_toast(format!("导入失败：{e}"), cx),
        }
    }

    pub fn pick_trade_csv(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择同花顺 / 券商成交记录 CSV".into()),
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(Ok(Some(paths))) => {
                    if let Some(p) = paths.first() {
                        this.trade_csv_input.update(cx, |i, cx| i.set_text(p.to_string_lossy().to_string(), cx));
                        this.import_trades(cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => this.set_toast(format!("选择文件失败：{e}"), cx),
                Err(e) => this.set_toast(format!("文件选择已取消：{e}"), cx),
            });
        })
        .detach();
    }

    pub fn export_settings_json(&mut self, cx: &mut Context<Self>) {
        let dir = self.store.root().join("exports");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = dir.join(format!("vernier-settings-{stamp}.json"));
        match serde_json::to_string_pretty(&self.settings) {
            Ok(json) => match std::fs::write(&path, json) {
                Ok(_) => self.set_toast(format!("设置已导出：{}", path.display()), cx),
                Err(e) => self.set_toast(format!("导出设置失败：{e}"), cx),
            },
            Err(e) => self.set_toast(format!("序列化设置失败：{e}"), cx),
        }
    }

    fn apply_settings_snapshot(&mut self, mut settings: Settings, cx: &mut Context<Self>) -> bool {
        // 导入/恢复快照时保留本机已信任的 DSH 可执行路径，绝不因导入文件指定路径而启动程序。
        settings.llm.dsh.executable = self.settings.llm.dsh.executable_path();
        settings.llm.normalize();
        if let Some(agent_dsh) = settings.dsh_agent_model.as_mut() {
            agent_dsh.executable = self.settings.agent_dsh().executable_path();
            agent_dsh.normalize_executable();
            agent_dsh.reconcile_selection();
        }
        if let Err(e) = self.store.try_save_settings(&settings) {
            self.set_toast(format!("设置保存失败：{e}"), cx);
            cx.notify();
            return false;
        }
        let old_mode = self.settings.llm.mode;
        let old_dsh = self.settings.llm.dsh.clone();
        let old_agent_dsh = self.settings.agent_dsh().clone();
        self.settings = settings;
        self.settings_state.draft_llm_mode = self.settings.llm.mode;
        self.settings_state.dsh_draft = self.settings.llm.dsh.clone();
        self.settings_state.dsh_discover_seq = self.settings_state.dsh_discover_seq.wrapping_add(1);
        self.settings_state.dsh_discovering = false;
        self.settings_state.dsh_probe_status = if self.settings.llm.dsh.models.is_empty() { DshProbeStatus::Idle } else { DshProbeStatus::Ready };
        self.settings_state.dsh_probe_error = None;
        self.settings_state.dsh_notice = None;
        let agent_dsh_effective = self.settings.agent_dsh().clone();
        self.settings_state.agent_dsh_draft = agent_dsh_effective.clone();
        self.settings_state.agent_dsh_discover_seq = self.settings_state.agent_dsh_discover_seq.wrapping_add(1);
        self.settings_state.agent_dsh_discovering = false;
        self.settings_state.agent_dsh_probe_status = if agent_dsh_effective.models.is_empty() {
            DshProbeStatus::Idle
        } else {
            DshProbeStatus::Ready
        };
        self.settings_state.agent_dsh_probe_error = None;
        self.settings_state.agent_dsh_notice = None;
        self.invalidate_llm_test_state();
        self.llm_dsh_exec_input.update(cx, |i, cx| i.set_text(self.settings.llm.dsh.executable.clone(), cx));
        self.agent_dsh_exec_input.update(cx, |i, cx| i.set_text(agent_dsh_effective.executable.clone(), cx));
        if old_mode != self.settings.llm.mode
            || old_dsh != self.settings.llm.dsh
            || old_agent_dsh != *self.settings.agent_dsh()
        {
            let _ = vernier_core::dsh::invalidate();
        }
        self.proxy_input.update(cx, |i, cx| i.set_text(self.settings.proxy.clone(), cx));
        self.refresh_input.update(cx, |i, cx| i.set_text(self.settings.refresh_secs.to_string(), cx));
        self.history_days_input.update(cx, |i, cx| i.set_text(self.settings.history_days.to_string(), cx));
        self.api_port_input.update(cx, |i, cx| i.set_text(self.settings.api_port.to_string(), cx));
        self.llm_base_input.update(cx, |i, cx| i.set_text(self.settings.llm.base_url.clone(), cx));
        self.llm_key_input.update(cx, |i, cx| i.set_text(self.settings.llm.api_key.clone(), cx));
        self.llm_model_input.update(cx, |i, cx| i.set_text(self.settings.llm.model.clone(), cx));
        self.llm_fallback_input.update(cx, |i, cx| i.set_text(self.settings.llm.fallback_model.clone(), cx));
        self.llm_proxy_input.update(cx, |i, cx| i.set_text(self.settings.llm.proxy.clone(), cx));
        self.webhook_url_input.update(cx, |i, cx| i.set_text(self.settings.webhook_url.clone(), cx));
        self.sensitivity = match self.settings.sensitivity.as_str() {
            "sensitive" => Sensitivity::Sensitive,
            "strict" => Sensitivity::Strict,
            _ => Sensitivity::Standard,
        };
        let ready = self.settings.llm_with_proxy().is_ready();
        self.agents.use_llm = ready;
        self.research.use_llm = ready;
        self.svc = make_service(&self.settings);
        self.history_status = self.svc.history_sync_status(self.settings.history_days.clamp(30, 3650));
        self.source_statuses.clear();
        self.tick_seconds = 0;
        self.dash = DashboardState::default();
        self.apply_theme(cx);
        self.refresh_dashboard(cx);
        // 开关/快照可能启用或关闭独立助手；关闭会取消任务并失效回调。
        crate::dsh_ui::on_settings_changed(self, cx);
        // 导入/重置本身不触发 DSH 自动探测或程序执行。
        cx.notify();
        true
    }

    pub fn choose_settings_import(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 Vernier 设置 JSON".into()),
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(Ok(Some(paths))) => {
                    let Some(path) = paths.first() else {
                        return;
                    };
                    match std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<Settings>(&s).ok()) {
                        Some(settings) => {
                            if this.apply_settings_snapshot(settings, cx) {
                                this.set_toast(format!("已导入设置：{}", path.display()), cx);
                            }
                        }
                        None => this.set_toast("导入失败：不是有效的 Vernier settings.json", cx),
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => this.set_toast(format!("选择文件失败：{e}"), cx),
                Err(e) => this.set_toast(format!("文件选择已取消：{e}"), cx),
            });
        })
        .detach();
    }

    pub fn reset_settings(&mut self, cx: &mut Context<Self>) {
        if self.apply_settings_snapshot(Settings::default(), cx) {
            self.set_toast("已恢复默认设置", cx);
        }
    }

    pub fn check_update(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.update_checking {
            return;
        }
        self.settings_state.update_checking = true;
        self.settings_state.update_message = None;
        cx.notify();
        let proxy = self.settings.proxy.clone();
        let task = cx.background_spawn(async move { vernier_core::latest_release(&proxy) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                let current = env!("CARGO_PKG_VERSION");
                this.settings_state.update_message = Some(match res {
                    Ok(tag) => {
                        let latest = tag.trim_start_matches('v');
                        if latest == current {
                            format!("已是最新版本 v{current}")
                        } else {
                            format!("发现新版本 {tag}（当前 v{current}）：https://github.com/yaoyue123/vernier/releases/latest")
                        }
                    }
                    Err(e) => format!("检查更新失败：{e}"),
                });
                this.settings_state.update_checking = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- 交互动作

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.settings.theme = if self.effective_dark() { "light".into() } else { "dark".into() };
        self.store.save_settings(&self.settings);
        self.apply_theme(cx);
    }

    pub fn set_theme_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.settings.theme = mode.to_string();
        self.store.save_settings(&self.settings);
        self.apply_theme(cx);
        self.set_toast(format!("主题已切换：{}", match mode { "dark" => "深色", "system" => "跟随系统", _ => "浅色" }), cx);
    }

    pub fn on_search_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.search_input.read(cx).text();
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;
        self.search_suggest.clear();
        cx.notify();
        if text.is_empty() {
            return;
        }
        let svc = self.svc.clone();
        let exec = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            exec.timer(Duration::from_millis(180)).await;
            svc.search_stocks(&text)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.search_seq == seq && !this.search_input.read(cx).text().is_empty() {
                    if let Ok(list) = res {
                        this.search_suggest = list.into_iter().take(7).collect();
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn on_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search_input.read(cx).text();
        if text.is_empty() {
            self.set_toast("请输入股票代码或名称", cx);
            return;
        }
        let code = normalize_symbol(&text);
        if code.len() == 6 {
            self.search_input.update(cx, |i, cx| i.set_text("", cx));
            self.stock_input.update(cx, |i, cx| i.set_text(code.clone(), cx));
            self.search_suggest.clear();
            self.search_seq = self.search_seq.wrapping_add(1);
            self.navigate(Page::Stock, cx);
            self.load_stock(code, cx);
            return;
        }
        if let Some(first) = self.search_suggest.first().cloned() {
            self.pick_search_suggestion(first.symbol, first.name, cx);
            return;
        }
        let svc = self.svc.clone();
        let seq = self.search_seq.wrapping_add(1);
        self.search_seq = seq;
        let task = cx.background_spawn(async move { svc.search_stocks(&text) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| if this.search_seq == seq {
                match res {
                    Ok(list) if !list.is_empty() => {
                        let first = list[0].clone();
                        this.pick_search_suggestion(first.symbol, first.name, cx);
                    }
                    Ok(_) => this.set_toast("未找到匹配的 A 股标的", cx),
                    Err(e) => this.set_toast(format!("搜索失败：{e}"), cx),
                }
            });
        })
        .detach();
    }

    pub fn pick_search_suggestion(&mut self, symbol: String, name: String, cx: &mut Context<Self>) {
        self.search_input.update(cx, |i, cx| i.set_text("", cx));
        self.search_suggest.clear();
        self.search_seq = self.search_seq.wrapping_add(1);
        self.stock_input.update(cx, |i, cx| i.set_text(symbol.clone(), cx));
        self.navigate(Page::Stock, cx);
        self.load_stock(symbol, cx);
        if !name.is_empty() {
            self.set_toast(format!("已打开：{}", name), cx);
        }
    }

    pub fn open_stock(&mut self, symbol: String, cx: &mut Context<Self>) {
        let s = normalize_symbol(&symbol);
        self.search_suggest.clear();
        self.search_seq = self.search_seq.wrapping_add(1);
        self.stock_input.update(cx, |i, cx| i.set_text(s.clone(), cx));
        self.navigate(Page::Stock, cx);
        self.load_stock(s, cx);
    }

    pub fn on_load_stock_click(&mut self, cx: &mut Context<Self>) {
        let text = self.stock_input.read(cx).text();
        let code = normalize_symbol(&text);
        if code.len() == 6 {
            self.load_stock(code, cx);
        } else {
            self.search_input.update(cx, |i, cx| i.set_text(text, cx));
            self.on_search(cx);
        }
    }

    pub fn toggle_watchlist(&mut self, symbol: String, cx: &mut Context<Self>) {
        let s = normalize_symbol(&symbol);
        if let Some(pos) = self.settings.watchlist.iter().position(|x| *x == s) {
            self.settings.watchlist.remove(pos);
            self.set_toast(format!("已将 {s} 移出自选"), cx);
        } else {
            self.settings.watchlist.push(s.clone());
            self.set_toast(format!("已将 {s} 加入自选"), cx);
        }
        self.store.save_settings(&self.settings);
        self.dash.data = None;
        self.refresh_dashboard(cx);
        self.signal.ran = false;
        cx.notify();
    }

    pub fn save_llm(&mut self, cx: &mut Context<Self>) {
        // 先在候选副本上修改并成功落盘，再替换生效配置；失败时不改动当前生效设置。
        let mut next = self.settings.clone();
        let old_mode = next.llm.mode;
        let old_dsh = next.llm.dsh.clone();
        let draft_mode = self.settings_state.draft_llm_mode;
        match draft_mode {
            LlmMode::Api => {
                next.llm.proxy = self.llm_proxy_input.read(cx).text().trim().to_string();
                // 仅更新直连配置，保留 DSH 配置原样（含模型目录、允许名单与思考等级）。
                let base = self.llm_base_input.read(cx).text();
                let key = self.llm_key_input.read(cx).text();
                let model = self.llm_model_input.read(cx).text();
                let fallback = self.llm_fallback_input.read(cx).text();
                next.llm.base_url = if base.trim().is_empty() { "https://api.deepseek.com".into() } else { base.trim().to_string() };
                next.llm.api_key = key.trim().to_string();
                next.llm.model = if model.trim().is_empty() { "deepseek-flash".into() } else { model.trim().to_string() };
                next.llm.fallback_model = fallback.trim().to_string();
                next.llm.provider = vernier_core::llm::presets()
                    .iter()
                    .find(|p| p.base_url == next.llm.base_url.trim())
                    .map(|p| p.id.to_string())
                    .unwrap_or_else(|| "custom".into());
                next.llm.enabled = !next.llm.api_key.is_empty() || next.llm.is_local_endpoint();
                next.llm.mode = LlmMode::Api;
            }
            LlmMode::Dsh => {
                // 更新 DSH 草稿（含模型目录、允许名单与思考等级）与可执行路径，保留 API Key / Base URL / 模型 / 备用模型原样。
                let mut dsh = self.settings_state.dsh_draft.clone();
                dsh.executable = self.llm_dsh_exec_input.read(cx).text();
                dsh.normalize_executable();
                dsh.reconcile_selection();
                next.llm.dsh = dsh;
                next.llm.mode = LlmMode::Dsh;
                next.llm.enabled = true;
            }
        }
        if let Err(e) = self.store.try_save_settings(&next) {
            self.set_toast(format!("保存 {} 配置失败：{e}", draft_mode.label()), cx);
            cx.notify();
            return;
        }
        self.settings = next;
        if draft_mode == LlmMode::Dsh {
            self.settings_state.dsh_draft = self.settings.llm.dsh.clone();
            if self.settings.dsh_agent_model.is_none() && old_dsh != self.settings.llm.dsh {
                self.reset_agent_dsh_draft_to_effective(
                    cx,
                    Some("旧 DSH 配置已更新；独立助手当前继承该配置，已同步独立草稿（不影响旧 DSH 配置与保存结果）。".into()),
                );
            }
        }
        if old_mode != self.settings.llm.mode || old_dsh != self.settings.llm.dsh {
            let _ = vernier_core::dsh::invalidate();
        }
        let ready = self.settings.llm_with_proxy().is_ready();
        self.agents.use_llm = ready;
        self.research.use_llm = ready;
        self.invalidate_llm_test_state();
        crate::dsh_ui::on_settings_changed(self, cx);
        let msg = format!("{} 配置已保存：{}", self.settings.llm.mode.label(), self.settings.llm.label());
        self.set_toast(msg, cx);
    }

    /// 将独立助手草稿同步为设置中当前生效的配置（继承或独立配置），不改旧 DSH 草稿。
    fn reset_agent_dsh_draft_to_effective(&mut self, cx: &mut Context<Self>, notice: Option<String>) {
        let effective = self.settings.agent_dsh().clone();
        self.settings_state.agent_dsh_discover_seq = self.settings_state.agent_dsh_discover_seq.wrapping_add(1);
        self.settings_state.agent_dsh_discovering = false;
        self.settings_state.agent_dsh_probe_status = if effective.models.is_empty() {
            DshProbeStatus::Idle
        } else {
            DshProbeStatus::Ready
        };
        self.settings_state.agent_dsh_probe_error = None;
        self.settings_state.agent_dsh_draft = effective.clone();
        self.settings_state.agent_dsh_notice = notice;
        self.agent_dsh_exec_input
            .update(cx, |i, cx| i.set_text(effective.executable.clone(), cx));
    }

    /// 独立保存独立 AI 助手的 DSH 模型配置到 `settings.dsh_agent_model`：
    /// 不改变 `llm.mode`、`llm.dsh`、旧 DSH 草稿与旧输入框，也不要求 API Key。
    pub fn save_agent_dsh_model(&mut self, cx: &mut Context<Self>) {
        let mut next = self.settings.clone();
        let old_effective = next.agent_dsh().clone();
        let mut dsh = self.settings_state.agent_dsh_draft.clone();
        dsh.executable = self.agent_dsh_exec_input.read(cx).text();
        dsh.normalize_executable();
        dsh.reconcile_selection();
        next.dsh_agent_model = Some(dsh.clone());
        if let Err(e) = self.store.try_save_settings(&next) {
            self.set_toast(format!("保存独立助手模型配置失败：{e}"), cx);
            cx.notify();
            return;
        }
        let selection_ok = dsh.is_selection_valid();
        let label = dsh.selection_label();
        self.settings = next;
        self.settings_state.agent_dsh_draft = dsh;
        self.settings_state.agent_dsh_notice = None;
        self.settings_state.agent_dsh_probe_error = None;
        if old_effective != *self.settings.agent_dsh() {
            let _ = vernier_core::dsh::invalidate();
        }
        crate::dsh_ui::on_settings_changed(self, cx);
        if selection_ok {
            self.set_toast(format!("独立助手模型配置已保存：{label}（不影响常规后端与旧 DSH 配置）"), cx);
        } else {
            self.set_toast("独立助手模型配置已保存，但当前未选择有效模型（不影响常规后端与旧 DSH 配置）", cx);
        }
        cx.notify();
    }

    /// 清除独立模型配置，恢复继承 `llm.dsh`。
    pub fn reset_agent_dsh_to_inherit(&mut self, cx: &mut Context<Self>) {
        if self.settings.dsh_agent_model.is_none() {
            self.reset_agent_dsh_draft_to_effective(cx, Some("当前已继承常规 DSH 模型。".into()));
            cx.notify();
            return;
        }
        let mut next = self.settings.clone();
        let old_effective = next.agent_dsh().clone();
        next.dsh_agent_model = None;
        if let Err(e) = self.store.try_save_settings(&next) {
            self.set_toast(format!("恢复继承常规 DSH 模型失败：{e}"), cx);
            cx.notify();
            return;
        }
        self.settings = next;
        self.reset_agent_dsh_draft_to_effective(
            cx,
            Some("已恢复继承常规 DSH 模型（旧 DSH 配置与草稿未被修改）。".into()),
        );
        if old_effective != *self.settings.agent_dsh() {
            let _ = vernier_core::dsh::invalidate();
        }
        crate::dsh_ui::on_settings_changed(self, cx);
        self.set_toast("独立助手已恢复继承常规 DSH 模型", cx);
        cx.notify();
    }

    pub fn apply_llm_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut cfg = self.settings.llm.clone();
        if !cfg.apply_preset(id) {
            return;
        }
        if self.llm_base_input.read(cx).text().trim().trim_end_matches('/') != cfg.base_url.trim_end_matches('/') {
            self.llm_key_input.update(cx, |i, cx| i.set_text(String::new(), cx));
            self.llm_fallback_input.update(cx, |i, cx| i.set_text(String::new(), cx));
        }
        self.llm_base_input.update(cx, |i, cx| i.set_text(cfg.base_url.clone(), cx));
        self.llm_model_input.update(cx, |i, cx| i.set_text(cfg.model.clone(), cx));
        self.invalidate_llm_test_state();
        self.set_toast(format!("已填入 {} 预设，保存后生效", cfg.provider), cx);
    }

    pub fn save_webhook_settings(&mut self, cx: &mut Context<Self>) {
        let url = self.webhook_url_input.read(cx).text().trim().to_string();
        if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
            self.set_toast("Webhook URL 需以 http:// 或 https:// 开头", cx);
            return;
        }
        self.settings.webhook_url = url;
        self.store.save_settings(&self.settings);
        self.set_toast(if self.settings.webhook_url.is_empty() { "Webhook 已清空" } else { "Webhook 配置已保存" }, cx);
    }

    pub fn cycle_webhook_kind(&mut self, cx: &mut Context<Self>) {
        use vernier_core::notify::WebhookKind;
        let next = match WebhookKind::from_key(&self.settings.webhook_kind) {
            WebhookKind::Feishu => WebhookKind::Wecom,
            WebhookKind::Wecom => WebhookKind::Dingtalk,
            WebhookKind::Dingtalk => WebhookKind::Custom,
            WebhookKind::Custom => WebhookKind::Feishu,
        };
        self.settings.webhook_kind = next.key().to_string();
        self.store.save_settings(&self.settings);
        self.set_toast(format!("Webhook 类型：{}", next.label()), cx);
    }

    pub fn test_webhook(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.webhook_testing {
            return;
        }
        let url = self.webhook_url_input.read(cx).text().trim().to_string();
        if url.is_empty() {
            self.set_toast("请先填写 Webhook URL", cx);
            return;
        }
        self.settings.webhook_url = url.clone();
        self.store.save_settings(&self.settings);
        self.settings_state.webhook_testing = true;
        self.settings_state.webhook_message = None;
        cx.notify();
        let kind = self.settings.webhook_kind.clone();
        let proxy = if self.settings.proxy.trim().is_empty() { self.settings.llm.proxy.clone() } else { self.settings.proxy.clone() };
        let task = cx.background_spawn(async move {
            vernier_core::notify::send_webhook(&url, &kind, "Vernier 连接测试", "这是一条来自 Vernier·微尔的 Webhook 测试消息。", &proxy)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.settings_state.webhook_testing = false;
                this.settings_state.webhook_message = Some(match res {
                    Ok(msg) => format!("发送成功：{msg}"),
                    Err(e) => format!("发送失败：{e}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn test_llm(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.testing_llm {
            return;
        }
        // 测试当前界面候选配置（允许未保存的直连输入或 DSH 草稿），不修改已保存配置。
        let mut candidate: LlmConfig = self.settings.llm_with_proxy();
        candidate.mode = self.settings_state.draft_llm_mode;
        candidate.enabled = true;
        match candidate.mode {
            LlmMode::Api => {
                let base = self.llm_base_input.read(cx).text();
                let key = self.llm_key_input.read(cx).text();
                let model = self.llm_model_input.read(cx).text();
                let fallback = self.llm_fallback_input.read(cx).text();
                let proxy = self.llm_proxy_input.read(cx).text();
                candidate.base_url = if base.trim().is_empty() { "https://api.deepseek.com".into() } else { base.trim().to_string() };
                candidate.api_key = key.trim().to_string();
                candidate.model = if model.trim().is_empty() { "deepseek-flash".into() } else { model.trim().to_string() };
                candidate.fallback_model = fallback.trim().to_string();
                candidate.proxy = if proxy.trim().is_empty() { self.settings.proxy.trim().to_string() } else { proxy.trim().to_string() };
                candidate.provider = vernier_core::llm::presets()
                    .iter()
                    .find(|p| p.base_url == candidate.base_url.trim())
                    .map(|p| p.id.to_string())
                    .unwrap_or_else(|| "custom".into());
                if !candidate.is_ready() {
                    self.settings_state.llm_test_error = Some("请先填写 API Key 与模型后再测试连接（本地端点无需 Key）".into());
                    self.settings_state.llm_test_result = None;
                    cx.notify();
                    return;
                }
            }
            LlmMode::Dsh => {
                let mut dsh = self.settings_state.dsh_draft.clone();
                dsh.executable = self.llm_dsh_exec_input.read(cx).text();
                dsh.normalize_executable();
                dsh.reconcile_selection();
                candidate.dsh = dsh;
                if !candidate.dsh.is_selection_valid() {
                    self.settings_state.llm_test_error = Some(candidate.not_ready_error());
                    self.settings_state.llm_test_result = None;
                    cx.notify();
                    return;
                }
            }
        }
        let seq = self.settings_state.dsh_test_seq.wrapping_add(1);
        self.settings_state.dsh_test_seq = seq;
        self.settings_state.testing_llm = true;
        self.settings_state.llm_test_result = None;
        self.settings_state.llm_test_error = None;
        cx.notify();
        let task = cx.background_spawn(async move { candidate.test_connection() });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_state.dsh_test_seq != seq {
                    return;
                }
                match res {
                    Ok(s) => this.settings_state.llm_test_result = Some(s),
                    Err(e) => this.settings_state.llm_test_error = Some(e),
                }
                this.settings_state.testing_llm = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn invalidate_llm_test_state(&mut self) {
        self.settings_state.dsh_test_seq = self.settings_state.dsh_test_seq.wrapping_add(1);
        self.settings_state.testing_llm = false;
        self.settings_state.llm_test_result = None;
        self.settings_state.llm_test_error = None;
    }

    pub fn set_llm_draft_mode(&mut self, mode: LlmMode, cx: &mut Context<Self>) {
        // 仅切换设置页草稿模式；发现 DSH 模型需用户手动点击「刷新模型」。
        self.settings_state.draft_llm_mode = mode;
        self.invalidate_llm_test_state();
        cx.notify();
    }

    /// 手动探测 DSH 模型目录；不自动启动进程，新发现模型默认停用，不自动切换选择。
    pub fn start_dsh_discovery(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.dsh_discovering {
            return;
        }
        let mut probe_cfg = self.settings_state.dsh_draft.clone();
        probe_cfg.executable = self.llm_dsh_exec_input.read(cx).text();
        probe_cfg.normalize_executable();
        let exec_norm = probe_cfg.executable.clone();
        self.settings_state.dsh_draft.executable = exec_norm.clone();
        let seq = self.settings_state.dsh_discover_seq.wrapping_add(1);
        self.settings_state.dsh_discover_seq = seq;
        self.settings_state.dsh_discovering = true;
        self.settings_state.dsh_probe_status = DshProbeStatus::Discovering;
        self.settings_state.dsh_probe_error = None;
        self.settings_state.dsh_notice = None;
        cx.notify();
        let task = cx.background_spawn(async move { vernier_core::dsh::discover(&probe_cfg) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_state.dsh_discover_seq != seq {
                    return;
                }
                // 可执行路径在探测期间被修改时丢弃结果。
                let cur_exec = {
                    let raw = this.llm_dsh_exec_input.read(cx).text();
                    let mut c = this.settings_state.dsh_draft.clone();
                    c.executable = raw;
                    c.executable_path()
                };
                if cur_exec != exec_norm {
                    this.settings_state.dsh_discovering = false;
                    if this.settings_state.dsh_probe_status == DshProbeStatus::Discovering {
                        this.settings_state.dsh_probe_status = DshProbeStatus::Idle;
                    }
                    cx.notify();
                    return;
                }
                this.settings_state.dsh_discovering = false;
                match res {
                    Ok(models) => {
                        let prev_selection = {
                            let d = &this.settings_state.dsh_draft;
                            (d.provider.clone(), d.model.clone(), d.reasoning_effort.clone(), d.is_selection_valid())
                        };
                        let prev_label = if prev_selection.0.is_empty() || prev_selection.1.is_empty() {
                            String::new()
                        } else {
                            format!("{}/{}", prev_selection.0.trim(), prev_selection.1.trim())
                        };
                        this.settings_state.dsh_draft.apply_discovery(models);
                        let d = &this.settings_state.dsh_draft;
                        let new_label = if d.is_selection_valid() { d.selection_label() } else { String::new() };
                        let allowed_cnt = d.models.iter().filter(|m| d.is_allowed(&m.provider, &m.model)).count();
                        let count = d.models.len();
                        this.settings_state.dsh_notice = if count == 0 {
                            Some("DSH 未发现任何模型：请确认 DSH 已安装并支持模型列表，或点击「刷新模型」重试。".into())
                        } else if !prev_label.is_empty() && new_label.is_empty() {
                            Some(format!("原选择 {prev_label} 已停用、已不在最新目录中或推理强度无效，已清空当前模型（不会自动切换到其他模型）。"))
                        } else if allowed_cnt == 0 {
                            Some(format!("共发现 {count} 个模型，默认均未允许；请为需要的模型开启「允许」，再点击「选择」设为当前模型。"))
                        } else {
                            None
                        };
                        let d = &this.settings_state.dsh_draft;
                        let next_selection = (d.provider.clone(), d.model.clone(), d.reasoning_effort.clone(), d.is_selection_valid());
                        if next_selection != prev_selection {
                            this.invalidate_llm_test_state();
                        }
                        this.settings_state.dsh_probe_status = DshProbeStatus::Ready;
                    }
                    Err(e) => {
                        this.settings_state.dsh_probe_status = DshProbeStatus::Failed;
                        this.settings_state.dsh_probe_error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_dsh_model_allowed(&mut self, provider: &str, model: &str, cx: &mut Context<Self>) {
        let d = &mut self.settings_state.dsh_draft;
        let next = !d.is_allowed(provider, model);
        let selected = d.provider.trim() == provider.trim() && d.model.trim() == model.trim();
        d.set_allowed(provider, model, next);
        self.settings_state.dsh_notice = if !next && selected {
            Some("已停用当前模型并清空选择；不会自动切换到其他模型。".into())
        } else if next && d.provider.is_empty() {
            Some("已允许该模型；请在列表中点「选择」设为当前模型（不会自动选择）。".into())
        } else {
            None
        };
        self.invalidate_llm_test_state();
        cx.notify();
    }

    pub fn select_dsh_draft_model(&mut self, provider: &str, model: &str, cx: &mut Context<Self>) {
        if self.settings_state.dsh_draft.select_model(provider, model) {
            self.settings_state.dsh_notice = None;
            self.invalidate_llm_test_state();
        }
        cx.notify();
    }

    pub fn set_dsh_draft_effort(&mut self, effort: &str, cx: &mut Context<Self>) {
        if self.settings_state.dsh_draft.set_reasoning_effort(effort) {
            self.invalidate_llm_test_state();
        }
        cx.notify();
    }

    /// 手动探测独立助手专用 DSH 模型目录；只更新独立草稿，不触碰旧 DSH 草稿/后端选择。
    pub fn start_agent_dsh_discovery(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.agent_dsh_discovering {
            return;
        }
        let mut probe_cfg = self.settings_state.agent_dsh_draft.clone();
        probe_cfg.executable = self.agent_dsh_exec_input.read(cx).text();
        probe_cfg.normalize_executable();
        let exec_norm = probe_cfg.executable.clone();
        self.settings_state.agent_dsh_draft.executable = exec_norm.clone();
        let seq = self.settings_state.agent_dsh_discover_seq.wrapping_add(1);
        self.settings_state.agent_dsh_discover_seq = seq;
        self.settings_state.agent_dsh_discovering = true;
        self.settings_state.agent_dsh_probe_status = DshProbeStatus::Discovering;
        self.settings_state.agent_dsh_probe_error = None;
        self.settings_state.agent_dsh_notice = None;
        cx.notify();
        let task = cx.background_spawn(async move { vernier_core::dsh::discover(&probe_cfg) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_state.agent_dsh_discover_seq != seq {
                    return;
                }
                let cur_exec = {
                    let raw = this.agent_dsh_exec_input.read(cx).text();
                    let mut c = this.settings_state.agent_dsh_draft.clone();
                    c.executable = raw;
                    c.executable_path()
                };
                if cur_exec != exec_norm {
                    this.settings_state.agent_dsh_discovering = false;
                    if this.settings_state.agent_dsh_probe_status == DshProbeStatus::Discovering {
                        this.settings_state.agent_dsh_probe_status = DshProbeStatus::Idle;
                    }
                    cx.notify();
                    return;
                }
                this.settings_state.agent_dsh_discovering = false;
                match res {
                    Ok(models) => {
                        let prev_selection = {
                            let d = &this.settings_state.agent_dsh_draft;
                            (d.provider.clone(), d.model.clone(), d.reasoning_effort.clone(), d.is_selection_valid())
                        };
                        let prev_label = if prev_selection.0.is_empty() || prev_selection.1.is_empty() {
                            String::new()
                        } else {
                            format!("{}/{}", prev_selection.0.trim(), prev_selection.1.trim())
                        };
                        this.settings_state.agent_dsh_draft.apply_discovery(models);
                        let d = &this.settings_state.agent_dsh_draft;
                        let new_label = if d.is_selection_valid() { d.selection_label() } else { String::new() };
                        let allowed_cnt = d.models.iter().filter(|m| d.is_allowed(&m.provider, &m.model)).count();
                        let count = d.models.len();
                        this.settings_state.agent_dsh_notice = if count == 0 {
                            Some("独立助手未发现任何 DSH 模型：请确认 DSH 已安装并支持模型列表，或点击「刷新模型」重试。".into())
                        } else if !prev_label.is_empty() && new_label.is_empty() {
                            Some(format!("独立助手原选择 {prev_label} 已停用、已不在最新目录中或推理强度无效，已清空当前模型（不会自动切换到其他模型）。"))
                        } else if allowed_cnt == 0 {
                            Some(format!("共发现 {count} 个模型，默认均未允许；请为需要的模型开启「允许」，再点击「选择」设为当前模型。"))
                        } else {
                            None
                        };
                        this.settings_state.agent_dsh_probe_status = DshProbeStatus::Ready;
                    }
                    Err(e) => {
                        this.settings_state.agent_dsh_probe_status = DshProbeStatus::Failed;
                        this.settings_state.agent_dsh_probe_error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_agent_dsh_model_allowed(&mut self, provider: &str, model: &str, cx: &mut Context<Self>) {
        let d = &mut self.settings_state.agent_dsh_draft;
        let next = !d.is_allowed(provider, model);
        let selected = d.provider.trim() == provider.trim() && d.model.trim() == model.trim();
        d.set_allowed(provider, model, next);
        self.settings_state.agent_dsh_notice = if !next && selected {
            Some("已停用独立助手当前模型并清空选择；不会自动切换到其他模型。".into())
        } else if next && d.provider.is_empty() {
            Some("已允许该模型；请在列表中点「选择」设为独立助手当前模型（不会自动选择）。".into())
        } else {
            None
        };
        cx.notify();
    }

    pub fn select_agent_dsh_draft_model(&mut self, provider: &str, model: &str, cx: &mut Context<Self>) {
        if self.settings_state.agent_dsh_draft.select_model(provider, model) {
            self.settings_state.agent_dsh_notice = None;
        }
        cx.notify();
    }

    pub fn set_agent_dsh_draft_effort(&mut self, effort: &str, cx: &mut Context<Self>) {
        if self.settings_state.agent_dsh_draft.set_reasoning_effort(effort) {
            self.settings_state.agent_dsh_notice = None;
        }
        cx.notify();
    }

    pub fn save_connection_settings(&mut self, cx: &mut Context<Self>) {
        let proxy = self.proxy_input.read(cx).text();
        let refresh_text = self.refresh_input.read(cx).text();
        let refresh = refresh_text.parse::<u64>().unwrap_or(15).min(3600);
        self.settings.proxy = proxy;
        self.settings.refresh_secs = refresh;
        self.store.save_settings(&self.settings);
        self.svc = make_service(&self.settings);
        self.tick_seconds = 0;
        self.dash = DashboardState::default();
        self.set_toast(format!("网络配置已保存：代理={}，刷新={}s；行情连接已重建（本地 API 需重启应用生效）", if self.settings.proxy.is_empty() { "直连".into() } else { self.settings.proxy.clone() }, refresh), cx);
        self.refresh_dashboard(cx);
    }

    pub fn check_sources(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.checking_sources {
            return;
        }
        self.settings_state.checking_sources = true;
        self.settings_state.source_message = None;
        cx.notify();
        let svc = self.svc.clone();
        let task = cx.background_spawn(async move {
            let mut ok = Vec::new();
            let mut fail = Vec::new();
            match svc.quotes(&["600519".to_string()]) { Ok(_) => ok.push("实时行情"), Err(e) => fail.push(format!("实时行情({})", e.chars().take(40).collect::<String>())) }
            match svc.indices() { Ok(_) => ok.push("指数"), Err(e) => fail.push(format!("指数({})", e.chars().take(40).collect::<String>())) }
            match svc.themes() { Ok(_) => ok.push("板块"), Err(e) => fail.push(format!("板块({})", e.chars().take(40).collect::<String>())) }
            match svc.fast_news() { Ok(_) => ok.push("快讯"), Err(e) => fail.push(format!("快讯({})", e.chars().take(40).collect::<String>())) }
            match svc.f10("600519") { Ok(_) => ok.push("F10"), Err(e) => fail.push(format!("F10({})", e.chars().take(40).collect::<String>())) }
            (ok, fail, svc.data_status())
        });
        cx.spawn(async move |this, cx| {
            let (ok, fail, statuses) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.settings_state.checking_sources = false;
                this.settings_state.source_message = Some(format!("可用：{}；失败：{}", if ok.is_empty() { "无".into() } else { ok.join("/") }, if fail.is_empty() { "无".into() } else { fail.join("；") }));
                this.source_statuses = statuses;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn save_api_port(&mut self, cx: &mut Context<Self>) {
        let text = self.api_port_input.read(cx).text();
        match text.parse::<u16>() {
            Ok(p) if p >= 1024 => {
                self.settings.api_port = p;
                self.store.save_settings(&self.settings);
                self.set_toast(format!("API 端口已保存为 {p}，重启应用后生效"), cx);
            }
            _ => self.set_toast("端口需为 1024~65535 的整数", cx),
        }
    }

    pub fn set_sensitivity(&mut self, s: Sensitivity, cx: &mut Context<Self>) {
        self.sensitivity = s;
        self.settings.sensitivity = match s {
            Sensitivity::Sensitive => "sensitive",
            Sensitivity::Standard => "standard",
            Sensitivity::Strict => "strict",
        }
        .into();
        self.store.save_settings(&self.settings);
        self.stock.ctx = None;
        self.load_stock(self.stock.symbol.clone(), cx);
        self.signal.ran = false;
        if self.page == Page::Signal {
            self.run_signal_monitor(cx);
        }
        cx.notify();
    }

    pub fn add_verification(&mut self, cx: &mut Context<Self>) {
        let Some(ctx) = self.stock.ctx.clone() else {
            self.set_toast("请先加载个股", cx);
            return;
        };
        let item = create_verification(&ctx.quote.symbol, &ctx.quote.name, &ctx.dashboard, &ctx.bars);
        let mut data = self.store.journal();
        data.verifications.retain(|v| !(v.symbol == item.symbol && v.date == item.date));
        data.verifications.insert(0, item);
        self.store.save_journal(&data);
        self.review.journal = data;
        self.set_toast("已生成明日验证条件（复盘页可查看并自动对账）", cx);
    }

    pub fn add_journal_entry(&mut self, cx: &mut Context<Self>) {
        let sym = normalize_symbol(&self.journal_symbol_input.read(cx).text());
        if sym.is_empty() {
            self.set_toast("请填写股票代码", cx);
            return;
        }
        let plan = self.journal_plan_input.read(cx).text();
        let playbook = vernier_core::journal::PLAYBOOKS[self.review.playbook_idx % vernier_core::journal::PLAYBOOKS.len()].to_string();
        let side = if self.review.side_buy { "做多" } else { "做空/回避" };
        let name = self.stock.ctx.as_ref().filter(|c| c.quote.symbol == sym).map(|c| c.quote.name.clone());
        let emotion_score = self.review.snapshot.as_ref().map(|s| s.emotion.score).unwrap_or(50.0);
        let streak = self.review.snapshot.as_ref().and_then(|s| s.ladder.iter().flat_map(|(_, v)| v.iter()).find(|x| x.symbol == sym).map(|x| x.streak));
        let (sent_tag, board_pos) = vernier_core::journal::auto_tag(emotion_score, streak);
        let id = format!("j_{}", now_ts());
        let e = create_entry(&id, &today_str(), &sym, name.as_deref().unwrap_or(&sym), side, &playbook, &plan, 0.0, 0.0, &sent_tag, &board_pos);
        let mut data = self.store.journal();
        data.entries.insert(0, e);
        self.store.save_journal(&data);
        self.review.journal = data;
        self.review.playbook_stats = vernier_core::journal::playbook_stats(&self.review.journal.entries);
        self.review.sentiment_stats = vernier_core::journal::sentiment_stats(&self.review.journal.entries);
        self.journal_plan_input.update(cx, |i, cx| i.set_text("", cx));
        self.set_toast("交易日志已保存（最大浮盈/回撤将在复盘刷新时用真实K线计算）", cx);
    }

    pub fn add_trade(&mut self, cx: &mut Context<Self>) {
        let sym = normalize_symbol(&self.trade_symbol_input.read(cx).text());
        if sym.is_empty() {
            self.set_toast("请填写股票代码", cx);
            return;
        }
        let qty: f64 = self.trade_qty_input.read(cx).text().parse().unwrap_or(0.0);
        if qty <= 0.0 {
            self.set_toast("请输入有效数量", cx);
            return;
        }
        let price_text = self.trade_price_input.read(cx).text();
        let input_price: f64 = price_text.parse().unwrap_or(0.0);
        let side = if self.portfolio.side_buy { TradeSide::Buy } else { TradeSide::Sell };
        let playbook = vernier_core::journal::PLAYBOOKS[self.portfolio.playbook_idx % vernier_core::journal::PLAYBOOKS.len()].to_string();
        let svc = self.svc.clone();
        let id = format!("t_{}", now_ts());
        let task = cx.background_spawn(async move { svc.quote(&sym) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(q) => {
                    let exec_price = if input_price > 0.0 { input_price } else { q.price };
                    if exec_price <= 0.0 {
                        this.set_toast("实时行情无效，无法成交", cx);
                        return;
                    }
                    let rec = TradeRecord {
                        id: id.clone(),
                        date: today_str(),
                        symbol: q.symbol.clone(),
                        name: q.name.clone(),
                        side,
                        price: exec_price,
                        qty,
                        fee: 5.0,
                        playbook: playbook.clone(),
                        note: if input_price > 0.0 { "手动价".into() } else { format!("现价成交 {}", q.updated_at) },
                    };
                    this.portfolio.ledger.trades.push(rec);
                    this.store.save_ledger(&this.portfolio.ledger);
                    this.trade_price_input.update(cx, |i, cx| i.set_text("", cx));
                    this.set_toast(format!("已录入交易：{} {} {}股 @ {:.2}", if side == TradeSide::Buy { "买入" } else { "卖出" }, q.symbol, qty, exec_price), cx);
                    this.load_portfolio(cx);
                }
                Err(e) => this.set_toast(format!("获取实时价格失败：{e}"), cx),
            });
        })
        .detach();
    }

    pub fn clear_trades(&mut self, cx: &mut Context<Self>) {
        self.portfolio.ledger.trades.clear();
        self.store.save_ledger(&self.portfolio.ledger);
        self.set_toast("已清空交易流水", cx);
        self.load_portfolio(cx);
    }

    fn csv_cell(s: &str) -> String {
        format!("\"{}\"", s.replace('"', "\"\""))
    }

    fn exports_dir() -> std::path::PathBuf {
        let dir = data_dir().join("exports");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// 导出当前选股结果为 CSV（UTF-8 BOM，Excel 直接打开不乱码）。
    pub fn export_screen_csv(&mut self, cx: &mut Context<Self>) {
        if self.screen.picks.is_empty() {
            self.set_toast("暂无可导出的选股结果", cx);
            return;
        }
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = Self::exports_dir().join(format!("screen_{}_{}.csv", self.screen.strategy, stamp));
        let mut out = String::from("\u{FEFF}排名,代码,名称,现价,涨跌幅%,规则分,风险扣分,最终分,风险等级,行业,逻辑\n");
        for p in &self.screen.picks {
            out.push_str(&format!(
                "{},{},{},{:.2},{:.2},{:.1},{:.1},{:.1},{},{},{}\n",
                p.rank,
                Self::csv_cell(&p.symbol),
                Self::csv_cell(&p.name),
                p.price,
                p.change_pct,
                p.screen_score,
                p.risk_penalty,
                p.final_score,
                Self::csv_cell(&p.risk_level),
                Self::csv_cell(&p.industry),
                Self::csv_cell(&p.thesis),
            ));
        }
        match std::fs::write(&path, out.as_bytes()) {
            Ok(_) => self.set_toast(format!("已导出 {}", path.display()), cx),
            Err(e) => self.set_toast(format!("导出失败：{e}"), cx),
        }
    }

    /// 导出交易流水 CSV。
    pub fn export_trades_csv(&mut self, cx: &mut Context<Self>) {
        if self.portfolio.ledger.trades.is_empty() {
            self.set_toast("暂无交易流水可导出", cx);
            return;
        }
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = Self::exports_dir().join(format!("trades_{stamp}.csv"));
        let mut out = String::from("\u{FEFF}成交日期,证券代码,证券名称,操作,成交价格,成交数量,手续费,玩法,备注\n");
        for tr in &self.portfolio.ledger.trades {
            out.push_str(&format!(
                "{},{},{},{},{:.2},{:.0},{:.2},{},{}\n",
                Self::csv_cell(&tr.date),
                Self::csv_cell(&tr.symbol),
                Self::csv_cell(&tr.name),
                if tr.side == vernier_core::domain::TradeSide::Buy { "买入" } else { "卖出" },
                tr.price,
                tr.qty,
                tr.fee,
                Self::csv_cell(&tr.playbook),
                Self::csv_cell(&tr.note),
            ));
        }
        match std::fs::write(&path, out.as_bytes()) {
            Ok(_) => self.set_toast(format!("已导出 {}", path.display()), cx),
            Err(e) => self.set_toast(format!("导出失败：{e}"), cx),
        }
    }

    /// 导出深度研究报告 Markdown 到 data/exports。
    pub fn export_research_md(&mut self, cx: &mut Context<Self>) {
        let Some(rep) = self.research.report.clone() else {
            self.set_toast("暂无研究报告可导出", cx);
            return;
        };
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = Self::exports_dir().join(format!("research_{}_{}.md", rep.symbol, stamp));
        match std::fs::write(&path, rep.report_md.as_bytes()) {
            Ok(_) => self.set_toast(format!("已导出 {}", path.display()), cx),
            Err(e) => self.set_toast(format!("导出失败：{e}"), cx),
        }
    }
    // ----------------------------------------------------------------- 根渲染

    fn page_icon(page: Page) -> Icon {
        match page {
            Page::Dashboard => Icon::Grid,
            Page::Stock => Icon::Candle,
            Page::News => Icon::News,
            Page::Screen => Icon::Filter,
            Page::Ai => Icon::Bot,
            Page::Agents => Icon::Users,
            Page::Research => Icon::Telescope,
            Page::Quant => Icon::Flask,
            Page::Review => Icon::Refresh,
            Page::Signal => Icon::Bell,
            Page::Portfolio => Icon::Wallet,
            Page::Settings => Icon::Settings,
        }
    }

    fn page_sub(page: Page) -> &'static str {
        match page {
            Page::Dashboard => "沪深北 · 实时行情",
            Page::Stock => "K 线 · 指标 · 资金 · 决策",
            Page::News => "7x24 快讯 · 公告 · 研报 · 龙虎榜",
            Page::Screen => "多因子选股 · 全市场扫描",
            Page::Ai => "投研问答 · 问财选股",
            Page::Agents => "多智能体协作研判",
            Page::Research => "深度研究报告",
            Page::Quant => "策略回测 · 因子 · 强化学习",
            Page::Review => "短线复盘 · 情绪周期",
            Page::Signal => "条件预警 · 信号监控",
            Page::Portfolio => "持仓 · 风险 · 交易流水",
            Page::Settings => "通用 · 数据 · AI · API",
        }
    }

    fn render_sidebar(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.sidebar_collapsed;
        let mut nav = div().flex().flex_col().gap(px(2.)).w_full().px(px(if collapsed { 2.0 } else { 8.0 })).pt(px(8.));
        let mut current_group = "";
        let mut nav_idx = 0usize;
        for (idx, page) in Page::ALL.iter().enumerate() {
            if *page == Page::Settings {
                continue;
            }
            let page = *page;
            let active = self.page == page;
            if page.group() != current_group {
                current_group = page.group();
                if collapsed {
                    if idx > 0 && current_group != "行情" {
                        nav = nav.child(div().w(px(26.)).h(px(1.)).bg(rgb(t.border_soft)).my(px(6.)).mx(px(15.)).flex_none());
                    }
                } else {
                    nav = nav.child(
                        div().flex().flex_row().items_center().gap(px(4.)).w_full()
                            .mt(px(if idx == 0 { 4. } else { 14. }))
                            .mb(px(3.))
                            .px(px(10.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.faint))
                            .child(current_group),
                    );
                }
            }
            let hint = "";
            let kbd_hint = match nav_idx {
                0 => "1",
                1 => "2",
                2 => "3",
                3 => "4",
                4 => "5",
                5 => "6",
                6 => "7",
                7 => "8",
                8 => "9",
                9 => "0",
                10 => "-",
                _ => "=",
            };
            let _ = hint;
            nav_idx += 1;
            let btn = div()
                .id(SharedString::from(format!("nav-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .w_full()
                .h(px(38.))
                .when(collapsed, |d| d.justify_center())
                .when(!collapsed, |d| d.pl(px(12.)).pr(px(9.)))
                .rounded(px(9.))
                .cursor_pointer()
                .relative()
                .bg(rgb(if active { t.accent_soft } else { t.sidebar }))
                .hover(move |s| s.bg(rgb(if active { t.accent_soft } else { t.surface2 })))
                .active(move |s| s.bg(rgb(t.surface3)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.navigate(page, cx)))
                .when(active, |d| d.child(div().absolute().left(px(0.)).top(px(9.)).w(px(3.)).h(px(20.)).rounded(px(99.)).bg(rgb(t.accent))))
                .child(icon(t, Self::page_icon(page), 18.0, if active { t.accent } else { t.muted }))
                .when(!collapsed, |d| {
                    d.child(
                        div().flex_1().min_w(px(0.)).text_size(px(13.5))
                            .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(rgb(if active { t.text } else { t.muted }))
                            .child(page.label()),
                    )
                    .child(kbd(t, kbd_hint))
                });
            nav = nav.child(btn);
        }
        let statuses = if self.source_statuses.is_empty() { self.svc.data_status() } else { self.source_statuses.clone() };
        let ok_src = statuses.iter().any(|s| s.ok);
        let latency = statuses.iter().filter(|s| s.ok).map(|s| s.latency_ms).min().unwrap_or(0);
        let api_ready = self.service_started;
        let dot_color = if statuses.is_empty() { t.faint } else if ok_src { t.good } else { t.up };
        let brand = div().flex().flex_row().items_center().gap(px(10.)).w_full().h(px(54.)).flex_none()
            .when(collapsed, |d| d.justify_center())
            .when(!collapsed, |d| d.px(px(14.)))
            .border_b_1().border_color(rgb(t.border))
            .child(
                div().id("brand-logo").flex().items_center().justify_center().w(px(34.)).h(px(34.)).flex_none()
                    .when(collapsed, |d| d.cursor_pointer().on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.sidebar_collapsed = false; cx.notify(); })))
                    .child(img(app_icon()).w(px(34.)).h(px(34.))),
            )
            .when(!collapsed, |d| {
                d.child(
                    div().flex().flex_col().gap(px(0.)).flex_1().min_w(px(0.))
                        .child(div().text_size(px(15.5)).font_weight(FontWeight::BOLD).text_color(rgb(t.text)).whitespace_nowrap().child("Vernier·微尔"))
                        .child(div().text_size(px(9.5)).text_color(rgb(t.faint)).whitespace_nowrap().child("量出零头看清市场")),
                )
                .child(
                    div().id("nav-collapse").flex().items_center().justify_center().w(px(26.)).h(px(26.)).rounded(px(7.)).cursor_pointer()
                        .hover(move |s| s.bg(rgb(t.surface2)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.sidebar_collapsed = !this.sidebar_collapsed; cx.notify(); }))
                        .child(icon(t, Icon::PanelLeft, 14.0, t.muted)),
                )
            });
        div()
            .flex()
            .flex_col()
            .justify_between()
            .w(px(if collapsed { 56. } else { 208. }))
            .flex_none()
            .h_full()
            .bg(rgb(t.sidebar))
            .border_r_1()
            .border_color(rgb(t.border))
            .when(collapsed, |d| d.px(px(6.)).pt(px(0.)).pb(px(10.)))
            .when(!collapsed, |d| d.px(px(0.)).pt(px(0.)).pb(px(12.)))
            .child(
                div().flex().flex_col().w_full()
                    .child(brand)
                    .when(collapsed, |d| d.child(
                        div().id("nav-collapse").flex().items_center().justify_center().w(px(34.)).h(px(26.)).rounded(px(6.)).cursor_pointer().mt(px(4.)).mb(px(6.))
                            .hover(move |s| s.bg(rgb(t.surface2)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.sidebar_collapsed = !this.sidebar_collapsed; cx.notify(); }))
                            .child(icon(t, Icon::PanelLeft, 15.0, t.muted)),
                    ))
                    .child(nav),
            )
            .child(
                div().flex().flex_col().gap(px(4.)).w_full()
                    .when(!collapsed, |d| d.px(px(8.)))
                    .when(collapsed, |d| d.px(px(2.)))
                    .child(
                        div()
                            .id("nav-settings")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .w_full()
                            .h(px(38.))
                            .rounded(px(9.))
                            .cursor_pointer()
                            .when(collapsed, |d| d.justify_center())
                            .when(!collapsed, |d| d.px(px(12.)))
                            .bg(rgb(if self.page == Page::Settings { t.accent_soft } else { t.sidebar }))
                            .hover(move |s| s.bg(rgb(t.surface2)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.navigate(Page::Settings, cx)))
                            .child(icon(t, Icon::Settings, 18.0, if self.page == Page::Settings { t.accent } else { t.muted }))
                            .when(!collapsed, |d| d.child(div().flex_1().text_size(px(13.5)).font_weight(if self.page == Page::Settings { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(rgb(if self.page == Page::Settings { t.text } else { t.muted })).child("系统设置")))
                            .when(!collapsed, |d| d.child(kbd(t, "="))),
                    )
                    .child(div().w_full().h(px(1.)).bg(rgb(t.border_soft)).my(px(4.)))
                    .child(
                        div().flex().flex_col().gap(px(4.)).w_full()
                            .when(!collapsed, |d| d.px(px(10.)))
                            .child(
                                div().flex().flex_row().items_center().gap(px(7.)).w_full()
                                    .when(collapsed, |d| d.justify_center())
                                    .child(div().w(px(6.)).h(px(6.)).rounded(px(99.)).flex_none().bg(rgb(dot_color)))
                                    .when(!collapsed, |d| d.child(
                                        div().flex_1().text_size(px(10.5)).text_color(rgb(t.muted)).whitespace_nowrap()
                                            .child(if ok_src { if latency > 0 { format!("行情服务 {}ms", latency) } else { "行情服务已连接".into() } } else { "行情服务待连接".into() }),
                                    )),
                            )
                            .child(
                                div().flex().flex_row().items_center().gap(px(7.)).w_full()
                                    .when(collapsed, |d| d.justify_center())
                                    .child(div().w(px(6.)).h(px(6.)).rounded(px(99.)).flex_none().bg(rgb(if api_ready { t.good } else { t.faint })))
                                    .when(!collapsed, |d| d.child(
                                        div().flex_1().text_size(px(10.5)).text_color(rgb(t.muted)).whitespace_nowrap()
                                            .child(if api_ready { format!("本地 MCP :{}", self.settings.api_port) } else { "本地 MCP 未启动".into() }),
                                    )),
                            )
                            .child(
                                div().flex().flex_row().items_center().gap(px(7.)).w_full()
                                    .when(collapsed, |d| d.justify_center())
                                    .child(div().w(px(6.)).h(px(6.)).rounded(px(99.)).flex_none().bg(rgb(if self.history_status.daily_bars > 0 { t.good } else { t.warn })))
                                    .when(!collapsed, |d| d.child(
                                        div().flex_1().text_size(px(10.5)).text_color(rgb(t.muted)).whitespace_nowrap()
                                            .child(format!("历史库 {}", if self.history_status.latest.is_empty() { "--".into() } else { self.history_status.latest.clone() })),
                                    )),
                            ),
                    ),
            )
    }

    fn render_topbar(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = cache::market_phase();
        let phase_color = if phase.contains("交易") && !phase.contains("非") {
            t.good
        } else if phase.contains("集合") {
            t.warn
        } else {
            t.faint
        };
        let clock = chrono::Local::now().format("%H:%M:%S").to_string();
        let sync_running = self.history_status.running;
        let sync_total = self.history_status.total.max(self.history_status.done).max(1);
        let sync_pct = (self.history_status.done as f64 / sync_total as f64 * 100.0).clamp(0.0, 100.0);
        let alert_count = self.signal.events.len();
        let statuses = if self.source_statuses.is_empty() { self.svc.data_status() } else { self.source_statuses.clone() };
        let latency = statuses.iter().filter(|s| s.ok).map(|s| s.latency_ms).min().unwrap_or(0);
        let has_status = !statuses.is_empty();
        let ok_src = statuses.iter().any(|s| s.ok);
        let fresh_dot = if !has_status { t.faint } else if ok_src { t.good } else { t.up };
        let fresh_text = if !has_status { "行情检测中".to_string() } else if ok_src { if latency > 0 { format!("行情 {}ms", latency) } else { "行情已连接".to_string() } } else { "行情异常".to_string() };
        let dark = self.effective_dark();
        let theme_label = if self.settings.theme == "system" { "系统" } else if dark { "深色" } else { "浅色" };
        let drawer_on = self.drawer.is_some();
        let weak_theme = cx.weak_entity();
        let weak_kbd = cx.weak_entity();
        let weak_refresh = cx.weak_entity();
        let weak_bell = cx.weak_entity();
        let search_box = div()
            .flex().flex_row().items_center().gap(px(8.))
            .px(px(12.)).h(px(36.)).w_full().max_w(px(430.)).rounded(px(10.))
            .bg(rgb(t.surface)).border_1().border_color(rgb(t.border))
            .child(icon(t, Icon::Search, 16.0, t.muted))
            .child(div().flex_1().min_w(px(0.)).child(self.search_input.clone()))
            .child(kbd(t, "Ctrl K"));
        let mut search_wrap = div().relative().w_full().max_w(px(430.));
        search_wrap = search_wrap.child(search_box);
        if !self.search_suggest.is_empty() {
            let mut list = div().flex().flex_col().gap(px(2.)).w_full().p(px(6.)).rounded(px(11.))
                .bg(rgb(t.surface)).border_1().border_color(rgb(t.border)).shadow(card_shadow(t))
                .child(div().flex().flex_row().items_center().justify_between().px(px(6.)).pt(px(2.)).pb(px(4.))
                    .child(div().text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.faint)).child(format!("搜索候选 · {} 条", self.search_suggest.len())))
                    .child(div().flex().flex_row().items_center().gap(px(4.)).child(kbd(t, "Enter")).child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("打开首项"))));
            for (i, s) in self.search_suggest.iter().take(7).enumerate() {
                let sym = s.symbol.clone();
                let nm = s.name.clone();
                let mut row = div().id(eid(format!("search-suggest-{i}")))
                    .flex().flex_row().items_center().gap(px(8.)).w_full().px(px(8.)).py(px(7.)).rounded(px(7.))
                    .when(i == 0, |d| d.bg(rgb(t.surface2)))
                    .cursor_pointer().hover(move |st| st.bg(rgb(t.surface2)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_search_suggestion(sym.clone(), nm.clone(), cx)))
                    .child(tag(t, &s.symbol, t.accent))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(rgb(t.text)).child(s.name.clone()));
                if s.price > 0.0 {
                    row = row
                        .child(div().font_family("JetBrains Mono").text_size(px(11.)).text_color(rgb(t.change_color(s.change_pct))).child(format!("{:.2}", s.price)))
                        .child(div().font_family("JetBrains Mono").text_size(px(10.5)).text_color(rgb(t.change_color(s.change_pct))).child(format!("{:+.2}%", s.change_pct)));
                } else {
                    row = row.child(tag(t, if s.industry.is_empty() { "点击打开" } else { s.industry.as_str() }, t.muted));
                }
                list = list.child(row);
            }
            search_wrap = search_wrap.child(gpui::deferred(div().absolute().top(px(42.)).left(px(0.)).right(px(0.)).child(list)).with_priority(100));
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .w_full()
            .h(px(54.))
            .flex_none()
            .relative()
            .px(px(18.))
            .bg(rgb(t.topbar))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(
                div().flex().flex_col().gap(px(1.)).w(px(132.)).flex_none().min_w(px(0.))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::BOLD).text_color(rgb(t.text)).whitespace_nowrap().child(self.page.label()))
                    .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).whitespace_nowrap().overflow_hidden().child(Self::page_sub(self.page))),
            )
            .child(
                div().flex().flex_row().items_center().justify_center().flex_1().min_w(px(120.))
                    .child(search_wrap),
            )
            .child(
                div().flex().flex_row().items_center().gap(px(8.)).flex_none()
                    .child(
                        div().flex().flex_row().items_center().gap(px(6.)).px(px(10.)).h(px(32.)).rounded(px(99.))
                            .bg(rgb(t.surface)).border_1().border_color(rgb(t.border))
                            .child(div().w(px(7.)).h(px(7.)).rounded(px(99.)).bg(rgb(phase_color)))
                            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).whitespace_nowrap().child(phase.clone()))
                            .child(div().w(px(1.)).h(px(11.)).bg(rgb(t.border)))
                            .child(div().font_family("JetBrains Mono").text_size(px(11.)).text_color(rgb(t.text)).whitespace_nowrap().child(clock))
                            .when(sync_running, |d| d.child(div().text_size(px(10.)).text_color(rgb(t.accent)).child(format!("同步{:.0}%", sync_pct)))),
                    )
                    .child(
                        div().id("top-fresh").flex().flex_row().items_center().gap(px(6.)).px(px(10.)).h(px(32.)).rounded(px(99.))
                            .bg(rgb(t.surface)).border_1().border_color(rgb(t.border))
                            .hover(move |s| s.bg(rgb(t.surface2))).cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.navigate(Page::Settings, cx)))
                            .child(div().w(px(7.)).h(px(7.)).rounded(px(99.)).bg(rgb(fresh_dot)))
                            .child(div().font_family("JetBrains Mono").text_size(px(11.)).text_color(rgb(t.muted)).whitespace_nowrap().child(fresh_text.clone())),
                    )
                    .child(
                        Button::new("top-theme")
                            .ghost()
                            .rounded(px(9.))
                            .h(px(34.))
                            .px(px(10.))
                            .bg(rgb(t.surface))
                            .border_1()
                            .border_color(rgb(t.border))
                            .tooltip("切换浅色 / 深色主题")
                            .on_click(move |_, _, cx| {
                                let _ = weak_theme.update(cx, |this, cx| {
                                    this.toggle_theme(cx);
                                    cx.notify();
                                });
                            })
                            .child(
                                div().flex().flex_row().items_center().gap(px(6.))
                                    .child(icon(t, if dark { Icon::Moon } else { Icon::Sun }, 15.0, if dark { t.accent_text } else { t.warn }))
                                    .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(rgb(t.text)).whitespace_nowrap().child(theme_label)),
                            ),
                    )
                    .child(
                        Button::new("top-kbd")
                            .ghost()
                            .w(px(34.))
                            .h(px(34.))
                            .px(px(0.))
                            .rounded(px(9.))
                            .bg(rgb(t.surface))
                            .border_1()
                            .border_color(rgb(t.border))
                            .tooltip("快捷键")
                            .on_click(move |_, _, cx| {
                                let _ = weak_kbd.update(cx, |this, cx| {
                                    this.drawer = if this.drawer == Some(DrawerKind::Shortcuts) { None } else { Some(DrawerKind::Shortcuts) };
                                    cx.notify();
                                });
                            })
                            .child(icon(t, Icon::Keyboard, 16.0, t.muted)),
                    )
                    .child(
                        Button::new("top-refresh")
                            .ghost()
                            .w(px(34.))
                            .h(px(34.))
                            .px(px(0.))
                            .rounded(px(9.))
                            .bg(rgb(t.surface))
                            .border_1()
                            .border_color(rgb(t.border))
                            .tooltip("刷新当前页面")
                            .on_click(move |_, _, cx| {
                                let _ = weak_refresh.update(cx, |this, cx| {
                                    match this.page {
                                        Page::Dashboard => this.refresh_dashboard(cx),
                                        Page::Stock => {
                                            if this.stock.is_index {
                                                this.open_index(this.stock.symbol.clone(), cx);
                                            } else {
                                                this.load_stock(this.stock.symbol.clone(), cx);
                                            }
                                        }
                                        Page::News => this.load_news(cx),
                                        Page::Review => this.load_review(cx),
                                        Page::Portfolio => this.load_portfolio(cx),
                                        Page::Signal => this.run_signal_monitor(cx),
                                        _ => {}
                                    }
                                    this.set_toast("已刷新", cx);
                                    cx.notify();
                                });
                            })
                            .child(icon(t, Icon::Refresh, 16.0, t.muted)),
                    )
                    .child(
                        div().relative()
                            .child(
                                Button::new("top-bell")
                                    .ghost()
                                    .w(px(34.))
                                    .h(px(34.))
                                    .px(px(0.))
                                    .rounded(px(9.))
                                    .bg(rgb(t.surface))
                                    .border_1()
                                    .border_color(rgb(t.border))
                                    .tooltip("预警中心")
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_bell.update(cx, |this, cx| {
                                            this.drawer = if this.drawer == Some(DrawerKind::Alerts) { None } else { Some(DrawerKind::Alerts) };
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(t, Icon::Bell, 16.0, t.muted)),
                            )
                            .when(alert_count > 0 && !drawer_on, |d| d.child(div().absolute().top(px(5.)).right(px(5.)).w(px(7.)).h(px(7.)).rounded(px(99.)).bg(rgb(t.up)))),
                    )
                    .child(Avatar::new().name("A").w(px(32.)).h(px(32.))),
            )
            .when(sync_running, |d| {
                d.child(
                    div().absolute().left(px(0.)).bottom(px(0.)).h(px(2.))
                        .w(gpui::relative((sync_pct / 100.0).max(0.01) as f32)).bg(rgb(t.accent)),
                )
            })
    }

    fn render_overlay(&self, t: Theme, cx: &mut Context<Self>) -> Div {
        let mut layer = div().absolute().top(px(0.)).left(px(0.)).w_full().h_full();
        if let Some(d) = &self.confirm {
            let mut shade = rgb(0x0B0E14);
            shade.a = 0.46;
            let mut panel = div().flex().flex_col().gap(px(12.)).w(px(420.)).max_w(gpui::relative(0.9)).p(px(18.)).rounded(px(12.))
                .bg(rgb(t.surface)).border_1().border_color(rgb(t.border));
            panel = panel
                .child(div().flex().flex_row().items_center().gap(px(8.))
                    .child(icon(t, if d.danger { Icon::AlertTriangle } else { Icon::Info }, 18.0, if d.danger { t.up } else { t.accent }))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::BOLD).text_color(rgb(t.text)).child(d.title.clone())))
                .child(div().text_size(px(12.5)).line_height(px(19.)).text_color(rgb(t.muted)).child(d.message.clone()))
                .child(div().flex().flex_row().justify_end().gap(px(8.))
                    .child(btn(t, "confirm-cancel", "取消", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.confirm = None;
                        cx.notify();
                    })))
                    .child(btn(t, "confirm-ok", d.confirm_label.clone(), true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_confirm(cx)))));
            let panel = panel.with_animation(
                "confirm-dialog-in",
                Animation::new(Duration::from_millis(150)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                |el, delta| el.opacity(0.2 + 0.8 * delta).mt(px((1.0 - delta) * 8.0)),
            );
            layer = layer.child(
                div().absolute().top(px(0.)).left(px(0.)).size_full().flex().items_center().justify_center().bg(shade).child(panel),
            );
        }
        if let Some(kind) = self.drawer {
            let mut shade = rgb(0x0B0E14);
            shade.a = 0.28;
            let mut panel = div().flex().flex_col().gap(px(10.)).w(px(400.)).h_full().p(px(16.))
                .bg(rgb(t.surface)).border_l_1().border_color(rgb(t.border));
            let title = if kind == DrawerKind::Alerts { "条件预警" } else { "快捷键" };
            panel = panel.child(
                div().flex().flex_row().items_center().justify_between().w_full()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::BOLD).text_color(rgb(t.text)).child(title))
                    .child(icon_btn_i(t, "drawer-close", Icon::X).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.drawer = None;
                        cx.notify();
                    }))),
            );
            if kind == DrawerKind::Alerts {
                panel = panel.child(div().flex().flex_row().items_center().gap(px(8.))
                    .child(tag(t, format!("{} 条规则", self.signal.rules.len()), t.accent))
                    .child(tag(t, format!("{} 条触发", self.signal.events.len()), t.warn)));
                let kind = Self::alert_kinds()[self.signal.alert_kind % Self::alert_kinds().len()].clone();
                let alert_form = div().flex().flex_col().gap(px(6.)).w_full().p(px(9.)).rounded(px(8.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                    .child(
                        div().flex().flex_row().items_center().gap(px(6.)).w_full()
                            .child(div().flex_1().min_w(px(0.)).child(self.alert_symbol_input.clone()))
                            .child(
                                chip_btn(t, "drawer-alert-kind", format!("{} ▼", kind.label()), false)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cycle_alert_kind(cx))),
                            ),
                    )
                    .child(
                        div().flex().flex_row().items_center().gap(px(6.)).w_full()
                            .child(div().flex_1().min_w(px(0.)).child(self.alert_threshold_input.clone()))
                            .child(
                                btn(t, "drawer-alert-add", "新增预警", true, false)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_alert(cx))),
                            ),
                    );
                panel = panel.child(alert_form);
                let mut body = div().flex().flex_col().gap(px(6.)).w_full();
                if !self.signal.events.is_empty() {
                    body = body.child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("最近触发"));
                    for ev in self.signal.events.iter().take(8) {
                        body = body.child(
                            div().flex().flex_col().gap(px(2.)).p(px(9.)).rounded(px(7.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                                .child(div().flex().flex_row().items_center().justify_between()
                                    .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(rgb(t.text)).child(ev.name.clone()))
                                    .child(div().text_size(px(10.)).text_color(rgb(t.faint)).child(ev.time.clone())))
                                .child(div().text_size(px(11.5)).text_color(rgb(t.up)).child(ev.message.clone())),
                        );
                    }
                } else {
                    body = body.child(empty_state(t, "暂无触发记录 · 在信号预警页新增规则"));
                }
                for r in self.signal.rules.iter().take(8) {
                    body = body.child(
                        div().flex().flex_row().items_center().justify_between().px(px(9.)).py(px(6.)).rounded(px(6.)).bg(rgb(t.surface2))
                            .child(div().flex().flex_col().gap(px(1.))
                                .child(div().text_size(px(11.5)).text_color(rgb(t.text)).child(format!("{} {}", r.symbol, r.name)))
                                .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(vernier_core::alert::rule_description(r))))
                            .child(tag(t, if r.triggered { "已触发" } else if r.enabled { "监控中" } else { "暂停" }, if r.triggered { t.warn } else if r.enabled { t.good } else { t.faint })),
                    );
                }
                panel = panel.child(div().id("drawer-scroll").flex().flex_col().gap(px(6.)).flex_1().overflow_y_scroll().child(body))
                    .child(btn_icon(t, "drawer-go-signal", Icon::Bell, "前往信号预警", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.drawer = None;
                        this.navigate(Page::Signal, cx);
                    })));
            } else {
                let rows: [(&str, &str); 8] = [
                    ("Ctrl + K", "全局聚焦搜索框（代码 / 名称 / 拼音首字母）"),
                    ("Enter", "提交输入：搜索、AI 提问、问财选股、回测"),
                    ("双击图表", "全屏 / 退出全屏（光标工具下）"),
                    ("滚轮", "在 K 线 / 指数图上缩放可见区间"),
                    ("拖拽图表", "平移历史区间（光标工具下）"),
                    ("Ctrl + V", "粘贴（支持中文股票名称）"),
                    ("Ctrl + A", "全选输入框内容"),
                    ("Esc", "关闭当前弹窗 / 抽屉（按钮）"),
                ];
                let mut list = div().flex().flex_col().gap(px(2.)).w_full();
                for (i, (k, desc)) in rows.iter().enumerate() {
                    list = list.child(
                        div().flex().flex_row().items_center().gap(px(10.)).px(px(8.)).py(px(7.)).rounded(px(6.))
                            .when(i % 2 == 1, |d| d.bg(rgb(t.surface2)))
                            .child(div().w(px(110.)).flex_none().child(kbd(t, k)))
                            .child(div().text_size(px(12.)).text_color(rgb(t.text)).child(*desc)),
                    );
                }
                panel = panel.child(list);
            }
            layer = layer.child(
                div().absolute().top(px(0.)).left(px(0.)).size_full().flex().flex_row().justify_end().bg(shade)
                    .child(div().id("drawer-backdrop").flex_1().h_full().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.drawer = None;
                        cx.notify();
                    })))
                    .child(panel),
            );
        }
        layer
    }

    fn render_statusbar(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let statuses = self.svc.data_status();
        let ok_src = statuses.iter().any(|s| s.ok);
        let latency = statuses.iter().filter(|s| s.ok).map(|s| s.latency_ms).min().unwrap_or(0);
        let src_color = if statuses.is_empty() { t.faint } else if ok_src { t.good } else { t.up };
        let hist = &self.history_status;
        let latest = if hist.latest.is_empty() { "--".to_string() } else { hist.latest.clone() };
        let api_ready = self.service_started;
        let port = self.api_info.as_ref().map(|i| i.port).unwrap_or(self.settings.api_port);
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .w_full()
            .h(px(28.))
            .flex_none()
            .px(px(14.))
            .bg(rgb(t.topbar))
            .border_t_1()
            .border_color(rgb(t.border))
            .text_size(px(10.5))
            .text_color(rgb(t.muted))
            .child(
                div().flex().flex_row().items_center().gap(px(8.)).min_w(px(0.))
                    .child(div().flex().flex_row().items_center().gap(px(4.))
                        .child(div().w(px(6.)).h(px(6.)).rounded(px(99.)).bg(rgb(src_color)))
                        .child(div().whitespace_nowrap().child(if statuses.is_empty() { "数据源待检测".to_string() } else if ok_src { if latency > 0 { format!("数据源正常 · {}ms", latency) } else { "数据源正常".to_string() } } else { "数据源异常".to_string() })))
                    .child(div().w(px(1.)).h(px(10.)).bg(rgb(t.border_soft)))
                    .child(div().flex().flex_row().items_center().gap(px(4.))
                        .child(icon(t, Icon::Database, 11.0, t.muted))
                        .child(div().whitespace_nowrap().child(format!("历史库 {}", latest))))
                    .child(div().w(px(1.)).h(px(10.)).bg(rgb(t.border_soft)))
                    .child(div().flex().flex_row().items_center().gap(px(4.))
                        .child(icon(t, Icon::Activity, 11.0, if api_ready { t.good } else { t.faint }))
                        .child(div().whitespace_nowrap().child(if api_ready { format!("API :{} 运行中", port) } else { "API 未启动".to_string() }))),
            )
            .child(
                div().flex().flex_row().items_center().gap(px(8.))
                    .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("仅供研究学习，不构成投资建议"))
                    .child(div().id("status-settings").flex().items_center().justify_center().w(px(18.)).h(px(18.)).rounded(px(4.)).cursor_pointer().hover(move |s| s.bg(rgb(t.surface2))).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.navigate(Page::Settings, cx))).child(icon(t, Icon::Info, 12.0, t.faint))),
            )
    }
}

impl gpui::Render for VernierApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme();
        cx.set_global(ThemeGlobal(t));
        let page = match self.page {
            Page::Dashboard => self.page_dashboard(cx),
            Page::Stock => self.page_stock(cx),
            Page::News => self.page_news(cx),
            Page::Screen => self.page_screen(cx),
            Page::Ai => self.page_ai(cx),
            Page::Signal => self.page_signal(cx),
            Page::Quant => self.page_quant(cx),
            Page::Agents => self.page_agents(cx),
            Page::Research => self.page_research(cx),
            Page::Review => self.page_review(cx),
            Page::Portfolio => self.page_portfolio(cx),
            Page::Settings => self.page_settings(cx),
        };
        let (bg_top, bg_bottom) = if t.is_dark() { (0x0D121C, 0x0B0E14) } else { (0xF4F7FC, 0xEDF0F5) };
        div()
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .track_focus(&self.root_focus)
            .key_context("VernierRoot")
            .bg(linear_gradient(135., linear_color_stop(rgb(bg_top), 0.), linear_color_stop(rgb(bg_bottom), 1.)))
            .text_color(rgb(t.text))
            .font_family("Manrope")
            .text_size(px(13.))
            .on_action(cx.listener(|this, _: &vernier_app::FocusSearch, window, cx| this.focus_search(window, cx)))
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                if !this.root_focus.is_focused(window) || ev.keystroke.modifiers.modified() {
                    return;
                }
                let page = match ev.keystroke.key.as_str() {
                    "1" => Some(Page::Dashboard),
                    "2" => Some(Page::Stock),
                    "3" => Some(Page::News),
                    "4" => Some(Page::Screen),
                    "5" => Some(Page::Ai),
                    "6" => Some(Page::Agents),
                    "7" => Some(Page::Research),
                    "8" => Some(Page::Quant),
                    "9" => Some(Page::Review),
                    "0" => Some(Page::Signal),
                    "-" => Some(Page::Portfolio),
                    "=" => Some(Page::Settings),
                    _ => None,
                };
                if let Some(page) = page {
                    this.navigate(page, cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.render_sidebar(t, cx))
            .child(
                div().flex().flex_col().flex_1().min_w(px(0.)).h_full().relative().overflow_hidden()
                    .child(self.render_topbar(t, cx))
                    .child(
                        div().flex().flex_col().flex_1().min_h(px(0.)).w_full().relative().overflow_hidden()
                            .child(
                                div()
                                    .id("main-scroll")
                                    .flex_1()
                                    .w_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll_handle)
                                    .overflow_x_hidden()
                                    .p(px(16.))
                                    .child(
                                        div().flex().justify_center().w_full().min_w(px(0.)).child(
                                            div().w_full().max_w(px(1560.)).min_w(px(0.)).child(
                                                div()
                                                    .w_full()
                                                    .min_w(px(0.))
                                                    .with_animation(
                                                        ("page-fade", self.nav_seq),
                                                        Animation::new(Duration::from_millis(120)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                                                        |el, delta| el.opacity(0.25 + 0.75 * delta).mt(px((1.0 - delta) * 4.0)),
                                                    )
                                                    .map_element(|el| el.child(page)),
                                            ),
                                        ),
                                    ),
                            )
                            .child(self.render_statusbar(t, cx))
                            .when_some(self.toast.clone(), |d, msg| {
                                d.child(
                                    div()
                                        .id("toast")
                                        .absolute()
                                        .top(px(12.))
                                        .right(px(16.))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(7.))
                                        .px(px(14.))
                                        .py(px(9.))
                                        .rounded(px(10.))
                                        .bg(rgb(if t.is_dark() { t.surface3 } else { t.text }))
                                        .border_1()
                                        .border_color(rgb(t.accent))
                                        .text_size(px(12.5))
                                        .text_color(rgb(if t.is_dark() { t.text } else { 0xFFFFFF }))
                                        .child(div().w(px(6.)).h(px(6.)).rounded(px(99.)).bg(rgb(t.accent)))
                                        .child(msg),
                                )
                            }),
                    ),
            )
            .child(self.render_overlay(t, cx))
    }
}

impl Drop for VernierApp {
    fn drop(&mut self) {
        self.dsh.shutdown();
        let _ = vernier_core::dsh::shutdown();
    }
}
