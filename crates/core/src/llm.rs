//! LLM 客户端：API 直连（OpenAI 兼容 `/chat/completions`，支持多服务商预设、主备模型、指数退避重试、
//! 超时、流式与 JSON 输出）与本地 DSH 套餐双模式。
//! 默认模式为 API 直连（`deepseek-flash`）；环境变量 `DEEPSEEK_API_KEY` 仅用于 API 模式补充空 Key。
//! DSH 套餐不依赖 API Key，通过本地可执行文件与显式启用/选择的模型调用；两种模式严格互斥，绝不互相回退。

use crate::providers::http::HttpClient;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// LLM 接入模式（serde 默认 API，保证旧配置兼容）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmMode {
    #[default]
    Api,
    Dsh,
}

impl LlmMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            LlmMode::Api => "api",
            LlmMode::Dsh => "dsh",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            LlmMode::Api => "API 直连",
            LlmMode::Dsh => "DSH 套餐",
        }
    }
}

/// 模型允许状态映射的键：`provider/model`（两端 trim）。
pub fn dsh_model_key(provider: &str, model: &str) -> String {
    format!("{}/{}", provider.trim(), model.trim())
}

fn default_dsh_executable() -> String {
    "dsh".into()
}

/// DSH 模型目录项（由 discover 探测，不持久化允许状态本身）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DshModel {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// 支持的 reasoning_effort 取值；空表示该模型不支持/无需指定推理强度。
    #[serde(default, alias = "efforts")]
    pub supported_efforts: Vec<String>,
}

impl DshModel {
    pub fn new(provider: impl Into<String>, model: impl Into<String>, supported_efforts: Vec<String>) -> Self {
        let provider = provider.into();
        let model = model.into();
        Self {
            provider: provider.trim().to_string(),
            model: model.trim().to_string(),
            supported_efforts: clean_efforts(supported_efforts),
        }
    }

    pub fn key(&self) -> String {
        dsh_model_key(&self.provider, &self.model)
    }

    pub fn label(&self) -> String {
        dsh_model_key(&self.provider, &self.model)
    }
}

fn clean_efforts(efforts: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for e in efforts {
        let e = e.trim().to_string();
        if !e.is_empty() && seen.insert(e.clone()) {
            out.push(e);
        }
    }
    out
}

/// DSH 套餐持久化配置。
/// `allowed` 以 `dsh_model_key(provider, model)` 为键存显式允许/停用状态；**未出现的键默认禁止**，
/// 需要用户显式允许并显式选择模型；目录变化或选中模型失效时不会自动切换到其他模型。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DshConfig {
    /// 可执行文件路径或命令名，trim 后为空等价于 `"dsh"`。
    #[serde(default = "default_dsh_executable")]
    pub executable: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    #[serde(default)]
    pub models: Vec<DshModel>,
    #[serde(default)]
    pub allowed: BTreeMap<String, bool>,
}

impl Default for DshConfig {
    fn default() -> Self {
        Self {
            executable: default_dsh_executable(),
            provider: String::new(),
            model: String::new(),
            reasoning_effort: String::new(),
            models: Vec::new(),
            allowed: BTreeMap::new(),
        }
    }
}

impl DshConfig {
    /// trim 后的可执行路径；空白回退 `"dsh"`。
    pub fn executable_path(&self) -> String {
        let t = self.executable.trim();
        if t.is_empty() { default_dsh_executable() } else { t.to_string() }
    }

    pub fn normalize_executable(&mut self) {
        self.executable = self.executable_path();
    }

    /// 是否允许使用：仅显式记录为 `true` 的模型允许；新模型/未记录模型默认禁止。
    pub fn is_allowed(&self, provider: &str, model: &str) -> bool {
        self.allowed.get(&dsh_model_key(provider, model)).copied().unwrap_or(false)
    }

    pub fn selected_model(&self) -> Option<&DshModel> {
        let p = self.provider.trim();
        let m = self.model.trim();
        if p.is_empty() || m.is_empty() {
            return None;
        }
        self.models.iter().find(|x| x.provider.trim() == p && x.model.trim() == m)
    }

