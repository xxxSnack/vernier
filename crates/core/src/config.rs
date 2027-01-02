//! 应用配置与数据目录（便携优先：默认放在 exe 同目录 data/，可用 VERNIER_HOME 覆盖）。

use crate::llm::{DshConfig, LlmConfig};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    /// "dark" | "light" | "system"
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_watchlist")]
    pub watchlist: Vec<String>,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default = "default_port")]
    pub api_port: u16,
    #[serde(default = "default_true")]
    pub auto_start_api: bool,
    #[serde(default = "default_sensitivity")]
    pub sensitivity: String,
    #[serde(default = "default_cash")]
    pub initial_cash: f64,
    /// 可选 HTTP 代理（如 http://127.0.0.1:7890），空则直连。
    #[serde(default)]
    pub proxy: String,
    /// 实时行情自动刷新间隔（秒）。
    #[serde(default = "default_refresh")]
    pub refresh_secs: u64,
    /// 全市场历史 K 线保留天数（自然日，默认 365 天）。
    #[serde(default = "default_history_days")]
    pub history_days: u32,
    /// 最近浏览的股票代码（最新的在前）。
    #[serde(default)]
    pub recent_symbols: Vec<String>,
    /// 是否已完成首次启动引导（同步历史库后置为 true）。
    #[serde(default)]
    pub onboarding_done: bool,
    /// 红涨绿跌 / 绿涨红跌。
    #[serde(default = "default_true")]
    pub red_up: bool,
    /// 界面密度：compact | standard | comfortable。
    #[serde(default = "default_density")]
    pub density: String,
    /// 界面字体档位：small | medium | large。
    #[serde(default = "default_font_scale")]
    pub font_scale: String,
    /// 通知提醒总开关与分类开关（只影响触发时是否弹出提示，不影响规则与触发记录）。
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub notify_price: bool,
    #[serde(default = "default_true")]
    pub notify_ratio: bool,
    #[serde(default = "default_true")]
    pub notify_signal: bool,
    #[serde(default = "default_true")]
    pub notify_popup: bool,
    /// 独立 AI 助手（DSH 本地智能体卸载）开关：与 `llm.mode` 及旧 AI 助手完全独立，旧配置缺失为 false。
    #[serde(default)]
    pub dsh_agent_enabled: bool,
    /// 独立 AI 助手专用 DSH 模型配置；`None` 表示继承 `llm.dsh`，独立保存后优先使用且不改动旧 DSH 配置。
    #[serde(default)]
    pub dsh_agent_model: Option<DshConfig>,
    /// 告警 Webhook：可选推送到飞书 / 企业微信 / 钉钉 / 自定义服务。
    #[serde(default)]
    pub webhook_enabled: bool,
    #[serde(default = "default_webhook_kind")]
    pub webhook_kind: String,
    #[serde(default)]
    pub webhook_url: String,
}

fn default_theme() -> String {
    "light".into()
}
fn default_watchlist() -> Vec<String> {
    vec![
        "600519".into(),
        "000001".into(),
        "300750".into(),
        "002594".into(),
        "601318".into(),
        "000858".into(),
    ]
}
fn default_port() -> u16 {
    32170
}
fn default_true() -> bool {
    true
}
fn default_sensitivity() -> String {
    "standard".into()
}
fn default_cash() -> f64 {
    100_000.0
}
fn default_refresh() -> u64 {
    15
}
fn default_history_days() -> u32 {
    365
}
fn default_density() -> String {
    "standard".into()
}
fn default_font_scale() -> String {
    "medium".into()
}
fn default_webhook_kind() -> String {
    "feishu".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            watchlist: default_watchlist(),
            llm: LlmConfig::default(),
            api_port: default_port(),
            auto_start_api: true,
            sensitivity: default_sensitivity(),
            initial_cash: default_cash(),
            proxy: String::new(),
            refresh_secs: default_refresh(),
            history_days: default_history_days(),
            recent_symbols: Vec::new(),
            onboarding_done: false,
            red_up: true,
            density: default_density(),
            font_scale: default_font_scale(),
            notifications_enabled: true,
            notify_price: true,
            notify_ratio: true,
            notify_signal: true,
            notify_popup: true,
            dsh_agent_enabled: false,
            dsh_agent_model: None,
            webhook_enabled: false,
            webhook_kind: default_webhook_kind(),
            webhook_url: String::new(),
        }
    }
}

impl Settings {
    /// 独立 AI 助手使用的 DSH 配置：有独立保存的配置时优先使用，否则继承 `llm.dsh`。
    pub fn agent_dsh(&self) -> &DshConfig {
        self.dsh_agent_model.as_ref().unwrap_or(&self.llm.dsh)
    }

    pub fn is_dark(&self) -> bool {
        self.theme == "dark"
    }

    pub fn is_theme_dark(&self) -> bool {
        self.theme == "dark"
    }

