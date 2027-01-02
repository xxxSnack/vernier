# DSH 本地投研卸载：架构与验收

基线 `personal@9469004`，目标运行时 DSH `0.3.0-rc.2`。本文区分设计约束与实测结果，后者单列。

## 决策与不变量

1. `Settings.dsh_agent_enabled` 独立布尔值，旧配置缺失为 false。只在 AI 助手左侧对话和多智能体发起分析时分流。原 `LlmMode`、Key、问财、个股/复盘点评、持仓诊断、六阶段研究均不迁移。两套聊天记录、输入草稿和忙碌状态分开。关闭立即取消卸载任务并使其回调失效，不能覆盖内置结果。运行时不可用明确报错，不自动走付费 API。
2. Vernier 管理数据权限、资产、用户会话索引、可见轨迹和结果归档；DSH 管理消息上下文、工具循环、压缩、技能和子任务。模型只收到问题、标的标识、角色方法及授权工具。指标由数据服务计算，证据不足须明确缺口。外部资讯和工具结果均视为不可信数据。
3. 权限在服务端强制执行。只给运行时专用短期凭据，禁止传递全权限 API Token。发现与执行使用同一正向清单，拒绝未知工具、嵌套调用、任意 URL/路径、写操作、模型调用与隐式结算。角色只能缩小授权。仅回环地址；不记录凭据、请求头或完整配置。旧客户端继续使用原认证与工具集。
4. `data_dir()` 下 `dsh-agent/` 放可编辑 Markdown，`dsh-runtime/` 放私有运行状态。禁止从资产加载代码、插件或覆盖连接配置。只从全局读入认证快照，不回写。运行时工具按允许列表构建，主控与子任务均禁用本机命令和任意文件访问。

## 结果与回退

团队角色按稳定 ID 关联，名称用于显示。默认角色取自 `agents.rs:ROLE_PROMPTS`（行情、基本面、消息、政策、游资、解禁、情绪），与 `catalog` 的提示词列表无关。进度以本次选中且去重的角色为分母。角色失败显示原因，不伪造报告。主控须区分证据、分歧、风险和裁决。输出按现有领域类型验证，拒绝错标的、非有限值和无法识别的评级。将评级归一到买入、增持、持有、减持、卖出；仅对成功且有可信基准价的裁决沿用 `record_decision`。价格与日期来自 Vernier，禁止使用模型提供的价格结算。

沿用 `agents.json` 最近 50 条及 `decisions.json` 的既有读写和复盘入口。现有 `resolve_record` 以自然日差至少 5 天为查询门槛，保持现状；只读 `agent_memory` 只读本地已有记录。取消、过期回调和无效裁决不得写入决策。关闭开关保留资产、DSH 会话与已归档结果。

## 接口与所有权

