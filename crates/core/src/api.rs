//! 本地 REST + MCP 服务（go-stock / a-stock-data 的统一接口思路）。
//!
//! - 只监听 127.0.0.1，Bearer 或 X-API-Key 鉴权（/health 除外）
//! - REST：/api/v1/*，与 UI 共用 `workflows` 工作流
//! - MCP：POST /mcp，Streamable HTTP 风格 JSON-RPC 2.0（initialize / tools/list / tools/call）
//! - 默认只读：所有工具都是查询/计算，不提供写操作；令牌写入 data/local-api.json

use crate::catalog::{factor_catalog, tool_registry_for};
use crate::domain::*;
use crate::llm::LlmConfig;
use crate::providers::service::MarketService;
use crate::signal::Sensitivity;
use crate::storage::{LocalApiInfo, Store};
use crate::workflows;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 启动本地服务，返回实际绑定的端口与令牌。
pub fn start_api(service: Arc<MarketService>, store: Arc<Store>) -> Result<LocalApiInfo, String> {
    let settings = store.settings();
    let (_pref, token) = store.ensure_api_token();
    let preferred = settings.api_port.max(1024);
    let mut listener = None;
    let mut port = preferred;
    for offset in 0..20u16 {
        let p = preferred.saturating_add(offset);
        if let Ok(l) = TcpListener::bind(("127.0.0.1", p)) {
            listener = Some(l);
            port = p;
            break;
        }
    }
    let listener = match listener {
        Some(l) => l,
        None => {
            let l = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("端口绑定失败: {e}"))?;
            port = l.local_addr().map_err(|e| e.to_string())?.port();
            l
        }
    };
    let info = LocalApiInfo {
        port,
        token: token.clone(),
        read_only: true,
        started_at: crate::util::now_str(),
    };
    store.save_local_api_info(&info);
    let svc = service;
    let st = store;
    let tok = token;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let svc = svc.clone();
            let st = st.clone();
            let tok = tok.clone();
            std::thread::spawn(move || {
                let _ = handle_connection(stream, &svc, &st, &tok);
            });
        }
    });
    Ok(info)
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn handle_connection(mut stream: TcpStream, svc: &Arc<MarketService>, store: &Arc<Store>, token: &str) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 256 * 1024 {
            return respond_json(stream, 413, &json!({"error": "request too large"}));
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, query_str) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (target.clone(), ""),
    };
    let query: Vec<(String, String)> = query_str
        .split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| match kv.split_once('=') {
            Some((k, v)) => (k.to_string(), url_decode(v)),
            None => (kv.to_string(), String::new()),
        })
        .collect();
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let content_len = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(4 * 1024 * 1024);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[header_end..(header_end + content_len).min(buf.len())].to_vec();
    let req = Request { method, path, query, headers, body };

    if req.path != "/health" && req.path != "/" {
        let auth_ok = req
            .header("authorization")
            .map(|v| v.trim().strip_prefix("Bearer ").map(|t| t.trim() == token).unwrap_or(false))
            .unwrap_or(false)
            || req.header("x-api-key").map(|v| v.trim() == token).unwrap_or(false);
        if !auth_ok {
            return respond_json(
                stream,
                401,
                &json!({"error": "Authentication required", "hint": "Authorization: Bearer <token>；令牌位于 data/local-api.json"}),
            );
        }
    }

    let (status, value) = route(&req, svc, store);
    respond_json(stream, status, &value)
}

