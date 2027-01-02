//! 本地 RAG 知识库：将深度研究报告等文本切块存入 SQLite，使用中英文混合分词与
//! 词项重叠 + IDF 权重检索；AI 可用时以检索片段生成带引用回答，未配置 LLM 时返回抽取式引用。

use crate::domain::ResearchReport;
use crate::llm::LlmConfig;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct KbChunk {
    pub id: i64,
    pub source: String,
    pub title: String,
    pub symbol: String,
    pub date: String,
    pub chunk_index: usize,
    pub text: String,
    pub score: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct KbStats {
    pub chunks: usize,
    pub documents: usize,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RagAnswer {
    pub query: String,
    /// "llm" | "extractive"
    pub mode: String,
    pub answer: String,
    pub citations: Vec<KbChunk>,
    #[serde(default)]
    pub note: String,
}

pub struct KnowledgeBase {
    conn: Mutex<Connection>,
    path: String,
    read_only: bool,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("知识库 SQLite: {e}")
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn immutable_uri(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let text = abs.to_string_lossy();
    let text = text.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}")).unwrap_or_else(|| {
        text.strip_prefix(r"\\?\").map(|rest| rest.to_string()).unwrap_or_else(|| text.to_string())
    });
    let mut normalized = text.replace('\\', "/");
    if !normalized.starts_with('/') {
        normalized.insert(0, '/');
    }
    let mut encoded = String::with_capacity(normalized.len() + 24);
    for b in normalized.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("file://{encoded}?immutable=1")
}

/// 中文按二元字符组切分，英文/数字按单词小写切分。
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cjk_run: Vec<char> = Vec::new();
    let mut ascii = String::new();
    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<String>| {
        if run.len() == 1 {
            out.push(run[0].to_string());
        } else if run.len() >= 2 {
            for w in run.windows(2) {
                out.push(w.iter().collect());
            }
        }
        run.clear();
    };
    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if buf.len() >= 2 {
            out.push(buf.clone());
        }
        buf.clear();
    };
    for ch in text.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) || ('\u{3400}'..='\u{4dbf}').contains(&ch) {
            flush_ascii(&mut ascii, &mut tokens);
            cjk_run.push(ch);
        } else if ch.is_ascii_alphanumeric() {
            flush_cjk(&mut cjk_run, &mut tokens);
            ascii.push(ch.to_ascii_lowercase());
        } else {
            flush_cjk(&mut cjk_run, &mut tokens);
            flush_ascii(&mut ascii, &mut tokens);
        }
    }
    flush_cjk(&mut cjk_run, &mut tokens);
    flush_ascii(&mut ascii, &mut tokens);
    tokens
}

