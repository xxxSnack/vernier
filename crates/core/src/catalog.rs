//! 统一目录：因子库、分析技能、提示词模板、工具注册表与 11 个源项目的功能映射。
//! 这些元数据同时驱动 UI（量化/设置/关于）与本地 API/MCP 的 tools/list。

use crate::domain::*;

/// 65 个因子（Vibe-Quant 因子体系，名称与因子 id 对齐，供量化/因子实验室复用）。
pub fn factor_catalog() -> Vec<(String, &'static str, &'static str)> {
    let fields: &[(&str, &str, &str)] = &[
        ("close", "量价", "收盘价"),
        ("cap", "规模", "总市值"),
        ("float_cap", "规模", "流通市值"),
        ("pe", "估值", "市盈率"),
        ("pb", "估值", "市净率"),
        ("ps", "估值", "市销率"),
        ("pcf", "估值", "市现率"),
        ("div_yield", "红利", "近12个月现金股息率%"),
        ("roe", "质量", "净资产收益率%"),
        ("gross_margin", "质量", "毛利率%"),
        ("net_margin", "质量", "净利率%"),
        ("sales_yoy", "成长", "营收同比%"),
        ("profit_yoy", "成长", "归母净利同比%"),
        ("q_sales_yoy", "成长", "单季营收同比%"),
        ("q_profit_yoy", "成长", "单季净利同比%"),
        ("ocf_margin", "现金流", "经营现金流/营收%"),
        ("ret5", "动量", "5日收益"),
        ("ret20", "动量", "20日收益"),
        ("ret60", "动量", "60日收益"),
        ("ret120", "动量", "120日收益"),
        ("ret250", "动量", "250日收益"),
        ("vol20", "风险", "20日年化波动"),
        ("vol60", "风险", "60日年化波动"),
        ("turn20", "量价", "20日平均换手率"),
        ("turn_std20", "风险", "20日换手率标准差"),
        ("turn_lag7", "量价", "7日前换手率"),
        ("volume_ratio", "量价", "量比"),
        ("bias5", "反转", "BIAS5"),
        ("bias20", "反转", "BIAS20"),
        ("bias60", "反转", "BIAS60"),
        ("pv_corr60", "量价", "60日量价相关性"),
        ("turn_corr20", "量价", "20日收盘-换手相关性"),
        ("ep", "估值", "EP=1/PE"),
        ("bp", "估值", "BP=1/PB"),
        ("cash_yield", "估值", "现金收益率=1/PCF"),
        ("leverage", "质量", "资产负债率"),
        ("profit_assets", "质量", "归母净利TTM/总资产"),
        ("ocf_assets", "现金流", "经营现金流TTM/总资产"),
        ("amount20", "流动性", "20日平均成交额"),
        ("profit_growth242", "成长", "利润同比增速(最新报告)"),
        ("ocf_growth242", "现金流", "经营现金流同比增速"),
        ("assets", "质量", "总资产"),
        ("liabilities", "质量", "总负债"),
        ("profit_ttm", "质量", "归母净利润TTM"),
        ("ocf_ttm", "现金流", "经营现金流TTM"),
        ("sales_growth242", "成长", "营收同比增速(最新报告)"),
        ("sales_ttm", "质量", "营收TTM"),
        ("float_shares", "规模", "流通股本"),
        ("total_shares", "规模", "总股本"),
        ("peg", "估值", "PEG=PE/利润增速"),
        ("pcf_positive", "估值", "PCF 正值标记"),
        ("div_payout", "红利", "分红率"),
        ("eps_ttm", "质量", "每股收益"),
        ("bvps", "质量", "每股净资产"),
        ("ocf_ps", "现金流", "每股经营现金流TTM"),
        ("high_20", "量价", "20日最高"),
        ("low_20", "量价", "20日最低"),
        ("range_20", "量价", "20日振幅"),
        ("range_40", "量价", "40日振幅"),
        ("volume_5", "量价", "5日均量"),
        ("volume_20", "量价", "20日均量"),
        ("amount_5", "流动性", "5日均额"),
        ("limit_up_days_20", "量价", "20日涨停次数"),
        ("is_main_board", "规模", "主板标记"),
        ("age_days", "规模", "上市天数"),
        ("st_flag", "风险", "ST 标记"),
    ];
    fields.iter().map(|(n, c, d)| ((*n).to_string(), *c, *d)).collect()
}