fn route(req: &Request, svc: &Arc<MarketService>, store: &Arc<Store>) -> (u16, Value) {
    let path = req.path.trim_end_matches('/');
    if path == "/health" || path.is_empty() {
        return (
            200,
            json!({
                "app": "vernier",
                "status": "ok",
                "version": VERSION,
                "real_data_only": true,
                "providers": svc.provider_names(),
                "read_only": true,
                "time": crate::util::now_str(),
            }),
        );
    }
    if path == "/mcp" {
        if req.method != "POST" {
            return (405, json!({"error": "POST required"}));
        }
        return handle_mcp(&req.body, svc, store);
    }
    if path == "/api/v1/tools" {
        let tools = tool_registry_for(&store.settings().llm);
        return (200, json!({"count": tools.len(), "tools": tools}));
    }
    if path == "/api/v1/strategies" {
        return (200, json!(crate::backtest::strategy_catalog()));
    }
    if path == "/api/v1/factors" {
        let factors: Vec<Value> = factor_catalog()
            .into_iter()
            .map(|(n, c, d)| json!({"name": n, "category": c, "description": d}))
            .collect();
        return (200, json!({"count": factors.len(), "factors": factors}));
    }
    let args = || -> Value {
        if !req.body.is_empty() {
            if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
                if v.is_object() {
                    return v;
                }
            }
        }
        let mut map = serde_json::Map::new();
        for (k, v) in &req.query {
            map.insert(k.clone(), Value::String(v.clone()));
        }
        Value::Object(map)
    };
    let (tool, status) = match (req.method.as_str(), path) {
        ("GET", "/api/v1/quote") => ("quote", 200),
        ("GET", "/api/v1/kline") => ("kline", 200),
        ("GET", "/api/v1/intraday") => ("intraday", 200),
        ("GET", "/api/v1/ticks") => ("ticks", 200),
        ("GET", "/api/v1/auction") => ("auction", 200),
        ("GET", "/api/v1/northbound") => ("northbound", 200),
        ("GET", "/api/v1/margin") => ("margin", 200),
        ("GET", "/api/v1/indices") => ("indices", 200),
        ("GET", "/api/v1/market/snapshot") | ("GET", "/api/v1/market_snapshot") | ("GET", "/api/v1/universe") => ("market_snapshot", 200),
        ("GET", "/api/v1/limit_up") => ("limit_up", 200),
        ("GET", "/api/v1/limit_pools") => ("limit_pools", 200),
        ("GET", "/api/v1/themes") => ("themes", 200),
        ("GET", "/api/v1/boards") => ("boards", 200),
        ("GET", "/api/v1/flow") | ("GET", "/api/v1/money_flow") => ("money_flow", 200),
        ("GET", "/api/v1/lhb") => ("lhb", 200),
        ("GET", "/api/v1/news") => ("news", 200),
        ("GET", "/api/v1/fast_news") => ("fast_news", 200),
        ("GET", "/api/v1/announcements") => ("announcements", 200),
        ("GET", "/api/v1/reports") => ("reports", 200),
        ("GET", "/api/v1/f10") => ("f10", 200),
        ("GET", "/api/v1/pit_financials") => ("pit_financials", 200),
        ("GET", "/api/v1/search") => ("search", 200),
        ("GET", "/api/v1/data/status") => ("data_status", 200),
        ("GET", "/api/v1/indicators") => ("indicators", 200),
        ("GET", "/api/v1/signal") => ("signal", 200),
        ("GET", "/api/v1/dashboard") => ("dashboard", 200),
        ("GET", "/api/v1/screen") | ("POST", "/api/v1/screen") => ("screen", 200),
        ("POST", "/api/v1/screen/ai") | ("GET", "/api/v1/screen/ai") => ("screen_ai", 200),
        ("POST", "/api/v1/nl_screen") | ("GET", "/api/v1/nl_screen") => ("nl_screen", 200),
        ("POST", "/api/v1/backtest") | ("GET", "/api/v1/backtest") => ("backtest", 200),
        ("POST", "/api/v1/walk_forward") | ("GET", "/api/v1/walk_forward") => ("walk_forward", 200),
        ("GET", "/api/v1/factor_research") | ("POST", "/api/v1/factor_research") => ("factor_research", 200),
        ("POST", "/api/v1/rl") | ("GET", "/api/v1/rl") => ("rl", 200),
        ("POST", "/api/v1/agents") | ("GET", "/api/v1/agents") => ("agents", 200),
        ("POST", "/api/v1/research") | ("GET", "/api/v1/research") => ("research", 200),
        ("GET", "/api/v1/review") => ("review", 200),
        ("GET", "/api/v1/factor_lab") => ("factor_lab", 200),
        ("GET", "/api/v1/factor_eval") => ("factor_eval", 200),
        ("GET", "/api/v1/portfolio") => ("portfolio", 200),
        ("GET", "/api/v1/portfolio_optimize") | ("POST", "/api/v1/portfolio_optimize") => ("portfolio_optimize", 200),
        ("GET", "/api/v1/journal") => ("journal", 200),
        ("GET", "/api/v1/performance") => ("performance", 200),
        ("GET", "/api/v1/alerts") => ("alerts", 200),
        ("GET", "/api/v1/schedules") => ("schedules", 200),
        ("GET", "/api/v1/kb/search") | ("GET", "/api/v1/kb_search") => ("kb_search", 200),
        ("POST", "/api/v1/kb/answer") | ("GET", "/api/v1/kb/answer") | ("POST", "/api/v1/kb_answer") | ("GET", "/api/v1/kb_answer") => ("kb_answer", 200),
        ("POST", "/api/v1/kb/sync") | ("GET", "/api/v1/kb/sync") => ("kb_sync", 200),
        ("POST", "/api/v1/ai/chat") | ("GET", "/api/v1/ai/chat") => ("ai_chat", 200),
        ("POST", "/api/v1/ai/nl_screen") | ("GET", "/api/v1/ai/nl_screen") => ("ai_nl_screen", 200),
        ("POST", "/api/v1/ai/stock_comment") | ("GET", "/api/v1/ai/stock_comment") => ("ai_stock_comment", 200),
        ("POST", "/api/v1/ai/review_comment") | ("GET", "/api/v1/ai/review_comment") => ("ai_review_comment", 200),
        ("POST", "/api/v1/ai/portfolio_comment") | ("GET", "/api/v1/ai/portfolio_comment") => ("ai_portfolio_comment", 200),
        ("GET", "/api/v1/ai/status") => ("ai_status", 200),
        ("POST", "/api/v1/ai/test") => ("ai_test", 200),
        _ => return (404, json!({"error": "not found", "path": req.path})),
    };
    let a = args();
    match dispatch_tool(tool, &a, svc, store) {
        Ok(v) => (status, v),
        Err(e) => (400, json!({"error": e})),
    }
}

