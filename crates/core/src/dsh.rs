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
use std::collections::{HashMap, HashSet, VecDeque};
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
struct TempWorkspace {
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
fn set_private_dir_mode(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("设置私有目录权限失败: {e}"))
}

#[cfg(not(unix))]
fn set_private_dir_mode(_dir: &Path) -> Result<(), String> {
    Ok(())
}

fn snapshot_credentials(workspace: &TempWorkspace, real_home: &Path) -> Result<PathBuf, String> {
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
            let mut input = fs::File::open(&source)
                .map_err(|e| format!("打开源凭据文件失败: {e}"))?;
            std::io::copy(&mut input, &mut out)
                .map_err(|e| format!("复制私有凭据快照失败: {e}"))?;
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
    fn create() -> Result<Self, String> {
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

    fn cleanup(&self) {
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
mod winjob {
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
mod winjob {
    use super::*;
    pub struct Job;
    impl Job {
        pub fn for_child(_child: &Child) -> Self {
            Self
        }
        pub fn terminate(&self) {}
        pub fn close(&self) {}
    }
}

use winjob::Job;

#[derive(Debug)]
struct Launcher {
    program: PathBuf,
    prefix: Vec<OsString>,
    label: String,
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
                return Some(abs);
            }
        }
    }
    if let Some(text) = cmd_text {
        let prefix = format!("{}{}", bin_dir.display(), std::path::MAIN_SEPARATOR);
        let normalized = text.replace("%~dp0%", &prefix).replace("%dp0%", &prefix);
        for segment in normalized.split('"') {
            let s = segment.trim();
            if s.ends_with("bin.js") || s.ends_with(".mjs") {
                let p = Path::new(s);
                if p.is_file() {
                    if let Ok(abs) = fs::canonicalize(p) {
                        return Some(abs);
                    }
                }
            }
        }
    }
    None
}

fn resolve_launcher(raw: &str) -> Result<Launcher, String> {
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
        let abs = fs::canonicalize(&path).unwrap_or(path);
        let node = find_node(abs.parent().unwrap_or_else(|| Path::new(".")))?;
        let label = format!("{} {:?}", node.display(), abs);
        return Ok(Launcher {
            program: node,
            prefix: vec![abs.clone().into_os_string()],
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
        if let Some(bin_js) = find_dsh_bin_js(&bin_dir, text.as_deref()) {
            let node = find_node(&bin_dir)?;
            let label = format!("{} {:?}", node.display(), bin_js);
            return Ok(Launcher {
                program: node,
                prefix: vec![bin_js.into_os_string()],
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
        label,
    })
}

fn original_dsh_home() -> PathBuf {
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

fn path_str(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// 从 web 配置补丁中仅提取 LLM provider 配置行（如 llm-pi-ai 托管的 open-design / opencode-go），
/// 绝不把 web 的 UI、shell/file 工具或 sandbox-policy 等插件带入 SDK profile。
fn extract_managed_provider_patch(web_patch_text: &str) -> String {
    let mut chunks: Vec<Vec<&str>> = Vec::new();
    for line in web_patch_text.lines() {
        if line.starts_with("- ") {
            chunks.push(Vec::new());
        }
        if let Some(last) = chunks.last_mut() {
            last.push(line);
        }
    }
    let mut out = String::new();
    for chunk in chunks {
        let body = chunk.join("\n");
        let mut chunk_id: Option<String> = None;
        if let Some(rest) = body.lines().next().and_then(|l| l.strip_prefix("- id:")) {
            chunk_id = Some(rest.trim().trim_matches(['"', '\'']).to_string());
        } else {
            for l in body.lines().skip(1) {
                if let Some(rest) = l.strip_prefix("  id:") {
                    chunk_id = Some(rest.trim().trim_matches(['"', '\'']).to_string());
                    break;
                }
            }
        }
        let is_llm_provider = match chunk_id.as_deref() {
            Some(id) => id == "llm-pi-ai" || id.starts_with("llm-pi-ai-"),
            None => false,
        } && body.contains("providers:");
        if is_llm_provider {
            for line in &chunk {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

fn build_overlay(
    workspace: &TempWorkspace,
    bridge_path: &Path,
    discover_mode: bool,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let real_home = original_dsh_home();
    let mut original_patches = Vec::new();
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

    // Web profile patch is never passed raw: extract only managed LLM provider rows into our
    // private workspace so provider/model discovery still works without web tools/UI/sandbox.
    let web_patch = real_home
        .join("profiles")
        .join("web")
        .join("cordis.patch.yml");
    if web_patch.is_file() {
        if let Ok(text) = fs::read_to_string(&web_patch) {
            let filtered = extract_managed_provider_patch(&text);
            if !filtered.trim().is_empty() {
                let filtered_path = workspace.root.join("managed-providers.patch.yml");
                fs::write(&filtered_path, filtered)
                    .map_err(|e| format!("写入托管 provider patch 失败: {e}"))?;
                original_patches.push(filtered_path);
            }
        }
    }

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

    let cred = snapshot_credentials(workspace, &real_home)?;
    rows.push(json!({
        "id": "credentials",
        "config": {"path": path_str(&cred), "watch": false}
    }));
    rows.push(json!({
        "insert": [{
            "id": "vernier-live",
            "name": path_str(bridge_path),
            "config": {"controlDir": path_str(&workspace.control), "discover": discover_mode}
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
    workspace: TempWorkspace,
    job: Job,
}

impl Client {
    fn spawn(launcher: &Launcher, discover_mode: bool) -> Result<Arc<Self>, String> {
        let workspace = TempWorkspace::create()?;
        let bridge_path = workspace.root.join("vernier-bridge.mjs");
        fs::write(&bridge_path, BRIDGE_MJS).map_err(|e| format!("写入 DSH bridge 失败: {e}"))?;
        let (overlay, original_patches) = build_overlay(&workspace, &bridge_path, discover_mode)?;

        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut cmd = Command::new(&launcher.program);
        cmd.args(&launcher.prefix).arg("--profile").arg(SDK_PROFILE);
        for p in &original_patches {
            cmd.arg("--patch").arg(p);
        }
        cmd.arg("--patch")
            .arg(&overlay)
            .current_dir(&cwd)
            .env("DSH_HOME", &workspace.home)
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
    let client = Client::spawn(&launcher, false)?;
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
    let client = Client::spawn(&launcher, true)?;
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
