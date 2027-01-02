//! 卸载会话的可见投影、持久原生 HOME 与并发锁。
//!
//! 根目录由调用方传入 `data_dir()/dsh-runtime`：
//! - `sessions/<uuid>.json`：可见投影（`Session`，可由该文件重建索引）
//! - `homes/<uuid>/`：该会话独占且可跨重启复用的 DSH_HOME
//! - `locks/<uuid>.lock`：每轮运行时独占锁（`File::try_lock` 文件句柄锁），阻止并发运行与删除；
//!   锁文件可长期保留，进程崩溃后内核释放旧句柄锁，后续打开同一文件即可恢复
//! - `index.json`：由会话文件派生的索引缓存，缺失或损坏时自动重建

use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static UUID_COUNTER: AtomicU64 = AtomicU64::new(0);

const DEFAULT_SESSION_TITLE: &str = "新会话";
const MAX_AUTO_TITLE_CHARS: usize = 40;

/// 一轮可见问答投影。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub question: String,
    pub answer: String,
    #[serde(default)]
    pub trace: Vec<String>,
}

/// 会话可见投影。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub assistant: String,
    #[serde(default)]
    pub turns: Vec<Turn>,
}

/// 会话存储句柄；可克隆、无状态，所有状态落盘。
#[derive(Clone, Debug)]
pub struct Sessions {
    root: PathBuf,
}

/// 运行时独占锁守卫；持有打开的文件句柄及 OS 文件锁，Drop 时解锁。
pub struct SessionLock {
    file: File,
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl Sessions {
    /// 使用 `data_dir()/dsh-runtime` 作为根目录创建句柄。
    pub fn new(root: PathBuf) -> Self {
        let _ = fs::create_dir_all(&root);
        let sessions = Self { root };
        let _ = sessions.recover_pending_deletions();
        sessions
    }

    /// 运行时根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 列出全部会话（按最近更新倒序）；索引缺失时可从会话文件重建。
    pub fn list(&self) -> Result<Vec<Session>, String> {
        self.recover_pending_deletions()?;
        let sessions = self.scan_sessions()?;
        let ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
        let _ = self.write_index(&ids);
        Ok(sessions)
    }

    /// 新建独立 UUID 会话及其持久原生 HOME。
    pub fn create(&self, assistant: &str) -> Result<Session, String> {
        validate_id(assistant).map_err(|_| format!("非法助理 ID：{assistant:?}"))?;
        self.recover_pending_deletions()?;
        let sessions_dir = self.subdir("sessions", true)?;
        self.subdir("homes", true)?;
        let mut id = new_uuid();
        for _ in 0..32 {
            let file = sessions_dir.join(format!("{id}.json"));
            let home = self.home_dir(&id);
            if fs::symlink_metadata(&file).is_err() && fs::symlink_metadata(&home).is_err() {
                break;
            }
            id = new_uuid();
        }
        let session = Session {
            id: id.clone(),
            title: DEFAULT_SESSION_TITLE.to_string(),
            assistant: assistant.to_string(),
            turns: Vec::new(),
        };
        let file = sessions_dir.join(format!("{id}.json"));
        let home = self.home_dir(&id);
        ensure_no_symlink_dir(&home)?;
        self.write_session(&session)?;
        if let Err(e) = ensure_no_symlink_dir(&home) {
            let _ = fs::remove_file(&file);
            return Err(e);
        }
        self.refresh_index_best_effort();
        Ok(session)
    }

    /// 读取单个会话的可见投影。
    pub fn load(&self, id: &str) -> Result<Session, String> {
        validate_session_id(id)?;
        self.recover_pending_deletions()?;
        self.subdir("sessions", false)?;
        let file = self.session_file(id);
        match fs::symlink_metadata(&file) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接：{}", file.display()));
                }
                if !meta.is_file() {
                    return Err(format!("会话路径不是文件：{}", file.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("会话不存在：{id}"));
            }
            Err(e) => return Err(format!("读取 {} 失败：{e}", file.display())),
        }
        let raw = fs::read_to_string(&file).map_err(|e| format!("读取 {} 失败：{e}", file.display()))?;
        let mut session: Session = serde_json::from_str(&raw).map_err(|e| format!("会话 {id} 数据损坏：{e}"))?;
        session.id = id.to_string();
        Ok(session)
    }

    /// 修改会话标题。
    pub fn rename(&self, id: &str, title: &str) -> Result<(), String> {
        validate_session_id(id)?;
        let title = title.trim();
        if title.is_empty() {
            return Err("会话标题不能为空".into());
        }
        let mut session = self.load(id)?;
        session.title = title.to_string();
        self.write_session(&session)?;
        self.refresh_index_best_effort();
        Ok(())
    }

    /// 删除会话、可见投影与其独占原生 HOME。运行时已锁定时拒绝删除。
    ///
    /// 先把可见投影与原生 HOME 重命名到隐藏隔离路径，再删除；任一步失败时回滚，
    /// 避免出现「HOME 已删但会话文件仍在」的不可恢复可见会话。
    pub fn delete(&self, id: &str) -> Result<(), String> {
        self.delete_with_remove(id, |path| fs::remove_file(path))
    }

