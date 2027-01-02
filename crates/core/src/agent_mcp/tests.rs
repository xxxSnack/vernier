//! Agent MCP 协议、权限、参数校验、只读审计与新增工具测试。

use super::*;
use crate::domain::*;
use crate::fixtures::{demo_bars, sample_stock_context};
use crate::providers::service::MarketService;
use crate::storage::{JournalData, LedgerData, Store};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

struct TempEnv {
    base: PathBuf,
    market: PathBuf,
    store_path: PathBuf,
}

impl TempEnv {
    fn new(tag: &str) -> Self {
        let seq = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "vernier_agent_mcp_{tag}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let market = base.join("market");
        let store_path = base.join("store");
        fs::create_dir_all(&market).unwrap();
        Self {
            base,
            market,
            store_path,
        }
    }

    fn service(&self) -> Arc<MarketService> {
        Arc::new(MarketService::new(None, &self.market))
    }

    fn store(&self) -> Arc<Store> {
        Arc::new(Store::new(&self.store_path))
    }

    fn start(&self) -> (Server, Arc<MarketService>, Arc<Store>) {
        let svc = self.service();
        let store = self.store();
        let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
        (server, svc, store)
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

struct HttpResponse {
    status: u16,
    head: String,
    body: String,
}

impl HttpResponse {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| {
            panic!(
                "响应不是合法 JSON（{}）：{}；body={:?}",
                e, self.status, self.body
            )
        })
    }
}

fn send_raw(addr: SocketAddr, raw: &[u8]) -> HttpResponse {
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("连接临时 MCP 服务失败");
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = stream.write_all(raw);
    let _ = stream.flush();
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    assert!(!response.is_empty(), "服务未返回任何 HTTP 响应");
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((head, body)) => (head.to_string(), body.to_string()),
        None => (text, String::new()),
    };
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("无法解析 HTTP 状态行：{head:?}"));
    HttpResponse { status, head, body }
}