    /// 字体档位缩放系数。
    pub fn font_scale_factor(&self) -> f32 {
        match self.font_scale.as_str() {
            "small" => 0.92,
            "large" => 1.08,
            _ => 1.0,
        }
    }

    /// 界面密度：紧凑 0.9 / 标准 1.0 / 舒适 1.1。
    pub fn density_factor(&self) -> f32 {
        match self.density.as_str() {
            "compact" => 0.92,
            "comfortable" => 1.06,
            _ => 1.0,
        }
    }

    /// 带代理配置的 LLM 配置（供工作流直接调用）。
    pub fn llm_with_proxy(&self) -> LlmConfig {
        let mut cfg = self.llm.clone();
        if cfg.proxy.trim().is_empty() {
            cfg.proxy = self.proxy.clone();
        }
        cfg
    }
}

/// 数据根目录：VERNIER_HOME > macOS Application Support > exe 同目录/data > 项目 data/。
/// macOS 打成 .app 后 exe 在 bundle 内，往 bundle 写数据会破坏签名且
/// /Applications 通常只读，故默认走 ~/Library/Application Support/Vernier/。
/// 开发模式（向上能找到 workspace 的 Cargo.toml）仍用项目 data/，方便调试。
pub fn data_dir() -> PathBuf {
    if let Ok(v) = std::env::var("VERNIER_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let in_workspace = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                let mut cur = exe.parent().map(|d| d.to_path_buf());
                while let Some(d) = cur {
                    if d.join("Cargo.toml").exists() && d.join("crates").exists() {
                        return Some(());
                    }
                    cur = d.parent().map(|p| p.to_path_buf());
                }
                None
            })
            .is_some();
        if !in_workspace {
            if let Ok(home) = std::env::var("HOME") {
                if !home.trim().is_empty() {
                    return PathBuf::from(home)
                        .join("Library")
                        .join("Application Support")
                        .join("Vernier");
                }
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("launcher.json").exists() {
                return dir.join("data");
            }
            let mut cur = Some(dir);
            while let Some(d) = cur {
                if d.join("Cargo.toml").exists() && d.join("crates").exists() {
                    return d.join("data");
                }
                cur = d.parent();
            }
            return dir.join("data");
        }
    }
    PathBuf::from("data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsh_agent_enabled_defaults_false_and_roundtrips_independently_from_llm_mode() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(!legacy.dsh_agent_enabled);
        assert!(!Settings::default().dsh_agent_enabled);

        let mut s = Settings::default();
        s.dsh_agent_enabled = true;
        s.llm.mode = crate::llm::LlmMode::Api;
        let encoded = serde_json::to_string(&s).unwrap();
        let decoded: Settings = serde_json::from_str(&encoded).unwrap();
        assert!(decoded.dsh_agent_enabled);
        assert_eq!(decoded.llm.mode, crate::llm::LlmMode::Api);
        assert!(decoded.dsh_agent_model.is_none());
    }

    #[test]
    fn dsh_agent_model_defaults_none_inherits_and_overrides_llm_dsh() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.dsh_agent_model.is_none());
        assert!(Settings::default().dsh_agent_model.is_none());

        let mut s = Settings::default();
        s.llm.mode = crate::llm::LlmMode::Dsh;
        s.llm.dsh.executable = "legacy-dsh".into();
        s.llm.dsh.provider = "legacy-provider".into();
        s.llm.dsh.model = "legacy-model".into();
        s.llm.dsh.reasoning_effort = "high".into();
        // 无独立配置时继承 llm.dsh。
        assert_eq!(s.agent_dsh(), &s.llm.dsh);
        assert_eq!(s.agent_dsh().executable, "legacy-dsh");
        assert_eq!(s.agent_dsh().model, "legacy-model");

        // 独立保存后优先使用，且不改变旧 llm.dsh / llm.mode / API Key。
        let mut independent = DshConfig::default();
        independent.executable = "agent-dsh".into();
        independent.provider = "agent-provider".into();
        independent.model = "agent-model".into();
        s.llm.api_key = "should-stay".into();
        s.dsh_agent_model = Some(independent.clone());
        assert_eq!(s.agent_dsh(), &independent);
        assert_eq!(s.llm.dsh.executable, "legacy-dsh");
        assert_eq!(s.llm.dsh.provider, "legacy-provider");
        assert_eq!(s.llm.dsh.model, "legacy-model");
        assert_eq!(s.llm.dsh.reasoning_effort, "high");
        assert_eq!(s.llm.mode, crate::llm::LlmMode::Dsh);
        assert_eq!(s.llm.api_key, "should-stay");

        let encoded = serde_json::to_string(&s).unwrap();
        let decoded: Settings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.dsh_agent_model.as_ref(), Some(&independent));
        assert_eq!(decoded.agent_dsh(), &independent);
        assert_eq!(decoded.llm.dsh, s.llm.dsh);
        assert_eq!(decoded.llm.mode, s.llm.mode);
        assert_eq!(decoded.llm.api_key, "should-stay");
    }
}
