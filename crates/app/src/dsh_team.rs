//! DSH 独立助手的多智能体团队运行（阶段 2）。
//!
//! 只在 `settings.dsh_agent_enabled` 开启时接管「多智能体」页；关闭时原多智能体流程完整保留。
//! 团队运行使用独立助手模型配置 `settings.agent_dsh()`：启动前先调用
//! `agent_team::snapshot` 固定角色归属与进度分母，工作线程调用
//! `agent_runtime::team` 与 `agent_team::prepare_snapshot`，事件通过通道交给 UI；
//! 只有 UI 在确认任务代次仍有效且未取消时才调用 `agent_team::archive` 归档。
//! 状态全部归属 `VernierApp` / `DshUiState`，不共享全局可变状态。

use crate::dsh_ui::model_ready;
use crate::state::{VernierApp};
use gpui::Context;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vernier_core::agent_assets::Asset;
use vernier_core::agent_runtime::{self, Event as RuntimeEvent};
use vernier_core::agent_team;
use vernier_core::util::normalize_symbol;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamRoleStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl TeamRoleStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            TeamRoleStatus::Pending => "等待",
            TeamRoleStatus::Running => "分析中",
            TeamRoleStatus::Done => "完成",
            TeamRoleStatus::Failed => "失败",
        }
    }

    pub(crate) fn terminal(self) -> bool {
        matches!(self, TeamRoleStatus::Done | TeamRoleStatus::Failed)
    }
}

#[derive(Clone)]
pub(crate) struct TeamRoleProgress {
    pub id: String,
    pub name: String,
    pub status: TeamRoleStatus,
    pub detail: Option<String>,
    pub last_tool: Option<String>,
}

impl TeamRoleProgress {
    fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            status: TeamRoleStatus::Pending,
            detail: None,
            last_tool: None,
        }
    }
}

pub(crate) struct TeamBusy {
    pub stream_id: u64,
    pub team_id: String,
    pub team_name: String,
    pub symbol: String,
    pub roles: Vec<TeamRoleProgress>,
    pub trace: Vec<String>,
    pub tools: Vec<String>,
    pub answer: String,
    pub cancel: Arc<AtomicBool>,
    pub started: Instant,
}

impl TeamBusy {
    pub fn processed(&self) -> usize {
        self.roles.iter().filter(|r| r.status.terminal()).count()
    }

    pub fn failed(&self) -> usize {
        self.roles
            .iter()
            .filter(|r| r.status == TeamRoleStatus::Failed)
            .count()
    }

    #[cfg(test)]
    pub fn total(&self) -> usize {
        self.roles.len()
    }

    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn find_role_index(&self, id: &str) -> Option<usize> {
        self.roles.iter().position(|r| r.id == id)
    }

    fn push_trace(&mut self, line: String) {
        if line.trim().is_empty() {
            return;
        }
        if self.trace.len() >= 240 {
            let drop = self.trace.len() - 239;
            self.trace.drain(0..drop);
        }
        self.trace.push(line.clone());
        self.apply_trace_line(&line);
    }