    /// 当前选择必须在目录内、已显式允许且推理强度与模型匹配。
    pub fn is_selection_valid(&self) -> bool {
        let Some(m) = self.selected_model() else { return false };
        if !self.is_allowed(&m.provider, &m.model) {
            return false;
        }
        let effort = self.reasoning_effort.trim();
        if m.supported_efforts.is_empty() {
            effort.is_empty()
        } else {
            m.supported_efforts.iter().any(|e| e == effort)
        }
    }

    pub fn selection_label(&self) -> String {
        let p = self.provider.trim();
        let m = self.model.trim();
        if m.is_empty() {
            "未选择模型".into()
        } else if p.is_empty() {
            m.to_string()
        } else {
            format!("{p}/{m}")
        }
    }

    /// 设置某模型允许/停用状态并立即纠正选择（保留所有显式记录，不清理已消失模型的禁用记录）。
    /// 停用当前模型时清空选择；启用其他模型不会自动选择它。
    pub fn set_allowed(&mut self, provider: &str, model: &str, allowed: bool) {
        let key = dsh_model_key(provider, model);
        if key == "/" {
            return;
        }
        self.allowed.insert(key, allowed);
        self.reconcile_selection();
    }

    /// 仅当模型在目录中且已允许时选择该模型，并规范化推理强度。
    pub fn select_model(&mut self, provider: &str, model: &str) -> bool {
        let p = provider.trim();
        let m = model.trim();
        if p.is_empty() || m.is_empty() || !self.is_allowed(p, m) {
            return false;
        }
        if !self.models.iter().any(|x| x.provider.trim() == p && x.model.trim() == m) {
            return false;
        }
        self.provider = p.to_string();
        self.model = m.to_string();
        self.normalize_effort();
        true
    }

    pub fn set_reasoning_effort(&mut self, effort: &str) -> bool {
        if !self.is_selection_valid() {
            return false;
        }
        let Some(m) = self.selected_model() else { return false };
        let e = effort.trim();
        if m.supported_efforts.is_empty() {
            if e.is_empty() {
                self.reasoning_effort.clear();
                return true;
            }
            return false;
        }
        if m.supported_efforts.iter().any(|x| x == e) {
            self.reasoning_effort = e.to_string();
            true
        } else {
            false
        }
    }

    /// 合并最新发现目录：
    /// - 新模型默认禁止（需要用户显式允许并选择）；`allowed` 中显式允许/禁用记录全部保留；
    /// - 当前选择仍在目录且已允许、推理强度有效则保留，否则清空；**绝不自动切换到其他模型**；
    /// - 推理强度按所选模型 supported_efforts 规范化。
    pub fn apply_discovery(&mut self, discovered: Vec<DshModel>) {
        let mut seen = HashSet::new();
        let mut models = Vec::new();
        for m in discovered {
            let m = DshModel::new(m.provider, m.model, m.supported_efforts);
            if m.provider.is_empty() || m.model.is_empty() {
                continue;
            }
            if seen.insert(m.key()) {
                models.push(m);
            }
        }
        self.models = models;
        self.reconcile_selection();
    }

    /// 纠正 provider/model/effort：仅保留仍存在于目录、已允许且推理强度有效的当前选择；
    /// 否则清空三者，不留失效选择，也不自动选择其他模型。
    pub fn reconcile_selection(&mut self) {
        self.provider = self.provider.trim().to_string();
        self.model = self.model.trim().to_string();
        self.reasoning_effort = self.reasoning_effort.trim().to_string();
        let keep = self
            .selected_model()
            .map(|m| self.is_allowed(&m.provider, &m.model))
            .unwrap_or(false);
        if keep {
            self.normalize_effort();
            return;
        }
        self.provider.clear();
        self.model.clear();
        self.reasoning_effort.clear();
    }