fn handle_mcp(body: &[u8], svc: &Arc<MarketService>, store: &Arc<Store>) -> (u16, Value) {
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return (400, json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}})),
    };
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    if id.is_none() && method.starts_with("notifications/") {
        return (202, json!({}));
    }
    let ok = |result: Value| -> (u16, Value) {
        (200, json!({"jsonrpc": "2.0", "id": id.clone().unwrap_or(Value::Null), "result": result}))
    };
    let err = |code: i64, msg: String| -> (u16, Value) {
        (200, json!({"jsonrpc": "2.0", "id": id.clone().unwrap_or(Value::Null), "error": {"code": code, "message": msg}}))
    };
    match method {
        "initialize" => ok(json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "vernier", "version": VERSION},
            "instructions": "A股投研统一工具：行情/指标/信号/选股/回测/RL/多智能体/深度研究/组合/复盘"
        })),
        "ping" => ok(json!({})),
        "tools/list" => {
            let llm_cfg = store.settings().llm;
            let tools: Vec<Value> = tool_registry_for(&llm_cfg)
                .into_iter()
                .map(|t| {
                    let mut props = serde_json::Map::new();
                    for p in &t.params {
                        props.insert(p.clone(), json!({"type": "string", "description": p}));
                    }
                    json!({
                        "name": t.name,
                        "description": format!("[{}] {}", t.domain, t.description),
                        "inputSchema": {"type": "object", "properties": props}
                    })
                })
                .collect();
            ok(json!({"tools": tools}))
        }
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match dispatch_tool(&name, &args, svc, store) {
                Ok(v) => {
                    let text = serde_json::to_string(&v).unwrap_or_default();
                    ok(json!({"content": [{"type": "text", "text": text}], "isError": false}))
                }
                Err(e) => ok(json!({"content": [{"type": "text", "text": e}], "isError": true})),
            }
        }
        _ => err(-32601, format!("Method not found: {method}")),
    }
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    match args.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn arg_bool(args: &Value, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.as_str(), "1" | "true" | "yes" | "on"),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

fn arg_u32(args: &Value, key: &str, default: u32) -> u32 {
    match args.get(key) {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(default as u64) as u32,
        Some(Value::String(s)) => s.parse().unwrap_or(default),
        _ => default,
    }
}