    fn delete_with_remove<F>(&self, id: &str, remove_session: F) -> Result<(), String>
    where
        F: FnOnce(&Path) -> std::io::Result<()>,
    {
        validate_session_id(id)?;
        // 先恢复/清理上次异常退出遗留的隐藏隔离项，再在锁保护下执行本次删除。
        self.recover_pending_deletions()?;
        let sessions_dir = self.subdir("sessions", false)?;
        let session_file = self.session_file(id);
        if !self.session_exists_no_link(id)? {
            return Err(format!("会话不存在：{id}"));
        }
        let _guard = self
            .acquire_lock(id)
            .map_err(|_| format!("会话正在运行或已锁定，无法删除：{id}"))?;
        let nonce = UUID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session_tombstone = sessions_dir.join(format!(
            ".deleting-{id}-{}-{nonce}.json",
            std::process::id()
        ));
        fs::rename(&session_file, &session_tombstone).map_err(|e| format!("隔离会话文件失败：{e}"))?;

        let home = self.home_dir(id);
        let mut moved_home: Option<(PathBuf, PathBuf)> = None;
        match fs::symlink_metadata(&home) {
            Ok(_) => {
                let homes_dir = match self.subdir("homes", true) {
                    Ok(dir) => dir,
                    Err(e) => {
                        let _ = fs::rename(&session_tombstone, &session_file);
                        return Err(e);
                    }
                };
                let home_trash =
                    homes_dir.join(format!(".trash-{id}-{}-{nonce}", std::process::id()));
                if let Err(e) = fs::rename(&home, &home_trash) {
                    let _ = fs::rename(&session_tombstone, &session_file);
                    return Err(format!("隔离会话原生记录失败：{e}"));
                }
                moved_home = Some((home, home_trash));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                let _ = fs::rename(&session_tombstone, &session_file);
                return Err(format!("读取 {} 失败：{e}", home.display()));
            }
        }

        // 先删除会话文件：失败时同时回滚 HOME 与会话文件，原状态完整恢复。
        if let Err(e) = remove_session(&session_tombstone) {
            if let Some((original, trash)) = &moved_home {
                let _ = fs::rename(trash, original);
            }
            let _ = fs::rename(&session_tombstone, &session_file);
            return Err(format!("删除会话文件失败：{e}"));
        }
        // 会话已不可见；再清理隔离的原生 HOME。即使清理失败也不会留下不可恢复的可见会话。
        if let Some((_, trash)) = moved_home {
            if let Err(e) = remove_path_no_follow(&trash) {
                drop(_guard);
                self.refresh_index_best_effort();
                return Err(format!("清理会话原生记录失败：{e}"));
            }
        }
        drop(_guard);
        self.refresh_index_best_effort();
        Ok(())
    }

    /// 该会话的持久 DSH_HOME（目录不存在时创建）。
    pub fn home(&self, id: &str) -> Result<PathBuf, String> {
        validate_session_id(id)?;
        self.recover_pending_deletions()?;
        self.subdir("homes", true)?;
        let home = self.home_dir(id);
        ensure_no_symlink_dir(&home)?;
        Ok(home)
    }

    /// 追加一轮可见问答；首次非重命名会话追加问题时自动生成标题。
    pub fn append(&self, id: &str, turn: Turn) -> Result<(), String> {
        validate_session_id(id)?;
        let mut session = self.load(id)?;
        if session.turns.is_empty()
            && (session.title.trim().is_empty() || session.title == DEFAULT_SESSION_TITLE)
        {
            session.title = auto_title(&turn.question);
        }
        session.turns.push(turn);
        self.write_session(&session)?;
        self.refresh_index_best_effort();
        Ok(())
    }

    /// 取得运行时独占锁；锁存在期间同一会话不能再次加锁或被删除。
    pub fn lock(&self, id: &str) -> Result<impl Drop, String> {
        validate_session_id(id)?;
        self.recover_pending_deletions()?;
        self.acquire_lock(id)
    }

    fn try_open_lock_file(&self, id: &str) -> Result<File, String> {
        let locks_dir = self.subdir("locks", true)?;
        let path = locks_dir.join(format!("{id}.lock"));
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接：{}", path.display()));
                }
                if !meta.is_file() {
                    return Err(format!("会话锁路径不是文件：{}", path.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
        }
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&path)
            .map_err(|e| format!("打开会话锁失败：{e}"))
    }

    fn try_lock_file(file: &File, id: &str) -> Result<(), String> {
        match file.try_lock() {
            Ok(()) => Ok(()),
            Err(TryLockError::WouldBlock) => Err(format!("会话正在运行或已锁定：{id}")),
            Err(TryLockError::Error(e)) => Err(format!("锁定会话失败：{e}")),
        }
    }