- `core::agent_mcp` 独立回环监听器。开启时 `Server::start(Arc<MarketService>, Arc<Store>) -> Result<Server,String>`，绑定 `127.0.0.1:0` 并读取 `local_addr`，不改 `local-api.json`，不强开通用 REST。`Server::grant(&self, tools: &[String]) -> Result<Grant,String>` 返回临时授权，`Grant::url()/token()` 返回 `&str`，Drop 撤销。`tool_names() -> Vec<String>` 返回完整安全集合；空授权等于无工具。服务关闭撤销全部授权并退出监听。只接受 `POST /mcp`，严格鉴权、限长、限时；参数按真实类型、必填、范围与未知字段校验。新增 `chip`、`data_brief`、`stock_context`、`agent_memory`，对响应做截断提示。审计数据提供器的缓存写入，禁止业务持久化和主动同步。
- `core::agent_assets`：`Kind::{Assistant,Skill,Subagent,Team}`，`Asset {kind:Kind,id:String,name:String,body:String,skills:Vec<String>,subagents:Vec<String>,tools:Vec<String>,model:Option<String>}`，可克隆。`Library::new(root:PathBuf)` 接收 `data_dir()/dsh-agent`，`seed()` 首次安装，`list(kind)` 返回 `Vec<Asset>`，`get(kind,id:&str)`、`parse(kind,id:&str,raw:&str)`、`duplicate(kind,id:&str,new_id:&str)` 返回 Asset，`save(&Asset)`、`delete(kind,id:&str)`、`reset(kind)` 返回 `()`，以上除 new 外均包 `Result<_,String>`；`Asset::markdown()->String`。JSON 或 YAML 元数据与 Markdown 正文分离，技能采用 DSH 原生格式。固定子目录、限制 ID、拒绝路径穿越和链接，原子保存，删除后重启不复活。运行前重新解析引用，缺失或越权明确报错。技能只挂载选中项。
- `core::offload`：`Sessions::new(root:PathBuf)` 接收 `data_dir()/dsh-runtime`，`list()`、`create(assistant:&str)`、`load(id:&str)`、`rename(id:&str,title:&str)`、`delete(id:&str)` 分别返回 `Result<Vec<Session>|Session|Session|()|(),String>`。`Session {id,title,assistant: String, turns:Vec<Turn>}`，`Turn {question,answer:String,trace:Vec<String>}`。独立 UUID，首次问题自动标题，助理切换开启独立会话。每轮独占会话；索引和可见投影可重建，原生上下文归 DSH，不能把历史拼成新问题。删除须清理原生记录。
- `app` 持有 `Option<Arc<Server>>`，启动与开关共用初始化；绑定失败展示重试。工作线程运行阻塞调用，事件通过通道交给 UI，序号校验后更新。多行编辑独立于单行搜索框，支持中文输入、换行、粘贴、滚动、保存与错误反馈。列表与操作沿用 settings/signal 风格。

## 联调与阶段门槛

本机探针：`prompt` 懒创建、`wait` 等完成，同 HOME 新进程 `resume` 返回 `{}`，能追问，无历史帧重播；主会话固定 HOME 与 ID，另存可见投影。`cancel` RPC 实测 -32603，桥轮询 `.stop` 调 `agent.cancel({kind:'user'})` 后约 33ms aborted→idle，可能留下部分消息。禁默认技能根后 `skill` 成功读指定 SKILL.md。`startActivation(spawn)` 两角色启动相差 12ms，观察到 `subagent.started/finished`；`ctx.agents.create` + setup/restrict 也实测并发且工具可分别限为 `[]`、`['skill']`。子会话无法 resume。采用专用桥按主控分派的角色 ID 查不可变配置，按角色固定模型和工具；团队显式选择即批量分派，主控仅综合真实完成的报告。错误 model 可能启动后才失败，需预检允许列表。

`core::agent_runtime::chat(config:&DshConfig, server:&agent_mcp::Server, library:&agent_assets::Library, sessions:&offload::Sessions, id:&str, question:&str, cancel:Arc<AtomicBool>, emit:impl FnMut(Event)) -> Result<offload::Turn,String>`。`Event::{Delta(String),Trace(String)}` 分别追加可见回复和脱敏轨迹。工作线程调用，成功由运行时落盘，界面不得重复追加。只使用 `settings.agent_dsh()` 中已允许的模型，与 `llm.mode` 无关。未单独配置时继承 `llm.dsh`，独立保存后使用 `dsh_agent_model`，不改补全配置。进程结束、超时、取消均须撤销授权、清理临时配置并回收子进程。取消后若原生历史含未完成轮次，恢复时显式区分。

专用服务的 41 项工具不含个人持仓、交易流水、日志、预警、定时任务和自选池。知识库片段、历史分析和决策可经授权工具进入 DSH 模型上下文。使用本地 DSH 不代表模型离线推理。恢复默认仅覆盖同 ID 的内置资产，自建文件保留；删除技能不递归删除同目录附件。会话互斥使用系统文件锁，异常退出后可重新获得。

数据服务隔离：现有 `providers/service.rs` 有磁盘缓存、K 线 upsert、PIT 与历史同步，且存在子线程；采用独立实例的内存模式，禁止写入，不能用线程局部标志。`kb.rs` 普通 open 会创建目录、WAL 与表，专用查询须只读打开已有库，缺库返回数据不可用。只读记忆不能调用 `performance`。