fn parse_sensitivity(args: &Value) -> Sensitivity {
    match arg_str(args, "sensitivity").unwrap_or_default().to_lowercase().as_str() {
        "sensitive" | "敏感" => Sensitivity::Sensitive,
        "strict" | "严格" => Sensitivity::Strict,
        _ => Sensitivity::Standard,
    }
}

fn parse_period(args: &Value) -> Period {
    match arg_str(args, "period").unwrap_or_default().to_lowercase().as_str() {
        "weekly" | "week" | "周" => Period::Weekly,
        "monthly" | "month" | "月" => Period::Monthly,
        "5m" | "m5" | "5min" | "5分" => Period::Min5,
        "15m" | "m15" | "15min" | "15分" => Period::Min15,
        "30m" | "m30" | "30min" | "30分" => Period::Min30,
        "60m" | "m60" | "60min" | "60分" | "1h" => Period::Min60,
        _ => Period::Daily,
    }
}

fn code_or_default(args: &Value, store: &Store) -> String {
    arg_str(args, "code")
        .or_else(|| arg_str(args, "symbol"))
        .or_else(|| arg_str(args, "codes").and_then(|c| c.split(',').next().map(|s| s.to_string())))
        .or_else(|| store.settings().watchlist.first().cloned())
        .unwrap_or_else(|| "600519".into())
}

fn llm_from(args: &Value, store: &Store) -> Option<LlmConfig> {
    if args.get("use_llm").is_some() && !arg_bool(args, "use_llm") {
        return None;
    }
    let cfg = store.settings().llm_with_proxy();
    if cfg.is_ready() {
        Some(cfg)
    } else {
        None
    }
}

fn confirm_bool(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(_) => arg_bool(args, key),
    }
}