fn post_request(addr: SocketAddr, target: &str, token: Option<&str>, body: &[u8]) -> HttpResponse {
    let mut raw = format!(
        "POST {target} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    )
    .into_bytes();
    if let Some(token) = token {
        raw.extend_from_slice(format!("Authorization: Bearer {token}\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    raw.extend_from_slice(body);
    send_raw(addr, &raw)
}

fn get_request(addr: SocketAddr, target: &str, token: Option<&str>) -> HttpResponse {
    let mut raw =
        format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n").into_bytes();
    if let Some(token) = token {
        raw.extend_from_slice(format!("Authorization: Bearer {token}\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    send_raw(addr, &raw)
}

fn rpc_request(
    addr: SocketAddr,
    token: Option<&str>,
    method: &str,
    id: Value,
    params: Value,
) -> (u16, Value) {
    let mut body = json!({"jsonrpc": "2.0", "method": method});
    if !id.is_null() {
        body["id"] = id;
    }
    if !params.is_null() {
        body["params"] = params;
    }
    let response = post_request(
        addr,
        "/mcp",
        token,
        serde_json::to_string(&body).unwrap().as_bytes(),
    );
    let value = if response.body.trim().is_empty() {
        Value::Null
    } else {
        response.json()
    };
    (response.status, value)
}

fn initialize(addr: SocketAddr, token: &str) -> Value {
    let (status, value) = rpc_request(
        addr,
        Some(token),
        "initialize",
        json!(1),
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "agent-mcp-tests", "version": "0.1"}
        }),
    );
    assert_eq!(status, 200);
    value
}

fn call_tool(addr: SocketAddr, token: &str, id: u64, name: &str, arguments: Value) -> Value {
    let (status, response) = rpc_request(
        addr,
        Some(token),
        "tools/call",
        json!(id),
        json!({"name": name, "arguments": arguments}),
    );
    assert_eq!(status, 200, "tools/call HTTP 状态应保持 200：{response}");
    response
}

fn tool_payload(response: &Value) -> Value {
    assert_eq!(
        response["result"]["isError"], false,
        "工具应成功但返回错误：{response}"
    );
    assert_eq!(response["result"]["content"][0]["type"], "text");
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("缺少文本结果");
    assert!(
        text.len() <= super::limit::MAX_RESPONSE_BYTES,
        "文本结果超出上限：{}",
        text.len()
    );
    serde_json::from_str(text).unwrap_or_else(|e| panic!("工具结果不是合法 JSON：{e}；{text}"))
}

fn tool_error_text(response: &Value) -> String {
    assert!(
        response.get("error").is_none(),
        "工具级错误不得变成 JSON-RPC 协议错误：{response}"
    );
    assert_eq!(
        response["result"]["isError"], true,
        "工具应返回 isError:true：{response}"
    );
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn tree_snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        if !dir.exists() {
            return;
        }
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                out.push((format!("{rel}/"), Vec::new()));
                walk(&path, root, out);
            } else {
                out.push((rel, fs::read(&path).unwrap_or_default()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

fn granted_all(server: &Server, addr: SocketAddr) -> (String, Grant) {
    let names = server.tool_names();
    let grant = server.grant(&names).unwrap();
    let token = grant.token().to_string();
    assert_eq!(grant.url(), format!("http://{addr}/mcp"));
    (token, grant)
}

#[test]
fn tool_catalog_is_positive_allowlist_of_41_safe_tools() {
    let names = tool_names();
    assert_eq!(names.len(), 41);
    assert_eq!(names, schema::tool_names());
    for required in [
        "chip",
        "data_brief",
        "stock_context",
        "agent_memory",
        "kb_search",
        "strategies",
        "factors",
    ] {
        assert!(
            names.iter().any(|name| name == required),
            "缺少安全工具 {required}"
        );
    }
    for forbidden in [
        "screen_ai",
        "nl_screen",
        "factor_research",
        "agents",
        "research",
        "performance",
        "kb_answer",
        "kb_sync",
        "ai_chat",
        "ai_nl_screen",
        "ai_stock_comment",
        "ai_review_comment",
        "ai_portfolio_comment",
        "ai_test",
        "sync_history",
        "clear_disk_cache",
        "server_eval",
        "portfolio",
        "portfolio_optimize",
        "journal",
        "alerts",
        "schedules",
    ] {
        assert!(
            !names.iter().any(|name| name == forbidden),
            "禁止的工具出现在安全清单：{forbidden}"
        );
        assert!(
            schema::spec_for(forbidden).is_none(),
            "禁止的工具仍有 schema：{forbidden}"
        );
    }
}

#[test]
fn protocol_grant_scope_authentication_and_shutdown() {
    let env = TempEnv::new("protocol");
    let (server, _svc, _store) = env.start();
    let addr = server.local_addr();
    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);
    assert_eq!(server.inner.url, format!("http://{addr}/mcp"));
    assert_eq!(server.tool_names(), tool_names());

    // 未知/写/LLM/同步类工具在授权阶段直接拒绝，不创建凭据。
    for forbidden in [
        "ai_chat",
        "kb_sync",
        "sync_history",
        "clear_disk_cache",
        "performance",
        "agents",
        "research",
        "factor_research",
        "screen_ai",
        "ai_test",
        "portfolio",
        "portfolio_optimize",
        "journal",
        "alerts",
        "schedules",
        "unknown_tool",
        "../health",
        "http://127.0.0.1:32170/mcp",
    ] {
        assert!(
            server.grant(&[forbidden.to_string()]).is_err(),
            "禁止授权 {forbidden}"
        );
    }
    assert!(server.inner.lock_state().grants.is_empty());

    // 空授权等于无工具；无效凭据 401 且不泄露工具或数据。
    let empty = server.grant(&[]).unwrap();
    assert_eq!(empty.token().len(), 64);
    assert!(empty.token().bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(!empty.url().contains(empty.token()));
    let (status, list) = rpc_request(addr, Some(empty.token()), "tools/list", json!(2), json!({}));
    assert_eq!(status, 200);
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 0);
    let empty_call = call_tool(addr, empty.token(), 3, "health", json!({}));
    assert!(tool_error_text(&empty_call).contains("未授权"));
    drop(empty);
    assert!(server.inner.lock_state().grants.is_empty());

    let (status, body) = rpc_request(addr, None, "initialize", json!(4), json!({}));
    assert_eq!(status, 401);
    assert!(body.to_string().contains("Authentication required"));
    assert!(!body.to_string().contains("health"));
    let missing = post_request(addr, "/mcp", None, b"{}");
    assert_eq!(missing.status, 401);
    assert!(missing.head.contains("WWW-Authenticate: Bearer"));
    let bad = post_request(addr, "/mcp", Some(&"0".repeat(64)), b"{}");
    assert_eq!(bad.status, 401);
    assert!(!bad.body.contains("health"));
    let basic = send_raw(
        addr,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Basic dXNlcjpwYXNz\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        )
        .as_bytes(),
    );
    assert_eq!(basic.status, 401);
    let duplicate_auth = send_raw(
        addr,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer a\r\nAuthorization: Bearer b\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        )
        .as_bytes(),
    );
    assert_eq!(duplicate_auth.status, 401);

    // 角色只能缩小授权：重复授权去重，发现与执行使用同一清单。
    let narrow = server
        .grant(&["strategies".into(), "health".into(), "health".into()])
        .unwrap();
    let (status, list) = rpc_request(
        addr,
        Some(narrow.token()),
        "tools/list",
        json!(5),
        json!({}),
    );
    assert_eq!(status, 200);
    let listed: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec!["health", "strategies"]);
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    let health = call_tool(addr, narrow.token(), 6, "health", json!({}));
    let health_payload = tool_payload(&health);
    assert_eq!(health_payload["status"], "ok");
    assert_eq!(health_payload["read_only"], true);
    assert_eq!(health_payload["scope"], "agent");
    let denied = call_tool(addr, narrow.token(), 7, "factors", json!({}));
    assert!(tool_error_text(&denied).contains("未授权"));

    // 协议：initialize 协商固定版本，discover 返回 -32601 触发回退，通知返回空 202。
    let init = initialize(addr, narrow.token());
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(init["result"]["serverInfo"]["name"], SERVER_NAME);
    assert_eq!(
        init["result"]["capabilities"]["tools"]["listChanged"],
        false
    );
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("不可信")
    );
    let (status, discover) = rpc_request(
        addr,
        Some(narrow.token()),
        "server/discover",
        json!(8),
        json!({"protocolVersion": "2026-07-28"}),
    );
    assert_eq!(status, 200);
    assert_eq!(discover["error"]["code"], -32601);
    let notify_body = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let notify = post_request(
        addr,
        "/mcp",
        Some(narrow.token()),
        serde_json::to_string(&notify_body).unwrap().as_bytes(),
    );
    assert_eq!(notify.status, 202);
    assert!(notify.body.is_empty(), "通知响应体必须为空");
    let (status, pong) = rpc_request(addr, Some(narrow.token()), "ping", json!(9), Value::Null);
    assert_eq!(status, 200);
    assert_eq!(pong["result"], json!({}));

    // 仅 POST /mcp；GET 与其它路径均不可用。
    let get_mcp = get_request(addr, "/mcp", Some(narrow.token()));
    assert_eq!(get_mcp.status, 405);
    assert!(get_mcp.head.contains("Allow: POST"));
    let other_path = post_request(addr, "/health", Some(narrow.token()), b"{}");
    assert_eq!(other_path.status, 404);
    let other_get = get_request(addr, "/api/v1/health", None);
    assert_eq!(other_get.status, 404);
    let query_path = post_request(addr, "/mcp?x=1", Some(narrow.token()), b"{}");
    assert_eq!(query_path.status, 404);

    // 令牌随机且一次性撤销；关闭服务撤销全部授权并退出监听。
    let second = server.grant(&["health".into()]).unwrap();
    assert_ne!(narrow.token(), second.token());
    assert_eq!(server.inner.lock_state().grants.len(), 2);
    let second_token = second.token().to_string();
    drop(second);
    assert_eq!(server.inner.lock_state().grants.len(), 1);
    let (revoked_status, revoked) = rpc_request(
        addr,
        Some(&second_token),
        "tools/call",
        json!(10),
        json!({"name": "health", "arguments": {}}),
    );
    assert_eq!(revoked_status, 401);
    assert_eq!(revoked["error"], "Authentication required");
    assert!(revoked.get("result").is_none());
    assert_eq!(
        post_request(addr, "/mcp", Some(&second_token), b"{}").status,
        401
    );

    let inner = Arc::clone(&server.inner);
    let port = addr.port();
    drop(server);
    assert!(inner.lock_state().grants.is_empty());
    assert!(inner.lock_state().closed);
    assert!(inner.shutdown.load(Ordering::SeqCst));
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err(),
        "监听端口 {port} 应已退出"
    );
    assert!(!env.store_path.join("local-api.json").exists());
    assert!(!env.store_path.join("dsh-agent").exists());
    assert!(!env.store_path.join("dsh-runtime").exists());
}

#[test]
fn http_limits_reject_oversized_and_malformed_requests() {
    let env = TempEnv::new("limits");
    let (server, _svc, _store) = env.start();
    let addr = server.local_addr();
    let grant = server.grant(&["health".into()]).unwrap();
    let token = grant.token().to_string();

    let malformed = post_request(addr, "/mcp", Some(&token), b"{not-json");
    assert_eq!(malformed.status, 400);
    assert_eq!(malformed.json()["error"]["code"], -32700);
    let invalid = post_request(addr, "/mcp", Some(&token), b"[]");
    assert_eq!(invalid.status, 400);
    assert_eq!(invalid.json()["error"]["code"], -32600);

    let too_large = send_raw(
        addr,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_BODY_BYTES + 1
        )
        .as_bytes(),
    );
    assert_eq!(too_large.status, 413);

    let missing_length = send_raw(
        addr,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(missing_length.status, 411);

    let chunked = send_raw(
        addr,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(chunked.status, 400);

    let oversized_header = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nX-Big: {}\r\nConnection: close\r\n\r\n",
        "a".repeat(MAX_HEADER_BYTES + 128)
    );
    let too_large_head = send_raw(addr, oversized_header.as_bytes());
    assert_eq!(too_large_head.status, 431);

    // 未授权请求在读取/解析请求体前被拒绝。
    let unauth_bad = post_request(addr, "/mcp", None, b"{not-json");
    assert_eq!(unauth_bad.status, 401);
    assert!(!unauth_bad.body.contains("health"));

    // 并发连接数达到上限后拒绝新连接，不无限占用线程。
    let mut idle = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        idle.push(stream);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while server.inner.connections.load(Ordering::SeqCst) < MAX_CONNECTIONS
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        server.inner.connections.load(Ordering::SeqCst),
        MAX_CONNECTIONS
    );
    let busy = post_request(addr, "/mcp", Some(&token), b"{}");
    assert_eq!(busy.status, 503);
    drop(idle);
}