/// daily_stock_analysis 的 20 个分析技能。
pub fn analysis_skills() -> Vec<(&'static str, &'static str)> {
    vec![
        ("bull_trend", "多头趋势：均线多头排列且量价配合"),
        ("chan_theory", "缠论：分型/笔/中枢结构识别"),
        ("wave_theory", "波浪理论：推动浪与调整浪计数"),
        ("bollinger_squeeze", "布林收口：波动收敛后的方向选择"),
        ("bottom_volume", "底部放量：低位量能异动"),
        ("box_oscillation", "箱体震荡：区间上下沿高抛低吸"),
        ("dragon_head", "龙头战法：板块高标与辨识度"),
        ("emotion_cycle", "情绪周期：冰点/修复/发酵/高潮/退潮"),
        ("event_driven", "事件驱动：公告/政策/催化"),
        ("expectation_repricing", "预期重估：业绩与估值修复"),
        ("growth_quality", "成长质量：营收利润与现金流匹配"),
        ("hot_theme", "热点题材：主线板块与个股映射"),
        ("ma_golden_cross", "均线金叉：MA5/10/20 交叉"),
        ("momentum_quality", "动量质量：趋势与盈利共振"),
        ("one_yang_three_yin", "一阳三阴：洗盘形态观察"),
        ("rsi_mean_reversion", "RSI 均值回归：超买超卖修复"),
        ("shrink_pullback", "缩量回踩：趋势中继买点"),
        ("turtle_donchian", "海龟唐奇安：20 日通道突破"),
        ("vcp_breakout", "VCP 波动收缩突破"),
        ("volume_breakout", "放量突破：量价齐升确认"),
    ]
}

/// go-stock 提示词回测模板（简化展示）。
pub fn prompt_templates() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("short_dragon", "短线龙头", "筛选 3 板以内、封单质量高、题材处于主升的短线强势股，次日竞价观察"),
        ("value_trend", "价值趋势", "高 ROE、低估值、现金流健康且技术面站上 MA20 的中期趋势股"),
        ("oversold_rebound", "超跌反弹", "60 日显著回撤但 RSI 低位回升、出现放量阳线的反弹候选"),
        ("breakout", "放量突破", "突破 20 日平台且量比 > 1.8、换手健康、板块配合的突破标的"),
        ("dividend_lowvol", "红利低波", "高股息、低波动、低负债，适合稳健配置"),
        ("event_catalyst", "事件驱动", "近期有业绩预增/订单/回购/政策催化，且技术面未破位的标的"),
    ]
}

/// 本地 API / MCP 工具注册表（默认 API 直连描述，兼容旧调用方）。所有工具默认只读。
pub fn tool_registry() -> Vec<ToolInfo> {
    tool_registry_for(&crate::llm::LlmConfig::default())
}

