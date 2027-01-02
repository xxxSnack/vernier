//! Vernier 核心库：领域模型、数据源、指标、选股、回测、RL、多智能体、深度研究、组合与复盘。
//!
//! 与 UI 完全解耦，可独立测试，也可被本地 REST/MCP 服务复用。

pub mod agent_assets;
pub mod agent_mcp;
pub mod agent_runtime;
pub mod agent_team;
pub mod agents;
pub mod ai;
pub mod alert;
pub mod api;
pub mod backtest;
pub mod calendar;
pub mod catalog;
pub mod config;
pub mod db;
pub mod decision;
pub mod dsh;
pub mod domain;
pub mod factor_eval;
pub mod factor_lab;
pub mod indicators;
pub mod journal;
pub mod llm;
pub mod kb;
pub mod notify;
pub mod offload;
pub mod optimizer;
pub mod portfolio;
pub mod providers;
pub mod research;
pub mod review;
pub mod rl;
pub mod schedule;
pub mod screener;
pub mod signal;
pub mod storage;
pub mod util;
pub mod workflows;
/// 查询 GitHub 最新 Release 标签（用于设置页检查更新）。
pub fn latest_release(proxy: &str) -> Result<String, String> {
    let client = providers::http::HttpClient::new(if proxy.trim().is_empty() { None } else { Some(proxy) });
    let v = client.get_json("https://api.github.com/repos/yaoyue123/vernier/releases/latest", None)?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "Release 响应缺少 tag_name".to_string())
}

#[cfg(test)]
pub mod fixtures;
