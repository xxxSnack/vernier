//! DSH 套餐订阅传输层：基于官方 `dsh --profile sdk-preset` JSON-RPC stdio 协议的持久多路复用客户端。
//!
//! 关键不变量：
//! - 原 DSH_HOME 绝不写入：`profile-boot.ts` 每次启动重写 `$DSH_HOME/profiles/<name>/cordis.yml`，
//!   因此子进程的 `DSH_HOME` 始终指向本实例独占的私有临时目录；原用户配置仅以只读 `--patch`
//!   文件叠加，登录凭据先复制到私有临时目录，再通过 `credentials.path` 指向该副本（`watch:false`）读取；
//!   进程关闭/Drop 时清理临时副本，异常崩溃仍可能遗留临时目录（受 ACL/0700 权限保护）。
//! - 全局缓存仅保存 `Arc<Client>`（按可执行文件/provider/model/effort 为键）。每次 `query` 使用
//!   全新 sessionId，在会话级 Condvar 上等待，不在全局锁上阻塞等待模型回答。
//! - 流式增量经 Vernier 临时注入的 Cordis bridge（`vernier-live`）由 `agent/assistant-stream`
//!   的 `text-delta` 产生；回调只在调用线程触发且仅发送一次，最终文本取 `assistant/message`
//!   文本块（不含 reasoning）。取消通过 control 目录 `<sid>.stop` 标记驱动 bridge 调 `agent.cancel`。
//! - Windows 子进程以 `CREATE_NO_WINDOW` 启动，并挂入 `KILL_ON_JOB_CLOSE` Job Object，退出/异常/
//!   超时关闭均先尝试优雅 `shutdown` RPC，再有界强杀整棵进程树并回收子进程。
//! - 非 Windows 平台子进程以独立进程组启动，关闭/超时时向整个进程组发送 SIGKILL，清理 DSH 后代进程。
//! - 运行时依赖本机 Node（用于承载 DSH 与临时 bridge.mjs；bridge 使用标准 `node:fs` ESM 导入）。

use crate::llm::{ChatMessage, DshConfig, DshModel};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BRIDGE_MJS: &str = include_str!("dsh/bridge.mjs");
const SDK_PROFILE: &str = "sdk-preset";
const POLL_STEP: Duration = Duration::from_millis(25);

#[derive(Clone, Copy)]
struct Timeouts {
    init: Duration,
    turn: Duration,
    discover: Duration,
    shutdown_grace: Duration,
    exit_grace: Duration,
}

fn env_ms(name: &str, default_ms: u64) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(default_ms))
}