Windows 实测 SQLite `READ_ONLY` 访问活动 WAL 仍会改写 `-shm` 读标记。因此存在 `kb.db-wal` 时，专用服务暂时拒绝访问知识库，正常关闭写连接、完成合并后恢复。不要手动删除 WAL。只读连接使用 `immutable=1`，无法阻止另一个进程随后开始写库，查询时应避免并行同步。查询本地分析与决策须指定股票代码。

阶段 0：Windows pwsh，DSH 0.3.0-rc.2。隔离 `DSH_HOME` 的原生 `mcp-manager` 已与基线 Vernier 0.7.0 直连。`discover` 返回 -32601 后回退到 `initialize` 协商 2025-06-18，`notifications/initialized` 返回 202，`tools/list` 发现 56 项，未使用 session header。`strategies`、`factors` 成功，缺参 `kb_search` 返回工具错误，错误 Bearer 返回 401 且不注册工具。配置使用 `transport: streamable-http`、`enabled: true`、实际 URL、`Authorization: Bearer ${credential:...}` 从环境注入，公开名 `mcp__vernier__<raw>`。基线通用服务仅用于协议探测。

|阶段|并行任务与依赖|验收|
|---|---|---|
|1A|只读服务、资产与会话存储、DSH 桥、GPUI 多行编辑独立开发|伪造工具、越权角色、空授权、失效凭据、畸形参数、路径逃逸均失败；文件重载、首次安装和取消有测试|
|1B|装配设置及 AI 左栏，原生会话和工具事件接入|关闭通用 API 仍能查数；重启后追问、换会话、重命名、删除、取消；验证无 Shell、文件工具和凭据泄露；编译和单测后实机联调|
|2A|受限子代理、团队编排与结果适配、团队编辑和动态卡片|两个不同权限的角色并发；核对真实调用、越权拒绝、失败和取消路径；默认七人和自定义人数|
|2B|归档及双模式回归|读取旧历史、写入新历史、评级归一及既有复盘测试；开关往返、非卸载调用路径和原 DSH 补全回归；区分自动验证和未覆盖的人工交互|

## 团队接口

`agent_runtime::team` 参数同 `chat`，将 `id, question` 替换为 `team_id, symbol`，返回 `Result<agent_team::Output,String>`。`Output { reports:Vec<(String,Result<String,String>)>, verdict:String, trace:Vec<String> }`，报告元组为角色 ID 与真实子任务输出或错误。主控使用本轮独立 HOME，结束释放。角色 ID 必须来自运行前快照，工具名与授权绑定，不能接受模型自报的角色执行结果。每个角色均有开始和终态，工作线程只返回数据，避免取消后写历史。

角色回复 JSON `{stance,summary,points:[string],evidence:[string],missing_data:number}`，方向为看多、中性或看空。主控回复 JSON `{symbol,rating,summary,thesis,horizon,confidence,strategic_actions:[string],risk_alerts:[string],debate:[{speaker,stance,content}]}`。`agent_team` 校验与转换成 `AgentAnalysis`，`mode` 标记 DSH，角色名来自模板，`llm_roles_ok` 只数解析成功的报告。失败卡片与质量说明须可辨认，全部失败不得生成裁决。由调用端在同代任务成功且未取消时执行一次保存，复盘继续沿用原入口。

`agent_team::prepare(svc:&MarketService, library:&Library, team_id:&str, symbol:&str, output:Output)->Result<Prepared,String>` 在后台解析并向 Vernier 获取可信归档价格；`Prepared { analysis:AgentAnalysis, price:f64 }` 不参与模型推理。`agent_team::archive(store:&Store, prepared:&Prepared)->Result<(),String>` 仅由 UI 通过代次校验后执行，按 `workflows::agents_live` 同日同标的去重。`Event::Trace` 中团队进度以 `子代理开始:<id>`、`子代理完成:<id>`、`子代理失败:<id>` 标识。UI 按 ID 去重，终态计入已处理数量，错误单列。