#[test]
fn tools_call_rejects_malformed_types_ranges_unknown_fields_and_paths() {
    let env = TempEnv::new("validation");
    let (server, _svc, _store) = env.start();
    let addr = server.local_addr();
    let (token, _grant) = granted_all(&server, addr);
    let _init = initialize(addr, &token);

    let (status, list) = rpc_request(addr, Some(&token), "tools/list", json!(1), json!({}));
    assert_eq!(status, 200);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 41);
    let listed: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    for required in [
        "chip",
        "data_brief",
        "stock_context",
        "agent_memory",
        "kb_search",
    ] {
        assert!(listed.contains(&required));
    }
    for private in [
        "portfolio",
        "portfolio_optimize",
        "journal",
        "alerts",
        "schedules",
    ] {
        assert!(!listed.contains(&private), "泄露私人数据工具：{private}");
        assert!(schema::spec_for(private).is_none());
    }
    for tool in tools {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let schema_text = tool["inputSchema"].to_string();
        assert!(
            !schema_text.contains("watchlist") && !schema_text.contains("\"dataset\""),
            "工具 schema 不得暴露自选/数据集私有入口：{tool}"
        );
    }
    let required_tools: Vec<&str> = tools
        .iter()
        .filter(|tool| {
            tool["inputSchema"]
                .get("required")
                .and_then(Value::as_array)
                .map(|required| !required.is_empty())
                .unwrap_or(false)
        })
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(required_tools.contains(&"quote"));
    assert!(required_tools.contains(&"stock_context"));

    // 未授权/未知/写/LLM/同步工具都返回工具级 isError:true。
    for name in [
        "not_a_tool",
        "ai_chat",
        "kb_sync",
        "performance",
        "agents",
        "research",
        "factor_research",
        "screen_ai",
        "ai_test",
        "sync_history",
        "clear_disk_cache",
        "portfolio",
        "portfolio_optimize",
        "journal",
        "alerts",
        "schedules",
        "server/discover",
        "../health",
        "http://127.0.0.1:32170/mcp",
    ] {
        let response = call_tool(addr, &token, 2, name, json!({}));
        let text = tool_error_text(&response);
        assert!(
            text.contains("未授权") || text.contains("不存在"),
            "工具 {name} 应被拒绝：{text}"
        );
    }

    // tools/call 结构畸形也返回工具级错误。
    for params in [
        json!([]),
        json!({"arguments": {}}),
        json!({"name": 1, "arguments": {}}),
        json!({"name": "", "arguments": {}}),
        json!({"name": "health", "arguments": []}),
        json!({"name": "health", "arguments": null}),
        json!({"name": "health", "arguments": {}, "extra": 1}),
    ] {
        let (status, response) = rpc_request(addr, Some(&token), "tools/call", json!(3), params);
        assert_eq!(status, 200);
        let text = tool_error_text(&response);
        assert!(
            text.contains("错误"),
            "畸形 tools/call 应返回错误文本：{text}"
        );
    }

    let cases: Vec<(&str, Value, &str)> = vec![
        ("health", json!({"extra": 1}), "未知参数"),
        ("quote", json!({"codes": "600519"}), "数组"),
        ("quote", json!({"codes": []}), "1-20"),
        ("quote", json!({"codes": ["600519", "600519"]}), "重复"),
        (
            "quote",
            json!({"codes": (0..21).map(|i| format!("{i:06}")).collect::<Vec<_>>()}),
            "1-20",
        ),
        ("quote", json!({"codes": ["../../secret"]}), "6 位"),
        (
            "quote",
            json!({"codes": ["http://127.0.0.1:32170/mcp"]}),
            "6 位",
        ),
        (
            "kline",
            json!({"code": "600519", "period": "yearly"}),
            "必须为",
        ),
        ("kline", json!({"code": "600519", "limit": 1}), "范围"),
        ("kline", json!({"code": "600519", "limit": 251}), "范围"),
        ("kline", json!({"code": "600519", "limit": 1.5}), "整数"),
        ("kline", json!({"code": "C:\\secret\\file"}), "6 位"),
        (
            "intraday",
            json!({"code": "600519", "force": true}),
            "未知参数",
        ),
        ("lhb", json!({"date": "2026-02-30"}), "日期"),
        ("lhb", json!({"date": "2025-02-29"}), "日期"),
        ("lhb", json!({"date": "2026-13-01"}), "日期"),
        ("lhb", json!({"date": "../2026-12-31"}), "日期"),
        (
            "pit_financials",
            json!({"code": "600519", "date": "2026-02-30"}),
            "日期",
        ),
        (
            "pit_financials",
            json!({"code": "600519", "date": "2025-02-29"}),
            "日期",
        ),
        (
            "pit_financials",
            json!({"code": "600519", "date": "2026-13-01"}),
            "日期",
        ),
        ("search", json!({}), "缺少必填"),
        ("search", json!({"q": "   "}), "长度"),
        ("screen", json!({"strategy": "drop_table"}), "未知选股策略"),
        (
            "screen",
            json!({"strategy": "../etc/passwd"}),
            "未知选股策略",
        ),
        (
            "backtest",
            json!({"strategy": "unknown_strategy"}),
            "未知回测策略",
        ),
        ("factor_eval", json!({"dataset": "watchlist"}), "未知参数"),
        ("backtest", json!({"dataset": "watchlist"}), "未知参数"),
        ("walk_forward", json!({"dataset": "watchlist"}), "未知参数"),
        ("rl", json!({"dataset": "watchlist"}), "未知参数"),
        (
            "reports",
            json!({"code": "600519", "kind": "blog"}),
            "必须为",
        ),
        ("reports", json!({"kind": "stock"}), "需要提供 code"),
        (
            "reports",
            json!({"kind": "stock", "code": "../../secret"}),
            "6 位",
        ),
        (
            "stock_context",
            json!({"code": "600519", "sensitivity": "aggressive"}),
            "必须为",
        ),
        (
            "stock_context",
            json!({"code": "file:///etc/passwd"}),
            "6 位",
        ),
        (
            "data_brief",
            json!({"code": "600519", "url": "http://127.0.0.1:32170/mcp"}),
            "未知参数",
        ),
        (
            "chip",
            json!({"code": "600519", "path": "/etc/passwd"}),
            "未知参数",
        ),
        (
            "pit_financials",
            json!({"code": "600519", "force": true}),
            "未知参数",
        ),
        ("agent_memory", json!({}), "至少提供 `code` 或 `query`"),
        ("agent_memory", json!({"limit": 0}), "至少提供 `code` 或 `query`"),
        (
            "agent_memory",
            json!({"code": "600519", "limit": 0}),
            "范围",
        ),
        (
            "agent_memory",
            json!({"code": "600519", "limit": 21}),
            "范围",
        ),
        (
            "agent_memory",
            json!({"code": "600519", "query": "x", "extra": 1}),
            "未知参数",
        ),
        ("agent_memory", json!({"code": "../../secret"}), "6 位"),
        ("agent_memory", json!({"query": ""}), "长度"),
    ];
    for (idx, (tool, args, expected)) in cases.into_iter().enumerate() {
        let response = call_tool(addr, &token, 100 + idx as u64, tool, args);
        let text = tool_error_text(&response);
        assert!(
            text.contains(expected),
            "工具 {tool} 应包含错误提示 {expected:?}，实际：{text}"
        );
    }

    // 所有声明必填字段的工具都必须先校验必填，不得落入网络/磁盘访问。
    for (idx, tool) in required_tools.iter().enumerate() {
        let response = call_tool(addr, &token, 300 + idx as u64, tool, json!({}));
        let text = tool_error_text(&response);
        assert!(
            text.contains("缺少必填"),
            "工具 {tool} 应在缺参时拒绝，实际：{text}"
        );
    }

    // 所有 41 个工具都必须拒绝未知字段，防止静默忽略或注入额外参数。
    for (idx, tool) in listed.iter().enumerate() {
        let response = call_tool(
            addr,
            &token,
            400 + idx as u64,
            tool,
            json!({"__unexpected_field__": true}),
        );
        let text = tool_error_text(&response);
        assert!(
            text.contains("未知参数"),
            "工具 {tool} 应拒绝未知字段，实际：{text}"
        );
    }

    // 非法 params 不得影响正常工具调用。
    let ok = call_tool(addr, &token, 999, "health", json!({}));
    assert_eq!(tool_payload(&ok)["status"], "ok");
}