#[cfg(test)]
thread_local! {
    static TEST_TURN_TIMEOUT_MS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn timeouts() -> Timeouts {
    #[allow(unused_mut)]
    let mut t = Timeouts {
        init: env_ms("VERNIER_DSH_INIT_TIMEOUT_MS", 90_000),
        turn: env_ms("VERNIER_DSH_TURN_TIMEOUT_MS", 300_000),
        discover: env_ms("VERNIER_DSH_DISCOVER_TIMEOUT_MS", 90_000),
        shutdown_grace: Duration::from_millis(1_500),
        exit_grace: Duration::from_millis(2_500),
    };
    #[cfg(test)]
    if let Some(ms) = TEST_TURN_TIMEOUT_MS.with(|c| c.get()) {
        t.turn = Duration::from_millis(ms);
    }
    t
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_cv<'a, T>(m: MutexGuard<'a, T>, cv: &Condvar, dur: Duration) -> MutexGuard<'a, T> {
    match cv.wait_timeout(m, dur) {
        Ok((g, _)) => g,
        Err(e) => e.into_inner().0,
    }
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn rand_u64(seed: u64) -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut x = seed
        ^ now_nanos() as u64
        ^ (std::process::id() as u64).rotate_left(17)
        ^ COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

fn fresh_uuid() -> String {
    let a = rand_u64(0xA5A5_1111).to_be_bytes();
    let b = rand_u64(0x5A5A_2222).to_be_bytes();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a);
    bytes[8..].copy_from_slice(&b);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// 独占临时工作区：隔离 DSH_HOME、bridge 脚本、patch 与取消 control 目录。
pub(crate) struct TempWorkspace {
    root: PathBuf,
    home: PathBuf,
    control: PathBuf,
    cleaned: AtomicBool,
}

fn secure_workspace_root(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("设置临时工作区权限失败: {e}"))?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let sysroot = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let icacls = sysroot.join("System32").join("icacls.exe");
        if !icacls.is_file() {
            return Err("缺少系统 icacls.exe，无法保护临时工作区 ACL".into());
        }
        let user = std::env::var("USERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "无法确定当前 Windows 用户以保护临时工作区".to_string())?;
        let principal = match std::env::var("USERDOMAIN") {
            Ok(d) if !d.trim().is_empty() => format!("{d}\\{user}"),
            _ => user,
        };
        let grant = format!("{principal}:(OI)(CI)F");
        let status = Command::new(&icacls)
            .arg(dir)
            .args(["/inheritance:r", "/grant:r"])
            .arg(&grant)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|e| format!("执行 icacls 保护临时工作区失败: {e}"))?;
        if !status.success() {
            return Err(format!("icacls 保护临时工作区失败（状态 {status}）"));
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn set_private_dir_mode(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("设置私有目录权限失败: {e}"))
}

#[cfg(not(unix))]
pub(crate) fn set_private_dir_mode(_dir: &Path) -> Result<(), String> {
    Ok(())
}

fn strip_yaml_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn yaml_indent(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn parse_yaml_mapping_key(line: &str) -> Option<(usize, String, String)> {
    let indent = yaml_indent(line);
    let trimmed = line[indent..].trim_end();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("- ") || trimmed == "-" {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut quote: Option<u8> = None;
    let mut colon_idx: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b':' {
            let next_ok = i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace();
            if next_ok {
                colon_idx = Some(i);
                break;
            }
        }
        i += 1;
    }
    let idx = colon_idx?;
    let raw_key = trimmed[..idx].trim();
    if raw_key.is_empty() {
        return None;
    }
    let key = strip_yaml_quotes(raw_key).to_string();
    let rest = trimmed[idx + 1..].trim().to_string();
    Some((indent, key, rest))
}

fn split_patch_chunks(patch_text: &str) -> Vec<Vec<&str>> {
    let mut chunks: Vec<Vec<&str>> = Vec::new();
    for line in patch_text.lines() {
        if line.starts_with("- ") {
            chunks.push(Vec::new());
        }
        if let Some(last) = chunks.last_mut() {
            last.push(line);
        }
    }
    chunks
}

fn chunk_id_of(chunk: &[&str]) -> Option<String> {
    if let Some(rest) = chunk.first().and_then(|l| l.strip_prefix("- id:")) {
        return Some(strip_yaml_quotes(rest).to_string());
    }
    for l in chunk.iter().skip(1) {
        if let Some((indent, key, val)) = parse_yaml_mapping_key(l) {
            if indent == 2 && key == "id" {
                return Some(strip_yaml_quotes(&val).to_string());
            }
        }
    }
    None
}

fn is_llm_pi_ai_chunk(chunk: &[&str]) -> bool {
    let Some(id) = chunk_id_of(chunk) else {
        return false;
    };
    (id == "llm-pi-ai" || id.starts_with("llm-pi-ai-"))
        && chunk
            .iter()
            .any(|l| parse_yaml_mapping_key(l).is_some_and(|(_, k, _)| k == "providers"))
}

fn strip_inline_yaml_comment(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        return strip_yaml_quotes(trimmed);
    }
    match trimmed.find(" #") {
        Some(idx) => trimmed[..idx].trim(),
        None => trimmed,
    }
}

pub(crate) fn collect_provider_env_keys(patch_text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for chunk in split_patch_chunks(patch_text) {
        if !is_llm_pi_ai_chunk(&chunk) {
            continue;
        }
        let mut providers_indent: Option<usize> = None;
        let mut provider_key_indent: Option<usize> = None;
        let mut current_provider: Option<String> = None;
        for line in chunk {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = yaml_indent(line);
            if let Some(p_ind) = providers_indent {
                if indent <= p_ind {
                    providers_indent = None;
                    provider_key_indent = None;
                    current_provider = None;
                }
            }
            if providers_indent.is_none() {
                if let Some((ind, key, _)) = parse_yaml_mapping_key(line) {
                    if key == "providers" {
                        providers_indent = Some(ind);
                    }
                }
                continue;
            }
            let p_ind = providers_indent.unwrap();
            if provider_key_indent.is_none() && indent > p_ind {
                provider_key_indent = Some(indent);
            }
            if Some(indent) == provider_key_indent {
                if let Some((_, key, _)) = parse_yaml_mapping_key(line) {
                    current_provider = Some(key);
                }
                continue;
            }
            if let (Some(prov), Some(pk_ind)) = (&current_provider, provider_key_indent) {
                if indent > pk_ind {
                    if let Some((_, key, val)) = parse_yaml_mapping_key(line) {
                        if key == "apiKeyEnv" {
                            let env_name = strip_inline_yaml_comment(&val).trim();
                            if !env_name.is_empty() {
                                map.entry(prov.clone())
                                    .or_default()
                                    .insert(env_name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

pub(crate) fn collect_all_provider_env_keys(
    real_home: &Path,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut merged: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let paths = [
        real_home.join("cordis.patch.yml"),
        real_home
            .join("profiles")
            .join(SDK_PROFILE)
            .join("cordis.patch.yml"),
        real_home.join("profiles").join("web").join("cordis.patch.yml"),
        real_home
            .join("profiles")
            .join("desktop")
            .join("cordis.patch.yml"),
    ];
    for p in paths {
        if !p.is_file() {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&p) {
            for (prov, envs) in collect_provider_env_keys(&text) {
                merged.entry(prov).or_default().extend(envs);
            }
        }
    }
    merged
}

fn credential_record_allowed(key: &str, allowed_providers: &HashSet<String>) -> bool {
    let k = key.trim();
    if k.is_empty() {
        return false;
    }
    for raw_p in allowed_providers {
        let p = raw_p.trim();
        if p.is_empty() {
            continue;
        }
        if p == "deepseek-account" || p == "deepseek-account-platform" {
            if k == "deepseek-account-platform" || k.starts_with("deepseek-account-platform/") {
                return true;
            }
        }
        if p == "openai-codex" || p == "codex-subscription" {
            if k == "codex-subscription" || k.starts_with("codex-subscription/") {
                return true;
            }
        }
        if k == p || k.starts_with(&format!("{p}/")) {
            return true;
        }
    }
    false
}

fn credential_ref_allowed(
    key: &str,
    allowed_providers: &HashSet<String>,
    provider_env_keys: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let k = key.trim();
    if k.is_empty() {
        return false;
    }
    for raw_p in allowed_providers {
        let p = raw_p.trim();
        if p.is_empty() {
            continue;
        }
        if provider_env_keys
            .get(p)
            .is_some_and(|envs| envs.contains(k))
        {
            return true;
        }
        match p {
            "opencode-go" if k == "OPENCODE_GO_API_KEY" => return true,
            "open-design" if k == "OPEN_DESIGN_API_KEY" => return true,
            "openai-codex" | "codex-subscription" if k == "OPENAI_CODEX_SUBSCRIPTION_OAUTH" => {
                return true
            }
            "deepseek-official" | "deepseek-api" if k == "DEEPSEEK_API_KEY" => return true,
            _ => {}
        }
    }
    false
}

pub(crate) fn filter_credentials_yaml(
    text: &str,
    allowed_providers: &HashSet<String>,
    provider_env_keys: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let mut version_line: Option<String> = None;
    let mut kept_records: Vec<String> = Vec::new();
    let mut kept_refs: Vec<String> = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Records,
        Refs,
        Other,
    }

    let mut section = Section::None;
    let mut entry_indent: Option<usize> = None;
    let mut keep_entry = false;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = yaml_indent(raw_line);
        if indent == 0 {
            entry_indent = None;
            keep_entry = false;
            if let Some((_, key, rest)) = parse_yaml_mapping_key(raw_line) {
                match key.as_str() {
                    "version" => {
                        let v = if rest.is_empty() { "1" } else { rest.as_str() };
                        version_line = Some(format!("version: {v}"));
                        section = Section::None;
                    }
                    "records" => {
                        section = Section::Records;
                    }
                    "refs" => {
                        section = Section::Refs;
                    }
                    _ => {
                        section = Section::Other;
                    }
                }
            } else {
                section = Section::Other;
            }
            continue;
        }

        if section != Section::Records && section != Section::Refs {
            continue;
        }

        if entry_indent.is_none() || indent <= entry_indent.unwrap() {
            if let Some((_, key, _)) = parse_yaml_mapping_key(raw_line) {
                entry_indent = Some(indent);
                keep_entry = match section {
                    Section::Records => credential_record_allowed(&key, allowed_providers),
                    Section::Refs => {
                        credential_ref_allowed(&key, allowed_providers, provider_env_keys)
                    }
                    _ => false,
                };
            } else {
                keep_entry = false;
            }
        }

        if keep_entry {
            match section {
                Section::Records => kept_records.push(raw_line.to_string()),
                Section::Refs => kept_refs.push(raw_line.to_string()),
                _ => {}
            }
        }
    }

    let mut out = String::new();
    out.push_str(version_line.as_deref().unwrap_or("version: 1"));
    out.push('\n');
    if kept_records.is_empty() {
        out.push_str("records: {}\n");
    } else {
        out.push_str("records:\n");
        for l in kept_records {
            out.push_str(&l);
            out.push('\n');
        }
    }
    if kept_refs.is_empty() {
        out.push_str("refs: {}\n");
    } else {
        out.push_str("refs:\n");
        for l in kept_refs {
            out.push_str(&l);
            out.push('\n');
        }
    }
    out
}

#[allow(dead_code)]
pub(crate) fn snapshot_credentials(workspace: &TempWorkspace, real_home: &Path) -> Result<PathBuf, String> {
    snapshot_credentials_for(workspace, real_home, None, &BTreeMap::new())
}

pub(crate) fn snapshot_credentials_for(
    workspace: &TempWorkspace,
    real_home: &Path,
    allowed_providers: Option<&HashSet<String>>,
    provider_env_keys: &BTreeMap<String, BTreeSet<String>>,
) -> Result<PathBuf, String> {
    let source = real_home.join(".credentials.yaml");
    let dest = workspace.root.join("credentials.yaml");
    match fs::symlink_metadata(&source) {
        Ok(meta) if meta.file_type().is_file() => {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut out = opts
                .open(&dest)
                .map_err(|e| format!("创建私有凭据快照失败: {e}"))?;
            if let Some(allowed) = allowed_providers {
                let raw = fs::read_to_string(&source)
                    .map_err(|e| format!("读取源凭据文件失败: {e}"))?;
                let filtered = filter_credentials_yaml(&raw, allowed, provider_env_keys);
                out.write_all(filtered.as_bytes())
                    .map_err(|e| format!("写入私有凭据快照失败: {e}"))?;
            } else {
                let mut input = fs::File::open(&source)
                    .map_err(|e| format!("打开源凭据文件失败: {e}"))?;
                std::io::copy(&mut input, &mut out)
                    .map_err(|e| format!("复制私有凭据快照失败: {e}"))?;
            }
            out.flush()
                .map_err(|e| format!("写入私有凭据快照失败: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dest, fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("设置私有凭据快照权限失败: {e}"))?;
            }
            Ok(dest)
        }
        Ok(_) => Err("源凭据路径不是普通文件，拒绝创建快照".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(dest),
        Err(e) => Err(format!("检查源凭据文件失败: {e}")),
    }
}

impl TempWorkspace {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn control(&self) -> &Path {
        &self.control
    }

    pub(crate) fn create() -> Result<Self, String> {
        let base = std::env::temp_dir();
        for _ in 0..20 {
            let dir = base.join(format!(
                "vernier-dsh-{}-{}",
                std::process::id(),
                fresh_uuid()
            ));
            match fs::create_dir(&dir) {
                Ok(()) => {
                    if let Err(e) = secure_workspace_root(&dir) {
                        let _ = fs::remove_dir_all(&dir);
                        return Err(e);
                    }
                    let home = dir.join("home");
                    let control = dir.join("control");
                    let setup = fs::create_dir(&home)
                        .map_err(|e| format!("创建隔离 DSH_HOME 失败: {e}"))
                        .and_then(|_| set_private_dir_mode(&home))
                        .and_then(|_| {
                            fs::create_dir(&control)
                                .map_err(|e| format!("创建 DSH control 目录失败: {e}"))
                        })
                        .and_then(|_| set_private_dir_mode(&control));
                    if let Err(e) = setup {
                        let _ = fs::remove_dir_all(&dir);
                        return Err(e);
                    }
                    return Ok(Self {
                        root: dir,
                        home,
                        control,
                        cleaned: AtomicBool::new(false),
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("创建临时目录失败: {e}")),
            }
        }
        Err("无法分配唯一 DSH 临时目录".into())
    }

    pub(crate) fn cleanup(&self) {
        if self.cleaned.load(Ordering::Acquire) {
            return;
        }
        for attempt in 0..8 {
            match fs::remove_dir_all(&self.root) {
                Ok(()) => {
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(_) => thread::sleep(Duration::from_millis(20 + attempt * 15)),
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(windows)]
pub(crate) mod winjob {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimit {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimit {
        basic: BasicLimit,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *mut c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    pub struct Job {
        handle: AtomicU64,
    }

    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub fn for_child(child: &Child) -> Self {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if h.is_null() {
                    return Self {
                        handle: AtomicU64::new(0),
                    };
                }
                let mut info = ExtendedLimit::default();
                info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    h,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &mut info as *mut _ as *mut c_void,
                    std::mem::size_of::<ExtendedLimit>() as u32,
                ) == 0
                {
                    let _ = CloseHandle(h);
                    return Self {
                        handle: AtomicU64::new(0),
                    };
                }
                if AssignProcessToJobObject(h, child.as_raw_handle() as *mut c_void) == 0 {
                    let _ = CloseHandle(h);
                    return Self {
                        handle: AtomicU64::new(0),
                    };
                }
                Self {
                    handle: AtomicU64::new(h as usize as u64),
                }
            }
        }

        pub fn terminate(&self) {
            let h = self.handle.load(Ordering::Acquire) as usize as *mut c_void;
            if !h.is_null() {
                unsafe {
                    let _ = TerminateJobObject(h, 1);
                }
            }
        }

        pub fn close(&self) {
            let h = self.handle.swap(0, Ordering::AcqRel) as usize as *mut c_void;
            if !h.is_null() {
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(not(windows))]
pub(crate) mod winjob {
    use super::*;
    pub struct Job;
    impl Job {
        pub(crate) fn for_child(_child: &Child) -> Self {
            Self
        }
        pub(crate) fn terminate(&self) {}
        pub(crate) fn close(&self) {}
    }
}

use winjob::Job;

#[derive(Debug)]
pub(crate) struct Launcher {
    pub(crate) program: PathBuf,
    pub(crate) prefix: Vec<OsString>,
    pub(crate) envs: Vec<(OsString, OsString)>,
    label: String,
}

fn strip_windows_verbatim_prefix(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

fn normalize_lexical_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let clean = if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        trimmed.to_string()
    };

    #[cfg(windows)]
    {
        let normalized_sep = clean.replace('/', "\\");
        let (prefix, rest) = if let Some(r) = normalized_sep.strip_prefix(r"\\") {
            let mut parts = r.splitn(3, '\\');
            let server = parts.next().filter(|s| !s.is_empty())?;
            let share = parts.next().filter(|s| !s.is_empty())?;
            let tail = parts.next().unwrap_or("");
            (format!(r"\\{server}\{share}\"), tail)
        } else {
            let bytes = normalized_sep.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && bytes[2] == b'\\'
            {
                (normalized_sep[..3].to_string(), &normalized_sep[3..])
            } else {
                return None;
            }
        };
        let mut stack: Vec<&str> = Vec::new();
        for seg in rest.split('\\') {
            match seg {
                "" | "." => {}
                ".." => {
                    stack.pop();
                }
                other => stack.push(other),
            }
        }
        let mut out = prefix;
        for (i, seg) in stack.iter().enumerate() {
            if i > 0 {
                out.push('\\');
            }
            out.push_str(seg);
        }
        Some(PathBuf::from(out))
    }

    #[cfg(not(windows))]
    {
        use std::path::Component;
        let path = Path::new(&clean);
        if !path.is_absolute() {
            return None;
        }
        let mut out = PathBuf::new();
        for comp in path.components() {
            match comp {
                Component::RootDir => out.push(comp.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                Component::Normal(seg) => out.push(seg),
                Component::Prefix(p) => out.push(p.as_os_str()),
            }
        }
        Some(out)
    }
}

fn expand_cmd_dp0(text: &str, bin_dir: &Path) -> String {
    let clean_dir = strip_windows_verbatim_prefix(bin_dir);
    let mut prefix = clean_dir.to_string_lossy().to_string();
    let sep = if cfg!(windows) { '\\' } else { '/' };
    if !prefix.ends_with('\\') && !prefix.ends_with('/') {
        prefix.push(sep);
    }
    // Replace `%~dp0%` before `%~dp0` so a trailing `%` is never left behind.
    text.replace("%~dp0%", &prefix)
        .replace("%~dp0", &prefix)
        .replace("%dp0%", &prefix)
}

fn split_cmd_tokens(line: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        let mut token = String::new();
        let mut in_quotes = false;
        while let Some(c) = chars.next() {
            if c == '"' {
                in_quotes = !in_quotes;
                continue;
            }
            if !in_quotes {
                if c.is_whitespace() {
                    break;
                }
                if matches!(c, '&' | '|' | ';' | '>' | '<' | '`') {
                    return None;
                }
            }
            if c.is_control() {
                return None;
            }
            token.push(c);
        }
        if in_quotes {
            return None;
        }
        if !token.is_empty() {
            tokens.push(token);
        }
    }
    Some(tokens)
}

fn is_allowed_wrapper_env_key(key: &str) -> bool {
    matches!(
        key.to_ascii_uppercase().as_str(),
        "ELECTRON_RUN_AS_NODE" | "HTTP_PROXY" | "HTTPS_PROXY" | "ALL_PROXY" | "NO_PROXY"
    )
}

fn is_allowed_wrapper_flag(flag: &str) -> bool {
    matches!(flag, "--expose-internals")
}

fn validate_script_path(path: &Path, has_electron_node: bool) -> Option<PathBuf> {
    let normalized = normalize_lexical_path(&path.to_string_lossy())?;
    let ext = normalized
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "js" && ext != "mjs" {
        return None;
    }
    if normalized.is_file() {
        let abs = fs::canonicalize(&normalized).ok()?;
        return Some(strip_windows_verbatim_prefix(&abs));
    }
    if !has_electron_node {
        return None;
    }
    // Electron loads scripts inside `.asar` archives transparently when ELECTRON_RUN_AS_NODE=1.
    let mut acc = PathBuf::new();
    for comp in normalized.components() {
        acc.push(comp.as_os_str());
        let name = comp.as_os_str().to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".asar") {
            if acc.is_file() {
                return Some(normalized);
            }
            return None;
        }
    }
    None
}

fn format_launcher_label(
    program: &Path,
    prefix: &[OsString],
    envs: &[(OsString, OsString)],
) -> String {
    let mut parts = vec![format!("{}", program.display())];
    for p in prefix {
        parts.push(format!("{:?}", p));
    }
    if !envs.is_empty() {
        let mut sorted: Vec<String> = envs
            .iter()
            .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()))
            .collect();
        sorted.sort();
        parts.push(format!("[{}]", sorted.join(",")));
    }
    parts.join(" ")
}

fn parse_cmd_set_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.len() < 4 || !trimmed[..3].eq_ignore_ascii_case("set") {
        return None;
    }
    let after_set = &trimmed[3..];
    if !after_set.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = after_set.trim();
    let inner = rest.strip_prefix('"')?.strip_suffix('"')?;
    let (raw_key, raw_val) = inner.split_once('=')?;
    let key = raw_key.trim();
    let val = raw_val.trim();
    if key.is_empty() || !is_allowed_wrapper_env_key(key) {
        return None;
    }
    if val.contains('%') || val.chars().any(|c| c.is_control()) {
        return None;
    }
    if key.eq_ignore_ascii_case("ELECTRON_RUN_AS_NODE") && val != "1" {
        return None;
    }
    Some((key.to_string(), val.to_string()))
}

fn is_ignorable_cmd_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    lower == "@echo off"
        || lower == "echo off"
        || lower == "setlocal"
        || lower.starts_with("setlocal ")
        || lower == "endlocal"
        || lower == "exit /b %errorlevel%"
        || lower.starts_with("exit /b ")
        || lower.starts_with("rem ")
        || lower == "rem"
        || lower.starts_with("::")
}

fn parse_windows_cmd_wrapper(bin_dir: &Path, text: &str) -> Option<Launcher> {
    let mut envs_map: Vec<(String, String)> = Vec::new();
    let mut command_line: Option<String> = None;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if is_ignorable_cmd_line(trimmed) {
            continue;
        }
        if trimmed.len() >= 4
            && trimmed[..3].eq_ignore_ascii_case("set")
            && trimmed[3..].starts_with(char::is_whitespace)
        {
            if let Some((k, v)) = parse_cmd_set_line(trimmed) {
                if let Some(existing) = envs_map
                    .iter_mut()
                    .find(|(ek, _)| ek.eq_ignore_ascii_case(&k))
                {
                    *existing = (k, v);
                } else {
                    envs_map.push((k, v));
                }
            }
            continue;
        }
        if command_line.is_some() {
            // Only accept single-invocation wrappers; refuse multi-command scripts.
            return None;
        }
        command_line = Some(trimmed.to_string());
    }

    let line = command_line?;
    let expanded = expand_cmd_dp0(&line, bin_dir);
    let mut tokens = split_cmd_tokens(&expanded)?;
    if tokens.is_empty() {
        return None;
    }
    if tokens.last().map(String::as_str) == Some("%*") {
        tokens.pop();
    }
    if tokens.len() < 2 {
        return None;
    }

    let exe_token = tokens.remove(0);
    let exe_norm = normalize_lexical_path(&exe_token)?;
    if !exe_norm.is_file() {
        return None;
    }
    let exe_abs = strip_windows_verbatim_prefix(&fs::canonicalize(&exe_norm).ok()?);

    let script_token = tokens.pop()?;
    for flag in &tokens {
        if !is_allowed_wrapper_flag(flag) {
            return None;
        }
    }

    let has_electron_node = envs_map
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("ELECTRON_RUN_AS_NODE") && v == "1");
    let script_path = validate_script_path(Path::new(&script_token), has_electron_node)?;

    let mut prefix: Vec<OsString> = tokens.into_iter().map(OsString::from).collect();
    prefix.push(script_path.into_os_string());
    let envs: Vec<(OsString, OsString)> = envs_map
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect();
    let label = format_launcher_label(&exe_abs, &prefix, &envs);
    Some(Launcher {
        program: exe_abs,
        prefix,
        envs,
        label,
    })
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 || p.is_absolute() {
        return fs::canonicalize(p).ok().filter(|c| c.is_file());
    }
    let paths = std::env::var_os("PATH")
        .map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut names = vec![name.to_string()];
    #[cfg(windows)]
    if !name.to_ascii_lowercase().ends_with(".cmd")
        && !name.to_ascii_lowercase().ends_with(".exe")
        && !name.to_ascii_lowercase().ends_with(".bat")
    {
        names = vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            name.to_string(),
        ];
    }
    for dir in paths {
        // Empty or relative PATH entries must never cause implicit cwd executable lookup.
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        for n in &names {
            let candidate = dir.join(n);
            if candidate.is_file() {
                if let Ok(abs) = fs::canonicalize(&candidate) {
                    if abs.is_file() {
                        return Some(abs);
                    }
                }
            }
        }
    }
    None
}

fn find_node(bin_dir: &Path) -> Result<PathBuf, String> {
    let local = bin_dir.join(if cfg!(windows) { "node.exe" } else { "node" });
    if local.is_file() {
        if let Ok(abs) = fs::canonicalize(&local) {
            return Ok(abs);
        }
    }
    if let Some(n) = std::env::var_os("DSH_NODE_EXECUTABLE")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        if let Ok(abs) = fs::canonicalize(&n) {
            return Ok(abs);
        }
    }
    find_on_path(if cfg!(windows) { "node.exe" } else { "node" })
        .ok_or_else(|| "未在 PATH 中找到 node 可执行文件，无法安全启动 DSH".to_string())
}

fn find_dsh_bin_js(bin_dir: &Path, cmd_text: Option<&str>) -> Option<PathBuf> {
    let rel = Path::new("node_modules")
        .join("@deepseek-ai")
        .join("dsh")
        .join("lib")
        .join("bin.js");
    let mut ancestors = Vec::new();
    ancestors.push(bin_dir.to_path_buf());
    if let Some(p) = bin_dir.parent() {
        ancestors.push(p.to_path_buf());
    }
    if let Some(p) = bin_dir.parent().and_then(Path::parent) {
        ancestors.push(p.to_path_buf());
    }
    for a in ancestors {
        let candidate = a.join(&rel);
        if candidate.is_file() {
            if let Ok(abs) = fs::canonicalize(&candidate) {
                return Some(strip_windows_verbatim_prefix(&abs));
            }
        }
    }
    if let Some(text) = cmd_text {
        let normalized = expand_cmd_dp0(text, bin_dir);
        for segment in normalized.split('"') {
            let s = segment.trim();
            if s.ends_with("bin.js") || s.ends_with(".mjs") {
                if let Some(p) = normalize_lexical_path(s) {
                    if p.is_file() {
                        if let Ok(abs) = fs::canonicalize(&p) {
                            return Some(strip_windows_verbatim_prefix(&abs));
                        }
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn resolve_launcher(raw: &str) -> Result<Launcher, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("DSH executable 路径为空".into());
    }
    // Only resolve explicit paths or PATH hits; never fall back to bare relative names that
    // Command::new would look up in the current working directory.
    let path = find_on_path(trimmed)
        .ok_or_else(|| format!("找不到 DSH 可执行文件（已拒绝 cwd/未解析路径回退）: {trimmed}"))?;

    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "js" || ext == "mjs" {
        let abs = strip_windows_verbatim_prefix(&fs::canonicalize(&path).unwrap_or(path));
        let node = strip_windows_verbatim_prefix(
            &find_node(abs.parent().unwrap_or_else(|| Path::new(".")))?,
        );
        let prefix = vec![abs.into_os_string()];
        let envs = Vec::new();
        let label = format_launcher_label(&node, &prefix, &envs);
        return Ok(Launcher {
            program: node,
            prefix,
            envs,
            label,
        });
    }

    if ext == "cmd" || ext == "bat" {
        let bin_dir = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let text = fs::read_to_string(&path)
            .ok()
            .map(|s| s.chars().take(65536).collect::<String>());
        if let Some(t) = text.as_deref() {
            if let Some(launcher) = parse_windows_cmd_wrapper(&bin_dir, t) {
                return Ok(launcher);
            }
        }
        if let Some(bin_js) = find_dsh_bin_js(&bin_dir, text.as_deref()) {
            let node = strip_windows_verbatim_prefix(&find_node(&bin_dir)?);
            let prefix = vec![bin_js.into_os_string()];
            let envs = Vec::new();
            let label = format_launcher_label(&node, &prefix, &envs);
            return Ok(Launcher {
                program: node,
                prefix,
                envs,
                label,
            });
        }
        // Never execute untrusted batch files through cmd.exe.
        return Err(format!(
            "无法将批处理启动器安全解析为 node + bin.js（已禁用 cmd.exe 回退）: {}",
            path.display()
        ));
    }

    #[cfg(windows)]
    if ext.is_empty() {
        let cmd_guess = path.with_extension("cmd");
        if cmd_guess.is_file() {
            return resolve_launcher(&cmd_guess.to_string_lossy());
        }
    }

    if !path.is_file() {
        return Err(format!("DSH 可执行文件不存在: {}", path.display()));
    }
    let label = format!("direct:{}", path.display());
    Ok(Launcher {
        program: path,
        prefix: Vec::new(),
        envs: Vec::new(),
        label,
    })
}

pub(crate) fn original_dsh_home() -> PathBuf {
    if let Some(v) = std::env::var_os("DSH_HOME").map(PathBuf::from) {
        if !v.as_os_str().is_empty() && !v.to_string_lossy().trim().is_empty() {
            return v;
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".dsh")
}

pub(crate) fn path_str(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// 从配置补丁中仅提取 LLM provider 配置行（如 llm-pi-ai 托管的 open-design / opencode-go），
/// 绝不把 UI、shell/file 工具或 sandbox-policy 等插件带入 SDK profile。
/// `allowed_providers` 为 `Some` 时进一步按本次运行所需的 provider 集合白名单过滤。
fn extract_managed_provider_patch(web_patch_text: &str) -> String {
    extract_managed_provider_patch_for(web_patch_text, None)
}

pub(crate) fn extract_managed_provider_patch_for(
    patch_text: &str,
    allowed_providers: Option<&HashSet<String>>,
) -> String {
    let mut out = String::new();
    for chunk in split_patch_chunks(patch_text) {
        if !is_llm_pi_ai_chunk(&chunk) {
            continue;
        }
        let Some(allowed) = allowed_providers else {
            for line in &chunk {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        };

        let mut header: Vec<&str> = Vec::new();
        let mut kept_provider_lines: Vec<&str> = Vec::new();
        let mut trailer: Vec<&str> = Vec::new();
        let mut providers_indent: Option<usize> = None;
        let mut in_providers = false;
        let mut after_providers = false;
        let mut provider_key_indent: Option<usize> = None;
        let mut keep_provider = false;
        let mut matched_any = false;

        for line in &chunk {
            let trimmed = line.trim();
            let indent = yaml_indent(line);
            if !in_providers && !after_providers {
                header.push(line);
                if let Some((ind, key, _)) = parse_yaml_mapping_key(line) {
                    if key == "providers" {
                        providers_indent = Some(ind);
                        in_providers = true;
                    }
                }
                continue;
            }
            if in_providers {
                let p_ind = providers_indent.unwrap_or(0);
                if !trimmed.is_empty() && !trimmed.starts_with('#') && indent <= p_ind {
                    in_providers = false;
                    after_providers = true;
                    trailer.push(line);
                    continue;
                }
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    if keep_provider {
                        kept_provider_lines.push(line);
                    }
                    continue;
                }
                if provider_key_indent.is_none() && indent > p_ind {
                    provider_key_indent = Some(indent);
                }
                if Some(indent) == provider_key_indent {
                    if let Some((_, key, _)) = parse_yaml_mapping_key(line) {
                        keep_provider = allowed.iter().any(|p| p.trim() == key);
                        if keep_provider {
                            matched_any = true;
                        }
                    } else {
                        keep_provider = false;
                    }
                }
                if keep_provider {
                    kept_provider_lines.push(line);
                }
            } else {
                trailer.push(line);
            }
        }

        if matched_any {
            for line in header {
                out.push_str(line);
                out.push('\n');
            }
            for line in kept_provider_lines {
                out.push_str(line);
                out.push('\n');
            }
            for line in trailer {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

pub(crate) fn write_managed_provider_patches(
    workspace: &TempWorkspace,
    real_home: &Path,
    allowed_providers: &HashSet<String>,
    include_global_patches: bool,
) -> Result<(Vec<PathBuf>, BTreeMap<String, BTreeSet<String>>), String> {
    let env_keys = collect_all_provider_env_keys(real_home);
    let mut patches = Vec::new();
    let mut sources: Vec<(PathBuf, &str)> = Vec::new();
    if include_global_patches {
        sources.push((
            real_home.join("cordis.patch.yml"),
            "managed-providers-global.patch.yml",
        ));
        sources.push((
            real_home
                .join("profiles")
                .join(SDK_PROFILE)
                .join("cordis.patch.yml"),
            "managed-providers-sdk-preset.patch.yml",
        ));
    }
    sources.push((
        real_home.join("profiles").join("web").join("cordis.patch.yml"),
        "managed-providers-web.patch.yml",
    ));
    sources.push((
        real_home
            .join("profiles")
            .join("desktop")
            .join("cordis.patch.yml"),
        "managed-providers-desktop.patch.yml",
    ));
    for (src, out_file) in sources {
        if !src.is_file() {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&src) {
            let filtered = extract_managed_provider_patch_for(&text, Some(allowed_providers));
            if !filtered.trim().is_empty() {
                let filtered_path = workspace.root.join(out_file);
                fs::write(&filtered_path, filtered)
                    .map_err(|e| format!("写入托管 provider patch 失败: {e}"))?;
                patches.push(filtered_path);
            }
        }
    }
    Ok((patches, env_keys))
}

pub(crate) fn model_lock_overlay_rows(
    provider: &str,
    model: &str,
    effort: &str,
    allowed_providers: &HashSet<String>,
) -> Vec<Value> {
    let mut default_cfg = serde_json::Map::new();
    default_cfg.insert("provider".into(), Value::String(provider.trim().to_string()));
    default_cfg.insert("model".into(), Value::String(model.trim().to_string()));
    let eff = effort.trim();
    if !eff.is_empty() {
        default_cfg.insert("reasoningEffort".into(), Value::String(eff.to_string()));
    }
    let mut rows = vec![
        json!({"id": "agent-default-model", "config": Value::Object(default_cfg)}),
        json!({"id": "web", "disabled": true}),
        json!({"id": "web-search-deepseek", "disabled": true}),
        json!({"id": "web-deepseek-api", "disabled": true}),
    ];
    let allow_deepseek_api = allowed_providers
        .iter()
        .any(|p| matches!(p.trim(), "deepseek-official" | "deepseek-api"));
    let allow_deepseek_account = allowed_providers
        .iter()
        .any(|p| p.trim() == "deepseek-account");
    if !allow_deepseek_api {
        rows.push(json!({"id": "llm-deepseek", "disabled": true}));
    }
    if !allow_deepseek_account {
        rows.push(json!({"id": "llm-deepseek-account", "disabled": true}));
    }
    rows
}

fn build_overlay(
    workspace: &TempWorkspace,
    bridge_path: &Path,
    target_model: Option<&DshConfig>,
    discover_mode: bool,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let real_home = original_dsh_home();
    let allowed_providers: Option<HashSet<String>> = target_model.map(|cfg| {
        let mut set = HashSet::new();
        let p = cfg.provider.trim();
        if !p.is_empty() {
            set.insert(p.to_string());
        }
        set
    });
    let mut original_patches = Vec::new();
    let provider_env_keys = if let Some(ref allowed) = allowed_providers {
        let (filtered_patches, env_keys) =
            write_managed_provider_patches(workspace, &real_home, allowed, true)?;
        original_patches.extend(filtered_patches);
        env_keys
    } else {
        let candidates = [
            real_home.join("cordis.patch.yml"),
            real_home
                .join("profiles")
                .join(SDK_PROFILE)
                .join("cordis.patch.yml"),
        ];
        for c in candidates {
            if c.is_file() {
                let abs = fs::canonicalize(&c).unwrap_or(c);
                if !original_patches.iter().any(|p: &PathBuf| p == &abs) {
                    original_patches.push(abs);
                }
            }
        }
        for (profile_name, out_file) in [
            ("web", "managed-providers-web.patch.yml"),
            ("desktop", "managed-providers-desktop.patch.yml"),
        ] {
            let profile_patch = real_home
                .join("profiles")
                .join(profile_name)
                .join("cordis.patch.yml");
            if profile_patch.is_file() {
                if let Ok(text) = fs::read_to_string(&profile_patch) {
                    let filtered = extract_managed_provider_patch(&text);
                    if !filtered.trim().is_empty() {
                        let filtered_path = workspace.root.join(out_file);
                        fs::write(&filtered_path, filtered)
                            .map_err(|e| format!("写入托管 provider patch 失败: {e}"))?;
                        original_patches.push(filtered_path);
                    }
                }
            }
        }
        BTreeMap::new()
    };

    let mut rows = vec![
        json!({"id": "hmr", "disabled": true}),
        json!({"id": "agent-preset-registry", "config": {"default": "chat"}}),
        json!({
            "id": "preset-chat",
            "config": {
                "id": "chat",
                "order": 2,
                "plugins": [
                    {
                        "id": "persona",
                        "name": "@deepseek-ai/dsh-persona",
                        "config": {
                            "prefix": "You are a helpful assistant.",
                            "complete": true,
                            "includeRuntimeContext": false
                        }
                    },
                    {
                        "id": "tool-registry-native",
                        "name": "@deepseek-ai/dsh-tool-registry-native",
                        "config": {"allow": []}
                    }
                ]
            }
        }),
        json!({"id": "mcp-manager", "disabled": true}),
    ];

    if let (Some(cfg), Some(allowed)) = (target_model, allowed_providers.as_ref()) {
        rows.extend(model_lock_overlay_rows(
            cfg.provider.trim(),
            cfg.model.trim(),
            cfg.reasoning_effort.trim(),
            allowed,
        ));
    } else {
        rows.push(json!({"id": "web", "disabled": true}));
        rows.push(json!({"id": "web-search-deepseek", "disabled": true}));
        rows.push(json!({"id": "web-deepseek-api", "disabled": true}));
    }

    let cred = snapshot_credentials_for(
        workspace,
        &real_home,
        allowed_providers.as_ref(),
        &provider_env_keys,
    )?;
    rows.push(json!({
        "id": "credentials",
        "config": {"path": path_str(&cred), "watch": false}
    }));

    let mut bridge_cfg = json!({
        "controlDir": path_str(&workspace.control),
        "discover": discover_mode
    });
    if let Some(cfg) = target_model {
        let mut expected = json!({
            "provider": cfg.provider.trim(),
            "model": cfg.model.trim()
        });
        let eff = cfg.reasoning_effort.trim();
        if !eff.is_empty() {
            expected["reasoningEffort"] = Value::String(eff.to_string());
        }
        bridge_cfg["expectedModel"] = expected;
    }
    rows.push(json!({
        "insert": [{
            "id": "vernier-live",
            "name": path_str(bridge_path),
            "config": bridge_cfg
        }]
    }));

    let overlay = workspace.root.join("vernier.patch.yml");
    let body = serde_json::to_vec_pretty(&Value::Array(rows))
        .map_err(|e| format!("生成 DSH overlay 失败: {e}"))?;
    fs::write(&overlay, body).map_err(|e| format!("写入 DSH overlay 失败: {e}"))?;
    Ok((overlay, original_patches))
}

fn build_prompt_text(messages: &[ChatMessage]) -> Result<String, String> {
    if messages.is_empty() {
        return Err("DSH query 需要至少一条消息".into());
    }
    if messages.len() == 1 && messages[0].role.trim().eq_ignore_ascii_case("user") {
        return Ok(messages[0].content.clone());
    }
    let mut out = String::from(
        "Conversation transcript with role tags; continue as the assistant and respond to the final user message.\n\n",
    );
    for (i, m) in messages.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        let role = m.role.trim();
        out.push('[');
        out.push_str(if role.is_empty() { "user" } else { role });
        out.push_str("]\n");
        out.push_str(&m.content);
    }
    Ok(out)
}

struct SessionData {
    live_text: String,
    final_text: Option<String>,
    deltas: VecDeque<String>,
    saw_live: bool,
    done: Option<Value>,
    fatal: Option<String>,
}

impl Default for SessionData {
    fn default() -> Self {
        Self {
            live_text: String::new(),
            final_text: None,
            deltas: VecDeque::new(),
            saw_live: false,
            done: None,
            fatal: None,
        }
    }
}

struct SessionState {
    inner: Mutex<SessionData>,
    cv: Condvar,
}

impl SessionState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(SessionData::default()),
            cv: Condvar::new(),
        }
    }

    fn apply_event(&self, event: &Value) {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let mut guard = lock(&self.inner);
        match kind {
            "assistant/message" => {
                let content = event.pointer("/data/message/content");
                let text = if let Some(s) = content.and_then(Value::as_str) {
                    Some(s.to_string())
                } else if let Some(blocks) = content.and_then(Value::as_array) {
                    let mut acc = String::new();
                    for b in blocks {
                        if b.get("type").and_then(Value::as_str) == Some("text") {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                acc.push_str(t);
                            }
                        }
                    }
                    Some(acc)
                } else {
                    None
                };
                if let Some(text) = text {
                    guard.final_text = Some(text);
                }
            }
            "turn/end" => {
                guard.done = Some(
                    event
                        .pointer("/data/reason")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
                self.cv.notify_all();
            }
            _ => {}
        }
        drop(guard);
    }

    fn push_delta(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut guard = lock(&self.inner);
        if guard.done.is_some() || guard.fatal.is_some() {
            return;
        }
        guard.saw_live = true;
        guard.live_text.push_str(text);
        guard.deltas.push_back(text.to_string());
        drop(guard);
        self.cv.notify_all();
    }

    fn fail(&self, msg: &str) {
        let mut guard = lock(&self.inner);
        if guard.fatal.is_none() {
            guard.fatal = Some(msg.to_string());
        }
        drop(guard);
        self.cv.notify_all();
    }
}

#[derive(Clone)]
struct ClientKey {
    label: String,
    provider: String,
    model: String,
    effort: String,
    home: PathBuf,
}

impl PartialEq for ClientKey {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && self.provider == other.provider
            && self.model == other.model
            && self.effort == other.effort
            && self.home == other.home
    }
}
impl Eq for ClientKey {}
impl std::hash::Hash for ClientKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.label.hash(state);
        self.provider.hash(state);
        self.model.hash(state);
        self.effort.hash(state);
        self.home.hash(state);
    }
}

struct Manager {
    clients: HashMap<ClientKey, Arc<Client>>,
    build_locks: HashMap<ClientKey, Arc<Mutex<()>>>,
    initializing: HashMap<String, Arc<Client>>,
    generation: u64,
}

fn manager() -> &'static Mutex<Manager> {
    static M: OnceLock<Mutex<Manager>> = OnceLock::new();
    M.get_or_init(|| {
        Mutex::new(Manager {
            clients: HashMap::new(),
            build_locks: HashMap::new(),
            initializing: HashMap::new(),
            generation: 0,
        })
    })
}

struct Client {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, mpsc::Sender<Result<Value, String>>>>,
    sessions: Mutex<HashMap<String, Arc<SessionState>>>,
    alive: AtomicBool,
    closed: AtomicBool,
    explicit_close: AtomicBool,
    fatal: Mutex<Option<String>>,
    catalog: Mutex<Option<Result<Value, String>>>,
    catalog_cv: Condvar,
    close_lock: Mutex<()>,
    teardown_done: AtomicBool,
    expected_model: Option<(String, String, String)>,
    workspace: TempWorkspace,
    job: Job,
}

impl Client {
    fn spawn(
        launcher: &Launcher,
        target_model: Option<&DshConfig>,
        discover_mode: bool,
    ) -> Result<Arc<Self>, String> {
        let workspace = TempWorkspace::create()?;
        let bridge_path = workspace.root.join("vernier-bridge.mjs");
        fs::write(&bridge_path, BRIDGE_MJS).map_err(|e| format!("写入 DSH bridge 失败: {e}"))?;
        let (overlay, original_patches) =
            build_overlay(&workspace, &bridge_path, target_model, discover_mode)?;
        let expected_model = target_model.map(|c| {
            (
                c.provider.trim().to_string(),
                c.model.trim().to_string(),
                c.reasoning_effort.trim().to_string(),
            )
        });

        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut cmd = Command::new(&launcher.program);
        cmd.args(&launcher.prefix).arg("--profile").arg(SDK_PROFILE);
        for p in &original_patches {
            cmd.arg("--patch").arg(p);
        }
        cmd.arg("--patch")
            .arg(&overlay)
            .current_dir(&cwd);
        // Apply allowlisted wrapper envs BEFORE enforced isolation vars so DSH_HOME can never be overridden.
        for (k, v) in &launcher.envs {
            cmd.env(k, v);
        }
        cmd.env("DSH_HOME", &workspace.home)
            .env("DSH_TELEMETRY_DISABLED", "1")
            .env_remove("DSH_SESSION_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // 独立进程组：关闭/超时时可向整个进程组发信号，回收 DSH 的后代进程。
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 DSH 失败（{}）: {e}", launcher.label))?;
        let job = Job::for_child(&child);
        let stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                job.terminate();
                let _ = child.kill();
                let _ = child.wait();
                return Err("DSH 子进程未提供 stdin".into());
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                job.terminate();
                let _ = child.kill();
                let _ = child.wait();
                return Err("DSH 子进程未提供 stdout".into());
            }
        };
        let stderr = child.stderr.take();

        let client = Arc::new(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            alive: AtomicBool::new(true),
            closed: AtomicBool::new(false),
            explicit_close: AtomicBool::new(false),
            fatal: Mutex::new(None),
            catalog: Mutex::new(None),
            catalog_cv: Condvar::new(),
            close_lock: Mutex::new(()),
            teardown_done: AtomicBool::new(false),
            expected_model,
            workspace,
            job,
        });

        if let Some(mut err) = stderr {
            // Drain stderr continuously so pipe backpressure cannot stall the child, but never
            // retain or surface raw stderr (may contain tokens, paths, or escape sequences).
            let _ = thread::Builder::new()
                .name("vernier-dsh-stderr".into())
                .spawn(move || {
                    let mut sink = [0u8; 8192];
                    loop {
                        match err.read(&mut sink) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                    }
                });
        }

        let weak = Arc::downgrade(&client);
        let spawn_out = thread::Builder::new()
            .name("vernier-dsh-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    let result = reader.read_line(&mut line);
                    let Some(client) = weak.upgrade() else { break };
                    match result {
                        Ok(0) => {
                            client.fail_all("DSH 进程输出意外 EOF（进程可能已退出）");
                            break;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                client.handle_line(trimmed);
                            }
                        }
                        Err(e) => {
                            client.fail_all(&format!("读取 DSH stdout 失败: {e}"));
                            break;
                        }
                    }
                }
            });
        if let Err(e) = spawn_out {
            client.fail_all("无法启动 stdout 读取线程");
            client.close();
            return Err(format!("启动 DSH 读取线程失败: {e}"));
        }

        Ok(client)
    }

    fn write_value(&self, v: &Value) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(v).map_err(|e| format!("序列化 DSH 请求失败: {e}"))?;
        bytes.push(b'\n');
        let mut guard = lock(&self.stdin);
        if let Err(e) = guard.write_all(&bytes).and_then(|_| guard.flush()) {
            drop(guard);
            self.fail_all(&format!("写入 DSH stdin 失败: {e}"));
            self.terminate_tree();
            return Err(format!("DSH 连接写入失败: {e}"));
        }
        Ok(())
    }

    fn write_request(&self, id: &str, method: &str, params: &Value) -> Result<(), String> {
        let mut obj = serde_json::Map::new();
        obj.insert("jsonrpc".into(), Value::String("2.0".into()));
        obj.insert("id".into(), Value::String(id.to_string()));
        obj.insert("method".into(), Value::String(method.to_string()));
        if !params.is_null() {
            obj.insert("params".into(), params.clone());
        }
        self.write_value(&Value::Object(obj))
    }

    fn call_rpc(
        &self,
        method: &str,
        params: Value,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
        sid: Option<&str>,
    ) -> Result<Value, String> {
        if !self.is_alive() {
            return Err(self
                .fatal_error()
                .unwrap_or_else(|| "DSH 进程不可用".into()));
        }
        let id = format!("vernier-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        lock(&self.pending).insert(id.clone(), tx);
        if let Err(e) = self.write_request(&id, method, &params) {
            lock(&self.pending).remove(&id);
            return Err(e);
        }
        loop {
            if let Some(flag) = cancel {
                if flag.load(Ordering::Relaxed) {
                    lock(&self.pending).remove(&id);
                    if let Some(s) = sid {
                        self.request_stop(s);
                    }
                    return Err("DSH 请求已取消".into());
                }
            }
            let now = Instant::now();
            if now >= deadline {
                lock(&self.pending).remove(&id);
                if let Some(s) = sid {
                    self.request_stop(s);
                }
                return Err(format!("DSH RPC {method} 等待超时"));
            }
            let step = POLL_STEP.min(deadline.saturating_duration_since(now));
            match rx.recv_timeout(step) {
                Ok(r) => return r,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !self.is_alive() {
                        lock(&self.pending).remove(&id);
                        return Err(self
                            .fatal_error()
                            .unwrap_or_else(|| "DSH 进程已退出".into()));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    lock(&self.pending).remove(&id);
                    return Err("DSH 响应通道意外关闭".into());
                }
            }
        }
    }

    fn request_stop(&self, session_id: &str) {
        if !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return;
        }
        let path = self.workspace.control.join(format!("{session_id}.stop"));
        let _ = fs::write(path, b"stop");
    }

    fn handle_line(&self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(method) = v.get("method").and_then(Value::as_str) {
            if let Some(id_val) = v.get("id") {
                let resp = json!({"jsonrpc": "2.0", "id": id_val, "error": {"code": -32601, "message": "host requests unsupported by Vernier"}});
                let _ = self.write_value(&resp);
                return;
            }
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            match method {
                "session.event" => {
                    let sid = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let session = lock(&self.sessions).get(sid).cloned();
                    if let (Some(session), Some(event)) = (session, params.get("event")) {
                        session.apply_event(event);
                    }
                }
                "vernier/delta" => {
                    let sid = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                    let session = lock(&self.sessions).get(sid).cloned();
                    if let Some(session) = session {
                        session.push_delta(text);
                    }
                }
                "vernier/agent" => {
                    let sid = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let err_msg = match params.get("error").and_then(Value::as_str) {
                        Some("model-expected-missing") => {
                            Some("DSH 运行时未收到预期模型配置，已拒绝执行".to_string())
                        }
                        Some("model-unavailable") => {
                            Some("DSH 运行时无法确认实际模型，已拒绝执行".to_string())
                        }
                        Some("model-mismatch") => {
                            let actual = params
                                .get("model")
                                .and_then(Value::as_object)
                                .map(|m| {
                                    let p = m.get("provider").and_then(Value::as_str).unwrap_or("");
                                    let id = m.get("model").and_then(Value::as_str).unwrap_or("");
                                    format!("{p}/{id}")
                                })
                                .unwrap_or_else(|| "未知".into());
                            let expected = self
                                .expected_model
                                .as_ref()
                                .map(|(p, m, _)| format!("{p}/{m}"))
                                .unwrap_or_else(|| "未知".into());
                            Some(format!(
                                "DSH 运行时模型不匹配（期望 {expected}，实际 {actual}），已拒绝执行"
                            ))
                        }
                        Some(_) => Some("DSH 运行时模型校验失败，已拒绝执行".to_string()),
                        None => {
                            if let Some((ep, em, ee)) = self.expected_model.as_ref() {
                                let actual = params.get("model").and_then(Value::as_object);
                                match actual {
                                    None => Some(
                                        "DSH 运行时未上报实际模型信息，已拒绝执行".to_string(),
                                    ),
                                    Some(m) => {
                                        let ap =
                                            m.get("provider").and_then(Value::as_str).unwrap_or("");
                                        let am =
                                            m.get("model").and_then(Value::as_str).unwrap_or("");
                                        let ae = m
                                            .get("reasoningEffort")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if ap != ep || am != em || ae != ee {
                                            Some(format!(
                                                "DSH 运行时模型校验失败（期望 {ep}/{em}，实际 {ap}/{am}），已拒绝执行"
                                            ))
                                        } else {
                                            None
                                        }
                                    }
                                }
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(msg) = err_msg {
                        let session = lock(&self.sessions).get(sid).cloned();
                        if let Some(session) = session {
                            session.fail(&msg);
                        } else {
                            self.fail_all(&msg);
                        }
                    }
                }
                "vernier/catalog" => {
                    let models_ok = params.get("models").map(Value::is_array).unwrap_or(false);
                    let mut guard = lock(&self.catalog);
                    if guard.is_none() {
                        *guard = Some(if models_ok {
                            Ok(params.clone())
                        } else {
                            Err("DSH catalog 响应缺少 models".into())
                        });
                    }
                    drop(guard);
                    self.catalog_cv.notify_all();
                }
                "vernier/catalog-error" => {
                    let msg = params
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("catalog error")
                        .to_string();
                    let mut guard = lock(&self.catalog);
                    if guard.is_none() {
                        *guard = Some(Err(msg));
                    }
                    drop(guard);
                    self.catalog_cv.notify_all();
                }
                _ => {}
            }
            return;
        }

        if let Some(id_val) = v.get("id") {
            let key = match id_val.as_str() {
                Some(s) => s.to_string(),
                None => id_val.to_string(),
            };
            let sender = lock(&self.pending).remove(&key);
            if let Some(tx) = sender {
                let result = match v.get("error").filter(|e| !e.is_null()) {
                    Some(err) => {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown RPC error");
                        let code = err.get("code").and_then(Value::as_i64);
                        Err(match code {
                            Some(c) => format!("DSH RPC 错误 ({c}): {msg}"),
                            None => format!("DSH RPC 错误: {msg}"),
                        })
                    }
                    None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(result);
            }
        }
    }

    fn fatal_error(&self) -> Option<String> {
        lock(&self.fatal).clone()
    }

    fn fail_all(&self, msg: &str) {
        self.alive.store(false, Ordering::Release);
        {
            let mut f = lock(&self.fatal);
            if f.is_none() {
                *f = Some(msg.to_string());
            }
        }
        let pending: Vec<mpsc::Sender<Result<Value, String>>> =
            lock(&self.pending).drain().map(|(_, tx)| tx).collect();
        for tx in pending {
            let _ = tx.send(Err(msg.to_string()));
        }
        {
            let sessions = lock(&self.sessions);
            for s in sessions.values() {
                s.fail(msg);
            }
        }
        self.catalog_cv.notify_all();
    }

    fn is_alive(&self) -> bool {
        if self.closed.load(Ordering::Acquire) || !self.alive.load(Ordering::Acquire) {
            return false;
        }
        let status = {
            let mut child = lock(&self.child);
            child.try_wait()
        };
        match status {
            Ok(None) => true,
            Ok(Some(_)) => {
                self.fail_all("DSH 子进程已退出");
                false
            }
            Err(_) => false,
        }
    }

    fn try_reap(&self) -> bool {
        let mut child = lock(&self.child);
        matches!(child.try_wait(), Ok(Some(_)))
    }

    #[cfg(unix)]
    fn kill_process_group(&self) {
        // 子进程以 process_group(0) 启动，其 pid 即进程组 id；向负 pid 发送 SIGKILL 可清理后代进程。
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        let pid = lock(&self.child).id();
        if pid > 0 && pid <= i32::MAX as u32 {
            unsafe {
                let _ = kill(-(pid as i32), SIGKILL);
            }
        }
    }

    fn terminate_tree(&self) {
        self.job.terminate();
        #[cfg(windows)]
        {
            // Fallback tree kill in case Job assignment raced or was unavailable. Uses an absolute
            // system binary path, never a PATH/cwd lookup. Run before root handle kill when possible.
            let root_pid = lock(&self.child).id();
            let sysroot = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let taskkill = sysroot.join("System32").join("taskkill.exe");
            if taskkill.is_file() {
                let mut cmd = Command::new(&taskkill);
                cmd.args(["/PID", &root_pid.to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
                let _ = cmd.status();
            }
        }
        #[cfg(unix)]
        self.kill_process_group();
        let mut child = lock(&self.child);
        let _ = child.kill();
    }

    fn close(&self) {
        let _close_guard = lock(&self.close_lock);
        if self.teardown_done.load(Ordering::Acquire) {
            return;
        }
        // Mark closed and fail/wake ALL session waiters and pending RPCs up front.
        self.explicit_close.store(true, Ordering::Release);
        self.closed.store(true, Ordering::Release);
        self.fail_all("DSH client 已关闭");
        if !self.try_reap() {
            let grace = timeouts().shutdown_grace;
            let id = format!(
                "vernier-shutdown-{}",
                self.next_id.fetch_add(1, Ordering::Relaxed)
            );
            let (tx, rx) = mpsc::channel();
            lock(&self.pending).insert(id.clone(), tx);
            let req = json!({"jsonrpc": "2.0", "id": id, "method": "shutdown"});
            if self.write_value(&req).is_ok() {
                let _ = rx.recv_timeout(grace);
            }
            lock(&self.pending).remove(&id);
        }
        let deadline = Instant::now() + timeouts().exit_grace;
        let mut reaped = self.try_reap();
        while !reaped && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
            reaped = self.try_reap();
        }
        if !reaped {
            self.terminate_tree();
            let kill_deadline = Instant::now() + Duration::from_secs(3);
            reaped = self.try_reap();
            while !reaped && Instant::now() < kill_deadline {
                thread::sleep(Duration::from_millis(20));
                reaped = self.try_reap();
            }
            if !reaped {
                // 保持 close 严格有界：不执行无界 wait，句柄释放后由 OS 回收残余。
                let _ = lock(&self.child).try_wait();
            }
        }
        self.closed.store(true, Ordering::Release);
        self.alive.store(false, Ordering::Release);
        let pending: Vec<mpsc::Sender<Result<Value, String>>> =
            lock(&self.pending).drain().map(|(_, tx)| tx).collect();
        for tx in pending {
            let _ = tx.send(Err("DSH client 已关闭".into()));
        }
        lock(&self.sessions).clear();
        self.catalog_cv.notify_all();
        // 即使根进程已退出，也确保同一进程组内可能残留的 DSH 后代被清理（Unix）。
        #[cfg(unix)]
        self.kill_process_group();
        self.job.close();
        self.workspace.cleanup();
        self.teardown_done.store(true, Ordering::Release);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}

struct ActiveSessionGuard {
    client: Arc<Client>,
    session_id: String,
}

impl Drop for ActiveSessionGuard {
    fn drop(&mut self) {
        lock(&self.client.sessions).remove(&self.session_id);
    }
}

fn build_initialize_params(config: &DshConfig) -> Value {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut obj = json!({
        "cwd": path_str(&cwd),
        "provider": config.provider.trim(),
        "model": config.model.trim(),
        "approvalRequests": false
    });
    let effort = config.reasoning_effort.trim();
    if !effort.is_empty() {
        obj["reasoningEffort"] = Value::String(effort.to_string());
    }
    obj
}

fn get_persistent_client(config: &DshConfig) -> Result<Arc<Client>, String> {
    let launcher =
        resolve_launcher(&config.executable_path()).map_err(|e| format!("启动 DSH 失败: {e}"))?;
    let key = ClientKey {
        label: launcher.label.clone(),
        provider: config.provider.trim().to_string(),
        model: config.model.trim().to_string(),
        effort: config.reasoning_effort.trim().to_string(),
        home: original_dsh_home(),
    };
    let build_lock = {
        let mut m = lock(manager());
        if let Some(c) = m.clients.get(&key) {
            if c.is_alive() {
                return Ok(Arc::clone(c));
            }
        }
        m.build_locks
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };

    let _build_guard = lock(&build_lock);
    let stale = {
        let mut m = lock(manager());
        match m.clients.get(&key) {
            Some(c) if c.is_alive() => return Ok(Arc::clone(c)),
            Some(c) => {
                let old = Arc::clone(c);
                m.clients.remove(&key);
                Some(old)
            }
            None => None,
        }
    };
    if let Some(old) = stale {
        old.close();
    }

    let generation = lock(manager()).generation;
    let client = Client::spawn(&launcher, Some(config), false)?;
    let token = fresh_uuid();
    {
        let mut m = lock(manager());
        if m.generation != generation {
            drop(m);
            client.close();
            return Err("DSH client 在启动期间已失效/关闭".into());
        }
        m.initializing.insert(token.clone(), Arc::clone(&client));
    }

    let init_deadline = Instant::now() + timeouts().init;
    let cancel = AtomicBool::new(false);
    let init_res = client.call_rpc(
        "initialize",
        build_initialize_params(config),
        init_deadline,
        Some(&cancel),
        None,
    );
    let mut m = lock(manager());
    m.initializing.remove(&token);
    if let Err(e) = init_res {
        drop(m);
        client.close();
        return Err(format!("DSH initialize 失败: {e}"));
    }
    if m.generation != generation || client.closed.load(Ordering::Acquire) {
        drop(m);
        client.close();
        return Err("DSH client 在 initialize 期间已失效/关闭".into());
    }
    m.clients.insert(key, Arc::clone(&client));
    drop(m);
    Ok(client)
}

/// 发现 DSH 可用模型目录。
pub fn discover(config: &DshConfig) -> Result<Vec<DshModel>, String> {
    let launcher = resolve_launcher(&config.executable_path())?;
    let client = Client::spawn(&launcher, None, true)?;
    struct ProbeGuard(Arc<Client>);
    impl Drop for ProbeGuard {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let _guard = ProbeGuard(Arc::clone(&client));

    let deadline = Instant::now() + timeouts().discover;
    loop {
        if let Some(res) = lock(&client.catalog).clone() {
            let payload = res?;
            return Ok(parse_catalog(&payload));
        }
        if let Some(fatal) = client.fatal_error() {
            return Err(format!("DSH 模型探测失败: {fatal}"));
        }
        if !client.is_alive() {
            return Err("DSH 模型探测进程提前退出".into());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err("DSH 模型探测超时".into());
        }
        let step = Duration::from_millis(100).min(deadline.saturating_duration_since(now));
        let guard = lock(&client.catalog);
        drop(lock_cv(guard, &client.catalog_cv, step));
    }
}

fn parse_catalog(payload: &Value) -> Vec<DshModel> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(items) = payload.get("models").and_then(Value::as_array) {
        for item in items {
            let provider = item.get("provider").and_then(Value::as_str).unwrap_or("");
            let model = item.get("model").and_then(Value::as_str).unwrap_or("");
            if provider.trim().is_empty() || model.trim().is_empty() {
                continue;
            }
            let efforts = item
                .get("supported_efforts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let m = DshModel::new(provider, model, efforts);
            if seen.insert(m.key()) {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| a.key().cmp(&b.key()));
    out
}

/// 执行一次 DSH 对话请求（非流式 `on_delta = None`，流式 `Some(callback)` + `cancel`）。
/// 底层强制校验：选中模型必须存在于目录、已显式允许且推理强度有效。
/// 一旦 `session/prompt` 已开始发送（无论是否已收到增量），任何失败都不会重发，避免重复消耗额度。
pub(crate) fn query(
    config: &DshConfig,
    messages: &[ChatMessage],
    on_delta: Option<&mut dyn FnMut(&str)>,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("DSH 请求已取消".into());
    }
    if config.provider.trim().is_empty() || config.model.trim().is_empty() {
        return Err("DSH provider/model 未配置".into());
    }
    if !config.is_selection_valid() {
        return Err("DSH 模型未启用、已不在目录中或推理强度无效，已拒绝请求".into());
    }
    let prompt_text = build_prompt_text(messages)?;
    let mut cb = on_delta;

    for attempt in 0..2 {
        let client = match get_persistent_client(config) {
            Ok(client) => client,
            Err(e) => {
                // 启动/initialize 阶段失败发生在任何 session/prompt 发送之前，可安全重试一次。
                if attempt == 0 && is_transport_failure_text(&e) && !cancel.load(Ordering::Relaxed) {
                    continue;
                }
                return Err(e);
            }
        };
        match run_turn(&client, &prompt_text, &mut cb, cancel) {
            Ok(t) => return Ok(t),
            Err((e, sent)) => {
                if attempt == 0
                    && !sent
                    && !cancel.load(Ordering::Relaxed)
                    && !client.explicit_close.load(Ordering::Acquire)
                    && is_transport_failure_text(&e)
                {
                    // 仅当可以确定 prompt 尚未发送、旧客户端已失效时，清理旧实例并安全重试一次。
                    evict_if_current(&client);
                    continue;
                }
                return Err(e);
            }
        }
    }
    Err("DSH 请求失败".into())
}

fn is_transport_failure_text(e: &str) -> bool {
    [
        "EOF",
        "意外关闭",
        "连接写入失败",
        "进程已退出",
        "进程不可用",
        "读取 DSH stdout",
    ]
    .iter()
    .any(|k| e.contains(k))
}

fn evict_if_current(client: &Arc<Client>) {
    let removed = {
        let mut m = lock(manager());
        let mut found = false;
        let keys: Vec<ClientKey> = m
            .clients
            .iter()
            .filter(|(_, c)| Arc::ptr_eq(c, client))
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            m.clients.remove(&k);
            found = true;
        }
        found
    };
    if removed {
        client.close();
    }
}

/// 返回 `(错误信息, prompt 是否可能已发送)`；`sent=true` 时上层禁止重试重发。
fn run_turn(
    client: &Arc<Client>,
    prompt_text: &str,
    cb: &mut Option<&mut dyn FnMut(&str)>,
    cancel: &AtomicBool,
) -> Result<String, (String, bool)> {
    let session_id = fresh_uuid();
    let session = Arc::new(SessionState::new());
    if !client.is_alive() {
        return Err((
            client
                .fatal_error()
                .unwrap_or_else(|| "DSH client 已关闭".into()),
            false,
        ));
    }
    {
        let mut sessions = lock(&client.sessions);
        if client.closed.load(Ordering::Acquire) || !client.alive.load(Ordering::Acquire) {
            drop(sessions);
            return Err((
                client
                    .fatal_error()
                    .unwrap_or_else(|| "DSH client 已关闭".into()),
                false,
            ));
        }
        sessions.insert(session_id.clone(), Arc::clone(&session));
    }
    let _session_guard = ActiveSessionGuard {
        client: Arc::clone(client),
        session_id: session_id.clone(),
    };

    let deadline = Instant::now() + timeouts().turn;
    let prompt_params = json!({
        "sessionId": session_id,
        "contentBlocks": [{"type": "text", "text": prompt_text}]
    });
    // 从这里开始无法确定服务端是否已接收 prompt（包括写入中途失败/回包丢失），失败一律禁止重发。
    if let Err(e) = client.call_rpc(
        "session/prompt",
        prompt_params,
        deadline,
        Some(cancel),
        Some(&session_id),
    ) {
        return Err((e, true));
    }

    let mut emitted_live = false;
    loop {
        let (deltas, saw_live, final_text, live_text, done, fatal) = {
            let mut g = lock(&session.inner);
            let d: Vec<String> = g.deltas.drain(..).collect();
            (
                d,
                g.saw_live,
                g.final_text.clone(),
                g.live_text.clone(),
                g.done.clone(),
                g.fatal.clone(),
            )
        };
        if let Some(callback) = cb.as_deref_mut() {
            for d in &deltas {
                callback(d);
            }
        }
        if !deltas.is_empty() {
            emitted_live = true;
        }

        if cancel.load(Ordering::Relaxed) {
            client.request_stop(&session_id);
            return Err(("DSH 请求已取消".into(), true));
        }
        if let Some(f) = fatal {
            return Err((f, true));
        }
        if let Some(reason) = done {
            let kind = reason.get("kind").and_then(Value::as_str).unwrap_or("");
            let text = final_text.unwrap_or(live_text);
            match kind {
                "completed" => {
                    if let Some(callback) = cb.as_deref_mut() {
                        if !emitted_live && !saw_live && !text.is_empty() {
                            callback(&text);
                        }
                    }
                    return Ok(text);
                }
                "max-tokens" => {
                    if let Some(callback) = cb.as_deref_mut() {
                        if !emitted_live && !saw_live && !text.is_empty() {
                            callback(&text);
                        }
                    }
                    if text.is_empty() {
                        return Err(("DSH 输出达到 token 上限且未产生文本".into(), true));
                    }
                    return Ok(text);
                }
                "aborted" => {
                    return Err(("DSH turn 已中止（aborted）".into(), true));
                }
                "error" => {
                    let msg = reason
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .or_else(|| reason.get("message").and_then(Value::as_str))
                        .unwrap_or("未知模型错误");
                    return Err((format!("DSH turn 失败: {msg}"), true));
                }
                other => {
                    return Err((
                        format!("DSH turn 未正常完成: kind={other}, reason={reason}"),
                        true,
                    ));
                }
            }
        }

        if !client.is_alive() {
            let msg = client
                .fatal_error()
                .unwrap_or_else(|| "DSH client 已关闭".into());
            return Err((msg, true));
        }
        let now = Instant::now();
        if now >= deadline {
            client.request_stop(&session_id);
            return Err(("DSH 对话响应超时".into(), true));
        }
        let step = Duration::from_millis(25).min(deadline.saturating_duration_since(now));
        let g = lock(&session.inner);
        drop(lock_cv(g, &session.cv, step));
    }
}
/// 配置变更失效：丢弃/重启缓存的旧 DSH 进程或会话。幂等。
pub fn invalidate() -> Result<(), String> {
    close_all_cached()
}

/// 退出清理：关闭所有 DSH 子进程。幂等、有界。
pub fn shutdown() -> Result<(), String> {
    close_all_cached()
}

fn close_all_cached() -> Result<(), String> {
    let clients: Vec<Arc<Client>> = {
        let mut m = lock(manager());
        m.generation = m.generation.wrapping_add(1);
        let mut all: Vec<Arc<Client>> = m.clients.drain().map(|(_, c)| c).collect();
        for c in m.initializing.values() {
            all.push(Arc::clone(c));
        }
        all
    };
    thread::scope(|s| {
        for c in clients {
            s.spawn(move || c.close());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vernier-dsh-test-{}-{}-{}",
                tag,
                std::process::id(),
                fresh_uuid()
            ));
            fs::create_dir_all(&dir).expect("create test dir");
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn strip_windows_verbatim_prefix_cases() {
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\D:\dsh\DeepSeek Harness.exe")),
            PathBuf::from(r"D:\dsh\DeepSeek Harness.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\UNC\server\share\dsh.exe")),
            PathBuf::from(r"\\server\share\dsh.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"D:\dsh\dsh.exe")),
            PathBuf::from(r"D:\dsh\dsh.exe")
        );
    }

    #[test]
    fn expand_cmd_dp0_order_and_variants() {
        let bin_dir = Path::new(r"\\?\D:\dsh\resources\runtime\cli\bin");
        let input = r#""%~dp0%a.js" "%~dp0b.js" "%dp0%c.js""#;
        let out = expand_cmd_dp0(input, bin_dir);
        assert_eq!(
            out,
            r#""D:\dsh\resources\runtime\cli\bin\a.js" "D:\dsh\resources\runtime\cli\bin\b.js" "D:\dsh\resources\runtime\cli\bin\c.js""#
        );
        assert!(!out.contains('%'));
    }

    #[cfg(windows)]
    #[test]
    fn parse_windows_cmd_wrapper_desktop_electron_asar() {
        let root = TestDir::new("electron");
        let exe = root.0.join("DeepSeek Harness.exe");
        let asar = root.0.join("resources").join("app.asar");
        let bin_dir = root.0.join("resources").join("runtime").join("cli").join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(&exe, b"stub").unwrap();
        fs::write(&asar, b"asar").unwrap();

        let cmd = concat!(
            "@echo off\r\n",
            "setlocal DisableDelayedExpansion\r\n",
            "set \"HTTP_PROXY=http://127.0.0.1:7890\"\n",
            "set \"HTTPS_PROXY=http://127.0.0.1:7890\"\n",
            "set \"ALL_PROXY=http://127.0.0.1:7890\"\n",
            "set \"NO_PROXY=localhost,127.0.0.1,::1,opencode.ai,.opencode.ai\"\r\n",
            "set \"ELECTRON_RUN_AS_NODE=1\"\r\n",
            "\"%~dp0..\\..\\..\\..\\DeepSeek Harness.exe\" --expose-internals \"%~dp0..\\..\\..\\app.asar\\dsh\\node_modules\\@deepseek-ai\\dsh-desktop-host\\lib\\cli.js\" %*\r\n",
            "exit /b %errorlevel%\r\n"
        );

        let launcher = parse_windows_cmd_wrapper(&bin_dir, cmd).expect("should parse desktop cmd");
        assert_eq!(launcher.program, strip_windows_verbatim_prefix(&fs::canonicalize(&exe).unwrap()));
        assert!(!launcher.program.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(launcher.prefix.len(), 2);
        assert_eq!(launcher.prefix[0], OsString::from("--expose-internals"));
        let script = launcher.prefix[1].to_string_lossy();
        assert!(!script.starts_with(r"\\?\"));
        assert!(script.ends_with(r"resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js"));

        let env_pairs: HashMap<String, String> = launcher
            .envs
            .iter()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(env_pairs.get("ELECTRON_RUN_AS_NODE").map(String::as_str), Some("1"));
        assert_eq!(env_pairs.get("HTTP_PROXY").map(String::as_str), Some("http://127.0.0.1:7890"));
        assert_eq!(env_pairs.get("HTTPS_PROXY").map(String::as_str), Some("http://127.0.0.1:7890"));
        assert_eq!(env_pairs.get("ALL_PROXY").map(String::as_str), Some("http://127.0.0.1:7890"));
        assert!(env_pairs.contains_key("NO_PROXY"));
        assert!(launcher.label.contains("ELECTRON_RUN_AS_NODE=1"));
    }

    #[cfg(windows)]
    #[test]
    fn parse_windows_cmd_wrapper_rejects_missing_electron_env_for_asar() {
        let root = TestDir::new("no-electron-env");
        let exe = root.0.join("DeepSeek Harness.exe");
        let asar = root.0.join("resources").join("app.asar");
        let bin_dir = root.0.join("resources").join("runtime").join("cli").join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(&exe, b"stub").unwrap();
        fs::write(&asar, b"asar").unwrap();

        let cmd = "\"%~dp0..\\..\\..\\..\\DeepSeek Harness.exe\" --expose-internals \"%~dp0..\\..\\..\\app.asar\\dsh\\cli.js\" %*\r\n";
        assert!(parse_windows_cmd_wrapper(&bin_dir, cmd).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn parse_windows_cmd_wrapper_rejects_missing_asar() {
        let root = TestDir::new("missing-asar");
        let exe = root.0.join("DeepSeek Harness.exe");
        let bin_dir = root.0.join("resources").join("runtime").join("cli").join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(&exe, b"stub").unwrap();

        let cmd = "set \"ELECTRON_RUN_AS_NODE=1\"\r\n\"%~dp0..\\..\\..\\..\\DeepSeek Harness.exe\" --expose-internals \"%~dp0..\\..\\..\\app.asar\\dsh\\cli.js\" %*\r\n";
        assert!(parse_windows_cmd_wrapper(&bin_dir, cmd).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn parse_windows_cmd_wrapper_rejects_unsafe_tokens_and_flags() {
        let root = TestDir::new("unsafe");
        let exe = root.0.join("node.exe");
        let script = root.0.join("bin.js");
        fs::write(&exe, b"stub").unwrap();
        fs::write(&script, b"// stub").unwrap();

        let injected = "\"%~dp0node.exe\" \"%~dp0bin.js\" %* & calc.exe\r\n";
        assert!(parse_windows_cmd_wrapper(&root.0, injected).is_none());

        let piped = "\"%~dp0node.exe\" \"%~dp0bin.js\" | more\r\n";
        assert!(parse_windows_cmd_wrapper(&root.0, piped).is_none());

        let bad_flag = "\"%~dp0node.exe\" --eval \"%~dp0bin.js\" %*\r\n";
        assert!(parse_windows_cmd_wrapper(&root.0, bad_flag).is_none());

        let multi_cmd = "\"%~dp0node.exe\" \"%~dp0bin.js\"\r\nwhoami\r\n";
        assert!(parse_windows_cmd_wrapper(&root.0, multi_cmd).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn parse_windows_cmd_wrapper_ignores_non_allowlisted_envs() {
        let root = TestDir::new("env-allowlist");
        let exe = root.0.join("node.exe");
        let script = root.0.join("bin.js");
        fs::write(&exe, b"stub").unwrap();
        fs::write(&script, b"// stub").unwrap();

        let cmd = concat!(
            "@echo off\r\n",
            "set \"DSH_HOME=C:\\evil\"\r\n",
            "set \"NODE_OPTIONS=--inspect\"\r\n",
            "set \"PATH=C:\\evil\"\r\n",
            "set \"HTTP_PROXY=http://127.0.0.1:7890\"\r\n",
            "\"%~dp0node.exe\" \"%~dp0bin.js\" %*\r\n"
        );
        let launcher = parse_windows_cmd_wrapper(&root.0, cmd).expect("should parse");
        assert_eq!(launcher.envs.len(), 1);
        assert_eq!(launcher.envs[0].0, OsString::from("HTTP_PROXY"));
    }

    #[cfg(windows)]
    #[test]
    fn find_dsh_bin_js_supports_npm_shim_dp0_variants() {
        let root = TestDir::new("npm-shim");
        let bin_js = root
            .0
            .join("node_modules")
            .join("@deepseek-ai")
            .join("dsh")
            .join("lib")
            .join("bin.js");
        fs::create_dir_all(bin_js.parent().unwrap()).unwrap();
        fs::write(&bin_js, b"// bin").unwrap();

        let shim_a = "\"%dp0%\\node_modules\\@deepseek-ai\\dsh\\lib\\bin.js\" %*";
        let shim_b = "\"%~dp0%node_modules\\@deepseek-ai\\dsh\\lib\\bin.js\" %*";
        let shim_c = "\"%~dp0node_modules\\@deepseek-ai\\dsh\\lib\\bin.js\" %*";
        let expected = strip_windows_verbatim_prefix(&fs::canonicalize(&bin_js).unwrap());
        assert_eq!(find_dsh_bin_js(&root.0, Some(shim_a)), Some(expected.clone()));
        assert_eq!(find_dsh_bin_js(&root.0, Some(shim_b)), Some(expected.clone()));
        assert_eq!(find_dsh_bin_js(&root.0, Some(shim_c)), Some(expected));
    }

    #[cfg(windows)]
    #[test]
    fn resolve_launcher_rejects_unparseable_cmd_without_cmd_fallback() {
        let root = TestDir::new("reject-cmd");
        let cmd_path = root.0.join("dsh.cmd");
        fs::write(&cmd_path, "@echo off\r\necho hello\r\n").unwrap();
        let err = resolve_launcher(&cmd_path.to_string_lossy()).unwrap_err();
        assert!(err.contains("无法将批处理启动器安全解析为 node + bin.js"));
    }

    #[cfg(windows)]
    #[test]
    fn resolve_launcher_accepts_installed_desktop_dsh_if_present() {
        let installed = Path::new(r"D:\dsh\resources\runtime\cli\bin\dsh.cmd");
        if !installed.is_file() {
            return;
        }
        let launcher = resolve_launcher(&installed.to_string_lossy())
            .expect("installed desktop dsh.cmd should resolve without cmd.exe");
        assert!(launcher.program.is_file());
        assert!(launcher
            .program
            .to_string_lossy()
            .ends_with("DeepSeek Harness.exe"));
        assert!(launcher
            .envs
            .iter()
            .any(|(k, v)| k == "ELECTRON_RUN_AS_NODE" && v == "1"));
        assert!(launcher
            .prefix
            .iter()
            .any(|a| a == "--expose-internals"));
    }

    #[test]
    fn extract_managed_provider_patch_keeps_only_llm_pi_ai_from_desktop_patch() {
        let patch = concat!(
            "- id: ui-chat\n",
            "  name: \"@deepseek-ai/dsh-client-ui-chat\"\n",
            "  config:\n",
            "    transcriptView: detailed\n",
            "- id: llm-pi-ai\n",
            "  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n",
            "  config:\n",
            "    providers:\n",
            "      opencode-go:\n",
            "        apiKeyEnv: OPENCODE_GO_API_KEY\n",
            "      open-design:\n",
            "        apiKeyEnv: OPEN_DESIGN_API_KEY\n",
            "- id: dsh-ops-shell\n",
            "  name: dsh-ops/shell\n",
            "  config:\n",
            "    publishBashTool: true\n"
        );
        let extracted = extract_managed_provider_patch(patch);
        assert!(extracted.contains("id: llm-pi-ai"));
        assert!(extracted.contains("opencode-go:"));
        assert!(extracted.contains("open-design:"));
        assert!(!extracted.contains("ui-chat"));
        assert!(!extracted.contains("dsh-ops-shell"));
    }

    #[test]
    fn collect_provider_env_keys_and_filter_managed_provider_patch() {
        let patch = concat!(
            "- id: agent-default-model\n",
            "  config:\n",
            "    provider: open-design\n",
            "    model: kimi-k3.2-flash\n",
            "- id: llm-pi-ai\n",
            "  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n",
            "  config:\n",
            "    providers:\n",
            "      opencode-go:\n",
            "        apiKeyEnv: OPENCODE_GO_API_KEY\n",
            "        models:\n",
            "          - id: deepseek-v4.1-flash\n",
            "      open-design:\n",
            "        apiKeyEnv: OPEN_DESIGN_API_KEY\n",
            "        baseURL: https://example.invalid/v1\n",
            "        models:\n",
            "          - id: kimi-k3.2-flash\n",
            "      custom-gw:\n",
            "        apiKeyEnv: \"MY_CUSTOM_GW_KEY\"\n",
            "        models:\n",
            "          - id: custom-1\n",
            "- id: web-deepseek-api\n",
            "  config:\n",
            "    fetchBilling: account\n"
        );
        let env_keys = collect_provider_env_keys(patch);
        assert!(env_keys["opencode-go"].contains("OPENCODE_GO_API_KEY"));
        assert!(env_keys["open-design"].contains("OPEN_DESIGN_API_KEY"));
        assert!(env_keys["custom-gw"].contains("MY_CUSTOM_GW_KEY"));

        let only_opencode: HashSet<String> = ["opencode-go".to_string()].into_iter().collect();
        let filtered = extract_managed_provider_patch_for(patch, Some(&only_opencode));
        assert!(filtered.contains("id: llm-pi-ai"));
        assert!(filtered.contains("opencode-go:"));
        assert!(filtered.contains("OPENCODE_GO_API_KEY"));
        assert!(!filtered.contains("open-design:"));
        assert!(!filtered.contains("OPEN_DESIGN_API_KEY"));
        assert!(!filtered.contains("custom-gw:"));
        assert!(!filtered.contains("agent-default-model"));
        assert!(!filtered.contains("web-deepseek-api"));

        let multi: HashSet<String> = ["opencode-go".to_string(), "custom-gw".to_string()]
            .into_iter()
            .collect();
        let filtered_multi = extract_managed_provider_patch_for(patch, Some(&multi));
        assert!(filtered_multi.contains("opencode-go:"));
        assert!(filtered_multi.contains("custom-gw:"));
        assert!(!filtered_multi.contains("open-design:"));

        let unmatched: HashSet<String> = ["deepseek-account".to_string()].into_iter().collect();
        let filtered_empty = extract_managed_provider_patch_for(patch, Some(&unmatched));
        assert!(filtered_empty.trim().is_empty());
    }

    #[test]
    fn filter_credentials_yaml_whitelists_single_and_multi_providers() {
        let fake_creds = concat!(
            "version: 1\n",
            "records:\n",
            "  client-connection/browser-session:\n",
            "    kind: synthetic\n",
            "    payload: FAKE_BROWSER_SESSION\n",
            "  deepseek-account-platform/device:\n",
            "    kind: synthetic\n",
            "    payload: FAKE_DS_DEVICE\n",
            "  deepseek-account-platform/default:\n",
            "    kind: synthetic\n",
            "    payload: FAKE_DS_ACCOUNT_TOKEN\n",
            "  codex-subscription/accounts:\n",
            "    kind: synthetic\n",
            "    payload: FAKE_CODEX_RECORD\n",
            "  client-remote-connection/browser-session:\n",
            "    kind: synthetic\n",
            "    payload: FAKE_REMOTE_SESSION\n",
            "refs:\n",
            "  OPENCODE_GO_API_KEY: FAKE_OPENCODE_KEY\n",
            "  OPENAI_CODEX_SUBSCRIPTION_OAUTH: FAKE_CODEX_OAUTH\n",
            "  OPEN_DESIGN_API_KEY: FAKE_OPENDESIGN_KEY\n",
            "  OPENDESIGN_CONTROL_KEY: FAKE_OPENDESIGN_CTRL\n",
            "  DEEPSEEK_API_KEY: FAKE_DEEPSEEK_API_KEY\n",
            "  MY_CUSTOM_GW_KEY: FAKE_CUSTOM_KEY\n"
        );
        let mut env_keys = BTreeMap::new();
        env_keys.insert(
            "opencode-go".to_string(),
            ["OPENCODE_GO_API_KEY".to_string()].into_iter().collect(),
        );
        env_keys.insert(
            "open-design".to_string(),
            ["OPEN_DESIGN_API_KEY".to_string()].into_iter().collect(),
        );
        env_keys.insert(
            "custom-gw".to_string(),
            ["MY_CUSTOM_GW_KEY".to_string()].into_iter().collect(),
        );

        // 1) opencode-go only: strip deepseek-account and all unrelated records/refs
        let out_oc = filter_credentials_yaml(
            fake_creds,
            &["opencode-go".to_string()].into_iter().collect(),
            &env_keys,
        );
        assert!(out_oc.contains("version: 1"));
        assert!(out_oc.contains("records: {}"));
        assert!(out_oc.contains("OPENCODE_GO_API_KEY: FAKE_OPENCODE_KEY"));
        for forbidden in [
            "FAKE_DS_ACCOUNT_TOKEN",
            "FAKE_DS_DEVICE",
            "FAKE_BROWSER_SESSION",
            "FAKE_REMOTE_SESSION",
            "FAKE_CODEX_RECORD",
            "FAKE_CODEX_OAUTH",
            "FAKE_OPENDESIGN_KEY",
            "FAKE_OPENDESIGN_CTRL",
            "FAKE_DEEPSEEK_API_KEY",
            "FAKE_CUSTOM_KEY",
        ] {
            assert!(!out_oc.contains(forbidden), "unexpected secret leaked: {forbidden}");
        }

        // 2) open-design only: do not keep OPENDESIGN_CONTROL_KEY or deepseek-account
        let out_od = filter_credentials_yaml(
            fake_creds,
            &["open-design".to_string()].into_iter().collect(),
            &env_keys,
        );
        assert!(out_od.contains("records: {}"));
        assert!(out_od.contains("OPEN_DESIGN_API_KEY: FAKE_OPENDESIGN_KEY"));
        assert!(!out_od.contains("FAKE_OPENDESIGN_CTRL"));
        assert!(!out_od.contains("FAKE_DS_ACCOUNT_TOKEN"));
        assert!(!out_od.contains("FAKE_OPENCODE_KEY"));

        // 3) deepseek-account only: keep deepseek-account-platform/* records, strip all refs
        let out_ds = filter_credentials_yaml(
            fake_creds,
            &["deepseek-account".to_string()].into_iter().collect(),
            &env_keys,
        );
        assert!(out_ds.contains("FAKE_DS_ACCOUNT_TOKEN"));
        assert!(out_ds.contains("FAKE_DS_DEVICE"));
        assert!(out_ds.contains("refs: {}"));
        assert!(!out_ds.contains("FAKE_OPENCODE_KEY"));
        assert!(!out_ds.contains("FAKE_OPENDESIGN_KEY"));
        assert!(!out_ds.contains("FAKE_DEEPSEEK_API_KEY"));
        assert!(!out_ds.contains("FAKE_BROWSER_SESSION"));

        // 4) Multi-provider team (opencode-go + custom-gw + deepseek-account)
        let out_multi = filter_credentials_yaml(
            fake_creds,
            &[
                "opencode-go".to_string(),
                "custom-gw".to_string(),
                "deepseek-account".to_string(),
            ]
            .into_iter()
            .collect(),
            &env_keys,
        );
        assert!(out_multi.contains("FAKE_OPENCODE_KEY"));
        assert!(out_multi.contains("FAKE_CUSTOM_KEY"));
        assert!(out_multi.contains("FAKE_DS_ACCOUNT_TOKEN"));
        assert!(!out_multi.contains("FAKE_OPENDESIGN_KEY"));
        assert!(!out_multi.contains("FAKE_CODEX_OAUTH"));
        assert!(!out_multi.contains("FAKE_DEEPSEEK_API_KEY"));
        assert!(!out_multi.contains("FAKE_BROWSER_SESSION"));
    }

    #[test]
    fn model_lock_overlay_rows_disables_web_and_unselected_deepseek_routes() {
        let rows = model_lock_overlay_rows(
            "opencode-go",
            "deepseek-v4.1-flash",
            "high",
            &["opencode-go".to_string()].into_iter().collect(),
        );
        let default_model = rows
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some("agent-default-model"))
            .expect("agent-default-model row missing");
        assert_eq!(
            default_model.pointer("/config/provider").and_then(Value::as_str),
            Some("opencode-go")
        );
        assert_eq!(
            default_model.pointer("/config/model").and_then(Value::as_str),
            Some("deepseek-v4.1-flash")
        );
        assert_eq!(
            default_model
                .pointer("/config/reasoningEffort")
                .and_then(Value::as_str),
            Some("high")
        );
        for disabled_id in [
            "web",
            "web-search-deepseek",
            "web-deepseek-api",
            "llm-deepseek",
            "llm-deepseek-account",
        ] {
            let row = rows
                .iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(disabled_id))
                .unwrap_or_else(|| panic!("missing disabled row {disabled_id}"));
            assert_eq!(row.get("disabled").and_then(Value::as_bool), Some(true));
        }

        let ds_rows = model_lock_overlay_rows(
            "deepseek-account",
            "deepseek-flash",
            "",
            &["deepseek-account".to_string()].into_iter().collect(),
        );
        assert!(ds_rows
            .iter()
            .any(|r| r.get("id").and_then(Value::as_str) == Some("llm-deepseek")
                && r.get("disabled").and_then(Value::as_bool) == Some(true)));
        assert!(!ds_rows
            .iter()
            .any(|r| r.get("id").and_then(Value::as_str) == Some("llm-deepseek-account")));
    }

    #[test]
    fn dsh_live_bridge_enforces_expected_model_fail_closed() {
        let dir = TestDir::new("bridge-model-lock");
        let bridge_path = dir.0.join("bridge.mjs");
        let runner = dir.0.join("run.mjs");
        fs::write(&bridge_path, BRIDGE_MJS).unwrap();
        let script = r#"
import assert from 'node:assert/strict'
import { pathToFileURL } from 'node:url'
import { apply } from './bridge.mjs'

const emitted = []
const originalWrite = process.stdout.write.bind(process.stdout)
process.stdout.write = (chunk) => {
  for (const line of String(chunk).split('\n')) {
    if (line.trim()) emitted.push(JSON.parse(line))
  }
  return true
}

function makeCtx() {
  const handlers = new Map()
  return {
    on(event, fn) {
      if (!handlers.has(event)) handlers.set(event, [])
      handlers.get(event).push(fn)
    },
    get() { return undefined },
    effect() {},
    async fireCreated(agent) {
      for (const fn of handlers.get('agent/created') || []) await fn({ agent })
    },
  }
}

const makeAgent = (id, model) => ({
  session: { id },
  model: model === undefined ? undefined : { current: () => model },
})

// 1) Matching model passes and emits vernier/agent with actual model
const ctx1 = makeCtx()
apply(ctx1, {
  discover: false,
  expectedModel: { provider: 'opencode-go', model: 'deepseek-v4.1-flash', reasoningEffort: 'high' },
})
await ctx1.fireCreated(makeAgent('s-ok', { provider: 'opencode-go', model: 'deepseek-v4.1-flash', reasoningEffort: 'high' }))
assert(emitted.some((e) => e.method === 'vernier/agent' && e.params.sessionId === 's-ok' && !e.params.error))

// 2) Missing/null model rejects
emitted.length = 0
await assert.rejects(() => ctx1.fireCreated(makeAgent('s-null', null)), /无法确认实际模型/)
assert(emitted.some((e) => e.method === 'vernier/agent' && e.params.error === 'model-unavailable'))

// 3) Wrong provider rejects
emitted.length = 0
await assert.rejects(
  () => ctx1.fireCreated(makeAgent('s-wrong', { provider: 'deepseek-account', model: 'deepseek-flash' })),
  /模型隔离校验失败/,
)
assert(emitted.some((e) => e.method === 'vernier/agent' && e.params.error === 'model-mismatch'))

// 4) Missing expectedModel config rejects
emitted.length = 0
const ctxMissing = makeCtx()
apply(ctxMissing, { discover: false })
await assert.rejects(
  () => ctxMissing.fireCreated(makeAgent('s-cfg', { provider: 'opencode-go', model: 'deepseek-v4.1-flash' })),
  /未指定预期模型/,
)
assert(emitted.some((e) => e.method === 'vernier/agent' && e.params.error === 'model-expected-missing'))

// 5) Discover mode skips agent/created model check
const ctxDiscover = makeCtx()
apply(ctxDiscover, { discover: true })
await ctxDiscover.fireCreated(makeAgent('s-disc', null))

void pathToFileURL
originalWrite(JSON.stringify({ ok: true }) + '\n')
"#;
        fs::write(&runner, script).unwrap();
        let launcher = match resolve_launcher(&runner.to_string_lossy()) {
            Ok(l) => l,
            Err(_) => {
                eprintln!("跳过 dsh bridge 测试：当前环境没有可用 node");
                return;
            }
        };
        let output = Command::new(&launcher.program)
            .arg(&runner)
            .current_dir(&dir.0)
            .stdin(Stdio::null())
            .output()
            .expect("run node bridge test");
        assert!(
            output.status.success(),
            "dsh bridge test failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("\"ok\":true"));
    }
}
