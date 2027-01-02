# Vernier·微尔 设计说明

## 1. 产品定位

Vernier·微尔是面向中国 A 股市场的原生桌面投研终端（Rust + GPUI），整合行情、专业 K 线、选股、信号预警、量化研究、智能体、深度研究、复盘、持仓风险与 AI 分析。

「AI 助手」左栏与「多智能体」可独立切换到本地 DSH 运行时。开关默认关闭，与常规模型补全通道分开配置。会话、投研模板、只读 MCP 授权及回退方式见 [DSH 本地投研卸载设计](DSH-AGENT-OFFLOAD.zh-CN.md)。

设计原则：

- **数据真实**：行情与财务来自公开接口与本地 SQLite 历史库；测试夹具仅编译进 `#[cfg(test)]`。
- **SOLID / KISS**：按能力拆数据源，领域引擎不依赖 UI；页面只做展示与交互，工作流通过 `workflows` 统一编排；无 Python、Node 或外部数据库服务依赖，行情历史持久化使用内置 SQLite（`rusqlite` bundled）。
- **界面克制**：靠布局与数据层级传达信息，不堆叠解释性文案与来源项目说明。
- **盘中实时、盘后复用**：交易时段短 TTL 拉新，非交易时段长 TTL；全市场历史日 K 持久化到 SQLite 并供图表、选股、因子、回测与 RL 共用。

## 2. 架构

```
GPUI 界面（12 页 / 统一 Theme / 图表组件）
        │  只调用 Vernier 应用状态与后台任务
workflows.rs  ← UI / 本地 REST / MCP 共用编排
        │
screener · backtest · factor_lab · rl · agents · research · ai · review · portfolio · signal · decision · alert
        │  纯函数 / 本地持久化
MarketService（providers/service.rs）
        │  内存 TTL + SQLite 历史库 + 上下文构建
        │
MarketDb（db.rs）rusqlite / SQLite WAL / 事务 + 预编译语句
        ├─ bars / bar_series：日周月 K 线（OHLCV、成交额、换手率、涨跌幅、振幅、量比）
        ├─ cache_entries：F10 / 全市场快照等持久缓存
        └─ sync_meta：历史同步状态与保留天数
DataHub（providers/mod.rs）8 条能力链
  quote / kline / intraday / market / boards / flow / news / fundamentals
        ├─ TencentProvider：实时行情与五档、K线/分时备选、资金流、全市场榜单备选
        └─ EastmoneyProvider：K线、分时、全市场快照、涨停四池、板块、龙虎榜、F10、新闻/公告/研报
```

- **OCP/LSP**：新增数据源实现 `MarketDataProvider`，未支持能力返回默认错误，加入对应能力链即可；主备源可互换。
- **SRP**：页面、状态、图表、数据源、缓存、引擎、工作流分层清晰。
- **失败策略**：能力链 8 秒熔断，传输层最多 3 次退避重试；失败返回明确错误，界面可重试；历史行情与 F10/快照优先读取 SQLite 缓存。

## 3. 数据源

| 能力 | 主源 | 备选 |
|---|---|---|
| 实时行情/五档 | 腾讯 `qt.gtimg.cn`（现价、买卖五档、均价、量比、涨跌停） | 东财 `push2 ulist.np` → 新浪 `hq.sinajs.cn`（GBK 文本、五档） |
| 日/周/月/5/15/30/60 分钟 K 线 | 东财 `push2his kline`（前复权，640 根；分钟周期 `klt=5/15/30/60`） | 腾讯 `newfqkline`（日/周/月） |
| 分时 | 东财 `trends2` | 腾讯 `minute/query` |
| 全市场快照 | 东财选股列表 `dataapi/xuangu/list`（500 条/页，约 5513 只） | 东财 clist 分页 / 腾讯榜单 |
| 涨停四池 | 东财 `push2ex`（涨停/炸板/跌停/昨日涨停） + 同花顺涨停原因/连板 | — |
| 板块/题材 | 东财 clist（行业/概念/资金/龙头） | 腾讯申万行业/概念 |
| 个股资金流 | 腾讯 `hsfundtab`（含当日实时分单） | 东财 `fflow/daykline` |
| 龙虎榜 | 东财 `RPT_DAILYBILLBOARD_DETAILSNEW` | — |
| 快讯/新闻/公告/研报 | 东财 `getFastNewsList`、`search-api-web`、`np-anotice`、`reportapi` | 财联社电报（快讯） |
| F10 | 东财 `ORG_BASICINFO`、财务主指标、单季、杜邦、现金流、分红、十大流通股东、题材、解禁 | — |