    fn try_cleanup_lock(&self, id: &str) -> Result<Option<SessionLock>, String> {
        validate_session_id(id)?;
        let file = self.try_open_lock_file(id)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(SessionLock { file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(format!("锁定会话失败：{e}")),
        }
    }

    fn acquire_lock(&self, id: &str) -> Result<SessionLock, String> {
        validate_session_id(id)?;
        self.subdir("sessions", false)?;
        if !self.session_exists_no_link(id)? {
            return Err(format!("会话不存在：{id}"));
        }
        let mut file = self.try_open_lock_file(id)?;
        Self::try_lock_file(&file, id)?;
        // 取得文件锁后重新确认会话仍存在，避免与删除竞争产生对已删会话的运行。
        if !self.session_exists_no_link(id)? {
            let _ = file.unlock();
            return Err(format!("会话不存在：{id}"));
        }
        let _ = file.set_len(0);
        let _ = writeln!(
            file,
            "pid={} nonce={}",
            std::process::id(),
            UUID_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        Ok(SessionLock { file })
    }

    fn runtime_subdir_if_exists(&self, name: &str) -> Result<Option<PathBuf>, String> {
        let dir = self.root.join(name);
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接目录：{}", dir.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("运行时路径不是目录：{}", dir.display()));
                }
                Ok(Some(dir))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("读取 {} 失败：{e}", dir.display())),
        }
    }

    /// 处理会话删除过程中异常退出遗留的隐藏 tombstone/trash：
    /// - 仍有合法 tombstone 且可见会话缺失时，恢复会话与匹配的原生 HOME；
    /// - 会话文件已删除（只剩 trash）时，清理已提交删除的隔离目录；
    /// 所有清理均严格限定合法 UUID 文件名并在同一会话文件锁下进行。
    fn recover_pending_deletions(&self) -> Result<(), String> {
        match fs::symlink_metadata(&self.root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接根目录：{}", self.root.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("运行时根路径不是目录：{}", self.root.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("读取 {} 失败：{e}", self.root.display())),
        }
        let sessions_dir = self.runtime_subdir_if_exists("sessions")?;
        let homes_dir = self.runtime_subdir_if_exists("homes")?;
        let mut ids: BTreeSet<String> = BTreeSet::new();
        if let Some(dir) = &sessions_dir {
            for item in fs::read_dir(dir)
                .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?
            {
                let entry =
                    item.map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
                let name = entry.file_name();
                if let Some(name) = name.to_str() {
                    if let Some(tag) = parse_tombstone_name(name) {
                        ids.insert(tag.id);
                    }
                }
            }
        }
        if let Some(dir) = &homes_dir {
            for item in fs::read_dir(dir)
                .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?
            {
                let entry =
                    item.map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
                let name = entry.file_name();
                if let Some(name) = name.to_str() {
                    if let Some(tag) = parse_trash_name(name) {
                        ids.insert(tag.id);
                    }
                }
            }
        }
        for id in ids {
            let Some(_guard) = self.try_cleanup_lock(&id)? else {
                // 该会话可能正在删除或运行，跳过以免并发误删。
                continue;
            };
            self.recover_hidden_for_id(
                &id,
                sessions_dir.as_deref(),
                homes_dir.as_deref(),
            )?;
        }
        Ok(())
    }

    fn recover_hidden_for_id(
        &self,
        id: &str,
        sessions_dir: Option<&Path>,
        homes_dir: Option<&Path>,
    ) -> Result<(), String> {
        validate_session_id(id)?;
        let tombstones = match sessions_dir {
            Some(dir) => scan_hidden_entries(dir, id, parse_tombstone_name)?,
            None => Vec::new(),
        };
        let trashes = match homes_dir {
            Some(dir) => scan_hidden_entries(dir, id, parse_trash_name)?,
            None => Vec::new(),
        };
        let session_file = self.session_file(id);
        let visible = match fs::symlink_metadata(&session_file) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接：{}", session_file.display()));
                }
                if !meta.is_file() {
                    return Err(format!("会话路径不是文件：{}", session_file.display()));
                }
                Some(meta)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("读取 {} 失败：{e}", session_file.display())),
        };
        let home = self.home_dir(id);
        let home_present = match fs::symlink_metadata(&home) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(format!("读取 {} 失败：{e}", home.display())),
        };
        let mut restored_tombstone: Option<PathBuf> = None;
        if visible.is_none() {
            let mut regular_tombstone: Option<(HiddenTag, PathBuf)> = None;
            for (tag, path) in &tombstones {
                match fs::symlink_metadata(path) {
                    Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                        if regular_tombstone.is_none() {
                            regular_tombstone = Some((tag.clone(), path.clone()));
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
                }
            }
            if let Some((tag, tombstone_path)) = regular_tombstone {
                if !home_present {
                    let _ = self.restore_home_from_trash(
                        &home,
                        &trashes,
                        homes_dir,
                        Some(&tag),
                    )?;
                }
                fs::rename(&tombstone_path, &session_file)
                    .map_err(|e| format!("恢复会话文件失败：{e}"))?;
                restored_tombstone = Some(tombstone_path);
            }
        } else if !home_present {
            // 会话可见但 HOME 仅剩隐藏隔离副本（如回滚中断）时恢复 HOME。
            let _ = self.restore_home_from_trash(&home, &trashes, homes_dir, None)?;
        }
        for (_, path) in &tombstones {
            if restored_tombstone.as_ref() == Some(path) {
                continue;
            }
            remove_path_no_follow(path)?;
        }
        for (_, path) in &trashes {
            remove_path_no_follow(path)?;
        }
        Ok(())
    }

    fn restore_home_from_trash(
        &self,
        home: &Path,
        trashes: &[(HiddenTag, PathBuf)],
        homes_dir: Option<&Path>,
        prefer: Option<&HiddenTag>,
    ) -> Result<bool, String> {
        let mut candidates: Vec<(HiddenTag, PathBuf)> = Vec::new();
        for (trash_tag, trash_path) in trashes {
            match fs::symlink_metadata(trash_path) {
                Ok(meta) => {
                    if !meta.file_type().is_symlink()
                        && (meta.is_dir() || meta.is_file())
                    {
                        candidates.push((trash_tag.clone(), trash_path.clone()));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("读取 {} 失败：{e}", trash_path.display())),
            }
        }
        let chosen = prefer
            .and_then(|tag| {
                candidates
                    .iter()
                    .find(|(t, _)| t.pid == tag.pid && t.nonce == tag.nonce)
                    .cloned()
            })
            .or_else(|| candidates.first().cloned());
        if let Some((_, trash_path)) = chosen {
            let homes_dir =
                homes_dir.ok_or_else(|| "缺少会话原生记录目录".to_string())?;
            ensure_no_symlink_dir(homes_dir)?;
            fs::rename(&trash_path, home)
                .map_err(|e| format!("恢复会话原生记录失败：{e}"))?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn session_exists_no_link(&self, id: &str) -> Result<bool, String> {
        let file = self.session_file(id);
        match fs::symlink_metadata(&file) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("会话路径不安全：{id}"));
                }
                if !meta.is_file() {
                    return Err(format!("会话路径不是文件：{id}"));
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("读取 {} 失败：{e}", file.display())),
        }
    }

    fn session_file(&self, id: &str) -> PathBuf {
        self.root.join("sessions").join(format!("{id}.json"))
    }

    #[cfg(test)]
    fn lock_file(&self, id: &str) -> PathBuf {
        self.root.join("locks").join(format!("{id}.lock"))
    }

    fn home_dir(&self, id: &str) -> PathBuf {
        self.root.join("homes").join(id)
    }

    fn subdir(&self, name: &str, create: bool) -> Result<PathBuf, String> {
        match fs::symlink_metadata(&self.root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接根目录：{}", self.root.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("运行时根路径不是目录：{}", self.root.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !create {
                    return Err("运行时根目录不存在".into());
                }
                fs::create_dir_all(&self.root).map_err(|e| format!("创建 {} 失败：{e}", self.root.display()))?;
            }
            Err(e) => return Err(format!("读取 {} 失败：{e}", self.root.display())),
        }
        let dir = self.root.join(name);
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接目录：{}", dir.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("运行时路径不是目录：{}", dir.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if create {
                    fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
                    let meta = fs::symlink_metadata(&dir).map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(format!("运行时路径不安全：{}", dir.display()));
                    }
                }
            }
            Err(e) => return Err(format!("读取 {} 失败：{e}", dir.display())),
        }
        Ok(dir)
    }

    fn write_session(&self, session: &Session) -> Result<(), String> {
        let sessions_dir = self.subdir("sessions", true)?;
        let file = sessions_dir.join(format!("{}.json", session.id));
        match fs::symlink_metadata(&file) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("拒绝写入符号链接：{}", file.display()));
            }
            _ => {}
        }
        let text = serde_json::to_string_pretty(session).map_err(|e| format!("序列化会话失败：{e}"))?;
        atomic_write(&file, &text)
    }

    fn scan_sessions(&self) -> Result<Vec<Session>, String> {
        match fs::symlink_metadata(&self.root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝符号链接根目录：{}", self.root.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("运行时根路径不是目录：{}", self.root.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("读取 {} 失败：{e}", self.root.display())),
        }
        let sessions_dir = self.root.join("sessions");
        let meta = match fs::symlink_metadata(&sessions_dir) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("读取 {} 失败：{e}", sessions_dir.display())),
        };
        if meta.file_type().is_symlink() {
            return Err(format!("拒绝符号链接目录：{}", sessions_dir.display()));
        }
        if !meta.is_dir() {
            return Err(format!("会话路径不是目录：{}", sessions_dir.display()));
        }
        let rd = fs::read_dir(&sessions_dir).map_err(|e| format!("读取 {} 失败：{e}", sessions_dir.display()))?;
        let mut entries = Vec::new();
        for item in rd {
            let entry = item.map_err(|e| format!("读取 {} 失败：{e}", sessions_dir.display()))?;
            entries.push(entry);
        }
        let mut rows: Vec<(SystemTime, Session)> = Vec::new();
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            let id = name.trim_end_matches(".json");
            if validate_session_id(id).is_err() {
                continue;
            }
            let ft = entry.file_type().map_err(|e| format!("读取 {} 失败：{e}", entry.path().display()))?;
            if ft.is_symlink() {
                return Err(format!("拒绝符号链接：{}", entry.path().display()));
            }
            if !ft.is_file() {
                continue;
            }
            let raw = fs::read_to_string(entry.path())
                .map_err(|e| format!("读取 {} 失败：{e}", entry.path().display()))?;
            let mut session: Session =
                serde_json::from_str(&raw).map_err(|e| format!("会话 {id} 数据损坏：{e}"))?;
            session.id = id.to_string();
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(UNIX_EPOCH);
            rows.push((modified, session));
        }
        rows.sort_by(|(ta, a), (tb, b)| tb.cmp(ta).then_with(|| a.id.cmp(&b.id)));
        Ok(rows.into_iter().map(|(_, s)| s).collect())
    }

    fn refresh_index_best_effort(&self) {
        if let Ok(sessions) = self.scan_sessions() {
            let ids: Vec<String> = sessions.into_iter().map(|s| s.id).collect();
            let _ = self.write_index(&ids);
        }
    }

    fn write_index(&self, ids: &[String]) -> Result<(), String> {
        self.subdir("sessions", true)?;
        let text = serde_json::to_string_pretty(ids).map_err(|e| format!("序列化索引失败：{e}"))?;
        atomic_write(&self.root.join("index.json"), &text)
    }
}