桌面调用使用 `snapshot` 在启动前固定角色身份，终态以 `prepare_snapshot` 解析，避免运行中外部编辑改变报告归属。`team.start` 交由 Cordis 桥通过 `ctx.agents.create` 并行启动角色；`team.prompt` 驱动主控综合，`team.abort` 取消子树。助手按已授权的 `subagent_*` 工具委派。各角色独立 preset、MCP 客户端和临时授权。团队任务不进入用户对话列表。

DSH 归档在进程内串行，严格读取两份旧文件，发现损坏就拒绝覆盖。先准备两个临时文件，再逐个替换，提交错误尽力回滚。跨文件替换无法保证突然断电时的原子性；多个实例不应共享同一 `VERNIER_HOME` 并发写入。

## 使用与维护

1. 在本机 DSH 完成登录。在「系统设置 → AI 模型」刷新并明确允许要使用的 DSH 模型，保存后打开卸载开关。MCP 已就绪只表示数据服务已监听；模型仍须单独就绪。
2. 在「AI 助手」选择助理并新建会话。Enter 换行，Ctrl/Cmd+Enter 提交。每个会话有独立历史；删除会话会同时清理该会话的原生上下文。历史位于本地，备份时请按敏感数据处理。
3. 资产根为 `data_dir()/dsh-agent/`。可复制内置模板后编辑；`assistants/<id>.md` 和 `teams/<id>.md` 的 `subagents` 引用 `subagents/<id>.md`，`skills` 引用 `skills/<id>/SKILL.md`。工具使用不带 `mcp__vernier__` 前缀的名称，空列表表示无数据权限。`body` 对应前置元数据结束后的 Markdown 正文。外部修改后重新加载，避免覆盖未保存的编辑。
4. 关闭卸载后，通用 API 的启停配置不变。需要完全移除投研数据时，先退出程序并备份 `dsh-agent/`、`dsh-runtime/`；多智能体历史与复盘仍在共享的 `agents.json`、`decisions.json`，不应整文件删除。

### 验证命令

```powershell
cargo check --workspace --all-targets
cargo test --workspace
# 需要 Node、已登录的本机 DSH、可用模型与行情网络；消耗订阅额度
cargo test -p vernier-core agent_runtime::tests::real_dsh_e2e --lib -- --ignored --test-threads=1
```

真实用例使用临时数据目录，覆盖技能刷新、跨进程追问、超时、默认助理工具发现、助手委派与取消、双角色不同模型的实际执行区间重叠和成功工具结果、默认七人分析与取消。七人测试以公开标的 `600519` 检查角色身份、结构化结果与归档；不对投资观点正确性作保证。真实用例需要 `deepseek-flash` 和 `deepseek-v4-pro`。缺少运行时或凭据会显式失败，常规测试默认跳过。

### 验收记录与边界（Windows，2027-01-02）

- 加固后实机串行复验 8 项通过。双角色从原生事件检查不同会话、模型、授权工具及执行时间重叠；七角色验证报告解析、重复归档、整队取消和临时目录清理。升级 DSH 后须重验 `agent/created` 在首次提示前的权限校验时机。
- 独立桌面使用空 `VERNIER_HOME` 和合成历史，在 `auto_start_api=false` 下验证开启、关闭、重新开启，检查 AI 与团队页、七人和两人展示、角色勾选保存、资产和历史文件保留。桌面测试未使用订阅凭据；真实模型在核心层单独验证。重新开启后原有关闭提示残留已修复并补单测。
- 卸载进程清空继承环境，仅保留启动所需变量、隔离目录及显式授权。每轮从全局 `.credentials.yaml` 读取完整凭据快照，可能包含其他已保存账户；快照在临时工作区中使用，不回写全局。角色能单独选择只读技能，数据权限受上级和本角色白名单双重限制。同一系统用户下的其他进程不在隔离边界内。
- `LlmMode::Dsh` 的原有补全进程不使用本模块的启动策略。原问财、点评、持仓、复盘和深研经过调用路径核对与工作区回归，未逐项运行付费模型。固定会话保留上下文复用条件；未测量服务端 Prompt Cache 命中率。