    fn apply_trace_line(&mut self, line: &str) {
        let trimmed = line.trim();
        for (prefix, status) in [
            ("子代理开始:", TeamRoleStatus::Running),
            ("子代理开始：", TeamRoleStatus::Running),
            ("子代理完成:", TeamRoleStatus::Done),
            ("子代理完成：", TeamRoleStatus::Done),
            ("子代理失败:", TeamRoleStatus::Failed),
            ("子代理失败：", TeamRoleStatus::Failed),
        ] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                let rest = rest.trim();
                let (id, detail) = split_role_event(rest);
                if let Some(idx) = self.find_role_index(&id) {
                    let role = &mut self.roles[idx];
                    // 按 ID 去重；终态只记录一次，完成不覆盖已记录的失败原因。
                    if status == TeamRoleStatus::Failed {
                        if role.status != TeamRoleStatus::Failed {
                            role.status = status;
                            role.detail = if detail.trim().is_empty() {
                                Some("子代理失败".into())
                            } else {
                                Some(detail.trim().to_string())
                            };
                        } else if role.detail.is_none() && !detail.trim().is_empty() {
                            role.detail = Some(detail.trim().to_string());
                        }
                    } else if status == TeamRoleStatus::Done {
                        if role.status != TeamRoleStatus::Failed {
                            role.status = status;
                            role.detail = None;
                        }
                    } else if role.status == TeamRoleStatus::Pending {
                        role.status = status;
                    }
                }
                return;
            }
        }
        if let Some(label) = extract_tool_label(trimmed) {
            if !label.is_empty() {
                if !self.tools.iter().any(|t| t == &label) && self.tools.len() < 40 {
                    self.tools.push(label.clone());
                }
                if let Some(idx) = self.tool_trace_role_index(trimmed) {
                    self.roles[idx].last_tool = Some(label);
                }
            }
        }
    }

    fn tool_trace_role_index(&self, line: &str) -> Option<usize> {
        // 显式 `子代理:<id>` 标记只按精确 ID 归属；未知角色不得回退到运行中角色。
        if let Some(tag_id) = parse_role_trace_tag(line) {
            return self.find_role_index(tag_id);
        }
        // 行内出现稳定角色 ID 时同样要求严格边界；只有唯一匹配才归属。
        let matched: Vec<usize> = self
            .roles
            .iter()
            .enumerate()
            .filter(|(_, r)| trace_mentions_role(line, r))
            .map(|(i, _)| i)
            .collect();
        match matched.as_slice() {
            [idx] => return Some(*idx),
            [] => {}
            _ => return None,
        }
        let running: Vec<usize> = self
            .roles
            .iter()
            .enumerate()
            .filter(|(_, r)| r.status == TeamRoleStatus::Running)
            .map(|(i, _)| i)
            .collect();
        if running.len() == 1 {
            Some(running[0])
        } else {
            None
        }
    }
}

fn split_role_event(rest: &str) -> (String, String) {
    // 角色 ID 不含空白、冒号或斜杠；失败原因可跟在冒号/空白之后。
    let end = rest
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || *c == ':' || *c == '：' || *c == '|')
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    let id = rest[..end].trim().to_string();
    let detail = rest[end..]
        .trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：' || c == '|')
        .trim()
        .to_string();
    (id, detail)
}

/// 解析运行时为工具轨迹附加的来源角色标记（`子代理:<id> ...`）。
/// 返回 `Some("")` 表示存在标记但 ID 为空，同样禁止回退归属。
fn parse_role_trace_tag(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("子代理:")
        .or_else(|| line.strip_prefix("子代理："))
        .or_else(|| line.strip_prefix("子代理 "))
        .or_else(|| line.strip_prefix("子代理\t"))?;
    let end = rest
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(c, ':' | '：' | '|'))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    Some(rest[..end].trim())
}