#[test]
fn new_tool_builders_have_expected_fields_gaps_and_truncation_notices() {
    let ctx = sample_stock_context();

    // chip：计算字段与样本不足缺口。
    let bars = demo_bars("600519", 120);
    let chip = super::handlers::build_chip_value("600519", &bars).unwrap();
    assert_eq!(chip["code"], "600519");
    assert_eq!(chip["bars"], 120);
    assert!(chip["chip"]["profit_ratio"].is_number());
    assert!(chip["chip"]["avg_cost"].as_f64().unwrap() > 0.0);
    assert!(!chip["chip"]["histogram"].as_array().unwrap().is_empty());
    assert!(chip["gaps"].as_array().unwrap().is_empty());
    let thin = demo_bars("600519", 30);
    let thin_chip = super::handlers::build_chip_value("600519", &thin).unwrap();
    assert!(thin_chip["gaps"][0].as_str().unwrap().contains("60"));
    assert!(super::handlers::build_chip_value("600519", &bars[..1]).is_err());

    // data_brief：正常摘要与超长截断提示。
    let raw = crate::agents::data_brief(&ctx);
    let brief = super::handlers::build_data_brief_value("600519", &raw);
    assert_eq!(brief["code"], "600519");
    assert_eq!(brief["truncated"], false);
    assert!(brief["brief"].as_str().unwrap().contains("贵州茅台"));
    assert!(brief.get("notice").is_none());
    let huge = "贵州茅台".repeat(3000);
    let clipped = super::handlers::build_data_brief_value("600519", &huge);
    assert_eq!(clipped["truncated"], true);
    assert!(clipped["notice"].as_str().unwrap().contains("截断"));
    assert!(clipped["brief"].as_str().unwrap().contains("截断"));
    assert!(clipped["brief"].as_str().unwrap().chars().count() < huge.chars().count());
    let clipped_final = super::handlers::finalize_result(clipped);
    assert!(
        serde_json::to_string(&clipped_final).unwrap().len() <= super::limit::MAX_RESPONSE_BYTES
    );
    assert!(
        serde_json::to_string(&clipped_final)
            .unwrap()
            .contains("截断")
    );
    // agents::data_brief 内部 12000 字节静默裁剪也必须被识别并显式提示。
    let inner_cut = "贵州茅台".repeat(1000);
    assert_eq!(inner_cut.len(), 12_000);
    assert!(inner_cut.chars().count() < super::limit::MAX_BRIEF_CHARS);
    let inner_value = super::handlers::build_data_brief_value("600519", &inner_cut);
    assert_eq!(inner_value["truncated"], true);
    assert!(inner_value["brief"].as_str().unwrap().contains("截断"));
    assert!(inner_value["notice"].as_str().unwrap().contains("截断"));

    // stock_context：完整投影、缺口声明、超大章节裁剪与总长度上限。
    let projected = super::handlers::build_stock_context_value("600519", "标准", &ctx);
    assert_eq!(projected["code"], "600519");
    assert_eq!(projected["sensitivity"], "标准");
    assert_eq!(projected["quote"]["symbol"], "600519");
    assert!(projected["bars"]["count"].as_u64().unwrap() >= 260);
    assert_eq!(projected["bars"]["recent"].as_array().unwrap().len(), 20);
    assert_eq!(projected["truncated"], true);
    let sections: Vec<&str> = projected["truncated_sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert!(sections.contains(&"bars"));
    let gaps: Vec<&str> = projected["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert!(gaps.iter().any(|g| g.contains("分时数据缺失")));
    assert!(gaps.iter().any(|g| g.contains("公告数据缺失")));
    assert!(projected["notice"].as_str().unwrap().contains("截断"));
    let projected_final = super::handlers::finalize_result(projected);
    assert!(
        serde_json::to_string(&projected_final).unwrap().len() <= super::limit::MAX_RESPONSE_BYTES
    );

    // 极端大上下文必须返回合法 JSON、限制在 32KiB 内并带截断提示。
    let mut huge_ctx = ctx;
    huge_ctx.news = (0..40)
        .map(|i| NewsItem {
            title: format!("外部新闻标题 {} {}", i, "贵州茅台".repeat(30)),
            summary: "这是外部不可信资讯内容".repeat(200),
            source: "fixture".into(),
            time: "2026-12-23 12:00:00".into(),
            url: "https://example.invalid/news".into(),
            symbol: Some("600519".into()),
        })
        .collect();
    huge_ctx.bars = demo_bars("600519", 640);
    let huge_value = super::handlers::build_stock_context_value("600519", "标准", &huge_ctx);
    let finalized = super::handlers::finalize_result(huge_value);
    let serialized = serde_json::to_string(&finalized).unwrap();
    assert!(
        serialized.len() <= super::limit::MAX_RESPONSE_BYTES,
        "len={}",
        serialized.len()
    );
    assert!(serialized.contains("截断"));
    let parsed: Value = serde_json::from_str(&serialized).unwrap();
    assert!(parsed.is_object());
}

fn seed_memory_store(store: &Store) {
    let long_reflection = "高估值与基本面兑现需要持续跟踪。".repeat(120);
    store.save_decisions(&[
        DecisionRecord {
            date: "2020-01-01".into(),
            symbol: "600519".into(),
            name: "贵州茅台".into(),
            rating: "增持".into(),
            price: 1500.0,
            forward_5d_return: None,
            alpha_5d: None,
            resolved_date: None,
            reflection: long_reflection,
        },
        DecisionRecord {
            date: "2026-12-20".into(),
            symbol: "000001".into(),
            name: "平安银行".into(),
            rating: "持有".into(),
            price: 11.2,
            forward_5d_return: Some(1.5),
            alpha_5d: Some(0.3),
            resolved_date: Some("2026-12-27".into()),
            reflection: "另一只股票的记录不应出现在 600519 查询中".into(),
        },
    ]);
    let mut analysis = AgentAnalysis {
        symbol: "600519".into(),
        name: "贵州茅台".into(),
        generated_at: "2026-12-21 10:00:00".into(),
        mode: "multi".into(),
        quality_grade: "A".into(),
        ..Default::default()
    };
    analysis.final_decision.summary = "历史分析摘要。".repeat(150);
    analysis.final_decision.rating = "增持".into();
    analysis.final_decision.confidence = "中".into();
    store.save_agents(&analysis);
    let other = AgentAnalysis {
        symbol: "000001".into(),
        name: "平安银行".into(),
        generated_at: "2026-12-22 10:00:00".into(),
        mode: "multi".into(),
        final_decision: Verdict {
            rating: "持有".into(),
            summary: "不应出现在 600519 记忆".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    store.save_agents(&other);
    let kb = store.kb().unwrap();
    kb.ingest(
        "research_report",
        "贵州茅台 深度研究",
        "600519",
        "2026-12-22",
        "贵州茅台 2026 年 ROE 保持高位，经营现金流稳定，渠道库存处于合理区间。",
    )
    .unwrap();
}

#[test]
fn agent_memory_and_kb_search_read_existing_records_without_settlement_or_writes() {
    let env = TempEnv::new("memory");
    let store = env.store();
    seed_memory_store(&store);
    let svc = env.service();
    let before = tree_snapshot(&env.base);
    let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
    assert_eq!(
        before,
        tree_snapshot(&env.base),
        "监听器启动不得写入业务或数据文件"
    );
    let addr = server.local_addr();
    let grant = server
        .grant(&["agent_memory".into(), "kb_search".into()])
        .unwrap();
    let token = grant.token();

    let response = call_tool(
        addr,
        token,
        1,
        "agent_memory",
        json!({"code": "600519", "query": "茅台 ROE", "limit": 1}),
    );
    let memory = tool_payload(&response);
    assert_eq!(memory["code"], "600519");
    assert_eq!(memory["decisions_total"], 1);
    assert_eq!(memory["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(memory["decisions"][0]["symbol"], "600519");
    assert_eq!(memory["decisions"][0]["outcome"], "尚未结算");
    assert_eq!(memory["decisions"][0]["forward_5d_return"], Value::Null);
    assert_eq!(memory["decisions"][0]["resolved_date"], Value::Null);
    assert!(
        memory["decisions"][0]["reflection"]
            .as_str()
            .unwrap()
            .contains("…")
    );
    assert_eq!(memory["analyses_total"], 1);
    assert_eq!(memory["analyses"].as_array().unwrap().len(), 1);
    assert_eq!(memory["analyses"][0]["symbol"], "600519");
    assert!(
        memory["analyses"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("…")
    );
    assert_eq!(memory["kb_status"], "ok");
    assert_eq!(memory["kb_hits"].as_array().unwrap().len(), 1);
    assert_eq!(memory["truncated"], true);
    assert!(memory["notice"].as_str().unwrap().contains("截断"));
    let serialized = memory.to_string();
    assert!(!serialized.contains("000001"));
    assert!(!serialized.contains("另一只股票"));
    assert!(!serialized.contains("不应出现在"));

    // 未提供 code 时不得读取或返回全量本地历史决策/分析，只按 query 检索知识库。
    let query_only_response = call_tool(
        addr,
        token,
        3,
        "agent_memory",
        json!({"query": "茅台 ROE", "limit": 6}),
    );
    let query_only = tool_payload(&query_only_response);
    assert_eq!(query_only["code"], Value::Null);
    assert_eq!(query_only["decisions_total"], 0);
    assert!(query_only["decisions"].as_array().unwrap().is_empty());
    assert_eq!(query_only["analyses_total"], 0);
    assert!(query_only["analyses"].as_array().unwrap().is_empty());
    assert_eq!(query_only["kb_status"], "ok");
    assert!(!query_only["kb_hits"].as_array().unwrap().is_empty());
    assert!(
        query_only["gaps"]
            .to_string()
            .contains("未提供 code")
    );
    let query_only_serialized = query_only.to_string();
    for sentinel in [
        "高估值与基本面兑现",
        "历史分析摘要",
        "平安银行",
        "另一只股票",
        "不应出现在",
        "000001",
    ] {
        assert!(
            !query_only_serialized.contains(sentinel),
            "query-only agent_memory 泄露历史记录：{sentinel}"
        );
    }

    // 显式传入 code 时只返回对应股票的历史决策与分析。
    let code_only_response = call_tool(
        addr,
        token,
        4,
        "agent_memory",
        json!({"code": "600519", "limit": 6}),
    );
    let code_only = tool_payload(&code_only_response);
    assert_eq!(code_only["code"], "600519");
    assert_eq!(code_only["decisions_total"], 1);
    assert_eq!(code_only["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(code_only["decisions"][0]["symbol"], "600519");
    assert_eq!(code_only["analyses_total"], 1);
    assert_eq!(code_only["analyses"].as_array().unwrap().len(), 1);
    assert_eq!(code_only["analyses"][0]["symbol"], "600519");
    let code_only_serialized = code_only.to_string();
    assert!(!code_only_serialized.contains("000001"));
    assert!(!code_only_serialized.contains("平安银行"));
    assert!(!code_only_serialized.contains("另一只股票"));
    assert!(!code_only_serialized.contains("不应出现在"));

    let kb_response = call_tool(
        addr,
        token,
        2,
        "kb_search",
        json!({"query": "茅台 ROE", "limit": 2}),
    );
    let kb = tool_payload(&kb_response);
    assert_eq!(kb["stats"]["documents"], 1);
    assert!(
        kb["stats"].get("path").is_none(),
        "不得回传本地知识库绝对路径"
    );
    assert!(!kb["hits"].as_array().unwrap().is_empty());
    assert!(
        !kb_response
            .to_string()
            .contains(&env.store_path.to_string_lossy().to_string())
    );

    let after = tree_snapshot(&env.base);
    assert_eq!(
        before, after,
        "只读记忆/知识库调用不得写入任何业务文件或数据库"
    );
    assert!(!env.store_path.join("local-api.json").exists());
}

#[test]
fn missing_kb_reports_unavailable_gap_without_creating_database_files() {
    let env = TempEnv::new("no_kb");
    let (server, _svc, store) = env.start();
    let addr = server.local_addr();
    let grant = server
        .grant(&["agent_memory".into(), "kb_search".into()])
        .unwrap();
    let token = grant.token();
    let before = tree_snapshot(&env.base);

    let memory = call_tool(addr, token, 1, "agent_memory", json!({"code": "600519"}));
    let payload = tool_payload(&memory);
    assert_eq!(payload["decisions_total"], 0);
    assert_eq!(payload["analyses_total"], 0);
    assert_eq!(payload["kb_status"], "unavailable");
    let gaps = payload["gaps"].to_string();
    assert!(gaps.contains("不可用"));
    assert!(gaps.contains("无本地历史决策记录"));
    assert!(gaps.contains("无本地历史分析记录"));

    let response = call_tool(addr, token, 2, "kb_search", json!({"query": "茅台"}));
    let text = tool_error_text(&response);
    assert!(text.contains("不可用"));

    let after = tree_snapshot(&env.base);
    assert_eq!(before, after);
    assert!(!store.root().join("kb.db").exists());
    assert!(!store.root().join("kb.db-wal").exists());
    assert!(!store.root().join("kb.db-shm").exists());
    assert!(!env.store_path.join("local-api.json").exists());
    assert!(!env.store_path.join("dsh-agent").exists());
    assert!(!env.store_path.join("dsh-runtime").exists());
}

#[test]
fn read_only_server_audit_has_no_business_or_provider_disk_writes() {
    let env = TempEnv::new("audit");
    let svc = env.service();
    let store = env.store();
    let mut decision = DecisionRecord::default();
    decision.date = "2026-12-20".into();
    decision.symbol = "600519".into();
    decision.name = "贵州茅台".into();
    decision.rating = "持有".into();
    store.save_decisions(&[decision]);
    let before = tree_snapshot(&env.base);
    let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
    let addr = server.local_addr();
    let (token, grant) = granted_all(&server, addr);
    let _ = initialize(addr, &token);

    // 仅调用不访问外部网络的只读工具；任何业务落盘/缓存落盘都会被快照捕获。
    let mut calls: Vec<(&str, Value)> = vec![
        ("health", json!({})),
        ("data_status", json!({})),
        ("strategies", json!({})),
        ("factors", json!({})),
        ("agent_memory", json!({"code": "600519"})),
    ];
    for (idx, (name, args)) in calls.drain(..).enumerate() {
        let response = call_tool(addr, &token, 10 + idx as u64, name, args);
        let _ = tool_payload(&response);
    }
    let missing_kb = call_tool(addr, &token, 30, "kb_search", json!({"query": "茅台"}));
    assert!(tool_error_text(&missing_kb).contains("不可用"));

    let after = tree_snapshot(&env.base);
    assert_eq!(before, after, "只读服务不得写入业务文件、知识库或数据缓存");
    for forbidden in [
        "local-api.json",
        "kb.db",
        "kb.db-wal",
        "kb.db-shm",
        "dsh-agent",
        "dsh-runtime",
    ] {
        assert!(
            !env.store_path.join(forbidden).exists(),
            "只读服务不得创建 {forbidden}"
        );
    }
    drop(grant);
    drop(server);
}

#[test]
fn private_trading_log_alert_schedule_and_settings_data_are_never_exposed() {
    let env = TempEnv::new("private");
    let store = env.store();
    // 明确保留的历史记忆与知识库仍可读取。
    seed_memory_store(&store);

    store.save_ledger(&LedgerData {
        initial_cash: 777_777.0,
        trades: vec![TradeRecord {
            id: "PRIVATE_TRADE_ID_SENTINEL".into(),
            date: "2026-12-20".into(),
            symbol: "999999".into(),
            name: "PRIVATE_TRADE_NAME_SENTINEL".into(),
            side: TradeSide::Buy,
            price: 12.34,
            qty: 100.0,
            fee: 5.67,
            playbook: "PRIVATE_PLAYBOOK_SENTINEL".into(),
            note: "PRIVATE_TRADE_NOTE_SENTINEL".into(),
        }],
    });
    let mut journal = JournalData::default();
    journal.entries.push(JournalEntry {
        id: "PRIVATE_JOURNAL_ID_SENTINEL".into(),
        date: "2026-12-20".into(),
        symbol: "999999".into(),
        name: "PRIVATE_JOURNAL_NAME_SENTINEL".into(),
        side: "buy".into(),
        playbook: "PRIVATE_JOURNAL_PLAYBOOK_SENTINEL".into(),
        sentiment_tag: "PRIVATE_JOURNAL_SENTIMENT_SENTINEL".into(),
        board_pos: "PRIVATE_JOURNAL_BOARD_SENTINEL".into(),
        plan: "PRIVATE_JOURNAL_PLAN_SENTINEL".into(),
        review: "PRIVATE_JOURNAL_REVIEW_SENTINEL".into(),
        stop_loss: 1.0,
        take_profit: 2.0,
        max_gain_pct: 3.0,
        max_drawdown_pct: 4.0,
    });
    journal.verifications.push(VerificationItem {
        id: "PRIVATE_VERIFY_ID_SENTINEL".into(),
        date: "2026-12-20".into(),
        symbol: "999999".into(),
        name: "PRIVATE_VERIFY_NAME_SENTINEL".into(),
        direction: "up".into(),
        condition: "PRIVATE_VERIFY_CONDITION_SENTINEL".into(),
        base_rate: Some(0.5),
        status: "pending".into(),
        resolved_date: None,
        actual_pct: None,
        note: "PRIVATE_VERIFY_NOTE_SENTINEL".into(),
    });
    store.save_journal(&journal);
    store.save_alerts(&[crate::alert::AlertRule {
        id: "PRIVATE_ALERT_RULE_ID_SENTINEL".into(),
        symbol: "999999".into(),
        name: "PRIVATE_ALERT_RULE_NAME_SENTINEL".into(),
        kind: crate::alert::AlertKind::PriceAbove,
        threshold: 1.0,
        enabled: true,
        triggered: false,
        triggered_at: String::new(),
        created_at: String::new(),
        note: "PRIVATE_ALERT_RULE_NOTE_SENTINEL".into(),
        cooldown_secs: 0,
        last_triggered_ts: 0,
    }]);
    store.save_alert_events(&[crate::alert::AlertEvent {
        time: "2026-12-20 10:00:00".into(),
        symbol: "999999".into(),
        name: "PRIVATE_ALERT_EVENT_NAME_SENTINEL".into(),
        message: "PRIVATE_ALERT_EVENT_MESSAGE_SENTINEL".into(),
        rule_id: "PRIVATE_ALERT_RULE_ID_SENTINEL".into(),
    }]);
    store.save_schedules(&[crate::schedule::ScheduledTask {
        id: "PRIVATE_SCHEDULE_ID_SENTINEL".into(),
        name: "PRIVATE_SCHEDULE_NAME_SENTINEL".into(),
        kind: "history_sync".into(),
        interval_secs: 3600,
        enabled: true,
        last_run_ts: 1,
        last_run_at: "2026-12-20 10:00:00".into(),
        last_status: "ok".into(),
        last_message: "PRIVATE_SCHEDULE_MESSAGE_SENTINEL".into(),
        last_duration_ms: 10,
    }]);
    let mut settings = crate::config::Settings::default();
    settings.watchlist = vec!["999999".into()];
    settings.initial_cash = 888_888.0;
    settings.webhook_url = "https://hooks.invalid/PRIVATE_WEBHOOK_SENTINEL".into();
    settings.proxy = "http://PRIVATE_PROXY_SENTINEL.invalid".into();
    store.save_settings(&settings);

    let svc = env.service();
    let before = tree_snapshot(&env.base);
    let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
    assert_eq!(
        before,
        tree_snapshot(&env.base),
        "监听器启动不得读取/改写私人文件"
    );
    let addr = server.local_addr();
    for forbidden in [
        "portfolio",
        "portfolio_optimize",
        "journal",
        "alerts",
        "schedules",
    ] {
        assert!(
            server.grant(&[forbidden.to_string()]).is_err(),
            "私人数据工具不得获得授权：{forbidden}"
        );
    }
    let (token, grant) = granted_all(&server, addr);
    let _init = initialize(addr, &token);

    let (status, listed) = rpc_request(addr, Some(&token), "tools/list", json!(1), json!({}));
    assert_eq!(status, 200);
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 41);
    assert!(tools.iter().all(|tool| {
        ![
            "portfolio",
            "portfolio_optimize",
            "journal",
            "alerts",
            "schedules",
        ]
        .contains(&tool["name"].as_str().unwrap())
    }));

    // 私人数据工具在工具级也被拒绝，且不返回任何私人内容。
    let mut call_id = 2u64;
    for forbidden in [
        "portfolio",
        "portfolio_optimize",
        "journal",
        "alerts",
        "schedules",
    ] {
        let response = call_tool(addr, &token, call_id, forbidden, json!({}));
        call_id += 1;
        let text = tool_error_text(&response);
        assert!(
            text.contains("未授权") || text.contains("不存在"),
            "私人数据工具应被拒绝：{forbidden} -> {text}"
        );
        let raw = response.to_string();
        for sentinel in [
            "PRIVATE_TRADE",
            "PRIVATE_JOURNAL",
            "PRIVATE_VERIFY",
            "PRIVATE_ALERT",
            "PRIVATE_SCHEDULE",
            "PRIVATE_WEBHOOK",
            "PRIVATE_PROXY",
            "999999",
        ] {
            assert!(
                !raw.contains(sentinel),
                "拒绝响应泄露 {sentinel}：{forbidden}"
            );
        }
    }

    // 保留的非网络聚合工具与显式要求的历史记忆/KB 可正常读取，但不包含私人数据。
    let calls = [
        ("health", json!({})),
        ("data_status", json!({})),
        ("strategies", json!({})),
        ("factors", json!({})),
        (
            "agent_memory",
            json!({"code": "600519", "query": "茅台 ROE", "limit": 1}),
        ),
        ("kb_search", json!({"query": "茅台 ROE", "limit": 2})),
    ];
    for (name, args) in calls {
        let response = call_tool(addr, &token, call_id, name, args);
        call_id += 1;
        let raw = response.to_string();
        for sentinel in [
            "PRIVATE_TRADE",
            "PRIVATE_JOURNAL",
            "PRIVATE_VERIFY",
            "PRIVATE_ALERT",
            "PRIVATE_SCHEDULE",
            "PRIVATE_WEBHOOK",
            "PRIVATE_PROXY",
            "PRIVATE_PLAYBOOK",
            "999999",
            "777777",
            "888888",
        ] {
            assert!(!raw.contains(sentinel), "工具 {name} 间接泄露 {sentinel}");
        }
        if name == "agent_memory" {
            let payload = tool_payload(&response);
            assert_eq!(payload["decisions_total"], 1);
            assert_eq!(payload["analyses_total"], 1);
            assert_eq!(payload["kb_status"], "ok");
            let mut keys: Vec<&str> = payload
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                vec![
                    "analyses",
                    "analyses_total",
                    "code",
                    "decisions",
                    "decisions_total",
                    "gaps",
                    "kb_hits",
                    "kb_status",
                    "notice",
                    "query",
                    "truncated",
                ]
            );
        }
        if name == "kb_search" {
            let payload = tool_payload(&response);
            assert_eq!(payload["stats"]["documents"], 1);
            assert!(!payload["hits"].as_array().unwrap().is_empty());
        }
    }

    // 量化聚合工具不再接受 watchlist 数据集参数，且拒绝发生在任何数据/设置读取前。
    for tool in ["factor_eval", "backtest", "walk_forward", "rl"] {
        let response = call_tool(addr, &token, call_id, tool, json!({"dataset": "watchlist"}));
        call_id += 1;
        assert!(
            tool_error_text(&response).contains("未知参数"),
            "{tool} 应拒绝 watchlist 数据集"
        );
    }

    assert_eq!(
        before,
        tree_snapshot(&env.base),
        "调用前后不得改写私人数据、设置、历史记忆或知识库"
    );
    drop(grant);
    drop(server);
}

#[test]
fn handlers_only_call_read_only_workflows_and_allowed_memory_store_reads() {
    let source = include_str!("handlers.rs");
    let allowed_workflows = [
        "screen_live",
        "factor_eval_live",
        "backtest_live",
        "walk_forward_live",
        "rl_live",
        "review_live",
    ];
    let mut rest = source;
    let mut seen = 0usize;
    while let Some(pos) = rest.find("workflows::") {
        let after = &rest[pos + "workflows::".len()..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        assert!(
            allowed_workflows.contains(&name.as_str()),
            "handlers 调用了未审计或会写盘的 workflow：{name}"
        );
        seen += 1;
        rest = after;
    }
    assert!(
        seen >= allowed_workflows.len(),
        "未找到预期的只读 workflow 调用"
    );
    for forbidden in [
        ".settings(",
        ".settings_with_env_policy(",
        ".ledger(",
        ".journal(",
        ".alerts(",
        ".alert_events(",
        ".schedules(",
        ".list_research(",
        ".chat(",
        ".local_api_info(",
        ".factor_experiments(",
        ".kb(",
        ".ensure_api_token(",
        ".save_",
        "ctx.store.kb()",
        "workflows::portfolio_live",
        "workflows::optimize_live",
        "workflows::factor_research_live",
        "workflows::agents_live",
        "workflows::research_live",
        "workflows::performance_live",
        "workflows::resolve_decisions_live",
        "workflows::refresh_journal_excursions",
        "workflows::kb_sync_symbol_live",
    ] {
        assert!(
            !source.contains(forbidden),
            "handlers 不得调用私有数据或写盘入口：{forbidden}"
        );
    }
}