/// 按当前 LLM 模式生成带模式感知标签的工具注册表（供 REST /api/v1/tools 与 MCP tools/list 使用）。
pub fn tool_registry_for(llm: &crate::llm::LlmConfig) -> Vec<ToolInfo> {
    let brand = llm.short_label();
    let t = |name: &str, domain: &str, description: &str, params: &[&str]| ToolInfo {
        name: name.into(),
        domain: domain.into(),
        description: description.into(),
        tier: "read".into(),
        params: params.iter().map(|p| p.to_string()).collect(),
    };
    vec![
        t("health", "system", "服务健康检查与版本", &[]),
        t("data_status", "system", "数据源健康状态与最近错误", &[]),
        t("quote", "quote", "批量/单只真实实时行情（含五档/估值/量比）", &["codes"]),
        t("kline", "quote", "前复权 K 线（daily/weekly/monthly/5m/15m/30m/60m，真实历史）", &["code", "period", "limit"]),
        t("intraday", "quote", "当日分时走势（真实逐分钟）", &["code"]),
        t("ticks", "microstructure", "当日逐笔成交（含集合竞价区间逐笔，东财 details）", &["code", "limit"]),
        t("auction", "microstructure", "当日 09:15-09:25 集合竞价快照（真实逐笔）", &["code"]),
        t("northbound", "market", "北向资金（沪股通/深股通实时净流入与历史明细）", &[]),
        t("margin", "market", "全市场两融汇总与个股融资融券明细", &["code"]),
        t("indices", "market", "主要宽基指数行情", &[]),
        t("market_snapshot", "market", "全市场A股真实快照与涨跌家数/成交额", &["limit"]),
        t("limit_up", "review", "真实涨停池与连板高度", &[]),
        t("limit_pools", "review", "涨停/炸板/跌停/昨日涨停四池", &[]),
        t("themes", "review", "真实行业/概念板块热度与阶段", &[]),
        t("boards", "review", "行业与概念板块详情（资金流/龙头）", &["kind"]),
        t("money_flow", "quote", "个股真实资金流（主力/超大/大/中/小单）", &["code"]),
        t("lhb", "review", "龙虎榜明细", &["date"]),
        t("news", "news", "个股新闻+公告", &["code"]),
        t("fast_news", "news", "7x24 快讯（东财/财联社）", &[]),
        t("announcements", "news", "公司公告", &["code"]),
        t("reports", "news", "券商研报（个股/行业/宏观）", &["code", "kind"]),
        t("f10", "fundamental", "F10：公司概况/财务/股东/分红/核心题材/解禁", &["code"]),
        t("pit_financials", "fundamental", "PIT 时点历史财务报告（按公告日可用，SQLite 持久化）", &["code", "limit", "force"]),
        t("search", "quote", "股票搜索（代码/名称）", &["q"]),
        t("indicators", "signal", "技术指标快照（MA/MACD/RSI/KDJ/BOLL/ATR 等）", &["code"]),
        t("signal", "signal", "19 路买卖点信号（可指定敏感度）", &["code", "sensitivity"]),
        t("dashboard", "signal", "决策仪表盘（情绪分/买卖计划/风险）", &["code"]),
        t("screen", "select", "真实全市场选股（12 个策略 + 9 因子 + 风险叠加）", &["strategy"]),
        t("screen_ai", "select", &format!("多因子选股 + {brand} AI 精选重排"), &["strategy"]),
        t("nl_screen", "select", &format!("问财式自然语言选股（{brand} 解析条件）"), &["query", "ai_rerank"]),
        t("strategies", "quant", "41 条内置策略目录", &[]),
        t("factors", "quant", "65 个因子目录", &[]),
        t("factor_lab", "quant", "单只股票 65 因子实算与全市场分位", &["code"]),
        t("factor_eval", "quant", "真实历史价量与 PIT 财务因子截面检验（RankIC/ICIR/多空/覆盖率）", &["dataset", "horizon", "liquid_count"]),
        t("factor_research", "quant", "因子研发闭环：训练期筛选 + 验证期确认 + 实验落盘", &["dataset", "horizon", "liquid_count"]),
        t("backtest", "quant", "真实历史数据回测（41 策略/费用/T+1/严格交易日历校验）", &["strategy", "dataset", "liquid_count", "initial_cash"]),
        t("walk_forward", "quant", "扩展窗口 Walk-forward / 分段样本外检验", &["strategy", "windows", "dataset", "liquid_count", "initial_cash"]),
        t("rl", "quant", "真实历史数据 RL 实验（REINFORCE）", &["episodes", "dataset"]),
        t("review", "review", "真实涨停池/情绪/天梯/板块/龙虎榜复盘", &[]),
        t("agents", "research", "7 分析师 + 多模型辩论 + 三方风控 + 工具轨迹/历史记忆", &["code", "use_llm"]),
        t("research", "research", &format!("六阶段深度研究（真实证据台账 + {brand}）"), &["code", "use_llm"]),
        t("portfolio", "portfolio", "组合持仓与真实风险体检", &[]),
        t("portfolio_optimize", "portfolio", "约束最小方差组合优化（真实历史协方差/单票上限/换手惩罚）", &["mode", "max_weight", "turnover_penalty"]),
        t("journal", "review", "交易日志统计与明日验证列表", &[]),
        t("performance", "research", "多智能体历史决策绩效", &[]),
        t("alerts", "monitor", "预警规则与触发记录", &[]),
        t("schedules", "system", "本地定时任务及最近运行状态", &[]),
        t("kb_search", "research", "本地知识库检索（研究报告/公告片段，中文二元分词+IDF）", &["query", "limit"]),
        t("kb_answer", "research", "基于本地知识库的带引用问答（LLM 可选，失败回退抽取式）", &["query", "use_llm"]),
        t("kb_sync", "research", "同步个股公告与新闻到本地知识库（真实文本）", &["code"]),
        t("ai_chat", "ai", &format!("{brand} 投研问答（接地真实行情/F10/新闻）"), &["message"]),
        t("ai_nl_screen", "ai", &format!("{brand} 问财选股"), &["query", "ai_rerank"]),
        t("ai_stock_comment", "ai", "个股 AI 点评", &["code"]),
        t("ai_review_comment", "ai", "短线复盘 AI 点评", &[]),
        t("ai_portfolio_comment", "ai", "持仓 AI 诊断", &[]),
        t("ai_test", "ai", &format!("{brand} 连接测试（会发起一次真实请求）"), &[]),
    ]
}