财务口径：TTM 由季度单季滚动求和；股息率按近 365 天除权分红；一致预期取研报 EPS 预测均值；控制人持股缺失时以第一大流通股东比例补齐。

## 4. 分层存储与 SQLite 历史行情数据库

1. **内存 TTL**：行情盘中 2 秒 / 盘后 30 秒；分时 10 秒 / 300 秒；K 线 45 秒 / 6 小时；全市场快照 120 秒；板块 60 秒；新闻 90 秒；F10 6 小时；研报 30 分钟；龙虎榜 5 分钟。
2. **持久化架构**：`data/vernier.db`（SQLite，WAL、`synchronous=NORMAL`、10 秒 busy timeout）。所有 K 线写入走事务与预编译 UPSERT，按 `(symbol, period, trade_date)` 幂等覆盖；读走主键或 `(period, trade_date)` 索引，无 JSON 文件缓存。
3. **`bars` 字段**：`open/high/low/close`、`volume`、`amount`、`turnover`、`change_pct`、`amplitude`、`volume_ratio`、`source`、`updated_at`。日量比 = 当日成交量 / 前 5 日均量；振幅 = (最高-最低)/昨收 × 100；腾讯 K 线解析补上换手率与成交额。
4. **全市场历史同步**：`sync_history(days, force)` 默认保留 365 个自然日（可在设置中改 30–3650 天），12 线程拉取全市场约 5500 只股票的日线，按截止日过滤后逐只 upsert，完成后按保留窗口清理日线旧数据并记录同步元信息；周/月线数据量小，保留全部可得历史；同日同天数自动跳过。
5. **单只 K 线读取**：先内存 TTL，再检查 `bar_series` 更新时间与根数，TTL 内直接读库；过期或缺失时从主备源拉 640 根，与库内旧历史按日期合并后 upsert；网络失败时读取 SQLite 历史。图表、指标、信号、因子、回测、RL 共用此路径。
6. **数据库回测/离线**：数据集 `MarketService::dataset` 通过 `kline` 读取 SQLite 历史日 K，F10 持久缓存也存入 `cache_entries`；F10/全市场快照优先使用数据库中的最近快照。
7. **旧数据迁移**：首次启动/同步时读取旧版 `cache/all_a_month_*.json` 导入 `bars`，成功后删除旧 JSON 缓存；发布包预置 `data/vernier.db`。
8. **盘中刷新**：行情与个股页按 `refresh_secs` 自动刷新；个股页只做行情/日K/分时/指标/信号轻量刷新，不打断当前标签和 AI 结果。

## 5. K 线图表

`crates/app/src/chart.rs` 使用 GPUI Canvas 绘制：

- 三窗格：主图（蜡烛 + MA5/10/20/60）、成交量、可选副图（MACD / KDJ / RSI / VOL）。
- 坐标轴：右侧 5 档价格刻度、底部 5 档日期刻度、收盘价标签；主图/副图最小最大值标注。
- 交互：周期（日/周/月/5/15/30/60 分钟）、区间（30/60/120/250/500 根）、副图切换、MA5/10/20/60 图例开关、图表展开/收起；鼠标移动显示垂直/水平十字线、价格轴/日期光标标签，图内 OHLC 浮窗 + 顶部数据条同步显示开高低收、涨跌幅、成交量/额与 MA 值。分钟周期日期标签压缩为 `MM-DD HH:MM`。
- 鼠标位置通过绘制期写入的 `KlineGeom`（原点和绘图区宽、可视图数量）映射到 K 线索引，不依赖额外布局测量。