fn validate_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || !bytes[0].is_ascii_alphanumeric() {
        return Err(format!("非法 ID：{id:?}"));
    }
    if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-') {
        return Err(format!("非法 ID：{id:?}"));
    }
    let upper = id.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("非法 ID：{id:?}"));
    }
    Ok(())
}

fn is_uuid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn validate_session_id(id: &str) -> Result<(), String> {
    if is_uuid_id(id) {
        Ok(())
    } else {
        Err(format!("非法会话 ID（需合法 UUID）：{id:?}"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HiddenTag {
    id: String,
    pid: u64,
    nonce: u64,
}

fn parse_hidden_tag(rest: &str) -> Option<HiddenTag> {
    let (rest, nonce) = rest.rsplit_once('-')?;
    let (id, pid) = rest.rsplit_once('-')?;
    if nonce.is_empty() || pid.is_empty() {
        return None;
    }
    if !nonce.bytes().all(|b| b.is_ascii_digit())
        || !pid.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    validate_session_id(id).ok()?;
    Some(HiddenTag {
        id: id.to_string(),
        pid: pid.parse().ok()?,
        nonce: nonce.parse().ok()?,
    })
}

fn parse_tombstone_name(name: &str) -> Option<HiddenTag> {
    let rest = name.strip_prefix(".deleting-")?.strip_suffix(".json")?;
    parse_hidden_tag(rest)
}

fn parse_trash_name(name: &str) -> Option<HiddenTag> {
    let rest = name.strip_prefix(".trash-")?;
    parse_hidden_tag(rest)
}

fn scan_hidden_entries(
    dir: &Path,
    id: &str,
    parse: fn(&str) -> Option<HiddenTag>,
) -> Result<Vec<(HiddenTag, PathBuf)>, String> {
    let mut out = Vec::new();
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("读取 {} 失败：{e}", dir.display())),
    };
    for item in rd {
        let entry = item.map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if let Some(tag) = parse(name) {
                if tag.id == id {
                    out.push((tag, entry.path()));
                }
            }
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(out)
}

fn ensure_no_symlink_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!("拒绝符号链接目录：{}", dir.display()));
            }
            if !meta.is_dir() {
                return Err(format!("路径不是目录：{}", dir.display()));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
            let meta = fs::symlink_metadata(dir).map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!("路径不安全：{}", dir.display()));
            }
            Ok(())
        }
        Err(e) => Err(format!("读取 {} 失败：{e}", dir.display())),
    }
}