fn is_role_id_boundary(c: char) -> bool {
    !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

fn trace_mentions_role(line: &str, role: &TeamRoleProgress) -> bool {
    let role_id = role.id.trim();
    if role_id.is_empty() {
        return false;
    }
    // 只按稳定角色 ID 精确匹配，且前后必须是 ID 边界；角色名仅用于显示。
    let mut start = 0usize;
    while let Some(pos) = line[start..].find(role_id) {
        let abs = start + pos;
        let before_ok = line[..abs]
            .chars()
            .next_back()
            .map(is_role_id_boundary)
            .unwrap_or(true);
        let after = &line[abs + role_id.len()..];
        let after_ok = after
            .chars()
            .next()
            .map(is_role_id_boundary)
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        start = abs + role_id.len();
        if start >= line.len() {
            break;
        }
    }
    false
}

fn extract_tool_label(line: &str) -> Option<String> {
    for marker in [
        "调用工具：",
        "调用工具:",
        "工具失败：",
        "工具失败:",
        "工具返回：",
        "工具返回:",
        "加载技能：",
        "加载技能:",
    ] {
        if let Some(pos) = line.find(marker) {
            let label = line[pos + marker.len()..].trim();
            if !label.is_empty() {
                return Some(label.chars().take(96).collect());
            }
        }
    }
    None
}

enum TeamWorkerMsg {
    Trace(String),
    Delta(String),
    Done(Result<agent_team::Prepared, String>),
}

pub struct TeamUiState {
    pub selected_team: String,
    pub busy: Option<TeamBusy>,
    worker_rx: Option<Receiver<TeamWorkerMsg>>,
    pub generation: u64,
    stream_seq: u64,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// 最近一次选中团队去重后的角色数，用于结果卡动态计数。
    pub last_role_total: usize,
}

impl Default for TeamUiState {
    fn default() -> Self {
        Self {
            selected_team: String::new(),
            busy: None,
            worker_rx: None,
            generation: 0,
            stream_seq: 0,
            error: None,
            notice: None,
            last_role_total: 0,
        }
    }
}

impl TeamUiState {
    pub fn sync_assets(&mut self, teams: &[Asset]) {
        let valid = !self.selected_team.trim().is_empty()
            && teams.iter().any(|t| t.id == self.selected_team);
        if valid {
            return;
        }
        if teams.iter().any(|t| t.id == "default") {
            self.selected_team = "default".into();
        } else {
            self.selected_team = teams.first().map(|t| t.id.clone()).unwrap_or_default();
        }
    }

    /// 取消进行中的团队任务并使所有旧回调失效；保留已归档结果与错误/通知状态。
    pub fn shutdown(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.worker_rx = None;
        if let Some(busy) = self.busy.take() {
            busy.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// 独立开关切换时重置团队运行态：无论开关方向都取消进行中的任务并失效回调；
    /// 切回开启状态时清除上一轮关闭/取消阶段遗留的失效提示与错误，
    /// 避免 ON→OFF→ON 后首次进入多智能体页仍显示旧「独立助手已关闭」横幅。
    pub fn on_mode_switched(&mut self, enabled: bool) {
        self.shutdown();
        if enabled {
            self.notice = None;
            self.error = None;
        }
    }

    pub fn role_name(subagents: &[Asset], id: &str) -> String {
        subagents
            .iter()
            .find(|a| a.id == id)
            .map(|a| {
                if a.name.trim().is_empty() {
                    a.id.clone()
                } else {
                    a.name.trim().to_string()
                }
            })
            .unwrap_or_else(|| id.to_string())
    }

    pub fn selected_roles(&self, teams: &[Asset], subagents: &[Asset]) -> Vec<(String, String)> {
        let Some(team) = teams.iter().find(|t| t.id == self.selected_team) else {
            return Vec::new();
        };
        dedup_roles(&team.subagents)
            .into_iter()
            .map(|id| {
                let name = Self::role_name(subagents, &id);
                (id, name)
            })
            .collect()
    }
}

fn dedup_roles(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in ids {
        let id = raw.trim().to_string();
        if !id.is_empty() && seen.insert(id.clone()) {
            out.push(id);
        }
    }
    out
}

pub fn default_team_model_not_ready_message() -> String {
    "独立助手 DSH 模型未就绪（只读取 settings.dsh_agent_model，未独立配置时继承 llm.dsh，与接入后端模式及 API Key 无关）：请在 系统设置 → AI 模型 → 独立助手模型配置（DSH） 中刷新模型、显式允许并选择模型后保存；不会回退到付费 API。".into()
}

/// 打开多智能体页时刷新团队资产与最新状态（仅在 DSH 开关开启时调用）。
pub fn on_open_agents_page(app: &mut VernierApp, cx: &mut Context<VernierApp>) {
    if !app.settings.dsh_agent_enabled {
        return;
    }
    app.ensure_dsh_server();
    if let Err(e) = app.dsh.refresh_assets() {
        if app.dsh.team.error.is_none() {
            app.dsh.team.error = Some(format!("读取团队/子代理资产失败：{e}"));
        }
    }
    app.dsh.team.sync_assets(&app.dsh.teams);
    cx.notify();
}

/// 切回原模式或关闭独立开关时，使旧模式分析回调失效并清理运行中团队任务。
/// 只取消进行中的任务，不覆盖当前已展示的分析、历史与耗时；页面按 `analysis.mode` 渲染真实模式。
/// 重新开启独立助手时清除关闭阶段遗留的失效团队提示/错误，避免首次进入团队页仍显示旧横幅。
pub fn on_mode_switched(app: &mut VernierApp, cx: &mut Context<VernierApp>, enabled: bool) {
    app.agents.generation = app.agents.generation.wrapping_add(1);
    app.agents.running = false;
    app.agents.started_at = None;
    app.agents.selected_analyst = None;
    app.dsh.team.on_mode_switched(enabled);
    cx.notify();
}

impl VernierApp {
    pub fn dsh_select_team(&mut self, team_id: String, cx: &mut Context<Self>) {
        if self.dsh.team.busy.is_some() {
            self.set_toast("团队分析运行中；请等待完成或停止后再切换团队", cx);
            return;
        }
        if !self.dsh.teams.iter().any(|t| t.id == team_id) {
            self.dsh.team.error = Some(format!("团队不存在：{team_id}"));
            self.dsh.team.notice = None;
            cx.notify();
            return;
        }
        self.dsh.team.selected_team = team_id;
        self.dsh.team.error = None;
        self.dsh.team.notice = None;
        cx.notify();
    }

    pub fn dsh_open_assets(&mut self, cx: &mut Context<Self>) {
        self.dsh_show_assets(cx);
        self.navigate(crate::state::Page::Ai, cx);
    }

    pub fn run_dsh_team(&mut self, cx: &mut Context<Self>) {
        if !self.settings.dsh_agent_enabled {
            return;
        }
        if self.dsh.team.busy.is_some() {
            self.set_toast("团队分析正在运行；请等待完成或点击停止", cx);
            return;
        }
        let symbol = normalize_symbol(&self.agents_input.read(cx).text());
        if symbol.is_empty() {
            self.set_toast("请输入有效的股票代码", cx);
            return;
        }
        if self.dsh.teams.is_empty() {
            if let Err(e) = self.dsh.refresh_assets() {
                self.dsh.team.error = Some(format!("读取团队资产失败：{e}"));
                self.dsh.team.notice = None;
                cx.notify();
                return;
            }
            self.dsh.team.sync_assets(&self.dsh.teams);
        }
        let team_id = self.dsh.team.selected_team.clone();
        if team_id.trim().is_empty() || !self.dsh.teams.iter().any(|t| t.id == team_id) {
            self.dsh.team.error = Some(
                "请先选择可用团队；可在「助理与资产 → 团队」新建自定义团队或重置默认团队。".into(),
            );
            self.dsh.team.notice = None;
            cx.notify();
            return;
        }
        if !model_ready(&self.settings) {
            self.dsh.team.error = Some(default_team_model_not_ready_message());
            self.dsh.team.notice = None;
            cx.notify();
            return;
        }
        if self.dsh.server.is_none() {
            self.ensure_dsh_server();
        }
        let Some(server) = self.dsh.server.clone() else {
            let err = self
                .dsh
                .server_error
                .clone()
                .unwrap_or_else(|| "本地运行时未启动".into());
            self.dsh.team.error = Some(format!(
                "DSH 本地运行时不可用：{err}（不会回退到付费 API）"
            ));
            self.dsh.team.notice = None;
            cx.notify();
            return;
        };
        // 启动前捕获团队角色快照：进度分母与归档身份都只取该快照，
        // 运行期间外部修改/删除团队或模板不会改变角色归属。
        let snapshot = match agent_team::snapshot(&self.dsh.library, &team_id) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                self.dsh.team.error = Some(format!("团队快照校验失败：{e}"));
                self.dsh.team.notice = None;
                cx.notify();
                return;
            }
        };
        let team_id = snapshot.team_id().to_string();
        let team_name = snapshot.team_name().to_string();
        let roles: Vec<TeamRoleProgress> = snapshot
            .roles()
            .map(|(id, title)| TeamRoleProgress::new(id.to_string(), title.to_string()))
            .collect();
        let role_total = roles.len();
        if role_total == 0 {
            self.dsh.team.error = Some(format!(
                "团队「{team_name}」未配置任何角色；请在团队资产中勾选至少一个子代理角色。"
            ));
            self.dsh.team.notice = None;
            cx.notify();
            return;
        }
        self.agents.symbol = symbol.clone();
        self.dsh.team.generation = self.dsh.team.generation.wrapping_add(1);
        self.dsh.team.stream_seq = self.dsh.team.stream_seq.wrapping_add(1);
        let generation = self.dsh.team.generation;
        let stream_id = self.dsh.team.stream_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.dsh.team.last_role_total = role_total;
        let (tx, rx) = channel::<TeamWorkerMsg>();
        self.dsh.team.busy = Some(TeamBusy {
            stream_id,
            team_id: team_id.clone(),
            team_name: team_name.clone(),
            symbol: symbol.clone(),
            roles,
            trace: Vec::new(),
            tools: Vec::new(),
            answer: String::new(),
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        self.dsh.team.worker_rx = Some(rx);
        self.dsh.team.error = None;
        self.dsh.team.notice = None;

        let config = self.settings.agent_dsh().clone();
        let library = self.dsh.library.clone();
        let sessions = self.dsh.sessions.clone();
        let svc = self.svc.clone();
        let worker_cancel = cancel.clone();
        let worker_team_id = team_id.clone();
        let worker_symbol = symbol.clone();
        let worker_snapshot = snapshot;
        std::thread::spawn(move || {
            let emit_tx = tx.clone();
            let result = agent_runtime::team(
                &config,
                server.as_ref(),
                &library,
                &sessions,
                &worker_team_id,
                &worker_symbol,
                worker_cancel.clone(),
                move |ev| {
                    let msg = match ev {
                        RuntimeEvent::Delta(delta) => TeamWorkerMsg::Delta(delta),
                        RuntimeEvent::Trace(trace) => TeamWorkerMsg::Trace(trace),
                    };
                    let _ = emit_tx.send(msg);
                },
            );
            let prepared = match result {
                Ok(output) => {
                    if worker_cancel.load(Ordering::SeqCst) {
                        Err("请求已取消".into())
                    } else {
                        agent_team::prepare_snapshot(
                            &svc,
                            &worker_snapshot,
                            &worker_symbol,
                            output,
                        )
                    }
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(TeamWorkerMsg::Done(prepared));
        });

        let exec = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                exec.timer(Duration::from_millis(60)).await;
                let done = this
                    .update(cx, |this, cx| poll_team_worker(this, cx, generation, stream_id))
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub fn dsh_stop_team(&mut self, cx: &mut Context<Self>) {
        let started = self
            .dsh
            .team
            .busy
            .as_mut()
            .map(|busy| {
                if busy.cancel.load(Ordering::SeqCst) {
                    false
                } else {
                    busy.cancel.store(true, Ordering::SeqCst);
                    true
                }
            })
            .unwrap_or(false);
        if !started {
            return;
        }
        self.set_toast("正在取消 DSH 团队分析并等待运行时回收…", cx);
        let (generation, stream_id) = self
            .dsh
            .team
            .busy
            .as_ref()
            .map(|b| (self.dsh.team.generation, b.stream_id))
            .unwrap_or((self.dsh.team.generation, 0));
        let exec = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            exec.timer(Duration::from_secs(15)).await;
            let _ = this.update(cx, |this, cx| {
                let still = this.dsh.team.generation == generation
                    && this
                        .dsh
                        .team
                        .busy
                        .as_ref()
                        .map(|b| b.stream_id == stream_id && b.cancel.load(Ordering::SeqCst))
                        .unwrap_or(false);
                if still {
                    this.dsh.team.generation = this.dsh.team.generation.wrapping_add(1);
                    this.dsh.team.worker_rx = None;
                    let _ = this.dsh.team.busy.take();
                    this.dsh.team.notice = Some(
                        "已取消团队分析并恢复界面状态（运行时未在 15 秒内返回；旧回调已失效，结果不会归档）。"
                            .into(),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

fn poll_team_worker(
    app: &mut VernierApp,
    cx: &mut Context<VernierApp>,
    generation: u64,
    stream_id: u64,
) -> bool {
    let mut finished: Option<Result<agent_team::Prepared, String>> = None;
    {
        let team = &mut app.dsh.team;
        if team.generation != generation {
            return true;
        }
        let Some(rx) = team.worker_rx.as_ref() else {
            return true;
        };
        loop {
            match rx.try_recv() {
                Ok(TeamWorkerMsg::Trace(trace)) => {
                    if let Some(busy) = team.busy.as_mut() {
                        if busy.stream_id == stream_id {
                            busy.push_trace(trace);
                        }
                    }
                }
                Ok(TeamWorkerMsg::Delta(delta)) => {
                    if let Some(busy) = team.busy.as_mut() {
                        if busy.stream_id == stream_id {
                            busy.answer.push_str(&delta);
                        }
                    }
                }
                Ok(TeamWorkerMsg::Done(result)) => {
                    finished = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = Some(Err("工作线程意外结束".into()));
                    break;
                }
            }
        }
    }
    let Some(result) = finished else {
        cx.notify();
        return false;
    };
    let busy_info = {
        let team = &mut app.dsh.team;
        let matches = team
            .busy
            .as_ref()
            .map(|b| b.stream_id == stream_id)
            .unwrap_or(false);
        if matches {
            let b = team.busy.take().unwrap();
            team.worker_rx = None;
            Some((
                b.team_id,
                b.team_name,
                b.symbol,
                b.cancel.load(Ordering::SeqCst),
                b.started.elapsed().as_millis() as u64,
            ))
        } else {
            team.worker_rx = None;
            None
        }
    };
    let Some((team_id, team_name, symbol, was_cancelled, elapsed_ms)) = busy_info else {
        cx.notify();
        return true;
    };
    let enabled = app.settings.dsh_agent_enabled;
    let still_current = app.dsh.team.generation == generation;
    if !still_current {
        cx.notify();
        return true;
    }
    if was_cancelled || !enabled {
        // 取消或过期回调不得归档、不得写入决策与历史，也不覆盖当前分析。
        app.dsh.team.notice = Some(match result {
            Ok(_) => format!(
                "已取消团队分析（{} · {}）；本次结果未归档、未写入决策历史。",
                team_name, symbol
            ),
            Err(e) => format!(
                "已取消团队分析并恢复状态（{}）；未写入决策历史。若原因含未完成标记，下轮将明确区分：{}",
                team_name,
                e.chars().take(120).collect::<String>()
            ),
        });
        cx.notify();
        return true;
    }
    match result {
        Ok(prepared) => {
            // 再次确认代次有效且未取消后，才由 UI 调用一次归档。
            let can_archive = app.dsh.team.generation == generation
                && !app.dsh.team.busy.as_ref().map(|b| b.cancel.load(Ordering::SeqCst)).unwrap_or(false);
            if !can_archive {
                app.dsh.team.notice = Some("任务已取消或过期；本次团队结果不会归档。".into());
                cx.notify();
                return true;
            }
            match agent_team::archive(&app.store, &prepared) {
                Ok(()) => {
                    let analysis = prepared.analysis;
                    app.agents.analysis = Some(analysis);
                    app.agents.elapsed_ms = Some(elapsed_ms);
                    app.agents.selected_analyst = None;
                    app.agents.view = crate::state::SubPageView::Report;
                    app.agents.history = app.store.list_agents();
                    app.agents.error = None;
                    app.dsh.team.error = None;
                    app.dsh.team.notice = Some(format!(
                        "团队「{}」({}) 分析 {} 已完成并归档（同日同标的自动去重；已进入历史与 5 日统计）。",
                        team_name, team_id, symbol
                    ));
                    app.set_toast("DSH 团队分析完成并已归档", cx);
                    app.load_performance(cx);
                }
                Err(e) => {
                    app.dsh.team.error = Some(format!(
                        "团队分析已完成但归档失败（未写入历史/决策）：{e}"
                    ));
                    app.dsh.team.notice = None;
                }
            }
        }
        Err(e) => {
            app.dsh.team.error = Some(format!("DSH 团队分析失败：{e}"));
            app.dsh.team.notice = None;
        }
    }
    cx.notify();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy_with_roles(ids: &[&str]) -> TeamBusy {
        TeamBusy {
            stream_id: 1,
            team_id: "team".into(),
            team_name: "测试团队".into(),
            symbol: "600519".into(),
            roles: ids
                .iter()
                .map(|id| TeamRoleProgress::new((*id).to_string(), format!("角色{id}")))
                .collect(),
            trace: Vec::new(),
            tools: Vec::new(),
            answer: String::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
        }
    }

    #[test]
    fn progress_trace_dedupes_terminal_counts_and_keeps_first_failure() {
        let mut busy = busy_with_roles(&["market", "news", "policy"]);
        busy.push_trace("子代理开始:market".into());
        busy.push_trace("子代理开始:market".into());
        assert_eq!(busy.roles[0].status, TeamRoleStatus::Running);
        busy.push_trace("子代理失败:market:timeout 120s".into());
        busy.push_trace("子代理失败:market:second reason".into());
        busy.push_trace("子代理完成:market".into());
        assert_eq!(busy.roles[0].status, TeamRoleStatus::Failed);
        assert_eq!(busy.roles[0].detail.as_deref(), Some("timeout 120s"));
        busy.push_trace("子代理完成:news".into());
        busy.push_trace("子代理完成:news".into());
        assert_eq!(busy.processed(), 2);
        assert_eq!(busy.failed(), 1);
        assert_eq!(busy.total(), 3);
        // 未知角色不进入分母/进度。
        busy.push_trace("子代理完成:unknown".into());
        assert_eq!(busy.processed(), 2);
    }

    #[test]
    fn tool_trace_extracts_tools_and_attributes_to_role() {
        let mut busy = busy_with_roles(&["market", "news"]);
        busy.push_trace("子代理开始:market".into());
        busy.push_trace("调用工具：quote".into());
        assert_eq!(busy.roles[0].last_tool.as_deref(), Some("quote"));
        busy.push_trace("子代理:news 调用工具：kline".into());
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("kline"));
        assert_eq!(busy.tools, vec!["quote".to_string(), "kline".to_string()]);
        busy.push_trace("加载技能：evidence-check".into());
        assert!(busy.tools.contains(&"evidence-check".to_string()));
    }

    #[test]
    fn tool_trace_attribution_handles_concurrent_roles_without_guessing() {
        let mut busy = busy_with_roles(&["market", "news", "policy"]);
        busy.push_trace("子代理开始:market".into());
        busy.push_trace("子代理开始:news".into());
        busy.push_trace("子代理:news 调用工具：kline".into());
        busy.push_trace("子代理:market 调用工具：quote".into());
        assert_eq!(busy.roles[0].status, TeamRoleStatus::Running);
        assert_eq!(busy.roles[1].status, TeamRoleStatus::Running);
        assert_eq!(busy.roles[2].status, TeamRoleStatus::Pending);
        assert_eq!(busy.roles[0].last_tool.as_deref(), Some("quote"));
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("kline"));
        assert_eq!(busy.roles[2].last_tool, None);

        // 并发运行时，无角色 ID 的工具轨迹不得猜测归属到任一运行中角色。
        busy.push_trace("调用工具：f10".into());
        assert_eq!(busy.roles[0].last_tool.as_deref(), Some("quote"));
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("kline"));
        assert_eq!(busy.roles[2].last_tool, None);

        // 显式角色标记优先：工具名恰好等于另一个角色 ID 时仍归属标记角色。
        busy.push_trace("子代理:news 调用工具：market".into());
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("market"));
        assert_eq!(busy.roles[0].last_tool.as_deref(), Some("quote"));

        busy.push_trace("子代理完成:news".into());
        busy.push_trace("子代理失败:market:timeout".into());
        assert_eq!(busy.roles[1].status, TeamRoleStatus::Done);
        assert_eq!(busy.roles[0].status, TeamRoleStatus::Failed);
        assert_eq!(busy.roles[0].detail.as_deref(), Some("timeout"));
        assert_eq!(busy.processed(), 2);
        assert_eq!(busy.failed(), 1);
        assert_eq!(busy.roles[2].status, TeamRoleStatus::Pending);
    }

    #[test]
    fn role_id_prefix_and_name_substring_do_not_misattribute() {
        let mut busy = busy_with_roles(&["market", "market_news", "news"]);
        busy.roles[0].name = "市场".into();
        busy.roles[1].name = "市场新闻".into();
        busy.roles[2].name = "新闻".into();

        // 同名前缀 ID 只更新精确匹配的角色。
        busy.push_trace("子代理开始:market_news".into());
        assert_eq!(busy.roles[1].status, TeamRoleStatus::Running);
        assert_eq!(busy.roles[0].status, TeamRoleStatus::Pending);
        assert_eq!(busy.roles[2].status, TeamRoleStatus::Pending);

        busy.push_trace("子代理:market_news 调用工具：kline".into());
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("kline"));
        assert_eq!(busy.roles[0].last_tool, None);
        assert_eq!(busy.roles[2].last_tool, None);

        // 多个角色运行：工具名中的 ID 前缀与角色名子串都不得触发归属。
        busy.push_trace("子代理开始:market".into());
        busy.push_trace("子代理开始:news".into());
        busy.push_trace("调用工具：market_quote".into());
        assert_eq!(busy.roles[0].last_tool, None);
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("kline"));
        assert_eq!(busy.roles[2].last_tool, None);
        busy.push_trace("调用工具：市场新闻".into());
        assert_eq!(busy.roles[0].last_tool, None);
        assert_eq!(busy.roles[1].last_tool.as_deref(), Some("kline"));
        assert_eq!(busy.roles[2].last_tool, None);
    }

    #[test]
    fn unknown_role_events_and_tool_traces_are_ignored_without_fallback() {
        let mut busy = busy_with_roles(&["market", "news"]);
        busy.push_trace("子代理开始:market".into());
        busy.push_trace("子代理开始:ghost".into());
        busy.push_trace("子代理完成:ghost".into());
        busy.push_trace("子代理失败:ghost:boom".into());
        assert_eq!(busy.roles[0].status, TeamRoleStatus::Running);
        assert_eq!(busy.roles[1].status, TeamRoleStatus::Pending);
        assert_eq!(busy.processed(), 0);
        assert_eq!(busy.failed(), 0);

        // 即使只有一个运行中角色，显式未知角色轨迹也不得回退归属。
        busy.push_trace("子代理:ghost 调用工具：quote".into());
        assert_eq!(busy.roles[0].last_tool, None);
        assert_eq!(busy.roles[1].last_tool, None);
        assert!(busy.tools.contains(&"quote".to_string()));

        // 无角色标记的普通轨迹仍可在唯一运行中角色时归属。
        busy.push_trace("调用工具：f10".into());
        assert_eq!(busy.roles[0].last_tool.as_deref(), Some("f10"));
        assert_eq!(busy.roles[1].last_tool, None);
    }

    #[test]
    fn mode_switch_round_trip_clears_stale_disabled_notice_on_reenable() {
        let mut state = TeamUiState::default();
        state.busy = Some(busy_with_roles(&["market"]));
        let cancel = state.busy.as_ref().unwrap().cancel.clone();

        // ON → OFF：取消进行中的团队任务并保留/写入关闭提示。
        state.on_mode_switched(false);
        assert!(state.busy.is_none());
        assert!(cancel.load(Ordering::SeqCst));
        state.notice = Some(
            "DSH 独立助手已关闭；进行中的团队任务已取消，未归档结果已丢弃。资产、会话与已归档结果保留。"
                .into(),
        );
        state.error = Some("关闭阶段遗留错误".into());

        // OFF → ON：重新开启后首次进入团队页不得再显示上一轮关闭提示或错误。
        let generation_before = state.generation;
        state.on_mode_switched(true);
        assert!(state.notice.is_none());
        assert!(state.error.is_none());
        assert!(state.busy.is_none());
        assert_eq!(state.generation, generation_before.wrapping_add(1));
    }

    #[test]
    fn selected_roles_are_deduped_in_team_order() {
        let team = Asset {
            kind: vernier_core::agent_assets::Kind::Team,
            id: "custom".into(),
            name: "自定义".into(),
            body: String::new(),
            skills: Vec::new(),
            subagents: vec![
                "news".into(),
                "market".into(),
                "news".into(),
                " missing ".into(),
            ],
            tools: Vec::new(),
            model: None,
        };
        let mut state = TeamUiState::default();
        state.sync_assets(std::slice::from_ref(&team));
        assert_eq!(state.selected_team, "custom");
        let subagents = vec![
            Asset {
                kind: vernier_core::agent_assets::Kind::Subagent,
                id: "market".into(),
                name: "市场".into(),
                body: String::new(),
                skills: Vec::new(),
                subagents: Vec::new(),
                tools: Vec::new(),
                model: None,
            },
            Asset {
                kind: vernier_core::agent_assets::Kind::Subagent,
                id: "news".into(),
                name: "新闻".into(),
                body: String::new(),
                skills: Vec::new(),
                subagents: Vec::new(),
                tools: Vec::new(),
                model: None,
            },
        ];
        let roles = state.selected_roles(std::slice::from_ref(&team), &subagents);
        assert_eq!(
            roles,
            vec![
                ("news".to_string(), "新闻".to_string()),
                ("market".to_string(), "市场".to_string()),
                ("missing".to_string(), "missing".to_string()),
            ]
        );
    }
}