## 6. 策略与研究引擎

- **选股**：全市场快照硬过滤 → 真实 K 线技术过滤（80 候选并行）→ F10 基本面（30 候选）→ 9 因子全市场百分位 → 风险惩罚与行业集中度惩罚。AI 精选对前 15 名打分，`final = screen×0.6 + llm×0.4 − 风险惩罚`。
- **回测**：数据集优先读取 SQLite 历史日 K（每只最多 640 根，按保留天数同步，可按需扩展）与数据库中缓存的 F10；T+1、整手、佣金/印花税/滑点、涨跌停限制；标的池按流通市值分四档轮动取流动性最好标的；输出净值、基准、回撤、交易明细、未成交记录、月度收益。策略排名所需因子缺失时 fail-closed 剔除标的，禁止 0 填充参与横截面排名。
- **因子实验室**：65 因子由真实 K 线与 F10 实算，缺失字段标注“缺失”。
- **因子截面检验**：只使用截至评估日的历史价量因子（不使用最新 F10 快照，避免前视偏差），按非重叠未来 N 日窗口计算 15 个因子的 RankIC、年化 ICIR、正 IC 胜率、前 1/3 减后 1/3 多空收益与覆盖率；结果输出到量化页、REST 与 MCP。
- **RL**：真实历史数据、5 维量价特征、softmax 权重动作、REINFORCE + 移动基线。
- **多智能体**：7 分析师并行（DeepSeek 或规则回退）→ 质量门禁 → 多空辩论 → 风控 → 经理/交易员 → 组合经理；记录决策并按真实 5 日收益/沪深300超额结算。
- **深度研究**：六阶段；证据台账带来源/期间/可信层级/FNV 校验和；计算记录带公式/输入/状态并校验；冲突缺口显式披露；报告 JSON/Markdown 归档。
- **复盘**：真实四池与情绪分；连板天梯、板块轮动、龙虎榜、快讯、交易日志与明日验证。
- **持仓**：移动平均成本回放；真实行情/F10 行业；TWR/XIRR、波动、回撤、VaR/ES（历史模拟）、风险贡献、相关性、参数化压力测试。

## 7. AI 模型接入

- OpenAI 兼容 `/chat/completions`，默认预设 DeepSeek `deepseek-flash`；预设覆盖 OpenAI、通义千问、OpenRouter、硅基流动与本地 Ollama（本地端点无需 Key）。配置存本机 `data/settings.json` 或 DeepSeek 的 `DEEPSEEK_API_KEY` 环境变量；不写入源码与发布包。
- 单模型对 429/5xx/传输错误指数退避重试（默认 2 次，单次 45 秒超时）；主模型失败后如配置了备用模型则继续尝试；响应兼容 `content` 为空但 `reasoning_content` 有值的场景。
- 适用：多智能体角色、辩论与裁决；深度研究阶段摘要/综合判断；AI 问答；问财解析与选股重排；复盘/持仓/个股点评；连接测试。
- 失败不影响规则路径：自动回退到规则结论。

## 8. 存储与接口