/// 按段落/句子切块，每块约 `max_len` 字符并保留少量重叠。
pub fn chunk_text(text: &str, max_len: usize) -> Vec<String> {
    let max_len = max_len.clamp(120, 1200);
    let mut chunks = Vec::new();
    let mut cur = String::new();
    for para in text.split('\n') {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if !cur.is_empty() && cur.chars().count() + para.chars().count() + 1 > max_len {
            chunks.push(std::mem::take(&mut cur));
        }
        if para.chars().count() > max_len {
            let chars: Vec<char> = para.chars().collect();
            let mut start = 0usize;
            while start < chars.len() {
                let end = (start + max_len).min(chars.len());
                chunks.push(chars[start..end].iter().collect());
                if end == chars.len() {
                    break;
                }
                start = end.saturating_sub(40);
            }
        } else {
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(para);
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

impl KnowledgeBase {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path).map_err(err)?;
        let kb = Self { conn: Mutex::new(conn), path: path.display().to_string(), read_only: false };
        kb.init()?;
        Ok(kb)
    }

    /// 只读打开已存在的知识库：不创建或修改任何磁盘文件（包括 `-wal`/`-shm`），缺库或非知识库返回“数据不可用”。
    ///
    /// 仅接受已正常关闭并合并 WAL 的库（不存在 `-wal`），以 SQLite `immutable=1` 只读 URI 打开。
    /// 若检测到 `-wal`（存在活跃写入、崩溃残留或未合并日志），安全拒绝打开：SQLite 普通只读连接
    /// 在 WAL 模式下仍可能改写共享内存索引 `-shm` 或尝试恢复，无法保证不写盘。
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(format!("知识库数据不可用：{} 不存在", path.display()));
        }
        let wal = sidecar_path(path, "-wal");
        if wal.exists() {
            return Err(format!(
                "知识库数据不可用：{} 存在未合并的 WAL 文件，已拒绝只读打开以避免修改共享内存或日志文件",
                path.display()
            ));
        }
        // 无 WAL 时使用 immutable 只读 URI，避免 SQLite 在打开/关闭/查询时生成或修改 -wal/-shm。
        let uri = immutable_uri(path);
        let conn = Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
            .map_err(|e| format!("知识库数据不可用：打开 {} 失败：{e}", path.display()))?;
        let kb = Self { conn: Mutex::new(conn), path: path.display().to_string(), read_only: true };
        kb.ensure_schema_available()?;
        // 打开期间若出现 WAL（并发写入），不返回基于旧快照的只读句柄。
        if sidecar_path(path, "-wal").exists() {
            return Err(format!(
                "知识库数据不可用：{} 在只读打开期间出现未合并的 WAL 文件",
                path.display()
            ));
        }
        Ok(kb)
    }

    fn ensure_schema_available(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| format!("知识库数据不可用：{e}"))?;
        let found: Option<String> = conn
            .query_row("SELECT name FROM sqlite_master WHERE type='table' AND name='kb_chunks'", [], |r| r.get(0))
            .optional()
            .map_err(|e| format!("知识库数据不可用：{e}"))?;
        if found.is_none() {
            return Err("知识库数据不可用：缺少 kb_chunks 表".into());
        }
        Ok(())
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(err)?;
        let kb = Self { conn: Mutex::new(conn), path: ":memory:".into(), read_only: false };
        kb.init()?;
        Ok(kb)
    }

    fn init(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS kb_chunks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source TEXT NOT NULL,
                title TEXT NOT NULL,
                symbol TEXT NOT NULL DEFAULT '',
                date TEXT NOT NULL DEFAULT '',
                chunk_index INTEGER NOT NULL,
                text TEXT NOT NULL,
                updated_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_kb_doc ON kb_chunks(source, title, symbol, date);",
        )
        .map_err(err)?;
        Ok(())
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// 写入一份文档（同 source/title/symbol/date 覆盖旧块）。
    pub fn ingest(&self, source: &str, title: &str, symbol: &str, date: &str, text: &str) -> Result<usize, String> {
        if self.read_only {
            return Err("只读知识库禁止写入".into());
        }
        let chunks = chunk_text(text, 420);
        if chunks.is_empty() {
            return Err("文档内容为空".into());
        }
        let now = crate::util::now_str();
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(err)?;
        tx.execute(
            "DELETE FROM kb_chunks WHERE source=?1 AND title=?2 AND symbol=?3 AND date=?4",
            params![source, title, symbol, date],
        )
        .map_err(err)?;
        {
            let mut stmt = tx
                .prepare_cached("INSERT INTO kb_chunks(source,title,symbol,date,chunk_index,text,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7)")
                .map_err(err)?;
            for (i, c) in chunks.iter().enumerate() {
                stmt.execute(params![source, title, symbol, date, i as i64, c, now]).map_err(err)?;
            }
        }
        tx.commit().map_err(err)?;
        Ok(chunks.len())
    }

    pub fn ingest_research(&self, report: &ResearchReport) -> Result<usize, String> {
        let title = format!("{} {} 深度研究 {}（{}）", report.symbol, report.name, report.created_at, report.quality_grade);
        let date = report.created_at.chars().take(10).collect::<String>();
        self.ingest("research_report", &title, &report.symbol, &date, &report.report_md)
    }

    pub fn stats(&self) -> Result<KbStats, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let chunks: i64 = conn.query_row("SELECT COUNT(*) FROM kb_chunks", [], |r| r.get(0)).map_err(err)?;
        let docs: i64 = conn
            .query_row("SELECT COUNT(*) FROM (SELECT DISTINCT source,title,symbol,date FROM kb_chunks)", [], |r| r.get(0))
            .map_err(err)?;
        Ok(KbStats { chunks: chunks as usize, documents: docs as usize, path: self.path.clone() })
    }

    pub fn documents(&self) -> Result<Vec<(String, String, String, String, usize)>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT source,title,symbol,date,COUNT(*) FROM kb_chunks GROUP BY source,title,symbol,date ORDER BY MAX(id) DESC LIMIT 100")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, i64>(4)? as usize)))
            .map_err(err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(err)?);
        }
        Ok(out)
    }

    /// 词项重叠 + IDF 加权检索；`symbol` 可选用于限定个股。
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<KbChunk>, String> {
        let q_tokens: HashSet<String> = tokenize(query).into_iter().collect();
        if q_tokens.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT id,source,title,symbol,date,chunk_index,text FROM kb_chunks ORDER BY id DESC LIMIT 6000")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(KbChunk {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    title: r.get(2)?,
                    symbol: r.get(3)?,
                    date: r.get(4)?,
                    chunk_index: r.get::<_, i64>(5)? as usize,
                    text: r.get(6)?,
                    score: 0.0,
                })
            })
            .map_err(err)?;
        let mut chunks: Vec<KbChunk> = Vec::new();
        for r in rows {
            chunks.push(r.map_err(err)?);
        }
        let total = chunks.len().max(1) as f64;
        let mut df: HashMap<String, usize> = HashMap::new();
        let docs_tokens: Vec<HashSet<String>> = chunks
            .iter()
            .map(|c| {
                let set: HashSet<String> = tokenize(&format!("{} {}", c.title, c.text)).into_iter().collect();
                for t in &set {
                    *df.entry(t.clone()).or_insert(0) += 1;
                }
                set
            })
            .collect();
        let mut scored: Vec<KbChunk> = Vec::new();
        for (ci, c) in chunks.iter().enumerate() {
            let mut score = 0.0;
            for qt in &q_tokens {
                if docs_tokens[ci].contains(qt) {
                    let idf = ((total + 1.0) / (*df.get(qt).unwrap_or(&1) as f64 + 1.0)).ln() + 1.0;
                    let tf = tokenize(&format!("{} {}", c.title, c.text)).iter().filter(|t| *t == qt).count() as f64;
                    score += idf * (1.0 + tf.sqrt().min(3.0));
                }
            }
            // 标题/代码命中加权。
            if !c.symbol.is_empty() && query.contains(&c.symbol) {
                score *= 1.25;
            }
            if score > 0.0 {
                let mut hit = c.clone();
                hit.score = score;
                scored.push(hit);
            }
        }
        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit.clamp(1, 20));
        Ok(scored)
    }
}