/// 11 个源项目的功能映射（用于关于页与交付文档）。
pub fn project_features() -> Vec<ProjectFeature> {
    vec![
        ProjectFeature {
            project: "TradingAgents-CN".into(),
            origin: "hsliuping/TradingAgents-CN".into(),
            modules: vec!["多智能体辩论".into(), "风控模型".into(), "模拟组合".into(), "工作流".into(), "筛选".into()],
            integrated: "多智能体工作流（DeepSeek 并行 7 分析师 + 规则回退 → 多空辩论 → 研究经理 → 交易员 → 三方风控 → 组合经理）+ 组合模块".into(),
        },
        ProjectFeature {
            project: "TradingAgents-astock".into(),
            origin: "simonlin1212/TradingAgents-astock".into(),
            modules: vec!["政策分析师".into(), "游资追踪".into(), "解禁观察".into(), "质量门禁".into(), "决策绩效".into()],
            integrated: "A 股专属角色（政策/游资/解禁）、A–F 质量门禁、决策记录与 5 日真实收益/沪深300超额结算".into(),
        },
        ProjectFeature {
            project: "daily_stock_analysis".into(),
            origin: "ZhuLinsen/daily_stock_analysis".into(),
            modules: vec!["12 策略选股".into(), "9 因子评分".into(), "风险叠加".into(), "决策仪表盘".into(), "20 分析技能".into()],
            integrated: "真实全市场选股引擎（快照→K线→F10→9因子）+ 决策仪表盘 + 观察条件/失效条件 + 20 分析技能".into(),
        },
        ProjectFeature {
            project: "Vibe-Quant".into(),
            origin: "simonlin1212/Vibe-Quant".into(),
            modules: vec!["41 策略".into(), "65 因子".into(), "回测引擎".into(), "合成数据".into(), "T+1/费用".into()],
            integrated: "量化回测引擎（41 策略真实规则 + 65 因子实验室真实计算 + 真实历史行情/F10），T+1/涨跌停/费用/滑点/指标全量".into(),
        },
        ProjectFeature {
            project: "FinRL".into(),
            origin: "AI4Finance-Foundation/FinRL".into(),
            modules: vec!["StockTradingEnv".into(), "A2C/PPO".into(), "回测报告".into()],
            integrated: "RL 实验室：多股票真实历史环境 + REINFORCE 策略梯度（纯 Rust）".into(),
        },
        ProjectFeature {
            project: "go-stock".into(),
            origin: "ArvinLovegood/go-stock".into(),
            modules: vec!["19 路信号".into(), "本地 REST/MCP".into(), "指标".into(), "筹码".into()],
            integrated: "19 路买卖点信号监控 + 统一指标/筹码计算 + 本地 REST/MCP 服务".into(),
        },
        ProjectFeature {
            project: "easy-stock".into(),
            origin: "jundizhou/easy-stock".into(),
            modules: vec!["情绪公式".into(), "连板天梯".into(), "题材雷达".into(), "持仓体检".into()],
            integrated: "短线复盘（情绪分公式/连板天梯/题材阶段）+ 组合风险体检".into(),
        },
        ProjectFeature {
            project: "vibe-astock".into(),
            origin: "simonlin1212/vibe-astock".into(),
            modules: vec!["盯盘".into(), "市场情绪".into(), "题材轮动".into(), "明日验证".into(), "交易日志".into()],
            integrated: "复盘页情绪周期/题材轮动/明日验证 + 交易日志与自动情绪标签".into(),
        },
        ProjectFeature {
            project: "Vibe-Research".into(),
            origin: "simonlin1212/Vibe-Research".into(),
            modules: vec!["六阶段深度研究".into(), "证据台账".into(), "估值计算".into(), "组合分析".into(), "大跌回放".into()],
            integrated: "深度研究六阶段 + 证据台账/计算校验 + 组合 VaR/ES/风险贡献 + 压力情景".into(),
        },
        ProjectFeature {
            project: "a-stock-data".into(),
            origin: "simonlin1212/a-stock-data".into(),
            modules: vec!["数据源降级".into(), "腾讯行情".into(), "本地 CYQ".into(), "统一接口".into()],
            integrated: "腾讯/东财真实数据源多源能力链（无演示数据）+ 本地 CYQ + 统一 MarketDataProvider 接口".into(),
        },
        ProjectFeature {
            project: "RD-Agent".into(),
            origin: "microsoft/RD-Agent".into(),
            modules: vec!["因子研发闭环".into(), "自动回测迭代".into()],
            integrated: "量化实验室：策略/因子目录 + 可复算回测迭代（可选 LLM 提假设，回测做真实验证）".into(),
        },
    ]
}