- `data/`：`settings.json`、`ledger.json`、`journal.json`、`decisions.json`、`alerts.json`、`alert_events.json`、`chat.json`、`research/`、`reports/`、`vernier.db`、`local-api.json`；旧版 `cache/*.json` 自动迁移后清理。
- SQLite 主表：`bars`、`bar_series`、`cache_entries`、`sync_meta`；依赖 `rusqlite = 0.32 (bundled)`，无需外部 SQLite 安装。
- 本地 REST/MCP 只监听 `127.0.0.1`，Bearer / X-API-Key 鉴权，56 工具；与 UI 共用 `workflows`。
- 告警规则带 `cooldown_secs`（默认 300 秒）与 `last_triggered_ts`，冷却后可重新触发；触发事件可异步 POST 到用户配置的飞书 / 企业微信 / 钉钉 / 自定义 Webhook。
- **微观与时点数据**：东财逐笔 `details`（含 09:15–09:25 集合竞价原始 f55=4 记录）、北向 `kamt` + 历史明细、两融 `RPTA_RZRQ_LSHJ` / `RPTA_WEB_RZRQ_GGMX`；`financial_reports` 表按公告日存 PIT 财务，`pit_financial_asof` 时点查询；因子/回测通过 `fundamentals_asof` 使用当日可见报告。
- **严格验证**：沪深300真实交易日生成日历，`calendar::validate` 统计重复/乱序/非交易日 K 线；`walk_forward` 按扩展窗口重跑并统计 OOS 折收益/回撤/交易；`factor_eval::research` 做训练/验证切分，训练标签不跨切分日。
- **组合与知识**：`optimizer` 使用真实日收益协方差（20% 对角收缩）求解 capped-simplex 约束最小方差权重（单票上限、换手惩罚）；`kb` 用 SQLite 存切块并做中文二元分词 + IDF 检索/带引用回答；`schedule` 持久化本地定时任务，应用运行期间每 5 秒检查到期。
- 单元测试：67 项，覆盖指标、19 路信号、策略、回测与 Walk-forward、RL、因子与截面/研发检验、PIT 财务、智能体记忆/轨迹、研究、组合优化、本地 RAG、定时任务、存储、三源解析、LLM 预设、通知载荷、SQLite 读写/缓存/清理等。

## 9. 界面设计系统

- 色彩令牌集中在 `crates/app/src/theme.rs`：深色底 `#0B0E14`、面板 `#121722`、边框 `#1E2635`、主色 `#3E7BFA`、涨 `#E5484D`、跌 `#30A46C`、警告 `#F5A524`；浅色为其高对比对应色。切换主题只改 `Theme`，所有页面即时跟随。
- 字体与层级：正文 `Microsoft YaHei UI` 12/13/14/16/20 五档；价格、涨跌幅、指标值统一 `Consolas` 等宽右对齐，便于纵向比较。
- 图标：`crates/app/src/icons.rs` 通过 GPUI Component `Icon` 与内置 `gpui-kit-assets` Lucide SVG 目录渲染（24 网格、1.5px 描边），随主题着色，任意 DPI 清晰。
- 外壳：48px 顶栏（品牌/版本、市场状态+时钟、搜索+Ctrl K、铃铛/刷新/AI/主题/设置）；208px 可折叠侧栏（56px 纯图标），按 行情/研究/量化/资产 分组，底部固定设置与本地服务状态；28px 状态栏（数据源/延迟、历史库最新日、API 状态、免责声明入口）。
- 通用组件在 `crates/app/src/widgets.rs`：卡片/指标/表格/徽标/下划线页签/开关/键盘键帽/骨架屏；Canvas 图表包括迷你走势、半圆情绪仪表盘（分档色带+指针）、环形评分、因子雷达、资金流柱状图、回撤面积图、资产环形占比。
- 页面要点：行情总览支持自选列排序与迷你走势、异步加载指数/自选 Sparkline（不阻塞首屏）；个股页 6 格报价条、下划线页签、指标按多/空/中性标记；选股卡片含雷达图、评分环、加自选、CSV 导出；量化工坊回撤面积图、策略库分类筛选网格、因子分位条；持仓支持资产配置环与 CSV 导出；设置页为左侧 10 分类导航 + 右侧表单；多智能体/深度研究运行时显示节点/步骤脉冲动画。
- 动效：页面切换 120ms 淡入 + 4px 上移；弹窗/Toast 4000ms；运行中节点只使用轻量透明度脉冲，避免持续重绘整个页面。