/// RAG 回答：检索 → 引用片段 → 可选 LLM 总结；失败或未配置时回退抽取式引用。
pub fn answer(kb: &KnowledgeBase, llm: Option<&LlmConfig>, query: &str) -> Result<RagAnswer, String> {
    let hits = kb.search(query, 6)?;
    if hits.is_empty() {
        return Err("知识库未命中：请先运行深度研究或同步公告以入库".into());
    }
    let mut context = String::new();
    for (i, h) in hits.iter().enumerate() {
        context.push_str(&format!("[{}] 来源：{}｜{}｜{}\n{}\n\n", i + 1, h.source, h.title, h.date, h.text.chars().take(700).collect::<String>()));
    }
    let extractive = hits
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, h)| format!("[{}] {}：{}", i + 1, h.title, h.text.chars().take(240).collect::<String>()))
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(cfg) = llm.filter(|c| c.is_ready()) {
        let system = "你是 Vernier 微尔本地投研知识库助手。只能依据给定资料回答，引用用 [1][2] 标注；资料不足时明确说明，不得编造数据或收益。";
        let user = format!("问题：{query}\n\n资料：\n{context}\n请用中文简洁回答，并列出引用编号。");
        match cfg.complete(system, &user) {
            Ok(text) if !text.trim().is_empty() => {
                return Ok(RagAnswer { query: query.into(), mode: "llm".into(), answer: text, citations: hits, note: format!("{} 基于本地知识库检索结果生成", cfg.model_label()) });
            }
            Ok(_) => {}
            Err(e) => {
                return Ok(RagAnswer { query: query.into(), mode: "extractive".into(), answer: extractive, citations: hits, note: format!("LLM 调用失败（{}），已返回抽取式引用", e.chars().take(80).collect::<String>()) });
            }
        }
    }
    Ok(RagAnswer {
        query: query.into(),
        mode: "extractive".into(),
        answer: extractive,
        citations: hits,
        note: "未配置 LLM：返回检索片段原文与出处".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_chinese_bigrams_and_ascii_words() {
        let t = tokenize("贵州茅台2026年ROE提升");
        assert!(t.contains(&"贵州".to_string()));
        assert!(t.contains(&"茅台".to_string()));
        assert!(t.contains(&"roe".to_string()));
        assert!(t.contains(&"2026".to_string()));
    }

    #[test]
    fn chunks_long_text_with_limit() {
        let text = "第一段内容。".repeat(40);
        let chunks = chunk_text(&text, 120);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.chars().count() <= 120 + 40);
        }
    }

    #[test]
    fn ingests_and_retrieves_with_relevance() {
        let kb = KnowledgeBase::open_in_memory().unwrap();
        kb.ingest("research_report", "贵州茅台 深度研究", "600519", "2026-12-30", "贵州茅台 2026 年 ROE 保持高位，经营现金流稳定，渠道库存改善。").unwrap();
        kb.ingest("research_report", "宁德时代 深度研究", "300750", "2026-12-30", "宁德时代储能出货增长，毛利率受原材料价格影响。").unwrap();
        let hits = kb.search("茅台 ROE 现金流", 5).unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].symbol, "600519");
        let ans = answer(&kb, None, "茅台 ROE 如何").unwrap();
        assert_eq!(ans.mode, "extractive");
        assert!(ans.answer.contains("[1]"));
        assert!(kb.stats().unwrap().documents == 2);
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut entries: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn read_only_open_requires_existing_db_and_rejects_writes() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vernier_kb_ro_{}_{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let missing_dir = dir.join("nested");
        let missing_db = missing_dir.join("kb.db");
        let err = KnowledgeBase::open_read_only(&missing_db).err().unwrap();
        assert!(err.contains("不可用"));
        assert!(!missing_dir.exists());
        std::fs::create_dir_all(&missing_dir).unwrap();
        assert!(KnowledgeBase::open_read_only(&missing_db).is_err());
        assert!(!missing_db.exists());
        std::fs::remove_dir_all(&missing_dir).unwrap();

        let path = dir.join("kb.db");
        {
            let kb = KnowledgeBase::open(&path).unwrap();
            kb.ingest("research_report", "贵州茅台 深度研究", "600519", "2026-12-30", "贵州茅台 2026 年 ROE 保持高位，经营现金流稳定，渠道库存改善。").unwrap();
        }
        // 正常关闭后 WAL 已合并并清理，库应可只读查询，且打开/查询/关闭全程不写盘、不生成旁路文件。
        assert_eq!(dir_entries(&dir), vec!["kb.db".to_string()]);
        let db_before = std::fs::read(&path).unwrap();
        let mtime_before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let ro = KnowledgeBase::open_read_only(&path).unwrap();
        assert_eq!(ro.stats().unwrap().documents, 1);
        assert!(!ro.search("茅台 ROE", 5).unwrap().is_empty());
        assert_eq!(ro.documents().unwrap().len(), 1);
        assert!(ro.ingest("research_report", "新文档", "600519", "2026-12-31", "不应写入").is_err());
        assert!(ro
            .ingest_research(&ResearchReport { symbol: "600519".into(), name: "贵州茅台".into(), report_md: "不应写入".into(), ..Default::default() })
            .is_err());
        drop(ro);
        let ro2 = KnowledgeBase::open_read_only(&path).unwrap();
        assert_eq!(ro2.stats().unwrap().documents, 1);
        drop(ro2);
        assert_eq!(std::fs::read(&path).unwrap(), db_before);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), mtime_before);
        assert_eq!(dir_entries(&dir), vec!["kb.db".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_only_open_rejects_unmerged_wal_without_modifying_any_file() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vernier_kb_active_{}_{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kb.db");
        let wal = dir.join("kb.db-wal");
        let shm = dir.join("kb.db-shm");

        let writer = KnowledgeBase::open(&path).unwrap();
        writer
            .ingest("research_report", "贵州茅台 活跃库研究", "600519", "2026-12-30", "贵州茅台 2026 年 ROE 保持高位，渠道库存改善。")
            .unwrap();
        assert!(wal.exists());
        assert!(shm.exists());
        let entries_before = dir_entries(&dir);
        let db_before = std::fs::read(&path).unwrap();
        let wal_before = std::fs::read(&wal).unwrap();
        let shm_before = std::fs::read(&shm).unwrap();
        let db_mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        let wal_mtime = std::fs::metadata(&wal).unwrap().modified().unwrap();
        let shm_mtime = std::fs::metadata(&shm).unwrap().modified().unwrap();

        // 活跃 WAL 库（含已有 -shm）：普通 SQLite 只读打开会改写 -shm 的共享内存索引字节；
        // 这里必须拒绝打开，并保证 db/wal/shm 内容、时间戳与目录项完全不变。
        let err = KnowledgeBase::open_read_only(&path).err().unwrap();
        assert!(err.contains("不可用"));
        assert!(err.contains("WAL"));
        assert_eq!(dir_entries(&dir), entries_before);
        assert_eq!(std::fs::read(&path).unwrap(), db_before);
        assert_eq!(std::fs::read(&wal).unwrap(), wal_before);
        assert_eq!(std::fs::read(&shm).unwrap(), shm_before);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), db_mtime);
        assert_eq!(std::fs::metadata(&wal).unwrap().modified().unwrap(), wal_mtime);
        assert_eq!(std::fs::metadata(&shm).unwrap().modified().unwrap(), shm_mtime);

        // 拒绝只读打开不得影响原有写连接继续写入。
        writer
            .ingest("research_report", "宁德时代 活跃库研究", "300750", "2026-12-30", "宁德时代储能出货增长。")
            .unwrap();
        assert_eq!(writer.stats().unwrap().documents, 2);
        drop(writer);

        // 正常关闭合并 WAL 后，同一库恢复可只读查询且仍不写盘。
        assert!(!wal.exists());
        assert!(!shm.exists());
        assert_eq!(dir_entries(&dir), vec!["kb.db".to_string()]);
        let db_before_ro = std::fs::read(&path).unwrap();
        let ro = KnowledgeBase::open_read_only(&path).unwrap();
        assert_eq!(ro.stats().unwrap().documents, 2);
        assert!(!ro.search("宁德时代 储能", 5).unwrap().is_empty());
        drop(ro);
        assert_eq!(std::fs::read(&path).unwrap(), db_before_ro);
        assert_eq!(dir_entries(&dir), vec!["kb.db".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