    fn normalize_effort(&mut self) {
        let efforts = self.selected_model().map(|m| m.supported_efforts.clone()).unwrap_or_default();
        if efforts.is_empty() {
            self.reasoning_effort.clear();
        } else if !efforts.iter().any(|e| e == &self.reasoning_effort) {
            self.reasoning_effort = efforts[0].clone();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LlmConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub mode: LlmMode,
    #[serde(default)]
    pub dsh: DshConfig,
    #[serde(default = "default_base")]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_temp")]
    pub temperature: f64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// 可选 HTTP 代理（如 http://127.0.0.1:7890），为空则直连。
    #[serde(default)]
    pub proxy: String,
    /// 服务商预设：deepseek / openai / qwen / openrouter / siliconflow / ollama / custom。
    #[serde(default = "default_provider")]
    pub provider: String,
    /// 可选备用模型：主模型请求失败后自动用该模型重试（仅 API 模式）。
    #[serde(default)]
    pub fallback_model: String,
    /// 单模型失败重试次数（0-5，默认 2）（仅 API 模式）。
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    /// 单次请求超时秒数（10-300，默认 45）（仅 API 模式）。
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct LlmPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
}

pub fn presets() -> &'static [LlmPreset] {
    &[
        LlmPreset { id: "deepseek", label: "DeepSeek", base_url: "https://api.deepseek.com", default_model: "deepseek-flash" },
        LlmPreset { id: "openai", label: "OpenAI", base_url: "https://api.openai.com/v1", default_model: "gpt-4o-mini" },
        LlmPreset { id: "qwen", label: "通义千问", base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1", default_model: "qwen-plus" },
        LlmPreset { id: "openrouter", label: "OpenRouter", base_url: "https://openrouter.ai/api/v1", default_model: "deepseek/deepseek-chat" },
        LlmPreset { id: "siliconflow", label: "硅基流动", base_url: "https://api.siliconflow.cn/v1", default_model: "deepseek-ai/DeepSeek-V3" },
        LlmPreset { id: "ollama", label: "Ollama", base_url: "http://127.0.0.1:11434/v1", default_model: "qwen2.5:7b" },
    ]
}

fn default_enabled() -> bool {
    true
}
fn default_base() -> String {
    "https://api.deepseek.com".into()
}
fn default_model() -> String {
    "deepseek-flash".into()
}
fn default_temp() -> f64 {
    0.3
}
fn default_max_tokens() -> u32 {
    1600
}
fn default_provider() -> String {
    "deepseek".into()
}
fn default_retries() -> u32 {
    2
}
fn default_timeout() -> u64 {
    45
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: LlmMode::default(),
            dsh: DshConfig::default(),
            base_url: default_base(),
            api_key: String::new(),
            model: default_model(),
            temperature: default_temp(),
            max_tokens: default_max_tokens(),
            proxy: String::new(),
            provider: default_provider(),
            fallback_model: String::new(),
            max_retries: default_retries(),
            timeout_secs: default_timeout(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl LlmConfig {
    /// 仅修正空白的直连默认字段并规范化 DSH 配置；绝不整体替换 LlmConfig 或改变 mode。
    pub fn normalize(&mut self) {
        if self.base_url.trim().is_empty() {
            self.base_url = default_base();
        }
        if self.model.trim().is_empty() {
            self.model = default_model();
        }
        self.dsh.normalize_executable();
        self.dsh.reconcile_selection();
    }

    pub fn is_local_endpoint(&self) -> bool {
        let b = self.base_url.trim().to_lowercase();
        b.contains("127.0.0.1") || b.contains("localhost")
    }

    pub fn is_ready(&self) -> bool {
        if !self.enabled {
            return false;
        }
        match self.mode {
            LlmMode::Api => !self.model.trim().is_empty() && (!self.api_key.trim().is_empty() || self.is_local_endpoint()),
            LlmMode::Dsh => self.dsh.is_selection_valid(),
        }
    }

    pub fn not_ready_error(&self) -> String {
        match self.mode {
            LlmMode::Api => "LLM 未配置：请在设置中填写 API Key 与模型".into(),
            LlmMode::Dsh => {
                if !self.enabled {
                    "AI 已停用：请在 系统设置 → AI 模型 中启用并保存".into()
                } else if self.dsh.models.is_empty() {
                    "DSH 尚未发现模型：请在 系统设置 → AI 模型 中点击「刷新模型」并保存".into()
                } else if !self.dsh.models.iter().any(|m| self.dsh.is_allowed(&m.provider, &m.model)) {
                    "DSH 没有已启用模型：请在 系统设置 → AI 模型 中显式允许并选择模型后保存".into()
                } else {
                    "DSH 未选择有效模型或推理强度无效（模型可能被停用、已不在目录或尚未显式选择）：请在 系统设置 → AI 模型 中重新选择并保存".into()
                }
            }
        }
    }

    /// 简短后端品牌名（用于内联标签；API 模式按服务商预设显示）。
    pub fn short_label(&self) -> &'static str {
        match self.mode {
            LlmMode::Api => presets()
                .iter()
                .find(|p| p.id == self.provider.trim())
                .map(|p| p.label)
                .unwrap_or("API"),
            LlmMode::Dsh => "DSH",
        }
    }

    /// 报告/模式展示用引擎名（API 默认模型保持 `"DeepSeek V4 Flash"`，自定义模型返回实际模型名；DSH 返回 DSH 与来源/模型）。
    pub fn engine_label(&self) -> String {
        match self.mode {
            LlmMode::Api => {
                let m = self.model.trim();
                if m.is_empty() || (self.provider.trim() == "deepseek" && m == "deepseek-flash") {
                    "DeepSeek V4 Flash".into()
                } else {
                    m.to_string()
                }
            }
            LlmMode::Dsh => format!("DSH {}", self.dsh.selection_label()),
        }
    }

    /// 页面内联品牌标签：DSH 就绪/已选时带来源/模型，未选时保持简短品牌名。
    pub fn display_brand(&self) -> String {
        match self.mode {
            LlmMode::Api => self.short_label().to_string(),
            LlmMode::Dsh => {
                if self.dsh.model.trim().is_empty() { "DSH".into() } else { format!("DSH {}", self.dsh.selection_label()) }
            }
        }
    }

    /// 当前生效模型标识：API 返回直连 model（原样），DSH 返回 `provider/model`。
    pub fn model_label(&self) -> String {
        match self.mode {
            LlmMode::Api => self.model.clone(),
            LlmMode::Dsh => self.dsh.selection_label(),
        }
    }

    pub fn label(&self) -> String {
        match self.mode {
            LlmMode::Api => {
                if self.is_ready() {
                    format!("已接入 {} · {}（{}）", self.provider, self.model, self.base_url)
                } else {
                    "未配置 API Key".into()
                }
            }
            LlmMode::Dsh => {
                if self.is_ready() {
                    format!("已接入 DSH 套餐 {}", self.model_label())
                } else {
                    "DSH 套餐未就绪（请在 AI 模型设置中显式允许并选择模型后保存）".into()
                }
            }
        }
    }

    /// 应用服务商预设并覆盖 Base URL 与默认模型（仅修改 API 直连字段）。
    pub fn apply_preset(&mut self, id: &str) -> bool {
        if let Some(p) = presets().iter().find(|p| p.id == id) {
            self.provider = p.id.to_string();
            self.base_url = p.base_url.to_string();
            self.model = p.default_model.to_string();
            true
        } else {
            false
        }
    }

    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = key.into();
        self
    }

    pub fn with_proxy(mut self, proxy: &str) -> Self {
        self.proxy = proxy.to_string();
        self
    }

    fn post_for_model(&self, body: &serde_json::Value) -> Result<String, String> {
        if self.mode != LlmMode::Api {
            return Err("当前为 DSH 模式，已拒绝回退到付费 API HTTP 请求".into());
        }
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let client = HttpClient::new(Some(self.proxy.as_str()));
        let attempts = (self.max_retries.min(5) + 1) as usize;
        let timeout = self.timeout_secs.clamp(10, 300);
        let mut last_err = String::new();
        for attempt in 0..attempts {
            let mut req = client
                .raw_agent()
                .post(&url)
                .timeout(Duration::from_secs(timeout))
                .set("Content-Type", "application/json")
                .set("Referer", "https://github.com/yaoyue123/vernier");
            let key = self.api_key.trim();
            if !key.is_empty() {
                req = req.set("Authorization", &format!("Bearer {key}"));
            }
            match req.send_string(&body.to_string()) {
                Ok(resp) => {
                    let text = resp.into_string().map_err(|e| format!("LLM 响应读取失败: {e}"))?;
                    return parse_completion(&text);
                }
                Err(e) => {
                    let retryable = match &e {
                        ureq::Error::Status(code, _) => *code == 429 || *code >= 500,
                        ureq::Error::Transport(_) => true,
                    };
                    last_err = match e {
                        ureq::Error::Status(code, resp) => {
                            let body = resp.into_string().unwrap_or_default();
                            format!("HTTP {code}: {}", body.chars().take(200).collect::<String>())
                        }
                        ureq::Error::Transport(t) => format!("网络错误: {t}"),
                    };
                    if !retryable {
                        break;
                    }
                    if attempt + 1 < attempts {
                        let ms = 300u64.saturating_mul(1u64 << attempt.min(4));
                        std::thread::sleep(Duration::from_millis(ms));
                    }
                }
            }
        }
        Err(last_err)
    }

    fn post(&self, body: &serde_json::Value) -> Result<String, String> {
        if self.mode != LlmMode::Api {
            return Err("当前为 DSH 模式，已拒绝回退到付费 API HTTP 请求".into());
        }
        if !self.is_ready() {
            return Err(self.not_ready_error());
        }
        let primary = self.model.trim().to_string();
        let fallback = self.fallback_model.trim().to_string();
        let mut models = vec![primary.clone()];
        if !fallback.is_empty() && fallback != primary {
            models.push(fallback);
        }
        let mut last_err = String::new();
        for model in models {
            let mut payload = body.clone();
            payload["model"] = serde_json::json!(model);
            match self.post_for_model(&payload) {
                Ok(text) => return Ok(text),
                Err(e) => last_err = format!("{model}: {e}"),
            }
        }
        Err(format!("LLM 请求失败: {last_err}"))
    }

    fn dsh_query(
        &self,
        messages: &[ChatMessage],
        on_delta: Option<&mut dyn FnMut(&str)>,
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        if self.mode != LlmMode::Dsh {
            return Err("当前不是 DSH 模式".into());
        }
        // 后端强制校验：启用中、选择存在于目录、已显式允许、推理强度合法；无需 API Key。
        if !self.enabled || !self.dsh.is_selection_valid() {
            return Err(self.not_ready_error());
        }
        crate::dsh::query(&self.dsh, messages, on_delta, cancel)
    }

    /// 多轮对话（API 模式走 OpenAI `/chat/completions`，DSH 模式走 `dsh::query`）。
    pub fn chat(&self, messages: &[ChatMessage]) -> Result<String, String> {
        if self.mode == LlmMode::Dsh {
            return self.dsh_query(messages, None, &AtomicBool::new(false));
        }
        let body = serde_json::json!({
            "model": self.model,
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "messages": messages.iter().map(|m| serde_json::json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
        });
        self.post(&body)
    }

    /// 流式多轮对话：API 模式解析 OpenAI 兼容 SSE `data: {...}`，逐段回调 `on_delta`；`cancel` 置位可中止。
    /// 若服务端未返回 SSE 而是普通 JSON，则回退为整段输出。DSH 模式透传 `dsh::query`。
    pub fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        if self.mode == LlmMode::Dsh {
            return self.dsh_query(messages, Some(on_delta), cancel);
        }
        if self.mode != LlmMode::Api {
            return Err("当前非 API 模式，已拒绝付费 API HTTP 请求".into());
        }
        if !self.is_ready() {
            return Err(self.not_ready_error());
        }
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let client = HttpClient::new(Some(self.proxy.as_str()));
        let timeout = (self.timeout_secs.clamp(10, 300) * 2).max(60);
        let body = serde_json::json!({
            "model": self.model,
            "temperature": self.temperature,
            "max_tokens": self.max_tokens.max(4096),
            "stream": true,
            "messages": messages.iter().map(|m| serde_json::json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
        });
        let mut req = client
            .raw_agent()
            .post(&url)
            .timeout(Duration::from_secs(timeout))
            .set("Content-Type", "application/json")
            .set("Accept", "text/event-stream")
            .set("Referer", "https://github.com/yaoyue123/vernier");
        let key = self.api_key.trim();
        if !key.is_empty() {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }
        let resp = req.send_string(&body.to_string()).map_err(|e| match e {
            ureq::Error::Status(code, resp) => {
                let body = resp.into_string().unwrap_or_default();
                format!("HTTP {code}: {}", body.chars().take(200).collect::<String>())
            }
            ureq::Error::Transport(t) => format!("网络错误: {t}"),
        })?;
        let reader = resp.into_reader();
        let mut br = std::io::BufReader::new(reader);
        let mut full = String::new();
        let mut fallback = String::new();
        let mut saw_sse = false;
        let mut line = String::new();
        loop {
            line.clear();
            let n = br.read_line(&mut line).map_err(|e| format!("LLM 流读取失败: {e}"))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if let Some(data) = trimmed.strip_prefix("data:") {
                saw_sse = true;
                let data = data.trim();
                if data == "[DONE]" {
                    break;
                }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(data) {
                    if let Some(err) = v.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
                        return Err(format!("LLM API 错误: {err}"));
                    }
                    if let Some(delta) = v.pointer("/choices/0/delta/content").and_then(|v| v.as_str()) {
                        if !delta.is_empty() {
                            full.push_str(delta);
                            on_delta(delta);
                        }
                    }
                }
                if cancel.load(Ordering::Relaxed) {
                    return Ok(full);
                }
            } else if !trimmed.is_empty() && !trimmed.starts_with(':') && !trimmed.starts_with("event:") && !saw_sse {
                fallback.push_str(&line);
            }
        }
        if !saw_sse {
            if fallback.trim().is_empty() {
                return Err("LLM 响应为空".into());
            }
            let text = parse_completion(&fallback)?;
            on_delta(&text);
            return Ok(text);
        }
        if full.trim().is_empty() {
            return Err("LLM 响应缺少内容".into());
        }
        Ok(full)
    }

    /// 单轮 system+user 补全（按当前模式自动路由）。
    pub fn complete(&self, system: &str, user: &str) -> Result<String, String> {
        let messages = vec![
            ChatMessage { role: "system".into(), content: system.into() },
            ChatMessage { role: "user".into(), content: user.into() },
        ];
        self.chat(&messages)
    }

    /// 要求模型输出 JSON 并解析为强类型。DSH 模式通过系统提示追加严格 JSON 指令后复用 `extract_json` 解析。
    pub fn complete_json<T: serde::de::DeserializeOwned>(&self, system: &str, user: &str) -> Result<T, String> {
        if self.mode == LlmMode::Dsh {
            let system_json = format!(
                "{system}\n\n【输出要求】必须只输出合法 JSON（对象或数组），不要使用 Markdown 代码围栏，不要输出任何解释文字或注释。"
            );
            let messages = vec![
                ChatMessage { role: "system".into(), content: system_json },
                ChatMessage { role: "user".into(), content: user.into() },
            ];
            let text = self.chat(&messages)?;
            return parse_json_response(&text);
        }
        if self.mode != LlmMode::Api {
            return Err("当前非 API 模式，已拒绝付费 API HTTP 请求".into());
        }
        let messages = vec![
            ChatMessage { role: "system".into(), content: system.into() },
            ChatMessage { role: "user".into(), content: user.into() },
        ];
        let body = serde_json::json!({
            "model": self.model,
            "temperature": 0.1,
            "max_tokens": self.max_tokens,
            "response_format": {"type": "json_object"},
            "messages": messages.iter().map(|m| serde_json::json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
        });
        let text = self.post(&body)?;
        parse_json_response(&text)
    }

    /// 测试连接：发送一次轻量真实请求（只回复 OK），返回 `模式/模型 · 耗时ms · 回复摘要`。
    pub fn test_connection(&self) -> Result<String, String> {
        let start = std::time::Instant::now();
        let reply = self.complete("你是一个连接测试助手，只回复 OK。", "请回复 OK")?;
        Ok(format!("{} · {}ms · {}", self.model_label(), start.elapsed().as_millis(), reply.trim().chars().take(40).collect::<String>()))
    }
}

fn parse_json_response<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    let json_text = extract_json(text).ok_or_else(|| format!("LLM 未返回有效 JSON: {}", text.chars().take(200).collect::<String>()))?;
    serde_json::from_str(&json_text).map_err(|e| format!("LLM JSON 字段不匹配: {e}；内容: {}", json_text.chars().take(200).collect::<String>()))
}

fn parse_completion(text: &str) -> Result<String, String> {
    let json: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("LLM 响应解析失败: {e}"))?;
    if let Some(err) = json.get("error") {
        let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("未知错误");
        return Err(format!("LLM API 错误: {msg}"));
    }
    let content = json.pointer("/choices/0/message/content").and_then(|v| v.as_str()).unwrap_or("");
    let reasoning = json.pointer("/choices/0/message/reasoning_content").and_then(|v| v.as_str()).unwrap_or("");
    let out = if !content.trim().is_empty() { content.trim() } else { reasoning.trim() };
    if out.is_empty() {
        Err(format!("LLM 响应缺少内容: {}", text.chars().take(160).collect::<String>()))
    } else {
        Ok(out.to_string())
    }
}

/// 从可能带 ```json 围栏或说明文字的回复中提取 JSON 对象/数组。
pub fn extract_json(text: &str) -> Option<String> {
    // 用 serde_json 流式解析器从每个候选起点读取首个完整 JSON 值：
    // 自动尊重字符串内引号/转义括号，并在值结束后停下，不受后续说明文字影响。
    let mut tried = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch != '{' && ch != '[' {
            continue;
        }
        tried += 1;
        if tried > 128 {
            break;
        }
        let slice = &text[idx..];
        let mut stream = serde_json::Deserializer::from_str(slice).into_iter::<serde_json::Value>();
        if let Some(Ok(value)) = stream.next() {
            if value.is_object() || value.is_array() {
                let end = idx + stream.byte_offset();
                let candidate = text[idx..end].trim_end();
                if serde_json::from_str::<serde_json::Value>(candidate).is_ok() {
                    return Some(candidate.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_extraction_handles_fences_and_prose() {
        assert_eq!(extract_json("```json\n{\"a\":1}\n```").unwrap(), "{\"a\":1}");
        assert_eq!(extract_json("结果如下：{\"a\":1,\"b\":[2]} 以上").unwrap(), "{\"a\":1,\"b\":[2]}");
        assert!(extract_json("没有 JSON").is_none());
    }

    #[test]
    fn defaults_point_to_deepseek_v4_flash() {
        let c = LlmConfig::default();
        assert_eq!(c.model, "deepseek-flash");
        assert_eq!(c.base_url, "https://api.deepseek.com");
        assert_eq!(c.provider, "deepseek");
        assert!(!c.is_ready(), "未填写 Key 时不可用");
        assert!(c.clone().with_key("x").is_ready());
    }

    #[test]
    fn presets_apply_and_local_endpoint_needs_no_key() {
        let mut c = LlmConfig::default();
        assert!(c.apply_preset("ollama"));
        assert_eq!(c.base_url, "http://127.0.0.1:11434/v1");
        assert!(c.is_ready(), "本地 Ollama 无需 Key");
        assert!(c.apply_preset("qwen"));
        assert_eq!(c.model, "qwen-plus");
        assert!(!c.apply_preset("nope"));
    }

    #[test]
    fn parses_reasoning_content_when_content_empty() {
        let raw = r#"{"choices":[{"message":{"content":"","reasoning_content":"OK"}}]}"#;
        assert_eq!(parse_completion(raw).unwrap(), "OK");
    }
}