/// 统一工具分发：REST、MCP 与 UI 文档共用。
pub fn dispatch_tool(name: &str, args: &Value, svc: &Arc<MarketService>, store: &Arc<Store>) -> Result<Value, String> {
    let settings = store.settings();
    let snippet = |list: Vec<StockSnapshot>, limit: usize| -> Vec<Value> {
        list.into_iter()
            .take(limit)
            .map(|s| json!({
                "symbol": s.symbol, "name": s.name, "price": s.price, "change_pct": s.change_pct, "amount": s.amount, "turnover": s.turnover,
                "volume_ratio": s.volume_ratio, "pe": s.pe, "pb": s.pb, "market_cap": s.market_cap, "change_60d": s.change_60d,
                "industry": s.industry, "main_net": s.main_net, "st": s.st
            }))
            .collect()
    };
    match name {
        "health" => Ok(json!({
            "app": "vernier", "status": "ok", "version": VERSION,
            "real_data_only": true, "providers": svc.provider_names(),
            "time": crate::util::now_str()
        })),
        "data_status" => Ok(json!({"sources": svc.data_status(), "providers": svc.provider_names()})),
        "quote" => {
            let codes: Vec<String> = match arg_str(args, "codes") {
                Some(c) => c.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                None => match arg_str(args, "code") {
                    Some(c) => vec![c],
                    None => settings.watchlist.clone(),
                },
            };
            let quotes = svc.quotes(&codes)?;
            Ok(json!({"count": quotes.len(), "quotes": quotes}))
        }
        "kline" => {
            let code = code_or_default(args, store);
            let bars = svc.kline(&code, parse_period(args), arg_u32(args, "limit", 250) as usize)?;
            Ok(json!({"code": code, "count": bars.len(), "bars": bars, "source": "eastmoney/tencent 前复权"}))
        }
        "intraday" => {
            let code = code_or_default(args, store);
            Ok(json!(svc.intraday(&code)?))
        }
        "ticks" => {
            let code = code_or_default(args, store);
            let limit = arg_u32(args, "limit", 100).clamp(1, 2000) as usize;
            Ok(json!(svc.ticks(&code, limit)?))
        }
        "auction" => {
            let code = code_or_default(args, store);
            Ok(json!(svc.auction(&code)?))
        }
        "northbound" => Ok(json!(svc.northbound()?)),
        "margin" => {
            let market = svc.margin_summary()?;
            if let Some(code) = arg_str(args, "code").or_else(|| arg_str(args, "symbol")) {
                Ok(json!({"market": market, "stock": svc.margin_stock(&code)?}))
            } else {
                Ok(json!({"market": market}))
            }
        }
        "indices" => Ok(json!({"indices": svc.indices()?})),
        "market_snapshot" => {
            let list = svc.universe()?;
            let limit = arg_u32(args, "limit", 100).clamp(1, 6000) as usize;
            let up = list.iter().filter(|s| s.change_pct > 0.0).count();
            let down = list.iter().filter(|s| s.change_pct < 0.0).count();
            let amount: f64 = list.iter().map(|s| s.amount).sum();
            let mut sorted = list.clone();
            sorted.sort_by(|a, b| b.amount.partial_cmp(&a.amount).unwrap_or(std::cmp::Ordering::Equal));
            Ok(json!({"count": list.len(), "up": up, "down": down, "amount": amount, "snippet": snippet(sorted, limit)}))
        }
        "limit_up" => Ok(json!({"stocks": svc.limit_pools()?.limit_up})),
        "limit_pools" => Ok(json!(svc.limit_pools()?)),
        "themes" => Ok(json!({"themes": svc.themes()?})),
        "boards" => {
            let kind = arg_str(args, "kind").unwrap_or_default();
            let mut boards = svc.boards()?;
            if !kind.is_empty() {
                boards.retain(|b| b.kind == kind);
            }
            Ok(json!({"count": boards.len(), "boards": boards}))
        }
        "money_flow" => {
            let code = code_or_default(args, store);
            Ok(json!(svc.money_flow(&code)?))
        }
        "lhb" => {
            let date = arg_str(args, "date");
            Ok(json!({"items": svc.lhb(date.as_deref())?}))
        }
        "news" => {
            let code = arg_str(args, "code").or_else(|| arg_str(args, "symbol"));
            Ok(json!({"news": svc.news(code.as_deref())?}))
        }
        "fast_news" => Ok(json!({"news": svc.fast_news()?})),
        "announcements" => {
            let code = arg_str(args, "code").or_else(|| arg_str(args, "symbol"));
            Ok(json!({"announcements": svc.announcements(code.as_deref())?}))
        }
        "reports" => {
            let code = arg_str(args, "code");
            let kind = arg_str(args, "kind").unwrap_or_else(|| if code.is_some() { "stock".into() } else { "industry".into() });
            Ok(json!({"kind": kind, "reports": svc.reports(code.as_deref(), &kind)?}))
        }
        "f10" => {
            let code = code_or_default(args, store);
            Ok(json!(svc.f10(&code)?))
        }
        "pit_financials" => {
            let code = code_or_default(args, store);
            let limit = arg_u32(args, "limit", 12).clamp(1, 60) as usize;
            let force = confirm_bool(args, "force", false);
            let reports = svc.pit_financials(&code, force)?;
            let date = arg_str(args, "date");
            let asof = match date {
                Some(d) => svc.pit_asof(&code, &d)?,
                None => reports.first().cloned(),
            };
            Ok(json!({"code": code, "count": reports.len(), "reports": reports.into_iter().take(limit).collect::<Vec<_>>(), "asof": asof}))
        }
        "search" => {
            let q = arg_str(args, "q").or_else(|| arg_str(args, "query")).unwrap_or_default();
            Ok(json!({"results": svc.search_stocks(&q)?}))
        }
        "indicators" => {
            let code = code_or_default(args, store);
            let kline = svc.kline(&code, Period::Daily, 260)?;
            let ind = crate::indicators::compute_snapshot(&kline);
            Ok(json!({"code": code, "indicators": ind, "bars": kline.len()}))
        }
        "signal" => {
            let code = code_or_default(args, store);
            let ctx = svc.stock_context(&code, parse_sensitivity(args))?;
            Ok(json!({"code": code, "signal": ctx.signal}))
        }
        "dashboard" => {
            let code = code_or_default(args, store);
            let ctx = svc.stock_context(&code, parse_sensitivity(args))?;
            Ok(json!({"code": code, "dashboard": ctx.dashboard, "signal": ctx.signal, "fundamentals": ctx.fundamentals}))
        }
        "screen" => {
            let strategy = arg_str(args, "strategy").unwrap_or_else(|| "balanced_alpha".into());
            let (picks, summary) = workflows::screen_live(svc, &strategy)?;
            Ok(json!({"summary": summary, "picks": picks}))
        }
        "screen_ai" => {
            let strategy = arg_str(args, "strategy").unwrap_or_else(|| "balanced_alpha".into());
            let cfg = settings.llm_with_proxy();
            let (picks, summary) = workflows::screen_live_ai(svc, &cfg, &strategy)?;
            Ok(json!({"summary": summary, "picks": picks, "llm_model": cfg.model_label(), "llm_mode": cfg.mode.as_str()}))
        }
        "nl_screen" | "ai_nl_screen" => {
            let query = arg_str(args, "query").or_else(|| arg_str(args, "q")).unwrap_or_default();
            let rerank = confirm_bool(args, "ai_rerank", true);
            let (plan, picks, summary) = crate::ai::nl_screen(svc, &settings, &query, rerank)?;
            Ok(json!({"plan": plan, "summary": summary, "picks": picks}))
        }
        "strategies" => Ok(json!(crate::backtest::strategy_catalog())),
        "factors" => {
            let f: Vec<Value> = factor_catalog().into_iter().map(|(n, c, d)| json!({"name": n, "category": c, "description": d})).collect();
            Ok(json!({"count": f.len(), "factors": f}))
        }
        "factor_lab" => {
            let code = code_or_default(args, store);
            let ctx = svc.stock_context(&code, parse_sensitivity(args))?;
            let rows = crate::factor_lab::compute_factors(&ctx);
            Ok(json!({"code": code, "name": ctx.quote.name, "count": rows.len(), "factors": rows}))
        }
        "factor_eval" => {
            let use_watch = matches!(arg_str(args, "dataset").unwrap_or_default().as_str(), "watchlist" | "自选");
            let pool = arg_u32(args, "liquid_count", 20) as usize;
            let horizon = arg_u32(args, "horizon", 5) as usize;
            let rep = workflows::factor_eval_live(svc, &settings.watchlist, use_watch, pool, horizon)?;
            Ok(json!(rep))
        }
        "factor_research" => {
            let use_watch = matches!(arg_str(args, "dataset").unwrap_or_default().as_str(), "watchlist" | "自选");
            let pool = arg_u32(args, "liquid_count", 20) as usize;
            let horizon = arg_u32(args, "horizon", 5) as usize;
            let rep = workflows::factor_research_live(svc, store, &settings.watchlist, use_watch, pool, horizon)?;
            Ok(json!(rep))
        }
        "backtest" => {
            let strategy = arg_str(args, "strategy").unwrap_or_else(|| "vq01".into());
            let use_watch = matches!(arg_str(args, "dataset").unwrap_or_default().as_str(), "watchlist" | "自选");
            let liquid = arg_u32(args, "liquid_count", 12) as usize;
            let cash = arg_str(args, "initial_cash").and_then(|s| s.parse::<f64>().ok()).unwrap_or(settings.initial_cash);
            let cfg = BacktestConfig { strategy_id: strategy, initial_cash: cash, ..Default::default() };
            let rep = workflows::backtest_live(svc, &cfg, &settings.watchlist, use_watch, liquid)?;
            Ok(json!(rep))
        }
        "walk_forward" => {
            let strategy = arg_str(args, "strategy").unwrap_or_else(|| "vq01".into());
            let use_watch = matches!(arg_str(args, "dataset").unwrap_or_default().as_str(), "watchlist" | "自选");
            let liquid = arg_u32(args, "liquid_count", 12) as usize;
            let windows = arg_u32(args, "windows", 4) as usize;
            let cash = arg_str(args, "initial_cash").and_then(|s| s.parse::<f64>().ok()).unwrap_or(settings.initial_cash);
            let cfg = BacktestConfig { strategy_id: strategy, initial_cash: cash, ..Default::default() };
            let rep = workflows::walk_forward_live(svc, &cfg, &settings.watchlist, use_watch, liquid, windows)?;
            Ok(json!(rep))
        }
        "rl" => {
            let episodes = arg_u32(args, "episodes", 50);
            let use_watch = matches!(arg_str(args, "dataset").unwrap_or_default().as_str(), "watchlist" | "自选");
            let rep = workflows::rl_live(svc, episodes as usize, &settings.watchlist, use_watch)?;
            Ok(json!(rep))
        }
        "review" => {
            let snap = workflows::review_live(svc)?;
            Ok(json!(snap))
        }
        "agents" => {
            let code = code_or_default(args, store);
            let llm = llm_from(args, store);
            let out = workflows::agents_live(svc, store, &code, parse_sensitivity(args), llm.as_ref())?;
            Ok(json!(out))
        }
        "research" => {
            let code = code_or_default(args, store);
            let llm = llm_from(args, store);
            let out = workflows::research_live(svc, store, &code, parse_sensitivity(args), llm.as_ref())?;
            Ok(json!(out))
        }
        "portfolio" => {
            let ledger = store.ledger(settings.initial_cash);
            let check = workflows::portfolio_live(svc, &ledger)?;
            Ok(json!({"ledger": check.ledger, "metrics": check.metrics, "scenarios": check.scenarios, "notes": check.notes}))
        }
        "portfolio_optimize" => {
            let mode = arg_str(args, "mode").unwrap_or_else(|| "holdings".into());
            let max_weight = arg_str(args, "max_weight").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.35).clamp(0.05, 1.0);
            let penalty = arg_str(args, "turnover_penalty").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.02).clamp(0.0, 1.0);
            Ok(json!(workflows::optimize_live(svc, store, &mode, max_weight, penalty)?))
        }
        "journal" => {
            let data = store.journal();
            let playbook = crate::journal::playbook_stats(&data.entries);
            let sentiment = crate::journal::sentiment_stats(&data.entries);
            Ok(json!({"entries": data.entries, "verifications": data.verifications, "playbook_stats": playbook, "sentiment_stats": sentiment}))
        }
        "performance" => {
            let stats = workflows::performance_live(svc, store);
            Ok(json!(stats))
        }
        "alerts" => Ok(json!({"rules": store.alerts(), "events": store.alert_events()})),
        "schedules" => Ok(json!({"tasks": store.schedules()})),
        "kb_search" => {
            let q = arg_str(args, "query").or_else(|| arg_str(args, "q")).ok_or_else(|| "缺少 query 参数".to_string())?;
            let limit = arg_u32(args, "limit", 6).clamp(1, 20) as usize;
            let kb = store.kb()?;
            Ok(json!({"stats": kb.stats()?, "hits": kb.search(&q, limit)?}))
        }
        "kb_answer" => {
            let q = arg_str(args, "query").or_else(|| arg_str(args, "q")).ok_or_else(|| "缺少 query 参数".to_string())?;
            let kb = store.kb()?;
            let llm = llm_from(args, store);
            Ok(json!(crate::kb::answer(&kb, llm.as_ref(), &q)?))
        }
        "kb_sync" => {
            let code = code_or_default(args, store);
            let chunks = workflows::kb_sync_symbol_live(svc, store, &code)?;
            Ok(json!({"code": code, "chunks": chunks, "stats": store.kb()?.stats()?}))
        }
        "ai_chat" => {
            let msg = arg_str(args, "message").or_else(|| arg_str(args, "query")).or_else(|| arg_str(args, "q")).ok_or_else(|| "缺少 message 参数".to_string())?;
            let mut history = store.chat();
            history.push(crate::ai::ChatTurn { role: "user".into(), content: msg, time: crate::util::now_str() });
            let reply = crate::ai::chat(svc, &settings, &history)?;
            let llm_cfg = settings.llm_with_proxy();
            Ok(json!({"reply": reply, "model": llm_cfg.model_label(), "mode": llm_cfg.mode.as_str(), "time": crate::util::now_str()}))
        }
        "ai_stock_comment" => {
            let code = code_or_default(args, store);
            Ok(json!({"code": code, "comment": crate::ai::stock_comment(svc, &settings, &code)?}))
        }
        "ai_review_comment" => Ok(json!({"comment": crate::ai::review_comment(svc, &settings)?})),
        "ai_portfolio_comment" => {
            let ledger = store.ledger(settings.initial_cash);
            Ok(json!({"comment": crate::ai::portfolio_comment(svc, &settings, &ledger)?}))
        }
        "ai_status" => {
            let llm_cfg = settings.llm_with_proxy();
            Ok(json!({
                "ready": llm_cfg.is_ready(),
                "enabled": llm_cfg.enabled,
                "model": llm_cfg.model_label(),
                "mode": llm_cfg.mode.as_str(),
                "dsh_agent_enabled": settings.dsh_agent_enabled,
                "dsh_agent_ready": settings.agent_dsh().is_selection_valid(),
                "dsh_agent_model": settings.agent_dsh().selection_label(),
            }))
        }
        "ai_test" => {
            let llm_cfg = settings.llm_with_proxy();
            let ready = llm_cfg.is_ready();
            let model = llm_cfg.model_label();
            let mode = llm_cfg.mode.as_str();
            Ok(json!({"ready": ready, "model": model, "mode": mode, "result": crate::ai::test_llm(&settings)?}))
        }
        other => Err(format!("未知工具：{other}")),
    }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn respond_json(mut stream: TcpStream, status: u16, value: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Response",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    let _ = stream.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::llm::{DshModel, LlmMode};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static API_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_store(tag: &str, settings: &Settings) -> (PathBuf, Arc<Store>, Arc<MarketService>) {
        let seq = API_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "vernier-api-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(Store::new(&dir));
        store.save_settings(settings);
        let svc = Arc::new(MarketService::new(None, &dir));
        (dir, store, svc)
    }

    #[test]
    fn get_ai_status_is_read_only_and_never_triggers_llm_request() {
        // 1) Api mode with a listener on a dead loopback port that would fail any HTTP request
        let mut api_settings = Settings::default();
        api_settings.llm.mode = LlmMode::Api;
        api_settings.llm.base_url = "http://127.0.0.1:1".into();
        api_settings.llm.api_key = "fake-not-used-key".into();
        api_settings.llm.model = "deepseek-flash".into();
        api_settings.llm.max_retries = 0;
        let (dir1, store1, svc1) = temp_store("status-api", &api_settings);
        let req = Request {
            method: "GET".into(),
            path: "/api/v1/ai/status".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let (status, body) = route(&req, &svc1, &store1);
        assert_eq!(status, 200);
        assert_eq!(body.get("ready").and_then(Value::as_bool), Some(true));
        assert_eq!(body.get("mode").and_then(Value::as_str), Some("api"));
        assert_eq!(body.get("model").and_then(Value::as_str), Some("deepseek-flash"));
        assert_eq!(body.get("dsh_agent_enabled").and_then(Value::as_bool), Some(false));
        assert!(body.get("result").is_none(), "ai/status must not run test_llm");
        let _ = std::fs::remove_dir_all(&dir1);

        // 2) Dsh mode with independent agent model configured
        let mut dsh_settings = Settings::default();
        dsh_settings.llm.mode = LlmMode::Dsh;
        dsh_settings.llm.dsh.provider = "opencode-go".into();
        dsh_settings.llm.dsh.model = "deepseek-v4.1-flash".into();
        dsh_settings
            .llm
            .dsh
            .models
            .push(DshModel::new("opencode-go", "deepseek-v4.1-flash", vec![]));
        dsh_settings
            .llm
            .dsh
            .allowed
            .insert("opencode-go/deepseek-v4.1-flash".into(), true);
        dsh_settings.dsh_agent_enabled = true;
        let (dir2, store2, svc2) = temp_store("status-dsh", &dsh_settings);
        let (status2, body2) = route(&req, &svc2, &store2);
        assert_eq!(status2, 200);
        assert_eq!(body2.get("ready").and_then(Value::as_bool), Some(true));
        assert_eq!(body2.get("mode").and_then(Value::as_str), Some("dsh"));
        assert_eq!(
            body2.get("model").and_then(Value::as_str),
            Some("opencode-go/deepseek-v4.1-flash")
        );
        assert_eq!(body2.get("dsh_agent_enabled").and_then(Value::as_bool), Some(true));
        assert_eq!(body2.get("dsh_agent_ready").and_then(Value::as_bool), Some(true));
        assert_eq!(
            body2.get("dsh_agent_model").and_then(Value::as_str),
            Some("opencode-go/deepseek-v4.1-flash")
        );
        let _ = std::fs::remove_dir_all(&dir2);
    }
}