fn remove_path_no_follow(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                if fs::remove_file(path).is_err() {
                    let _ = fs::remove_dir(path);
                }
                Ok(())
            } else if meta.is_dir() {
                fs::remove_dir_all(path).map_err(|e| format!("删除 {} 失败：{e}", path.display()))
            } else {
                fs::remove_file(path).map_err(|e| format!("删除 {} 失败：{e}", path.display()))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("读取 {} 失败：{e}", path.display())),
    }
}

fn atomic_write(path: &Path, text: &str) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| format!("无效路径：{}", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "session".into());
    for _ in 0..16 {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), seq));
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("写入 {} 失败：{e}", tmp.display())),
        };
        if let Err(e) = file.write_all(text.as_bytes()).and_then(|_| file.flush()) {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(format!("写入 {} 失败：{e}", tmp.display()));
        }
        drop(file);
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("替换 {} 失败：{e}", path.display()));
        }
        return Ok(());
    }
    Err(format!("无法为 {} 分配临时文件", path.display()))
}

fn auto_title(question: &str) -> String {
    let collapsed = question.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return DEFAULT_SESSION_TITLE.to_string();
    }
    if collapsed.chars().count() > MAX_AUTO_TITLE_CHARS {
        let mut s: String = collapsed.chars().take(MAX_AUTO_TITLE_CHARS).collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

fn new_uuid() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = UUID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let stack_addr = &nanos as *const u128 as usize as u64;
    let mut h1 = DefaultHasher::new();
    0x9e3779b97f4a7c15u64.hash(&mut h1);
    nanos.hash(&mut h1);
    seq.hash(&mut h1);
    pid.hash(&mut h1);
    stack_addr.hash(&mut h1);
    let a = h1.finish();
    let mut h2 = DefaultHasher::new();
    0x517cc1b727220a95u64.hash(&mut h2);
    pid.hash(&mut h2);
    seq.hash(&mut h2);
    nanos.hash(&mut h2);
    stack_addr.hash(&mut h2);
    let b = h2.finish();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_le_bytes());
    bytes[8..].copy_from_slice(&b.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new() -> Self {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let path = std::env::temp_dir().join(format!("vernier-offload-{}-{}-{}", std::process::id(), nanos, seq));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn turn(q: &str, a: &str) -> Turn {
        Turn {
            question: q.to_string(),
            answer: a.to_string(),
            trace: vec!["tool:data_brief".to_string()],
        }
    }

    #[test]
    fn create_is_uuid_and_first_append_auto_titles_across_restart() {
        let tmp = TempRoot::new();
        let s1 = {
            let sessions = Sessions::new(tmp.path());
            let a = sessions.create("default").unwrap();
            let b = sessions.create("other").unwrap();
            assert_ne!(a.id, b.id);
            assert_eq!(a.id.len(), 36);
            assert_eq!(a.id.as_bytes()[14], b'4');
            assert_eq!(a.title, "新会话");
            assert_eq!(a.assistant, "default");
            assert!(a.turns.is_empty());
            let home = sessions.home(&a.id).unwrap();
            assert!(home.is_dir());
            fs::write(home.join("native.txt"), "native").unwrap();

            sessions
                .append(
                    &a.id,
                    Turn {
                        question: "  请分析\n贵州茅台  ".into(),
                        answer: "结论".into(),
                        trace: vec!["t1".into()],
                    },
                )
                .unwrap();
            let loaded = sessions.load(&a.id).unwrap();
            assert_eq!(loaded.title, "请分析 贵州茅台");
            assert_eq!(loaded.turns.len(), 1);
            assert_eq!(loaded.turns[0].trace, vec!["t1".to_string()]);
            // 后续追加不再改标题。
            sessions.append(&a.id, turn("第二个问题", "答案2")).unwrap();
            assert_eq!(sessions.load(&a.id).unwrap().title, "请分析 贵州茅台");
            // 另一位助理是独立会话。
            assert!(sessions.load(&b.id).unwrap().turns.is_empty());
            let sessions_clone = sessions.clone();
            assert_eq!(sessions_clone.list().unwrap().len(), 2);
            a.id
        };
        // 重启后可见投影、原生 HOME 与索引重建都可用。
        let sessions = Sessions::new(tmp.path());
        let loaded = sessions.load(&s1).unwrap();
        assert_eq!(loaded.turns.len(), 2);
        assert_eq!(
            fs::read_to_string(sessions.home(&s1).unwrap().join("native.txt")).unwrap(),
            "native"
        );
        let _ = fs::remove_file(tmp.path().join("index.json"));
        let listed = sessions.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|s| s.id == s1));
        assert!(tmp.path().join("index.json").exists());
    }

    #[test]
    fn long_question_title_is_bounded_and_empty_question_keeps_default() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        sessions.append(&a.id, turn(&"很".repeat(100), "x")).unwrap();
        let title = sessions.load(&a.id).unwrap().title;
        assert!(title.chars().count() <= MAX_AUTO_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
        let b = sessions.create("default").unwrap();
        sessions.append(&b.id, turn(" \n\t ", "x")).unwrap();
        assert_eq!(sessions.load(&b.id).unwrap().title, "新会话");
    }

    #[test]
    fn rename_and_delete_clean_native_records() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let b = sessions.create("default").unwrap();
        sessions.rename(&a.id, "  自定义标题  ").unwrap();
        assert_eq!(sessions.load(&a.id).unwrap().title, "自定义标题");
        assert!(sessions.rename(&a.id, "   ").is_err());
        assert!(sessions.rename("missing", "标题").is_err());
        let home = sessions.home(&a.id).unwrap();
        fs::write(home.join("state.json"), "{}").unwrap();
        sessions.delete(&a.id).unwrap();
        assert!(sessions.load(&a.id).is_err());
        assert!(!home.exists());
        assert!(!sessions.session_file(&a.id).exists());
        let listed = sessions.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, b.id);
        assert!(sessions.delete(&a.id).is_err());
    }

    #[test]
    fn lock_prevents_concurrency_and_delete_until_dropped() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let guard = sessions.lock(&a.id).unwrap();
        assert!(sessions.lock(&a.id).is_err());
        assert!(sessions.delete(&a.id).is_err());
        assert!(sessions.load(&a.id).is_ok());
        drop(guard);
        let guard2 = sessions.lock(&a.id).unwrap();
        drop(guard2);
        sessions.delete(&a.id).unwrap();
        assert!(sessions.lock(&a.id).is_err());
    }

    #[test]
    fn stale_lock_file_from_crashed_process_is_recovered() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let lock_path = sessions.lock_file(&a.id);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        // 模拟上次进程崩溃遗留：锁文件仍在、内容含旧 pid，但内核文件锁已释放。
        fs::write(&lock_path, "pid=999999 nonce=0\n").unwrap();
        let guard = sessions.lock(&a.id).unwrap();
        assert!(sessions.lock(&a.id).is_err());
        assert!(sessions.delete(&a.id).is_err());
        drop(guard);
        // 旧文件不阻止下一次加锁或删除。
        let guard2 = sessions.lock(&a.id).unwrap();
        drop(guard2);
        sessions.delete(&a.id).unwrap();

        let b = sessions.create("default").unwrap();
        let stale = sessions.lock_file(&b.id);
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, "pid=123 stale").unwrap();
        sessions.delete(&b.id).unwrap();
        assert!(sessions.load(&b.id).is_err());
    }

    #[test]
    fn delete_rolls_back_home_when_session_file_removal_fails() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let home = sessions.home(&a.id).unwrap();
        fs::write(home.join("native.txt"), "keep").unwrap();
        let err = sessions
            .delete_with_remove(&a.id, |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated delete failure",
                ))
            })
            .unwrap_err();
        assert!(err.contains("删除会话文件失败"), "unexpected error: {err}");
        // 会话文件与原生 HOME 都已回滚到原路径，不留下不可恢复会话。
        assert!(sessions.load(&a.id).is_ok());
        assert_eq!(
            fs::read_to_string(sessions.home(&a.id).unwrap().join("native.txt")).unwrap(),
            "keep"
        );
        let guard = sessions.lock(&a.id).unwrap();
        drop(guard);
        // 没有残留隐藏隔离文件。
        let session_dir = tmp.path().join("sessions");
        let hidden_session: Vec<_> = fs::read_dir(&session_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(".deleting-"))
            .collect();
        assert!(hidden_session.is_empty());
        let homes_dir = tmp.path().join("homes");
        let hidden_home: Vec<_> = fs::read_dir(&homes_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(".trash-"))
            .collect();
        assert!(hidden_home.is_empty());
        sessions.delete(&a.id).unwrap();
        assert!(sessions.load(&a.id).is_err());
        assert!(!home.exists());
    }

    #[test]
    fn path_traversal_ids_are_rejected() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        for bad in ["", ".", "..", "../evil", "a/b", "a\\b", "x y", "CON", "a\0b"] {
            assert!(sessions.create(bad).is_err(), "create assistant accepted {bad:?}");
            assert!(sessions.load(bad).is_err(), "load accepted {bad:?}");
            assert!(sessions.rename(bad, "x").is_err(), "rename accepted {bad:?}");
            assert!(sessions.delete(bad).is_err(), "delete accepted {bad:?}");
            assert!(sessions.home(bad).is_err(), "home accepted {bad:?}");
            assert!(sessions.lock(bad).is_err(), "lock accepted {bad:?}");
        }
        assert!(sessions.append("../x", turn("q", "a")).is_err());
        // 正常状态未受破坏。
        assert!(sessions.load(&a.id).is_ok());
        assert!(!tmp.path().parent().unwrap().join("evil").exists());
    }

    #[test]
    fn external_corruption_and_unsafe_symlink_are_reported() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        fs::write(sessions.session_file(&a.id), "{not json").unwrap();
        assert!(sessions.load(&a.id).is_err());
        assert!(sessions.list().is_err());
    }

    #[test]
    fn crash_leftover_tombstone_and_trash_are_recovered() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let home = sessions.home(&a.id).unwrap();
        fs::write(home.join("native.txt"), "keep").unwrap();
        let session_file = sessions.session_file(&a.id);
        let sessions_dir = tmp.path().join("sessions");
        let homes_dir = tmp.path().join("homes");

        // 模拟异常退出：会话文件已移入隐藏 tombstone，HOME 仍在原位。
        let tomb1 = sessions_dir.join(format!(".deleting-{}-111-0.json", a.id));
        fs::rename(&session_file, &tomb1).unwrap();
        let listed = sessions.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, a.id);
        assert!(!tomb1.exists());
        assert_eq!(
            fs::read_to_string(home.join("native.txt")).unwrap(),
            "keep"
        );

        // 模拟异常退出：会话文件与 HOME 均已移入隐藏隔离路径。
        let tomb2 = sessions_dir.join(format!(".deleting-{}-111-1.json", a.id));
        let trash = homes_dir.join(format!(".trash-{}-111-1", a.id));
        fs::rename(&session_file, &tomb2).unwrap();
        fs::rename(&home, &trash).unwrap();
        let restarted = Sessions::new(tmp.path());
        let loaded = restarted.load(&a.id).unwrap();
        assert_eq!(loaded.id, a.id);
        assert!(!tomb2.exists());
        assert!(!trash.exists());
        assert_eq!(
            fs::read_to_string(restarted.home(&a.id).unwrap().join("native.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn crash_leftover_trash_after_committed_delete_is_cleaned() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let home = sessions.home(&a.id).unwrap();
        fs::write(home.join("native.txt"), "discard").unwrap();
        let trash = tmp.path().join("homes").join(format!(".trash-{}-222-0", a.id));
        fs::rename(&home, &trash).unwrap();
        // 模拟会话文件已删除（删除已提交）但 HOME 清理前异常退出。
        fs::remove_file(sessions.session_file(&a.id)).unwrap();
        let restarted = Sessions::new(tmp.path());
        assert!(restarted.list().unwrap().is_empty());
        assert!(!trash.exists());
        assert!(!home.exists());
        assert!(restarted.load(&a.id).is_err());
    }

    #[test]
    fn non_uuid_and_malformed_hidden_deletion_entries_are_ignored() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let sessions_dir = tmp.path().join("sessions");
        let homes_dir = tmp.path().join("homes");
        let bad_tombstone = sessions_dir.join(".deleting-not-a-uuid-1-2.json");
        let bad_pid = sessions_dir.join(format!(".deleting-{}-abc-2.json", a.id));
        let bad_trash = homes_dir.join(".trash-not-a-uuid-1-2");
        let bad_suffix = homes_dir.join(format!(".trash-{}-1-2x", a.id));
        fs::write(&bad_tombstone, "keep").unwrap();
        fs::write(&bad_pid, "keep").unwrap();
        fs::create_dir_all(&bad_trash).unwrap();
        fs::create_dir_all(&bad_suffix).unwrap();
        assert_eq!(sessions.list().unwrap().len(), 1);
        assert!(bad_tombstone.exists());
        assert!(bad_pid.exists());
        assert!(bad_trash.exists());
        assert!(bad_suffix.exists());
        assert!(sessions.load(&a.id).is_ok());
        // 会话 ID 本身也必须是合法 UUID，不能接受任意安全文件名。
        for bad in [
            "not-a-uuid",
            "550e8400e29b41d4a716446655440000",
            "550e8400-e29b-41d4-a716-44665544000g",
        ] {
            assert!(sessions.load(bad).is_err(), "load accepted {bad:?}");
            assert!(sessions.delete(bad).is_err(), "delete accepted {bad:?}");
            assert!(sessions.home(bad).is_err(), "home accepted {bad:?}");
            assert!(sessions.lock(bad).is_err(), "lock accepted {bad:?}");
        }
    }

    #[test]
    fn cleanup_respects_session_lock_to_avoid_concurrent_deletion() {
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let home = sessions.home(&a.id).unwrap();
        fs::write(home.join("native.txt"), "keep").unwrap();
        let guard = sessions.lock(&a.id).unwrap();
        let trash = tmp
            .path()
            .join("homes")
            .join(format!(".trash-{}-777-0", a.id));
        fs::create_dir_all(&trash).unwrap();
        fs::write(trash.join("native.txt"), "discard").unwrap();
        let listed = sessions.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(trash.exists(), "locked session cleanup deleted active trash");
        drop(guard);
        let _ = sessions.list().unwrap();
        assert!(!trash.exists());
        assert_eq!(
            fs::read_to_string(home.join("native.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn cleanup_does_not_touch_active_delete_tombstone_or_trash() {
        use std::sync::mpsc;
        let tmp = TempRoot::new();
        let sessions = Sessions::new(tmp.path());
        let a = sessions.create("default").unwrap();
        let home = sessions.home(&a.id).unwrap();
        fs::write(home.join("native.txt"), "keep").unwrap();
        let id = a.id.clone();
        let sessions_dir = tmp.path().join("sessions");
        let homes_dir = tmp.path().join("homes");
        let worker = sessions.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            worker.delete_with_remove(&id, |path| {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                fs::remove_file(path)
            })
        });
        started_rx.recv().unwrap();
        let hidden_sessions = || {
            fs::read_dir(&sessions_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with(".deleting-"))
                .count()
        };
        let hidden_homes = || {
            fs::read_dir(&homes_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with(".trash-"))
                .count()
        };
        assert_eq!(hidden_sessions(), 1);
        assert_eq!(hidden_homes(), 1);
        // 删除线程仍持有会话锁，期间恢复/清理不得误删其 tombstone/trash。
        assert!(sessions.list().unwrap().is_empty());
        assert_eq!(hidden_sessions(), 1);
        assert_eq!(hidden_homes(), 1);
        release_tx.send(()).unwrap();
        handle.join().unwrap().unwrap();
        assert_eq!(hidden_sessions(), 0);
        assert_eq!(hidden_homes(), 0);
        assert!(sessions.load(&a.id).is_err());
        assert!(!home.exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_session_files_are_rejected() {
        use std::os::unix::fs::symlink;
        let tmp = TempRoot::new();
        let outside = TempRoot::new();
        let target = outside.path().join("secret.json");
        let evil_id = "00000000-0000-4000-8000-000000000001";
        fs::write(
            &target,
            format!("{{\"id\":\"{evil_id}\",\"title\":\"t\",\"assistant\":\"default\",\"turns\":[]}}"),
        )
        .unwrap();
        let sessions = Sessions::new(tmp.path());
        let dir = tmp.path().join("sessions");
        fs::create_dir_all(&dir).unwrap();
        symlink(&target, dir.join(format!("{evil_id}.json"))).unwrap();
        assert!(sessions.load(evil_id).is_err());
        assert!(sessions.list().is_err());
        assert!(fs::read_to_string(&target).unwrap().contains(evil_id));
    }
}
