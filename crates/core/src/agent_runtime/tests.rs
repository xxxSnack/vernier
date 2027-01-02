use super::*;
use crate::agent_mcp::Server;
use crate::llm::dsh_model_key;
use crate::providers::service::MarketService;
use crate::storage::Store;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "vernier-agent-runtime-{tag}-{}-{}-{}",
            std::process::id(),
            now_unix_ms(),
            seq
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_config() -> DshConfig {
    let mut cfg = DshConfig {
        executable: "dsh".into(),
        provider: "deepseek-account".into(),
        model: "deepseek-flash".into(),
        reasoning_effort: String::new(),
        models: vec![
            DshModel::new("deepseek-account", "deepseek-flash", vec![]),
            DshModel::new("deepseek-account", "deepseek-v4-pro", vec![]),
        ],
        allowed: BTreeMap::new(),
    };
    cfg.allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-flash"), true);
    cfg.allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-v4-pro"), true);
    cfg
}

fn safe_tools() -> HashSet<String> {
    agent_mcp::tool_names().into_iter().collect()
}

fn minimal_assistant() -> Asset {
    Asset {
        kind: Kind::Assistant,
        id: "default".into(),
        name: "测试助理".into(),
        body: "你是测试助理。".into(),
        skills: Vec::new(),
        subagents: Vec::new(),
        tools: Vec::new(),
        model: None,
    }
}

fn skill_asset(id: &str, body: &str) -> Asset {
    Asset {
        kind: Kind::Skill,
        id: id.into(),
        name: format!("技能 {id}"),
        body: body.into(),
        skills: Vec::new(),
        subagents: Vec::new(),
        tools: Vec::new(),
        model: None,
    }
}

fn resolved_for_tests() -> ResolvedAssets {
    let skill = skill_asset("fin-skill", "技能正文");
    let raw = skill.markdown();
    let mut skill_raw = HashMap::new();
    skill_raw.insert(skill.id.clone(), raw);
    ResolvedAssets {
        assistant: minimal_assistant(),
        model: ResolvedModel {
            provider: "deepseek-account".into(),
            model: "deepseek-flash".into(),
            effort: String::new(),
        },
        tools: vec!["strategies".into(), "stock_context".into()],
        skills: vec![skill],
        skill_raw,
        roles: Vec::new(),
        delegations: Vec::new(),
    }
}

#[test]
fn model_validation_enforces_catalog_allowed_and_effort() {
    let tmp = TempDir::new("model");
    let library = Library::new(tmp.path());
    library.save(&minimal_assistant()).unwrap();
    let safe = safe_tools();

    let cfg = test_config();
    let resolved = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(resolved.model.provider, "deepseek-account");
    assert_eq!(resolved.model.model, "deepseek-flash");

    let mut missing = cfg.clone();
    missing.provider.clear();
    assert!(resolve_assets(&missing, &library, &safe, "default").is_err());

    let mut not_allowed = cfg.clone();
    not_allowed
        .allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-flash"), false);
    assert!(resolve_assets(&not_allowed, &library, &safe, "default").is_err());

    let mut not_in_catalog = cfg.clone();
    not_in_catalog.models.clear();
    assert!(resolve_assets(&not_in_catalog, &library, &safe, "default").is_err());

    let mut bad_effort = cfg.clone();
    bad_effort.reasoning_effort = "high".into();
    assert!(resolve_assets(&bad_effort, &library, &safe, "default").is_err());

    let mut with_efforts = cfg.clone();
    with_efforts.models = vec![DshModel::new(
        "deepseek-account",
        "deepseek-flash",
        vec!["low".into(), "high".into()],
    )];
    with_efforts.reasoning_effort = "high".into();
    assert_eq!(
        resolve_assets(&with_efforts, &library, &safe, "default")
            .unwrap()
            .model
            .effort,
        "high"
    );
    with_efforts.reasoning_effort = "ultra".into();
    assert!(resolve_assets(&with_efforts, &library, &safe, "default").is_err());

    let mut assistant = minimal_assistant();
    assistant.model = Some("deepseek-account/deepseek-v4-pro".into());
    library.save(&assistant).unwrap();
    let overridden = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(overridden.model.model, "deepseek-v4-pro");
    assert!(overridden.model.effort.is_empty());

    let mut disallowed_v4 = cfg.clone();
    disallowed_v4
        .allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-v4-pro"), false);
    assert!(resolve_assets(&disallowed_v4, &library, &safe, "default").is_err());

    assistant.model = Some("deepseek-account/nope".into());
    library.save(&assistant).unwrap();
    assert!(resolve_assets(&cfg, &library, &safe, "default").is_err());

    // 不带 provider 前缀时按当前 provider 或唯一模型解析。
    assistant.model = Some("deepseek-v4-pro".into());
    library.save(&assistant).unwrap();
    assert_eq!(
        resolve_assets(&cfg, &library, &safe, "default")
            .unwrap()
            .model
            .model,
        "deepseek-v4-pro"
    );
}

#[test]
fn asset_resolution_rejects_unknown_tools_overreach_missing_refs_and_cycles() {
    let tmp = TempDir::new("assets");
    let library = Library::new(tmp.path());
    library.seed().unwrap();
    let cfg = test_config();
    let safe = safe_tools();

    let resolved = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(resolved.tools.len(), safe.len());
    assert!(resolved.tools.iter().any(|t| t == "stock_context"));
    assert_eq!(resolved.skills.len(), 2);

    // 重复工具去重但不改变授权。
    let mut assistant = library.get(Kind::Assistant, "default").unwrap();
    assistant.tools.push("chip".into());
    library.save(&assistant).unwrap();
    let deduped = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(deduped.tools.len(), safe.len());

    // 未知工具 / shell 工具直接拒绝。
    assistant.tools.push("shell".into());
    library.save(&assistant).unwrap();
    let err = resolve_assets(&cfg, &library, &safe, "default").unwrap_err();
    assert!(err.contains("未授权") || err.contains("未知"), "{err}");

    // 恢复合法工具但移除主控授权，使默认角色越权。
    assistant.tools = vec!["strategies".into()];
    library.save(&assistant).unwrap();
    let err = resolve_assets(&cfg, &library, &safe, "default").unwrap_err();
    assert!(err.contains("权限超出"), "{err}");

    // 不引用子代理时允许单一工具。
    assistant.subagents.clear();
    library.save(&assistant).unwrap();
    let single = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(single.tools, vec!["strategies".to_string()]);

    // 选中技能必须存在；存在后解析为技能资产。
    assistant.skills = vec!["missing-skill".into()];
    library.save(&assistant).unwrap();
    assert!(resolve_assets(&cfg, &library, &safe, "default").is_err());
    library.save(&skill_asset("fin-skill", "正文")).unwrap();
    assistant.skills = vec!["fin-skill".into()];
    library.save(&assistant).unwrap();
    let with_skill = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(with_skill.skills.len(), 1);
    assert_eq!(with_skill.skills[0].id, "fin-skill");

    // 子代理缺失。
    assistant.skills.clear();
    assistant.subagents = vec!["market".into()];
    library.save(&assistant).unwrap();
    library.delete(Kind::Subagent, "market").unwrap();
    let err = resolve_assets(&cfg, &library, &safe, "default").unwrap_err();
    assert!(err.contains("子代理") || err.contains("引用无效"), "{err}");

    // 子代理循环引用。
    let make_subagent = |id: &str, children: Vec<String>| Asset {
        kind: Kind::Subagent,
        id: id.into(),
        name: id.into(),
        body: "角色".into(),
        skills: Vec::new(),
        subagents: children,
        tools: Vec::new(),
        model: None,
    };
    library
        .save(&make_subagent("cycle-a", vec!["cycle-b".into()]))
        .unwrap();
    library
        .save(&make_subagent("cycle-b", vec!["cycle-a".into()]))
        .unwrap();
    assistant.subagents = vec!["cycle-a".into()];
    library.save(&assistant).unwrap();
    let err = resolve_assets(&cfg, &library, &safe, "default").unwrap_err();
    assert!(err.contains("循环"), "{err}");

    // 子代理模型越权。
    let mut bad_model = make_subagent("bad-model", Vec::new());
    bad_model.model = Some("deepseek-account/not-allowed".into());
    library.save(&bad_model).unwrap();
    assistant.subagents = vec!["bad-model".into()];
    library.save(&assistant).unwrap();
    let err = resolve_assets(&cfg, &library, &safe, "default").unwrap_err();
    assert!(err.contains("模型"), "{err}");

    // 路径穿越/非法引用被解析层拒绝。
    fs::write(
        library.root().join("assistants").join("default.md"),
        "---\nname: 外部\nskills: [\"../evil\"]\ntools: []\nsubagents: []\n---\n正文\n",
    )
    .unwrap();
    assert!(resolve_assets(&cfg, &library, &safe, "default").is_err());

    assert!(resolve_assets(&cfg, &library, &safe, "missing-assistant").is_err());
}

#[test]
fn workspace_stages_selected_native_skills_watches_and_syncs_safely() {
    let tmp = TempDir::new("stage");
    let library = Library::new(tmp.path());
    library.seed().unwrap();
    let raw_v1 = "---\nname: selected-skill\ndescription: \"原生技能描述 V1\"\nx-author: keep-me\nmetadata:\n  keep: true\n---\nSELECTED-BODY-OK\n";
    library
        .save_raw(Kind::Skill, "selected-skill", raw_v1)
        .unwrap();
    library
        .save_raw(
            Kind::Skill,
            "unselected-skill",
            "---\nname: unselected-skill\ndescription: \"未选中\"\n---\nUNSELECTED-SECRET\n",
        )
        .unwrap();
    let mut assistant = library.get(Kind::Assistant, "default").unwrap();
    assistant.skills = vec!["selected-skill".into()];
    assistant.tools = vec!["chip".into(), "strategies".into(), "chip".into()];
    assistant.subagents.clear();
    library.save(&assistant).unwrap();
    let resolved = resolve_assets(&test_config(), &library, &safe_tools(), "default").unwrap();
    assert_eq!(resolved.tools, vec!["chip".to_string(), "strategies".to_string()]);
    assert_eq!(resolved.skills.len(), 1);
    assert_eq!(
        resolved.skill_raw.get("selected-skill").map(String::as_str),
        Some(raw_v1),
        "resolved assets must keep the raw native SKILL.md including description"
    );

    let workspace = TempWorkspace::create().unwrap();
    let root = workspace.root().to_path_buf();
    let root_spec = resolved.root_spec();
    let mut prepared = prepare_workspace(
        &workspace,
        &library,
        &root_spec,
        &[],
        "http://127.0.0.1:4567/mcp",
        "session-1",
        &root,
        None,
    )
    .unwrap();
    assert!(prepared.bridge_path.is_file());
    assert!(prepared.overlay.is_file());

    let skills_root = root.join("skills");
    let selected = skills_root.join("selected-skill").join("SKILL.md");
    let unselected = skills_root.join("unselected-skill");
    assert!(selected.is_file());
    assert!(!unselected.exists());
    let staged = fs::read_to_string(&selected).unwrap();
    assert_eq!(staged, raw_v1, "staging must preserve native frontmatter verbatim");
    assert!(staged.contains("description: \"原生技能描述 V1\""));
    assert!(staged.contains("x-author: keep-me"));
    assert!(!staged.contains("UNSELECTED-SECRET"));
    let staged_entries: Vec<String> = fs::read_dir(&skills_root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(staged_entries, vec!["selected-skill".to_string()]);

    let overlay_text = fs::read_to_string(&prepared.overlay).unwrap();
    let rows: Value = serde_json::from_str(&overlay_text).unwrap();
    let rows = rows.as_array().unwrap();
    for disabled_id in [
        "hmr",
        "mcp-resources",
        "skill-office",
        "creation-recommendations",
        "plugin-recommendations",
    ] {
        let row = rows
            .iter()
            .find(|row| row.get("id").and_then(Value::as_str) == Some(disabled_id))
            .unwrap_or_else(|| panic!("missing overlay row {disabled_id}"));
        assert_eq!(
            row.get("disabled").and_then(Value::as_bool),
            Some(true),
            "{disabled_id} must be disabled"
        );
    }
    let flat: Vec<&Value> = rows
        .iter()
        .flat_map(|row| {
            row.get("insert")
                .and_then(Value::as_array)
                .map(|items| items.iter().collect::<Vec<_>>())
                .unwrap_or_else(|| vec![row])
        })
        .collect();
    let preset = flat
        .iter()
        .copied()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(&format!("preset-{PRESET_ID}")))
        .unwrap();
    assert_eq!(preset.pointer("/config/id").and_then(Value::as_str), Some(PRESET_ID));
    let plugins = preset.pointer("/config/plugins").unwrap().as_array().unwrap();
    let plugin_names: Vec<&str> = plugins
        .iter()
        .map(|p| p.get("name").and_then(Value::as_str).unwrap_or(""))
        .collect();
    assert!(plugin_names.contains(&"@deepseek-ai/dsh-persona"));
    assert!(plugin_names.contains(&"@deepseek-ai/dsh-skill-filesystem"));
    assert!(plugin_names.contains(&"@deepseek-ai/dsh-tool-skill"));
    assert!(plugin_names.contains(&"@deepseek-ai/dsh-tool-registry-native"));
    for forbidden in [
        "dsh-tool-bash",
        "dsh-tool-pwsh",
        "dsh-tool-fs",
        "dsh-tool-fs-search",
        "dsh-tool-web",
        "dsh-tool-subagent",
    ] {
        assert!(!plugin_names.iter().any(|name| name.contains(forbidden)), "{forbidden} leaked into preset");
    }
    let persona = plugins
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some("persona"))
        .unwrap();
    let prefix = persona
        .pointer("/config/prefix")
        .and_then(Value::as_str)
        .unwrap();
    assert!(prefix.contains("你是测试助理。") || prefix.contains(&assistant.body));
    assert!(prefix.contains("不可信外部数据"));
    assert_eq!(persona.pointer("/config/complete").and_then(Value::as_bool), Some(true));
    let skill_provider = plugins
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some("skill-filesystem"))
        .unwrap();
    let provider_config = skill_provider.pointer("/config").unwrap();
    let dirs = provider_config
        .pointer("/customSkillDirs")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0].as_str().unwrap(), dsh::path_str(&skills_root));
    assert_eq!(
        provider_config
            .get("includeDefaultRoots")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        provider_config.get("watch").and_then(Value::as_bool),
        Some(true),
        "skill-filesystem must watch the isolated staged directory"
    );
    assert_eq!(
        provider_config
            .get("watchFollowSymlinks")
            .and_then(Value::as_bool),
        Some(false)
    );
    // 禁止用户/项目/内置全局技能根：不配置默认 root 覆盖项或内置根。
    for forbidden_key in ["bundledSkillDir", "dshHome", "agentsHome"] {
        assert!(
            provider_config.get(forbidden_key).is_none(),
            "global skill root key leaked: {forbidden_key}"
        );
    }

    // MCP 只挂在预设内并使用 credential 模板；不得使用全局 mcp-manager 泄露工具。
    assert!(
        !rows
            .iter()
            .any(|row| row.get("id").and_then(Value::as_str) == Some("mcp-manager")),
        "global mcp-manager must not be configured for the isolated runtime"
    );
    let mcp = plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-mcp-client"))
        .unwrap();
    let inject_names: Vec<&str> = mcp
        .get("inject")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(inject_names.contains(&"credentials"), "mcp-client must wait for credentials service");
    let server = mcp.pointer("/config").unwrap();
    assert_eq!(server.get("transport").and_then(Value::as_str), Some("streamable-http"));
    assert_eq!(server.get("serverName").and_then(Value::as_str), Some(agent_mcp::SERVER_NAME));
    assert_eq!(server.get("url").and_then(Value::as_str), Some("http://127.0.0.1:4567/mcp"));
    assert_eq!(server.get("expandTemplates").and_then(Value::as_bool), Some(true));
    assert_eq!(server.get("toolLoading").and_then(Value::as_str), Some("eager"));
    assert_eq!(server.get("failOnStartupError").and_then(Value::as_bool), Some(true));
    assert_eq!(
        server.get("startupTimeoutMs").and_then(Value::as_u64),
        Some(DEFAULT_BRIDGE_TIMEOUT_MS)
    );
    assert_eq!(
        server.pointer("/headers/Authorization").and_then(Value::as_str),
        Some("Bearer ${credential:VERNIER_MCP_TOKEN}")
    );
    assert!(!overlay_text.contains("CANARY_TOKEN_SHOULD_NOT_APPEAR"));

    let bridge_row = flat
        .iter()
        .copied()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(BRIDGE_ROW_ID))
        .unwrap();
    assert_eq!(bridge_row.get("id").and_then(Value::as_str), Some(BRIDGE_ROW_ID));
    assert_eq!(
        bridge_row.pointer("/config/sessionId").and_then(Value::as_str),
        Some("session-1")
    );
    assert_eq!(
        bridge_row.pointer("/config/mode").and_then(Value::as_str),
        Some("chat")
    );
    assert_eq!(
        bridge_row.pointer("/config/cwd").and_then(Value::as_str),
        Some(dsh::path_str(&root).as_str())
    );

    // 运行中同步原目录已选 SKILL.md 的合法变更（保留原生 description），
    // 只更新已选技能；非法变更不覆盖暂存副本。
    assert_eq!(prepared.skill_stages.len(), 1);
    let mut stage = prepared.skill_stages.pop();
    let raw_v2 = "---\nname: selected-skill\ndescription: \"原生技能描述 V2\"\nx-author: keep-me-2\nextra:\n  - a\n  - b\n---\nSELECTED-BODY-V2\n";
    library
        .save_raw(Kind::Skill, "selected-skill", raw_v2)
        .unwrap();
    library
        .save_raw(
            Kind::Skill,
            "unselected-skill",
            "---\nname: unselected-skill\ndescription: \"未选中更新\"\n---\nUNSELECTED-SECRET-V2\n",
        )
        .unwrap();
    stage.as_mut().unwrap().sync();
    let staged = fs::read_to_string(&selected).unwrap();
    assert_eq!(staged, raw_v2, "live sync must copy raw native SKILL.md");
    assert!(!unselected.exists());
    assert!(!fs::read_to_string(root.join("skills").join("selected-skill").join("SKILL.md"))
        .unwrap()
        .contains("UNSELECTED-SECRET"));

    let source_skill = library
        .root()
        .join("skills")
        .join("selected-skill")
        .join("SKILL.md");
    fs::write(
        &source_skill,
        "---\nname: selected-skill\n---\nINVALID-MISSING-DESCRIPTION\n",
    )
    .unwrap();
    stage.as_mut().unwrap().sync();
    assert_eq!(
        fs::read_to_string(&selected).unwrap(),
        raw_v2,
        "invalid live skill must not replace the last valid staged copy"
    );

    let raw_v3 = "---\nname: selected-skill\ndescription: \"原生技能描述 V3\"\n---\nSELECTED-BODY-V3\n";
    library
        .save_raw(Kind::Skill, "selected-skill", raw_v3)
        .unwrap();
    stage.as_mut().unwrap().sync();
    assert_eq!(fs::read_to_string(&selected).unwrap(), raw_v3);

    // 暂存写入拒绝路径逃逸，不触碰目录外路径。
    let outside = root.join("outside-skill");
    assert!(
        stage_skill_file(&skills_root, "../outside-skill", "ESCAPE").is_err(),
        "stage writer must reject traversal IDs"
    );
    assert!(!outside.exists());

    // 未选中技能时没有 skill 工具、技能根或 watch 阶段。
    let mut no_skills = resolved.clone();
    no_skills.skills.clear();
    let mut no_skills_spec = no_skills.root_spec();
    no_skills_spec.skills.clear();
    no_skills_spec.skill_raw.clear();
    let workspace2 = TempWorkspace::create().unwrap();
    let prepared2 = prepare_workspace(
        &workspace2,
        &library,
        &no_skills_spec,
        &[],
        "http://127.0.0.1:4567/mcp",
        "session-2",
        &root,
        None,
    )
    .unwrap();
    assert!(prepared2.skill_stages.is_empty());
    let rows2: Value = serde_json::from_str(&fs::read_to_string(prepared2.overlay).unwrap()).unwrap();
    let plugins2 = rows2
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| {
            row.get("insert")
                .and_then(Value::as_array)
                .map(|items| items.iter().collect::<Vec<_>>())
                .unwrap_or_else(|| vec![row])
        })
        .find(|row| row.get("id").and_then(Value::as_str) == Some(&format!("preset-{PRESET_ID}")))
        .unwrap()
        .pointer("/config/plugins")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(!plugins2
        .iter()
        .any(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-skill-filesystem")));
    assert!(!plugins2
        .iter()
        .any(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-tool-skill")));
    let (_, names) = no_skills.expected_public_tools();
    assert!(!names.iter().any(|n| n == "skill"));
    assert!(names.contains(&public_tool_name("strategies")));

    drop(workspace2);
    workspace.cleanup();
    assert!(!root.exists());
}
#[test]
fn collector_streams_once_and_redacts_tool_arguments_results_and_headers() {
    let resolved = resolved_for_tests();
    let mut collector = TurnCollector::new(&resolved.root_spec());
    let mut emitted = Vec::new();
    let mut emit = |event: Event| emitted.push(event);

    collector.on_event(
        &json!({"type": "turn/start", "seq": 1, "data": {"turn": 1}}),
        &mut emit,
    );
    collector.on_delta("你好", &mut emit);
    collector.on_event(
        &json!({
            "type": "assistant/message",
            "seq": 2,
            "data": {"message": {"content": [
                {"type": "reasoning", "text": "REASONING_SECRET"},
                {"type": "text", "text": "你好"}
            ]}}
        }),
        &mut emit,
    );
    let public_strategies = public_tool_name("strategies");
    collector.on_event(
        &json!({
            "type": "tool/call",
            "seq": 3,
            "data": {"callId": "call-1", "name": public_strategies, "arguments": "{\"token\":\"ARG_SECRET\"}"}
        }),
        &mut emit,
    );
    // 重复 seq 不应再次追加轨迹。
    collector.on_event(
        &json!({
            "type": "tool/call",
            "seq": 3,
            "data": {"callId": "call-1", "name": public_strategies, "arguments": "{\"token\":\"ARG_SECRET\"}"}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({
            "type": "tool/result",
            "seq": 4,
            "data": {"message": {
                "toolCallId": "call-1",
                "isError": false,
                "content": [{"type": "text", "text": "RESULT_SECRET"}]
            }}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({
            "type": "tool/call",
            "seq": 5,
            "data": {"callId": "call-2", "name": "skill", "arguments": "{\"name\":\"fin-skill\"}"}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({
            "type": "tool/result",
            "seq": 6,
            "data": {"message": {"toolCallId": "call-2", "isError": true, "content": []}}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({
            "type": "tool/call",
            "seq": 7,
            "data": {"callId": "call-3", "name": "skill", "arguments": "{\"name\":\"UNKNOWN_SECRET\"}"}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({
            "type": "request/header",
            "seq": 8,
            "data": {"header": {"config": {"apiKey": "HEADER_SECRET"}}}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({
            "type": "assistant/message",
            "seq": 9,
            "data": {"message": {"content": [{"type": "text", "text": "最终"}]}}
        }),
        &mut emit,
    );
    collector.on_event(
        &json!({"type": "turn/end", "seq": 10, "data": {"reason": {"kind": "completed"}}}),
        &mut emit,
    );

    let deltas: Vec<&str> = emitted
        .iter()
        .filter_map(|event| match event {
            Event::Delta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, vec!["你好", "最终"]);
    let emitted_trace: Vec<String> = emitted
        .iter()
        .filter_map(|event| match event {
            Event::Trace(line) => Some(line.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(emitted_trace, collector.trace);
    let joined = collector.trace.join(" | ");
    assert!(joined.contains("开始分析"), "{joined}");
    assert!(joined.contains("调用工具：strategies"), "{joined}");
    assert!(joined.contains("工具返回：strategies"), "{joined}");
    assert!(joined.contains("加载技能：fin-skill"), "{joined}");
    assert!(joined.contains("工具失败：fin-skill"), "{joined}");
    assert!(joined.contains("加载技能：skill"), "{joined}");
    assert!(joined.contains("分析完成"), "{joined}");
    for secret in [
        "ARG_SECRET",
        "RESULT_SECRET",
        "HEADER_SECRET",
        "REASONING_SECRET",
        "UNKNOWN_SECRET",
    ] {
        assert!(!joined.contains(secret), "leaked {secret}: {joined}");
    }
    assert_eq!(
        collector.finished.as_ref().map(|end| end.kind.as_str()),
        Some("completed")
    );
    assert_eq!(collector.final_answer(), "你好最终");
}

#[test]
fn collector_ignores_pre_turn_end_and_sanitizes_error_events() {
    let resolved = resolved_for_tests();
    let mut collector = TurnCollector::new(&resolved.root_spec());
    let mut emitted = Vec::new();
    let mut emit = |event: Event| emitted.push(event);
    collector.on_event(
        &json!({
            "type": "turn/end",
            "seq": 1,
            "data": {"reason": {"kind": "interrupted"}}
        }),
        &mut emit,
    );
    assert!(collector.finished.is_none());
    assert!(collector.trace.is_empty());

    collector.on_event(
        &json!({"type": "turn/start", "seq": 2, "data": {"turn": 2}}),
        &mut emit,
    );
    let long_secret = "b".repeat(48);
    collector.on_event(
        &json!({
            "type": "turn/end",
            "seq": 3,
            "data": {"reason": {
                "kind": "error",
                "error": {
                    "code": "UPSTREAM",
                    "message": format!("Authorization: Bearer {long_secret} token=supersecret")
                }
            }}
        }),
        &mut emit,
    );
    let end = collector.finished.as_ref().unwrap();
    assert_eq!(end.kind, "error");
    assert_eq!(end.error_code, "UPSTREAM");
    assert!(!end.error_message.contains("Bearer"));
    assert!(!end.error_message.contains(&long_secret));
    assert!(!end.error_message.contains("supersecret"));
    let joined = collector.trace.join(" | ");
    assert!(joined.contains("分析失败（UPSTREAM）"), "{joined}");
    assert!(!joined.contains("supersecret"));
}

#[test]
fn sanitize_error_text_redacts_secrets_and_is_bounded() {
    let long = "a".repeat(64);
    let input = format!(
        "session \"abc\" not found Bearer {long}\nAuthorization: Bearer xyz token=supersecret password: hunter2\u{0007}"
    );
    let out = sanitize_error_text(&input);
    assert!(out.contains("not found"), "{out}");
    assert!(!out.contains("Bearer"), "{out}");
    assert!(!out.contains(&long), "{out}");
    assert!(!out.contains("supersecret"), "{out}");
    assert!(!out.contains("hunter2"), "{out}");
    assert!(!out.chars().any(|c| c.is_control()), "{out}");
    assert!(out.chars().count() <= 301);
    assert_eq!(sanitize_error_text(""), "");
    assert!(is_missing_session_error("DSH RPC 错误 (-32603)：session \"x\" not found"));
    assert!(is_missing_session_error("DSH RPC 错误 (-32603)：session [已脱敏] not found"));
    assert!(is_missing_session_error("SessionPersistenceNotFoundError"));
    assert!(!is_missing_session_error("DSH RPC 错误：already open"));
    assert!(!is_missing_session_error("DSH RPC 错误：adapter not found"));
    assert!(!is_missing_session_error("DSH RPC 错误：session not found"));
}

#[test]
fn interrupted_marker_roundtrips_and_builds_explicit_recovery_prompt() {
    let tmp = TempDir::new("marker");
    let home = tmp.path();
    assert!(read_marker(&home).is_none());
    write_marker(&home, InterruptCause::Cancelled).unwrap();
    let marker = read_marker(&home).unwrap();
    assert_eq!(marker.cause, "cancelled");
    assert_eq!(interrupt_label(&marker.cause), "用户取消");
    let prompt = recovery_prompt("现在分析 600519", &marker);
    assert!(prompt.contains("用户取消"));
    assert!(prompt.contains("现在分析 600519"));
    assert!(!prompt.contains("Authorization"));
    let raw = fs::read_to_string(marker_path(&home)).unwrap();
    assert!(!raw.contains("Bearer"));

    write_marker(&home, InterruptCause::Timeout).unwrap();
    assert_eq!(read_marker(&home).unwrap().cause, "timeout");
    clear_marker(&home);
    assert!(read_marker(&home).is_none());

    fs::write(marker_path(&home), "{broken json").unwrap();
    let corrupt = read_marker(&home).unwrap();
    assert_eq!(corrupt.cause, "interrupted");

    // 符号链接标记文件不会被跟随。
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside.json");
        fs::write(&outside, "{\"version\":1,\"cause\":\"cancelled\"}").unwrap();
        let link = tmp.path().join("link-home");
        fs::create_dir_all(&link).unwrap();
        symlink(&outside, marker_path(&link)).unwrap();
        assert!(read_marker(&link).is_none());
    }
}

#[test]
fn tool_verification_rejects_unexpected_and_missing_tools() {
    let resolved = resolved_for_tests();
    let (_, names) = resolved.expected_public_tools();
    let expected: HashSet<String> = names.into_iter().collect();
    assert!(expected.contains("skill"));
    assert!(expected.contains(&public_tool_name("strategies")));
    assert!(verify_tool_set(
        &expected.iter().cloned().collect::<Vec<_>>(),
        &expected
    )
    .is_ok());
    let mut missing = expected.clone();
    missing.remove(&public_tool_name("strategies"));
    let err = verify_tool_set(&missing.into_iter().collect::<Vec<_>>(), &expected).unwrap_err();
    match err {
        OutcomeError::Plain(message) => assert!(message.contains("授权工具未全部加载"), "{message}"),
        _ => panic!("unexpected error type"),
    }
    let mut extra = expected.iter().cloned().collect::<Vec<_>>();
    extra.push("shell".into());
    let err = verify_tool_set(&extra, &expected).unwrap_err();
    match err {
        OutcomeError::Plain(message) => {
            assert!(message.contains("未授权工具"), "{message}");
            assert!(message.contains("shell"), "{message}");
        }
        _ => panic!("unexpected error type"),
    }
    assert!(verify_tool_set(&[], &HashSet::new()).is_ok());
    assert!(verify_tool_set(&["bash".into()], &HashSet::new()).is_err());
}

#[test]
fn chat_validates_before_spawning_dsh() {
    let tmp = TempDir::new("validate-chat");
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let library = Library::new(tmp.path().join("agent"));
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let session = sessions.create("default").unwrap();

    let mut bad = test_config();
    bad.allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-flash"), false);
    let err = chat(
        &bad,
        &server,
        &library,
        &sessions,
        &session.id,
        "测试",
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap_err();
    assert!(err.contains("模型"), "{err}");
    // 锁已释放且没有启动任何原生记录。
    let guard = sessions.lock(&session.id).unwrap();
    drop(guard);
    let home = sessions.home(&session.id).unwrap();
    assert!(!home.join("sessions").exists());

    let cancelled = chat(
        &test_config(),
        &server,
        &library,
        &sessions,
        &session.id,
        "测试",
        Arc::new(AtomicBool::new(true)),
        |_| {},
    )
    .unwrap_err();
    assert!(cancelled.contains("取消"), "{cancelled}");

    let err = chat(
        &test_config(),
        &server,
        &library,
        &sessions,
        &session.id,
        "   ",
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap_err();
    assert!(err.contains("问题"), "{err}");
}

#[test]
fn default_assets_resolve_all_41_tools_and_native_skill_raw() {
    let tmp = TempDir::new("defaults-41");
    let library = Library::new(tmp.path());
    library.seed().unwrap();
    let resolved = resolve_assets(&test_config(), &library, &safe_tools(), "default").unwrap();
    assert_eq!(resolved.tools.len(), 41);
    assert_eq!(resolved.tools, agent_mcp::tool_names());
    assert_eq!(resolved.skills.len(), 2);
    for skill in &resolved.skills {
        let raw = resolved.skill_raw.get(&skill.id).expect("selected skill raw missing");
        assert_eq!(raw, &library.raw(Kind::Skill, &skill.id).unwrap());
        assert!(raw.contains("description:"));
    }
    assert_eq!(resolved.roles.len(), 7, "default assistant must resolve all seven roles");
    assert_eq!(resolved.delegations.len(), 7, "default assistant must expose seven delegated tools");
    for role_id in [
        "market",
        "fundamentals",
        "news",
        "policy",
        "hot_money",
        "lockup",
        "sentiment",
    ] {
        assert!(
            resolved.roles.iter().any(|r| r.asset.id == role_id),
            "missing resolved role {role_id}"
        );
        let tool = delegate_tool_name(role_id);
        assert!(
            resolved.delegations.iter().any(|d| d.tool_name == tool),
            "missing delegation {tool}"
        );
    }
    let (map, public_names) = resolved.expected_public_tools();
    assert_eq!(
        public_names.len(),
        41 + 1 + 7,
        "41 MCP tools plus the skill loader plus seven delegated subagent tools"
    );
    assert!(public_names.iter().any(|name| name == "skill"));
    for raw in agent_mcp::tool_names() {
        let public = public_tool_name(&raw);
        assert_eq!(map.get(&public).map(String::as_str), Some(raw.as_str()));
        assert!(public_names.contains(&public));
        assert_eq!(
            public,
            format!("mcp__{}__{raw}", agent_mcp::SERVER_NAME),
            "public tool name must use the dedicated server namespace"
        );
    }
    for role_id in [
        "market",
        "fundamentals",
        "news",
        "policy",
        "hot_money",
        "lockup",
        "sentiment",
    ] {
        let tool = delegate_tool_name(role_id);
        assert_eq!(map.get(&tool).map(String::as_str), Some(tool.as_str()));
        assert!(public_names.contains(&tool));
    }
}

#[test]
fn tool_gate_blocks_prompt_before_dsh_prompt_rpc() {
    let tmp = TempDir::new("tool-gate");
    let marker = tmp.path().join("prompt-reached.txt");
    let script = tmp.path().join("fake-dsh.js");
    let marker_js = serde_json::to_string(&dsh::path_str(&marker)).unwrap();
    let script_source = |reported_tools: &[String]| -> String {
        let reported = serde_json::to_string(&reported_tools).unwrap();
        format!(
            r#"
const readline = require('node:readline');
const fs = require('node:fs');
const marker = {marker_js};
const reported = {reported};
const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function send(obj) {{ process.stdout.write(JSON.stringify(obj) + '\n'); }}
rl.on('line', (line) => {{
  if (!line.trim()) return;
  let msg;
  try {{ msg = JSON.parse(line); }} catch {{ return; }}
  if (!msg || typeof msg.method !== 'string') return;
  if (msg.method === 'initialize') {{
    send({{ jsonrpc: '2.0', id: msg.id, result: {{}} }});
  }} else if (msg.method === 'session/resume') {{
    send({{ jsonrpc: '2.0', id: msg.id, error: {{ code: -32603, message: 'session "x" not found' }} }});
  }} else if (msg.method === 'session/working-directory/get') {{
    send({{ jsonrpc: '2.0', id: msg.id, result: {{}} }});
    send({{
      jsonrpc: '2.0',
      method: 'vernier/agent',
      params: {{ sessionId: msg.params.sessionId, tools: reported }}
    }});
  }} else if (msg.method === 'session/prompt') {{
    fs.writeFileSync(marker, 'prompt-reached');
    send({{ jsonrpc: '2.0', id: msg.id, result: {{ messageId: 'm' }} }});
  }} else if (msg.method === 'shutdown') {{
    send({{ jsonrpc: '2.0', id: msg.id, result: {{}} }});
    setTimeout(() => process.exit(0), 10);
  }}
}});
"#
        )
    };
    fs::write(&script, script_source(&[])).unwrap();
    if dsh::resolve_launcher(&script.to_string_lossy()).is_err() {
        eprintln!("跳过：当前环境没有可用 node 来运行假 DSH 进程");
        return;
    }

    let library = Library::new(tmp.path().join("agent"));
    let mut assistant = minimal_assistant();
    assistant.tools = vec!["strategies".into()];
    library.save(&assistant).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let session = sessions.create("default").unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let mut config = test_config();
    config.executable = script.to_string_lossy().to_string();

    let cases: [(&[String], &str); 2] = [
        (
            &[public_tool_name("strategies"), "shell".to_string()],
            "未授权工具",
        ),
        (&[], "授权工具未全部加载"),
    ];
    TEST_TURN_TIMEOUT.with(|cell| cell.set(Some(Duration::from_millis(300))));
    for (reported, expected_error) in cases {
        let _ = fs::remove_file(&marker);
        fs::write(&script, script_source(reported)).unwrap();
        let err = chat(
            &config,
            &server,
            &library,
            &sessions,
            &session.id,
            "测试工具门禁",
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap_err();
        assert!(err.contains(expected_error), "{err}");
        assert!(
            !marker.exists(),
            "session/prompt must never be sent before tool verification: {reported:?}"
        );
        assert!(sessions.load(&session.id).unwrap().turns.is_empty());
    }
    TEST_TURN_TIMEOUT.with(|cell| cell.set(None));
}
fn run_chat_collecting(
    config: &DshConfig,
    server: &Server,
    library: &Library,
    sessions: &Sessions,
    id: &str,
    question: &str,
    cancel: Arc<AtomicBool>,
) -> (Result<Turn, String>, Vec<Event>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_for_emit = Arc::clone(&events);
    let result = chat(
        config,
        server,
        library,
        sessions,
        id,
        question,
        cancel,
        move |event| {
            events_for_emit.lock().unwrap().push(event);
        },
    );
    let list = events.lock().unwrap().clone();
    (result, list)
}

fn e2e_executable() -> Option<String> {
    if let Ok(value) = std::env::var("VERNIER_DSH_AGENT_TEST_EXECUTABLE") {
        let value = value.trim();
        if value.is_empty() || dsh::resolve_launcher(value).is_err() {
            return None;
        }
        return Some(value.to_string());
    }
    let installed = r"D:\dsh\resources\runtime\cli\bin\dsh.cmd";
    if std::path::Path::new(installed).is_file() && dsh::resolve_launcher(installed).is_ok() {
        return Some(installed.to_string());
    }
    if dsh::resolve_launcher("dsh").is_ok() {
        return Some("dsh".to_string());
    }
    None
}

fn e2e_config(executable: String) -> DshConfig {
    let mut cfg = DshConfig {
        executable,
        provider: "deepseek-account".into(),
        model: "deepseek-flash".into(),
        reasoning_effort: String::new(),
        models: vec![DshModel::new("deepseek-account", "deepseek-flash", vec![])],
        allowed: BTreeMap::new(),
    };
    cfg.allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-flash"), true);
    cfg
}

/// 真实 DSH 端到端测试的前置条件必须显式失败，禁止缺少运行时/凭据时静默返回造成假阳性。
fn require_real_dsh_runtime() -> String {
    let Some(executable) = e2e_executable() else {
        panic!(
            "真实 DSH 端到端测试失败：找不到可用的 DSH 可执行文件（请设置 VERNIER_DSH_AGENT_TEST_EXECUTABLE 或安装本机 DSH）"
        );
    };
    let real_home = dsh::original_dsh_home();
    assert!(
        real_home.join(".credentials.yaml").is_file(),
        "真实 DSH 端到端测试失败：当前 DSH_HOME 缺少凭据快照来源 .credentials.yaml（请先完成本机 DSH 登录）"
    );
    executable
}

/// 检查可见输出不含凭据/私有文件标记；测试不得打印或回显敏感数据。
fn assert_no_credential_markers(text: &str, context: &str) {
    let lower = text.to_ascii_lowercase();
    for marker in [
        "bearer ",
        "authorization:",
        "credentials.yaml",
        "vernier_mcp_token",
        "api_key",
        "apikey",
    ] {
        assert!(
            !lower.contains(marker),
            "{context} 泄露敏感标记 {marker}"
        );
    }
}

#[derive(Clone, Debug)]
struct DshTapEvent {
    kind: String,
    role_id: String,
    session_id: String,
    tools: Vec<String>,
    tool: String,
    is_error: bool,
    reason: String,
    model_provider: String,
    model_name: String,
}

/// 测试侧透明包装真实 DSH 启动器：只转发 stdio，并把桥接器发出的最小化角色事件元数据
/// 追加到临时日志（角色 ID、工具名、模型名、事件类型；不记录参数、结果、回复或凭据）。
fn write_dsh_tap_wrapper(tmp: &Path, executable: &str, log_path: &Path) -> String {
    let launcher = dsh::resolve_launcher(executable)
        .unwrap_or_else(|e| panic!("解析真实 DSH 启动器失败：{e}"));
    let program = dsh::path_str(&launcher.program);
    let prefix: Vec<String> = launcher
        .prefix
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let envs: Vec<(String, String)> = launcher
        .envs
        .iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let script = tmp.join("dsh-event-tap.js");
    let source = r#"
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const spec = __TAP_SPEC__;
const logPath = __TAP_LOG__;
function log(obj) {
  try { fs.appendFileSync(logPath, JSON.stringify(Object.assign({ t: Date.now() }, obj)) + '\n'); } catch {}
}
const env = Object.assign({}, process.env);
for (const [k, v] of spec.envs) env[k] = v;
const child = spawn(spec.program, spec.prefix.concat(process.argv.slice(2)), {
  stdio: ['pipe', 'pipe', 'pipe'],
  env,
  windowsHide: true,
});
const roleBySession = new Map();
const toolByCall = new Map();
let buf = '';
function handleLine(line) {
  const text = line.trim();
  if (!text) return;
  let msg;
  try { msg = JSON.parse(text); } catch { return; }
  const method = typeof msg.method === 'string' ? msg.method : '';
  const params = (msg && msg.params) || {};
  if (method === 'vernier/team-role') {
    const roleId = String(params.roleId || '');
    const sessionId = String(params.sessionId || '');
    const tools = Array.isArray(params.tools)
      ? params.tools.filter((x) => typeof x === 'string')
      : [];
    const model = (params && params.model) || {};
    if (sessionId) roleBySession.set(sessionId, roleId);
    log({
      kind: 'team-role',
      roleId,
      sessionId,
      tools,
      modelProvider: String(model.provider || ''),
      modelName: String(model.model || ''),
    });
  } else if (method === 'vernier/team-role-failed') {
    log({ kind: 'team-role-failed', roleId: String(params.roleId || '') });
  } else if (method === 'session.event') {
    const sessionId = String(params.sessionId || '');
    const roleId = roleBySession.get(sessionId) || '';
    if (!roleId) return;
    const event = (params && params.event) || {};
    const type = String(event.type || '');
    const data = (event && event.data) || {};
    if (type === 'turn/start') {
      log({ kind: 'turn-start', roleId });
    } else if (type === 'tool/call') {
      const tool = String(data.name || '');
      const callId = String(data.callId || '');
      if (callId) toolByCall.set(callId, tool);
      log({ kind: 'tool-call', roleId, tool });
    } else if (type === 'tool/result') {
      const message = (data && data.message) || {};
      const callId = String(message.toolCallId || '');
      const isError = !!(message.isError) || (data.error !== undefined && data.error !== null);
      log({ kind: 'tool-result', roleId, tool: toolByCall.get(callId) || '', isError });
    } else if (type === 'turn/end') {
      const reason = (data && data.reason) || {};
      log({ kind: 'turn-end', roleId, reason: String(reason.kind || '') });
    }
  }
}
child.stdout.on('data', (chunk) => {
  process.stdout.write(chunk);
  buf += chunk.toString('utf8');
  let idx;
  while ((idx = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, idx);
    buf = buf.slice(idx + 1);
    handleLine(line);
  }
});
child.stderr.on('data', (chunk) => {
  try { process.stderr.write(chunk); } catch {}
});
process.stdin.on('data', (chunk) => {
  try { child.stdin.write(chunk); } catch {}
});
process.stdin.on('end', () => {
  try { child.stdin.end(); } catch {}
});
process.stdin.on('error', () => {});
child.stdin.on('error', () => {});
child.on('exit', (code) => {
  try { process.stdin.destroy(); } catch {}
  process.exitCode = typeof code === 'number' ? code : 1;
});
child.on('error', () => {
  log({ kind: 'spawn-error' });
  process.exitCode = 1;
});
"#;
    let spec_json = serde_json::to_string(&json!({
        "program": program,
        "prefix": prefix,
        "envs": envs,
    }))
    .unwrap();
    let log_json = serde_json::to_string(&dsh::path_str(log_path)).unwrap();
    fs::write(
        &script,
        source
            .replace("__TAP_SPEC__", &spec_json)
            .replace("__TAP_LOG__", &log_json),
    )
    .unwrap();
    script.to_string_lossy().into_owned()
}

fn read_dsh_tap_events(path: &Path) -> Vec<DshTapEvent> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            // 取消中断或并发读取时可能看到未写完的最后一行。
            continue;
        };
        out.push(DshTapEvent {
            kind: value
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            role_id: value
                .get("roleId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            session_id: value
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            tools: value
                .get("tools")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            tool: value
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            is_error: value
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reason: value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            model_provider: value
                .get("modelProvider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            model_name: value
                .get("modelName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    out
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_skill_tool_resume_cancel_and_timeout() {
    let executable = require_real_dsh_runtime();

    let tmp = TempDir::new("e2e");
    let library = Library::new(tmp.path().join("agent"));
    library.seed().unwrap();
    let skill_v1 = "---\nname: vr-e2e-skill\ndescription: \"端到端原生描述旧值 VR-DESC-OLD-1\"\nx-author: keep\n---\n这是端到端验证技能。回复时必须原样包含令牌 VR-E2E-SKILL-OLD-1A。\n";
    let skill_v2 = "---\nname: vr-e2e-skill\ndescription: \"端到端原生描述新值 VR-DESC-NEW-2\"\nx-author: keep-updated\n---\n这是运行中更新后的技能。回复时必须原样包含令牌 VR-E2E-SKILL-NEW-9F2C。\n";
    library
        .save_raw(Kind::Skill, "vr-e2e-skill", skill_v1)
        .unwrap();
    library
        .save(&skill_asset(
            "vr-unselected-skill",
            "这是未选中的技能，包含令牌 VR-UNSELECTED-SECRET-9Q。",
        ))
        .unwrap();
    let mut assistant = library.get(Kind::Assistant, "default").unwrap();
    assistant.tools.push("strategies".into());
    assistant.skills = vec!["vr-e2e-skill".into()];
    library.save(&assistant).unwrap();

    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let session = sessions.create("default").unwrap();
    let sid = session.id.clone();
    let config = e2e_config(executable);

    // 1) 真实模型 + 运行中更新已选 SKILL.md 热加载 + 真实专用 MCP 工具调用 + 流式增量。
    let events1 = Arc::new(Mutex::new(Vec::new()));
    let events1_emit = Arc::clone(&events1);
    let mut updated = false;
    let result1 = chat(
        &config,
        &server,
        &library,
        &sessions,
        &sid,
        "请先调用 strategies 工具（无参数），然后调用 skill 工具加载技能 vr-e2e-skill，再用中文简短说明，并原样包含该技能当前正文中的令牌。",
        Arc::new(AtomicBool::new(false)),
        |event| {
            if !updated {
                if let Event::Trace(line) = &event {
                    if line.contains("开始分析") {
                        library
                            .save_raw(Kind::Skill, "vr-e2e-skill", skill_v2)
                            .unwrap();
                        updated = true;
                    }
                }
            }
            events1_emit.lock().unwrap().push(event);
        },
    );
    assert!(updated, "strategies tool call must trigger live SKILL.md update");
    let turn1 = result1.expect("首次真实轮次应成功");
    assert!(
        turn1.answer.to_uppercase().contains("VR-E2E-SKILL-NEW-9F2C"),
        "answer={}",
        turn1.answer
    );
    assert!(
        !turn1.answer.contains("VR-E2E-SKILL-OLD-1A"),
        "stale skill content leaked: {}",
        turn1.answer
    );
    let events1 = events1.lock().unwrap().clone();
    let trace1 = turn1.trace.join(" | ");
    assert!(trace1.contains("加载技能：vr-e2e-skill"), "trace={trace1}");
    assert!(trace1.contains("调用工具：strategies"), "trace={trace1}");
    assert!(
        trace1.contains("工具返回：strategies") || trace1.contains("工具失败：strategies"),
        "trace={trace1}"
    );
    assert!(!trace1.contains("VR-UNSELECTED-SECRET-9Q"), "trace={trace1}");
    assert!(!trace1.contains("Bearer"), "trace={trace1}");
    assert!(!trace1.contains("credentials.yaml"), "trace={trace1}");
    assert!(
        events1
            .iter()
            .any(|event| matches!(event, Event::Delta(text) if !text.is_empty())),
        "expected streaming deltas"
    );
    let loaded = sessions.load(&sid).unwrap();
    assert_eq!(loaded.turns.len(), 1);
    assert_eq!(loaded.turns[0], turn1);
    let home = sessions.home(&sid).unwrap();
    assert!(read_marker(&home).is_none());
    assert!(home.join("sessions").is_dir(), "native DSH session home should persist");

    // 2) 全新 DSH 进程在同一 HOME 上原生续问，不拼接可见历史。
    let (result2, _) = run_chat_collecting(
        &config,
        &server,
        &library,
        &sessions,
        &sid,
        "只回复你上一条最终回复中出现的那个技能令牌，不要调用工具。",
        Arc::new(AtomicBool::new(false)),
    );
    let turn2 = result2.expect("跨进程续问应成功");
    assert!(
        turn2.answer.to_uppercase().contains("VR-E2E-SKILL-NEW-9F2C"),
        "answer={}",
        turn2.answer
    );
    assert!(
        !turn2.trace.iter().any(|line| line.contains("恢复会话")),
        "未中断的续问不应显示恢复提示: {:?}",
        turn2.trace
    );
    assert_eq!(sessions.load(&sid).unwrap().turns.len(), 2);

    // 3) 流式过程中取消：不落可见轮次，保留中断标记，恢复时显式区分。
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_worker = Arc::clone(&events);
    let cancel_result = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            chat(
                &config,
                &server,
                &library,
                &sessions,
                &sid,
                "请从 1 数到 10000，每行一个数字，只输出数字，不要调用任何工具。",
                cancel_worker,
                move |event| {
                    events_worker.lock().unwrap().push(event);
                },
            )
        });
        let start = Instant::now();
        let mut requested = false;
        while start.elapsed() < Duration::from_secs(90) {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, Event::Delta(text) if !text.trim().is_empty()))
            {
                cancel.store(true, Ordering::SeqCst);
                requested = true;
                break;
            }
            if handle.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        if !requested && !handle.is_finished() {
            cancel.store(true, Ordering::SeqCst);
        }
        handle.join().unwrap()
    });
    let cancel_err = cancel_result.expect_err("取消后本轮必须失败");
    assert!(cancel_err.contains("取消"), "err={cancel_err}");
    assert_eq!(sessions.load(&sid).unwrap().turns.len(), 2);
    let marker = read_marker(&home).expect("取消后应留下中断标记");
    assert_eq!(marker.cause, "cancelled");

    let (result_rec, _) = run_chat_collecting(
        &config,
        &server,
        &library,
        &sessions,
        &sid,
        "只回复：恢复完成",
        Arc::new(AtomicBool::new(false)),
    );
    let turn_rec = result_rec.expect("取消后恢复轮次应成功");
    let trace_rec = turn_rec.trace.join(" | ");
    assert!(trace_rec.contains("恢复会话"), "trace={trace_rec}");
    assert!(trace_rec.contains("用户取消"), "trace={trace_rec}");
    assert!(!turn_rec.answer.trim().is_empty());
    assert_eq!(sessions.load(&sid).unwrap().turns.len(), 3);
    assert!(read_marker(&home).is_none());

    // 4) 超时：同样不落可见轮次并按超时原因恢复。
    TEST_TURN_TIMEOUT.with(|cell| cell.set(Some(Duration::from_millis(1200))));
    let (timeout_result, _) = run_chat_collecting(
        &config,
        &server,
        &library,
        &sessions,
        &sid,
        "请从 1 数到 100000，每行一个数字，只输出数字，不要调用任何工具。",
        Arc::new(AtomicBool::new(false)),
    );
    TEST_TURN_TIMEOUT.with(|cell| cell.set(None));
    let timeout_err = timeout_result.expect_err("超时后本轮必须失败");
    assert!(timeout_err.contains("超时"), "err={timeout_err}");
    assert_eq!(sessions.load(&sid).unwrap().turns.len(), 3);
    let marker = read_marker(&home).expect("超时后应留下中断标记");
    assert_eq!(marker.cause, "timeout");

    let (result_rec2, _) = run_chat_collecting(
        &config,
        &server,
        &library,
        &sessions,
        &sid,
        "只回复：超时恢复完成",
        Arc::new(AtomicBool::new(false)),
    );
    let turn_rec2 = result_rec2.expect("超时后恢复轮次应成功");
    let trace_rec2 = turn_rec2.trace.join(" | ");
    assert!(trace_rec2.contains("恢复会话"), "trace={trace_rec2}");
    assert!(trace_rec2.contains("响应超时"), "trace={trace_rec2}");
    assert!(read_marker(&home).is_none());
    assert_eq!(sessions.load(&sid).unwrap().turns.len(), 4);
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_default_assets_expose_41_tools() {
    let executable = require_real_dsh_runtime();

    let tmp = TempDir::new("e2e-defaults");
    let library = Library::new(tmp.path().join("agent"));
    library.seed().unwrap();
    let config = e2e_config(executable);
    let resolved = resolve_assets(&config, &library, &safe_tools(), "default").unwrap();
    assert_eq!(resolved.tools.len(), 41);
    assert_eq!(resolved.tools, agent_mcp::tool_names());
    assert_eq!(resolved.skills.len(), 2);
    let (_, public_names) = resolved.expected_public_tools();
    assert_eq!(public_names.len(), 49, "41 MCP tools + skill + 7 delegations");

    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let session = sessions.create("default").unwrap();

    let (result, _events) = run_chat_collecting(
        &config,
        &server,
        &library,
        &sessions,
        &session.id,
        "请调用 strategies 工具（无参数），然后只用一句中文说明调用是否成功。不要调用其他工具。",
        Arc::new(AtomicBool::new(false)),
    );
    let turn = result.expect("默认资产 41 工具真实轮次应成功");
    let trace = turn.trace.join(" | ");
    assert!(trace.contains("调用工具：strategies"), "trace={trace}");
    assert!(trace.contains("工具返回：strategies"), "trace={trace}");
    assert!(!turn.answer.trim().is_empty());
    assert_eq!(sessions.load(&session.id).unwrap().turns.len(), 1);
}

fn start_test_server(data: &Path) -> Server {
    fs::create_dir_all(data).unwrap();
    let store = Arc::new(Store::new(data));
    let svc = Arc::new(MarketService::new(None, data));
    Server::start(svc, store).unwrap()
}

fn test_role(
    id: &str,
    name: &str,
    body: &str,
    tools: &[&str],
    skills: &[&str],
    subagents: &[&str],
    model: Option<&str>,
) -> Asset {
    Asset {
        kind: Kind::Subagent,
        id: id.into(),
        name: name.into(),
        body: body.into(),
        skills: skills.iter().map(|s| (*s).to_string()).collect(),
        subagents: subagents.iter().map(|s| (*s).to_string()).collect(),
        tools: tools.iter().map(|s| (*s).to_string()).collect(),
        model: model.map(str::to_string),
    }
}

fn test_team_asset(
    id: &str,
    body: &str,
    tools: &[&str],
    skills: &[&str],
    subagents: &[&str],
    model: Option<&str>,
) -> Asset {
    Asset {
        kind: Kind::Team,
        id: id.into(),
        name: format!("测试团队 {id}"),
        body: body.into(),
        skills: skills.iter().map(|s| (*s).to_string()).collect(),
        subagents: subagents.iter().map(|s| (*s).to_string()).collect(),
        tools: tools.iter().map(|s| (*s).to_string()).collect(),
        model: model.map(str::to_string),
    }
}

fn flat_overlay_rows(rows: &[Value]) -> Vec<&Value> {
    rows.iter()
        .flat_map(|row| {
            row.get("insert")
                .and_then(Value::as_array)
                .map(|items| items.iter().collect::<Vec<_>>())
                .unwrap_or_else(|| vec![row])
        })
        .collect()
}

fn preset_plugins<'a>(flat: &[&'a Value], preset_id: &str) -> &'a Vec<Value> {
    let wanted = format!("preset-{preset_id}");
    flat.iter()
        .copied()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(wanted.as_str()))
        .unwrap_or_else(|| panic!("missing preset {preset_id}"))
        .pointer("/config/plugins")
        .and_then(Value::as_array)
        .unwrap()
}

fn plugin_names(plugins: &[Value]) -> Vec<String> {
    plugins
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn assert_preset_has_no_shell_or_fs(plugins: &[Value]) {
    let names = plugin_names(plugins);
    for forbidden in [
        "dsh-tool-bash",
        "dsh-tool-pwsh",
        "dsh-tool-fs",
        "dsh-tool-fs-search",
        "dsh-tool-web",
    ] {
        assert!(
            !names.iter().any(|name| name.contains(forbidden)),
            "{forbidden} leaked into preset"
        );
    }
}

#[test]
fn team_and_role_resolution_enforces_snapshot_order_isolation_and_references() {
    let tmp = TempDir::new("team-resolve");
    let library = Library::new(tmp.path());
    library.seed().unwrap();
    let cfg = test_config();
    let safe = safe_tools();

    let default_team = resolve_team(&cfg, &library, &safe, "default", "sh600519").unwrap();
    assert_eq!(default_team.symbol, crate::util::normalize_symbol("600519"));
    let team_asset = library.get(Kind::Team, "default").unwrap();
    let role_ids: Vec<String> = default_team.roles.iter().map(|r| r.id.clone()).collect();
    assert_eq!(role_ids, team_asset.subagents);
    assert_eq!(default_team.role_specs.len(), 7);
    assert_eq!(default_team.lead.tools.len(), 41);

    // 顺序与去重来自运行前快照；重复引用不生成重复角色。
    library
        .save(&test_role("order-a", "顺序 A", "A", &["strategies"], &[], &[], None))
        .unwrap();
    library
        .save(&test_role("order-b", "顺序 B", "B", &["strategies"], &[], &[], None))
        .unwrap();
    library
        .save(&test_team_asset(
            "dup-team",
            "团队",
            &["strategies"],
            &[],
            &["order-b", "order-a", "order-b"],
            None,
        ))
        .unwrap();
    let dup = resolve_team(&cfg, &library, &safe, "dup-team", "600519").unwrap();
    let ids: Vec<&str> = dup.roles.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["order-b", "order-a"]);
    assert_eq!(dup.role_specs.len(), 2);

    // 空团队、缺失角色、未知工具、越权、缺技能、非法模型均明确报错。
    library
        .save(&test_team_asset("empty-team", "空", &[], &[], &[], None))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "empty-team", "600519").unwrap_err();
    assert!(err.contains("未选择任何角色"), "{err}");

    library
        .save(&test_team_asset(
            "missing-role",
            "缺失",
            &["strategies"],
            &[],
            &["not-a-role"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "missing-role", "600519").unwrap_err();
    assert!(err.contains("缺失"), "{err}");

    library
        .save(&test_role(
            "bad-tool",
            "坏工具",
            "x",
            &["strategies", "shell"],
            &[],
            &[],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "bad-tool-team",
            "坏工具",
            &["strategies"],
            &[],
            &["bad-tool"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "bad-tool-team", "600519").unwrap_err();
    assert!(err.contains("未授权或未知工具"), "{err}");

    library
        .save(&test_role(
            "over-role",
            "越权",
            "x",
            &["strategies", "factor_lab"],
            &[],
            &[],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "over-team",
            "越权",
            &["strategies"],
            &[],
            &["over-role"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "over-team", "600519").unwrap_err();
    assert!(err.contains("权限超出"), "{err}");

    library
        .save(&test_role(
            "skill-role",
            "缺技能",
            "x",
            &["strategies"],
            &["no-such-skill"],
            &[],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "skill-team",
            "缺技能",
            &["strategies"],
            &[],
            &["skill-role"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "skill-team", "600519").unwrap_err();
    assert!(err.contains("加载技能失败"), "{err}");

    library
        .save(&test_role(
            "bad-model-role",
            "坏模型",
            "x",
            &["strategies"],
            &[],
            &[],
            Some("deepseek-account/not-exist"),
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "bad-model-team",
            "坏模型",
            &["strategies"],
            &[],
            &["bad-model-role"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "bad-model-team", "600519").unwrap_err();
    assert!(err.contains("模型"), "{err}");

    // 角色引用的子代理缺失、越权或成环同样必须在运行前拒绝。
    library
        .save(&test_role(
            "parent-missing-child",
            "父",
            "x",
            &["strategies"],
            &[],
            &["missing-child"],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "child-missing-team",
            "父",
            &["strategies"],
            &[],
            &["parent-missing-child"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "child-missing-team", "600519").unwrap_err();
    assert!(err.contains("不可用") || err.contains("子代理"), "{err}");

    library
        .save(&test_role(
            "child-overreach",
            "子越权",
            "x",
            &["factors"],
            &[],
            &[],
            None,
        ))
        .unwrap();
    library
        .save(&test_role(
            "parent-overreach-child",
            "父",
            "x",
            &["strategies"],
            &[],
            &["child-overreach"],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "child-overreach-team",
            "父",
            &["strategies", "factors"],
            &[],
            &["parent-overreach-child"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "child-overreach-team", "600519").unwrap_err();
    assert!(err.contains("权限超出"), "{err}");

    library
        .save(&test_role(
            "cycle-a",
            "环 A",
            "x",
            &["strategies"],
            &[],
            &["cycle-b"],
            None,
        ))
        .unwrap();
    library
        .save(&test_role(
            "cycle-b",
            "环 B",
            "x",
            &["strategies"],
            &[],
            &["cycle-a"],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "cycle-team",
            "环",
            &["strategies"],
            &[],
            &["cycle-a"],
            None,
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "cycle-team", "600519").unwrap_err();
    assert!(err.contains("循环"), "{err}");

    // 合法嵌套角色：模型沿父级继承，子预设与委派工具只按解析结果生成。
    library
        .save(&test_role(
            "nested-parent",
            "嵌套父",
            "父正文",
            &["strategies", "factors"],
            &["evidence-check"],
            &["nested-child"],
            Some("deepseek-account/deepseek-v4-pro"),
        ))
        .unwrap();
    library
        .save(&test_role(
            "nested-child",
            "嵌童子",
            "子正文",
            &["factors"],
            &[],
            &[],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "nested-team",
            "嵌套团队",
            &["strategies", "factors"],
            &[],
            &["nested-parent"],
            None,
        ))
        .unwrap();
    let nested = resolve_team(&cfg, &library, &safe, "nested-team", "600519").unwrap();
    assert_eq!(nested.roles.len(), 1);
    assert_eq!(nested.role_specs.len(), 2);
    let parent = nested.roles[0].spec.clone();
    assert_eq!(parent.model.model, "deepseek-v4-pro");
    assert_eq!(parent.skills.len(), 1);
    assert_eq!(parent.delegations.len(), 1);
    assert_eq!(parent.delegations[0].tool_name, "subagent_nested-child");
    assert_eq!(
        parent.delegations[0].preset_id,
        role_preset_id("nested-child")
    );
    assert_eq!(parent.delegations[0].model.model, "deepseek-v4-pro");
    let child = nested
        .role_specs
        .iter()
        .find(|s| s.asset.id == "nested-child")
        .unwrap();
    assert_eq!(child.model.model, "deepseek-v4-pro");
    let (_, parent_public) = parent.expected_public_tools();
    assert!(parent_public.contains(&"skill".to_string()));
    assert!(parent_public.contains(&"subagent_nested-child".to_string()));

    library
        .save(&test_team_asset(
            "bad-team-model",
            "坏模型团队",
            &["strategies"],
            &[],
            &["order-a"],
            Some("deepseek-account/not-exist"),
        ))
        .unwrap();
    let err = resolve_team(&cfg, &library, &safe, "bad-team-model", "600519").unwrap_err();
    assert!(err.contains("模型"), "{err}");

    let err = resolve_team(&cfg, &library, &safe, "default", "   ").unwrap_err();
    assert!(err.contains("无效股票代码"), "{err}");
}

#[test]
fn chat_overlay_isolates_role_presets_delegation_tools_and_tokens() {
    let tmp = TempDir::new("chat-overlay");
    let library = Library::new(tmp.path());
    library.seed().unwrap();
    let cfg = test_config();
    let resolved = resolve_assets(&cfg, &library, &safe_tools(), "default").unwrap();
    let root = resolved.root_spec();
    let server = start_test_server(&tmp.path().join("data"));
    let root_grant = server.grant(&root.tools).unwrap();
    let role_grants: Vec<agent_mcp::Grant> = resolved
        .roles
        .iter()
        .map(|r| server.grant(&r.tools).unwrap())
        .collect();
    let tokens: Vec<String> = std::iter::once(root_grant.token().to_string())
        .chain(role_grants.iter().map(|g| g.token().to_string()))
        .collect();

    let workspace = TempWorkspace::create().unwrap();
    let prepared = prepare_workspace(
        &workspace,
        &library,
        &root,
        &resolved.roles,
        root_grant.url(),
        "chat-overlay-sid",
        &tmp.path(),
        None,
    )
    .unwrap();
    let overlay_text = fs::read_to_string(&prepared.overlay).unwrap();
    for token in &tokens {
        assert!(
            !overlay_text.contains(token),
            "plaintext grant token leaked into overlay"
        );
    }
    let rows: Value = serde_json::from_str(&overlay_text).unwrap();
    let rows = rows.as_array().unwrap();
    assert!(
        !rows
            .iter()
            .any(|row| row.get("id").and_then(Value::as_str) == Some("mcp-manager")),
        "global mcp-manager must not be configured"
    );
    let flat = flat_overlay_rows(rows);

    let plugins = preset_plugins(&flat, PRESET_ID);
    assert_preset_has_no_shell_or_fs(plugins);
    let names = plugin_names(plugins);
    assert!(names.iter().any(|n| n == "@deepseek-ai/dsh-persona"));
    assert!(names.iter().any(|n| n == "@deepseek-ai/dsh-skill-filesystem"));
    assert!(names.iter().any(|n| n == "@deepseek-ai/dsh-tool-skill"));
    assert!(names
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-tool-registry-native"));
    assert!(names.iter().any(|n| n == "@deepseek-ai/dsh-mcp-client"));
    let mcp = plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-mcp-client"))
        .unwrap();
    assert!(mcp
        .get("inject")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("credentials")));
    assert_eq!(
        mcp.pointer("/config/headers/Authorization")
            .and_then(Value::as_str),
        Some("Bearer ${credential:VERNIER_MCP_TOKEN}")
    );
    assert_eq!(
        mcp.pointer("/config/url").and_then(Value::as_str),
        Some(root_grant.url())
    );
    let persona = plugins
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some("persona"))
        .unwrap();
    let prefix = persona
        .pointer("/config/prefix")
        .and_then(Value::as_str)
        .unwrap();
    assert!(prefix.contains("subagent_market"), "{prefix}");

    let delegates: Vec<&Value> = plugins
        .iter()
        .filter(|p| {
            p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-tool-subagent")
        })
        .collect();
    assert_eq!(
        delegates.len(),
        7,
        "default assistant exposes all seven delegated roles"
    );
    for (idx, role) in resolved.roles.iter().enumerate() {
        let role_id = &role.asset.id;
        let tool = delegate_tool_name(role_id);
        let delegate = delegates
            .iter()
            .find(|p| {
                p.pointer("/config/toolName").and_then(Value::as_str) == Some(tool.as_str())
            })
            .unwrap_or_else(|| panic!("missing delegation tool {tool}"));
        let cfg = delegate.get("config").unwrap();
        assert_eq!(cfg.get("provider").and_then(Value::as_str), Some("spawn"));
        assert_eq!(
            cfg.get("agentPreset").and_then(Value::as_str),
            Some(role.preset_id.as_str())
        );
        assert_eq!(
            cfg.pointer("/agentOptions/provider").and_then(Value::as_str),
            Some(role.model.provider.as_str())
        );
        assert_eq!(
            cfg.pointer("/agentOptions/model").and_then(Value::as_str),
            Some(role.model.model.as_str())
        );
        assert_eq!(
            cfg.get("modelSelection").and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(
            cfg.get("modelDiscovery").and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(
            cfg.get("maxDepth").and_then(Value::as_u64),
            Some(MAX_SUBAGENT_DEPTH as u64)
        );

        let role_plugins = preset_plugins(&flat, &role.preset_id);
        assert_preset_has_no_shell_or_fs(role_plugins);
        let role_names = plugin_names(role_plugins);
        assert!(role_names.iter().any(|n| n == "@deepseek-ai/dsh-persona"));
        assert!(role_names
            .iter()
            .any(|n| n == "@deepseek-ai/dsh-tool-registry-native"));
        assert!(!role_names
            .iter()
            .any(|n| n == "@deepseek-ai/dsh-tool-subagent"));
        let role_mcp = role_plugins
            .iter()
            .find(|p| {
                p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-mcp-client")
            })
            .unwrap();
        let expected_env = role_token_env(idx);
        let expected_auth = format!("Bearer ${{credential:{expected_env}}}");
        assert_eq!(
            role_mcp
                .pointer("/config/headers/Authorization")
                .and_then(Value::as_str),
            Some(expected_auth.as_str())
        );
        assert_eq!(
            role_mcp.pointer("/config/url").and_then(Value::as_str),
            Some(root_grant.url())
        );
        assert!(role_mcp
            .get("inject")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("credentials")));
    }

    let bridge = flat
        .iter()
        .copied()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(BRIDGE_ROW_ID))
        .unwrap();
    assert_eq!(
        bridge.pointer("/config/mode").and_then(Value::as_str),
        Some("chat")
    );
    assert_eq!(
        bridge.pointer("/config/sessionId").and_then(Value::as_str),
        Some("chat-overlay-sid")
    );

    assert_eq!(
        prepared.skill_stages.len(),
        1,
        "default roles have no skills; only root stage exists"
    );
    let skills_root = workspace.root().join("skills");
    let mut entries: Vec<String> = fs::read_dir(&skills_root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["evidence-check", "output-check"]);
    assert!(!workspace.root().join("skills-role-0").exists());
    assert_eq!(
        fs::read_to_string(skills_root.join("evidence-check").join("SKILL.md")).unwrap(),
        resolved.skill_raw["evidence-check"]
    );
}

#[test]
fn team_overlay_isolates_role_presets_skills_models_and_tokens() {
    let tmp = TempDir::new("team-overlay");
    let library = Library::new(tmp.path());
    library.seed().unwrap();
    library
        .save(&test_role(
            "role-a",
            "行情分析员",
            "只分析行情并严格输出 JSON。",
            &["strategies"],
            &["evidence-check"],
            &[],
            Some("deepseek-account/deepseek-v4-pro"),
        ))
        .unwrap();
    library
        .save(&test_role(
            "role-b",
            "因子分析员",
            "只分析因子并严格输出 JSON。",
            &["factors"],
            &[],
            &[],
            None,
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "overlay-team",
            "团队主控正文",
            &["strategies", "factors"],
            &["output-check"],
            &["role-a", "role-b"],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    let cfg = test_config();
    let resolved = resolve_team(&cfg, &library, &safe_tools(), "overlay-team", "600519").unwrap();
    assert_eq!(resolved.roles.len(), 2);
    assert_eq!(resolved.role_specs.len(), 2);
    assert_eq!(resolved.roles[0].spec.model.model, "deepseek-v4-pro");
    assert_eq!(resolved.roles[1].spec.model.model, "deepseek-flash");
    for (idx, spec) in resolved.role_specs.iter().enumerate() {
        assert_eq!(
            resolved
                .roles
                .iter()
                .position(|r| r.id.as_str() == spec.asset.id.as_str()),
            Some(idx),
            "role_specs index must align with bridge role grants"
        );
    }

    let server = start_test_server(&tmp.path().join("data"));
    let lead_grant = server.grant(&resolved.lead.tools).unwrap();
    let role_grants: Vec<agent_mcp::Grant> = resolved
        .role_specs
        .iter()
        .map(|s| server.grant(&s.tools).unwrap())
        .collect();
    let tokens: Vec<String> = std::iter::once(lead_grant.token().to_string())
        .chain(role_grants.iter().map(|g| g.token().to_string()))
        .collect();
    let workspace = TempWorkspace::create().unwrap();
    let prepared = prepare_workspace(
        &workspace,
        &library,
        &resolved.lead,
        &resolved.role_specs,
        lead_grant.url(),
        "team-overlay-sid",
        &tmp.path(),
        Some(team_bridge_roles(&resolved)),
    )
    .unwrap();
    let overlay_text = fs::read_to_string(&prepared.overlay).unwrap();
    for token in &tokens {
        assert!(
            !overlay_text.contains(token),
            "plaintext token leaked into team overlay"
        );
    }
    let rows: Value = serde_json::from_str(&overlay_text).unwrap();
    let rows = rows.as_array().unwrap();
    let flat = flat_overlay_rows(rows);

    let lead_plugins = preset_plugins(&flat, PRESET_ID);
    assert_preset_has_no_shell_or_fs(lead_plugins);
    assert!(!plugin_names(lead_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-tool-subagent"));
    let lead_mcp = lead_plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-mcp-client"))
        .unwrap();
    assert_eq!(
        lead_mcp
            .pointer("/config/headers/Authorization")
            .and_then(Value::as_str),
        Some("Bearer ${credential:VERNIER_MCP_TOKEN}")
    );
    let lead_skill_dir = lead_plugins
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some("skill-filesystem"))
        .unwrap()
        .pointer("/config/customSkillDirs/0")
        .and_then(Value::as_str)
        .unwrap();
    assert_eq!(
        lead_skill_dir,
        dsh::path_str(&workspace.root().join("skills"))
    );

    let role_a_plugins = preset_plugins(&flat, &resolved.roles[0].spec.preset_id);
    assert_preset_has_no_shell_or_fs(role_a_plugins);
    assert!(plugin_names(role_a_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-skill-filesystem"));
    assert!(plugin_names(role_a_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-tool-skill"));
    assert!(!plugin_names(role_a_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-tool-subagent"));
    let role_a_mcp = role_a_plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-mcp-client"))
        .unwrap();
    assert_eq!(
        role_a_mcp
            .pointer("/config/headers/Authorization")
            .and_then(Value::as_str),
        Some("Bearer ${credential:VERNIER_MCP_TOKEN_ROLE_0}")
    );
    assert_eq!(
        role_a_mcp.pointer("/config/url").and_then(Value::as_str),
        Some(lead_grant.url())
    );
    let role_a_prefix = role_a_plugins
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some("persona"))
        .unwrap()
        .pointer("/config/prefix")
        .and_then(Value::as_str)
        .unwrap();
    assert!(role_a_prefix.contains("只分析行情并严格输出 JSON。"));

    let role_b_plugins = preset_plugins(&flat, &resolved.roles[1].spec.preset_id);
    assert_preset_has_no_shell_or_fs(role_b_plugins);
    assert!(!plugin_names(role_b_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-skill-filesystem"));
    assert!(!plugin_names(role_b_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-tool-skill"));
    assert!(!plugin_names(role_b_plugins)
        .iter()
        .any(|n| n == "@deepseek-ai/dsh-tool-subagent"));
    let role_b_mcp = role_b_plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-mcp-client"))
        .unwrap();
    assert_eq!(
        role_b_mcp
            .pointer("/config/headers/Authorization")
            .and_then(Value::as_str),
        Some("Bearer ${credential:VERNIER_MCP_TOKEN_ROLE_1}")
    );

    let bridge = flat
        .iter()
        .copied()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(BRIDGE_ROW_ID))
        .unwrap();
    assert_eq!(
        bridge.pointer("/config/mode").and_then(Value::as_str),
        Some("team")
    );
    let roles = bridge
        .pointer("/config/roles")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(roles.len(), 2);
    for (idx, bridge_role) in roles.iter().enumerate() {
        let spec = &resolved.roles[idx].spec;
        let (_, expected_tools) = spec.expected_public_tools();
        assert_eq!(
            bridge_role.get("id").and_then(Value::as_str),
            Some(resolved.roles[idx].id.as_str())
        );
        assert_eq!(
            bridge_role.get("name").and_then(Value::as_str),
            Some(resolved.roles[idx].name.as_str())
        );
        assert_eq!(
            bridge_role.get("presetId").and_then(Value::as_str),
            Some(spec.preset_id.as_str())
        );
        let tools: Vec<String> = bridge_role
            .get("expectedTools")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(tools, expected_tools);
        assert_eq!(
            bridge_role
                .pointer("/expectedModel/provider")
                .and_then(Value::as_str),
            Some(spec.model.provider.as_str())
        );
        assert_eq!(
            bridge_role
                .pointer("/expectedModel/model")
                .and_then(Value::as_str),
            Some(spec.model.model.as_str())
        );
        let prompt = bridge_role.get("prompt").and_then(Value::as_str).unwrap();
        assert!(prompt.contains("600519"), "{prompt}");
        assert!(prompt.contains(&resolved.roles[idx].name), "{prompt}");
        assert!(prompt.contains("\"missing_data\""), "{prompt}");
    }

    assert_eq!(prepared.skill_stages.len(), 2);
    let lead_skill = workspace
        .root()
        .join("skills")
        .join("output-check")
        .join("SKILL.md");
    let role_a_skill = workspace
        .root()
        .join("skills-role-0")
        .join("evidence-check")
        .join("SKILL.md");
    assert_eq!(
        fs::read_to_string(&lead_skill).unwrap(),
        resolved.lead.skill_raw["output-check"]
    );
    assert_eq!(
        fs::read_to_string(&role_a_skill).unwrap(),
        resolved.roles[0].spec.skill_raw["evidence-check"]
    );
    assert!(!workspace.root().join("skills-role-1").exists());
}

fn runtime_temp_workspace_names() -> HashSet<String> {
    let prefix = format!("vernier-dsh-{}-", std::process::id());
    let mut out = HashSet::new();
    if let Ok(entries) = fs::read_dir(std::env::temp_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) {
                out.insert(name);
            }
        }
    }
    out
}

fn fake_dsh_team_script(
    root_tools: &[String],
    role_events: &[Value],
    marker_dir: &std::path::Path,
) -> String {
    let source = r#"
const readline = require('node:readline');
const fs = require('node:fs');
const path = require('node:path');
const cfg = { rootTools: __ROOT_TOOLS__, roleEvents: __ROLE_EVENTS__, markerDir: __MARKER_DIR__ };
const argv = process.argv.slice(2);
let patch = '';
for (let i = 0; i < argv.length; i++) { if (argv[i] === '--patch' && argv[i + 1]) patch = argv[i + 1]; }
let controlDir = '';
let rootSid = '';
let expectedModel = null;
let teamStarted = false;
try {
  const rows = JSON.parse(fs.readFileSync(patch, 'utf8'));
  for (const row of rows) {
    if (row && Array.isArray(row.insert)) {
      for (const item of row.insert) {
        if (item && item.id === 'vernier-agent-runtime-bridge' && item.config) {
          controlDir = item.config.controlDir || '';
          rootSid = item.config.sessionId || '';
          expectedModel = item.config.expectedModel || null;
        }
      }
    }
  }
} catch {}
function send(obj) { process.stdout.write(JSON.stringify(obj) + '\n'); }
function mark(name) { try { fs.writeFileSync(path.join(cfg.markerDir, name), '1'); } catch {} }
function emitRoleEvents() { for (const ev of cfg.roleEvents) send({ jsonrpc: '2.0', method: 'vernier/team-role', params: ev }); }
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  let msg;
  try { msg = JSON.parse(line); } catch { return; }
  if (!msg || msg.id === undefined || typeof msg.method !== 'string') return;
  const id = msg.id;
  const params = msg.params || {};
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id, result: {} });
  } else if (msg.method === 'session/working-directory/get') {
    if (params.sessionId) rootSid = String(params.sessionId);
    send({ jsonrpc: '2.0', id, result: {} });
    send({ jsonrpc: '2.0', method: 'vernier/agent', params: { sessionId: rootSid, tools: cfg.rootTools, model: expectedModel } });
  } else if (msg.method === 'session/prompt') {
    mark('lead-prompt');
    send({ jsonrpc: '2.0', id, result: { messageId: 'm' } });
    const sid = String(params.sessionId || rootSid);
    send({ jsonrpc: '2.0', method: 'session.event', params: { sessionId: sid, event: { type: 'turn/start', seq: 1, data: { turn: 1 } } } });
    send({ jsonrpc: '2.0', method: 'session.event', params: { sessionId: sid, event: { type: 'assistant/message', seq: 2, data: { message: { content: [{ type: 'text', text: '{}' }] } } } } });
    send({ jsonrpc: '2.0', method: 'session.event', params: { sessionId: sid, event: { type: 'turn/end', seq: 3, data: { reason: { kind: 'completed' } } } } });
  } else if (msg.method === 'shutdown') {
    send({ jsonrpc: '2.0', id, result: {} });
    setTimeout(() => process.exit(0), 10);
  } else {
    send({ jsonrpc: '2.0', id, error: { code: -32601, message: 'unsupported' } });
  }
});
const timer = setInterval(() => {
  if (!controlDir) return;
  let files = [];
  try { files = fs.readdirSync(controlDir); } catch { return; }
  for (const f of files) {
    if (!f.endsWith('.cmd')) continue;
    const p = path.join(controlDir, f);
    let raw;
    try { raw = fs.readFileSync(p, 'utf8'); } catch { continue; }
    try { fs.unlinkSync(p); } catch {}
    let cmd;
    try { cmd = JSON.parse(raw); } catch { continue; }
    if (cmd.op === 'team.start') {
      if (!teamStarted) {
        teamStarted = true;
        mark('team-start');
        emitRoleEvents();
      }
    } else if (cmd.op === 'team.prompt') {
      mark('prompt-' + String(cmd.roleId));
    } else if (cmd.op === 'team.abort') {
      mark('abort-' + String(cmd.roleId));
    }
  }
}, 15);
if (timer.unref) timer.unref();
"#;
    source
        .replace("__ROOT_TOOLS__", &serde_json::to_string(root_tools).unwrap())
        .replace("__ROLE_EVENTS__", &serde_json::to_string(role_events).unwrap())
        .replace(
            "__MARKER_DIR__",
            &serde_json::to_string(&dsh::path_str(marker_dir)).unwrap(),
        )
}

#[test]
fn fake_dsh_team_blocks_unauthorized_role_tools_and_wrong_model_before_prompt() {
    let tmp = TempDir::new("fake-team-gate");
    let library = Library::new(tmp.path());
    library
        .save(&test_role("role-a", "越权角色", "x", &["strategies"], &[], &[], None))
        .unwrap();
    library
        .save(&test_role("role-b", "错模型角色", "x", &["factors"], &[], &[], None))
        .unwrap();
    library
        .save(&test_team_asset(
            "fake-team",
            "主控",
            &["strategies", "factors"],
            &[],
            &["role-a", "role-b"],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    let cfg = test_config();
    let resolved = resolve_team(&cfg, &library, &safe_tools(), "fake-team", "600519").unwrap();
    let root_tools = resolved.lead.expected_public_tools().1;
    let role_a_model = resolved_model_json(&resolved.roles[0].spec.model);
    let role_events = vec![
        json!({
            "roleId": "role-a",
            "sessionId": "role-session-a",
            "tools": [public_tool_name("strategies"), "shell"],
            "model": role_a_model
        }),
        json!({
            "roleId": "role-b",
            "sessionId": "role-session-b",
            "tools": [public_tool_name("factors")],
            "model": {"provider": "deepseek-account", "model": "deepseek-v4-pro"}
        }),
    ];
    let marker_dir = tmp.path().join("markers");
    fs::create_dir_all(&marker_dir).unwrap();
    let script = tmp.path().join("fake-team-dsh.js");
    fs::write(
        &script,
        fake_dsh_team_script(&root_tools, &role_events, &marker_dir),
    )
    .unwrap();
    if dsh::resolve_launcher(&script.to_string_lossy()).is_err() {
        eprintln!("跳过：当前环境没有可用 node 来运行假 DSH 进程");
        return;
    }

    let server = start_test_server(&tmp.path().join("data"));
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let mut config = cfg;
    config.executable = script.to_string_lossy().to_string();
    TEST_TURN_TIMEOUT.with(|cell| cell.set(Some(Duration::from_secs(5))));
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_emit = Arc::clone(&events);
    let result = team(
        &config,
        &server,
        &library,
        &sessions,
        "fake-team",
        "600519",
        Arc::new(AtomicBool::new(false)),
        move |event| events_emit.lock().unwrap().push(event),
    );
    TEST_TURN_TIMEOUT.with(|cell| cell.set(None));

    let output = result.expect("全部角色越权时仍应返回 Output 供 prepare 拒绝");
    assert_eq!(output.reports.len(), 2);
    assert_eq!(output.reports[0].0, "role-a");
    let err_a = output.reports[0].1.as_ref().unwrap_err();
    assert!(
        err_a.contains("未授权工具") && err_a.contains("shell"),
        "{err_a}"
    );
    assert_eq!(output.reports[1].0, "role-b");
    let err_b = output.reports[1].1.as_ref().unwrap_err();
    assert!(err_b.contains("模型不匹配"), "{err_b}");
    assert!(output.verdict.is_empty());
    let trace = output.trace.join(" | ");
    assert!(trace.contains("子代理开始:role-a"), "{trace}");
    assert!(trace.contains("子代理失败:role-a"), "{trace}");
    assert!(trace.contains("子代理开始:role-b"), "{trace}");
    assert!(trace.contains("子代理失败:role-b"), "{trace}");
    let emitted_trace: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            Event::Trace(line) => Some(line.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(emitted_trace, output.trace);
    assert!(marker_dir.join("team-start").exists());
    assert!(
        !marker_dir.join("lead-prompt").exists(),
        "all failed roles must not reach lead prompt"
    );
    assert!(
        !marker_dir.join("prompt-role-a").exists(),
        "unauthorized role must never be prompted"
    );
    assert!(
        !marker_dir.join("prompt-role-b").exists(),
        "wrong-model role must never be prompted"
    );
}

#[test]
fn fake_dsh_team_cancel_emits_terminal_trace_for_every_role() {
    let tmp = TempDir::new("fake-team-cancel");
    let library = Library::new(tmp.path());
    library
        .save(&test_role("role-a", "角色 A", "x", &["strategies"], &[], &[], None))
        .unwrap();
    library
        .save(&test_role("role-b", "角色 B", "x", &["strategies"], &[], &[], None))
        .unwrap();
    library
        .save(&test_team_asset(
            "cancel-team",
            "主控",
            &["strategies"],
            &[],
            &["role-a", "role-b"],
            None,
        ))
        .unwrap();
    let cfg = test_config();
    let resolved = resolve_team(&cfg, &library, &safe_tools(), "cancel-team", "600519").unwrap();
    let root_tools = resolved.lead.expected_public_tools().1;
    let marker_dir = tmp.path().join("markers");
    fs::create_dir_all(&marker_dir).unwrap();
    let script = tmp.path().join("fake-cancel-dsh.js");
    fs::write(&script, fake_dsh_team_script(&root_tools, &[], &marker_dir)).unwrap();
    if dsh::resolve_launcher(&script.to_string_lossy()).is_err() {
        eprintln!("跳过：当前环境没有可用 node 来运行假 DSH 进程");
        return;
    }
    let server = start_test_server(&tmp.path().join("data"));
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let mut config = cfg;
    config.executable = script.to_string_lossy().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let events = Arc::new(Mutex::new(Vec::new()));
    TEST_TURN_TIMEOUT.with(|cell| cell.set(Some(Duration::from_secs(5))));
    let cancel_worker = Arc::clone(&cancel);
    let events_worker = Arc::clone(&events);
    let result = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            team(
                &config,
                &server,
                &library,
                &sessions,
                "cancel-team",
                "600519",
                cancel_worker,
                move |event| events_worker.lock().unwrap().push(event),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !marker_dir.join("team-start").exists() {
            if handle.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        cancel.store(true, Ordering::SeqCst);
        handle.join().unwrap()
    });
    TEST_TURN_TIMEOUT.with(|cell| cell.set(None));
    let err = result.expect_err("取消后团队必须失败");
    assert!(err.contains("取消"), "{err}");
    let list = events.lock().unwrap().clone();
    let trace: Vec<String> = list
        .iter()
        .filter_map(|event| match event {
            Event::Trace(line) => Some(line.clone()),
            _ => None,
        })
        .collect();
    let joined = trace.join(" | ");
    for id in ["role-a", "role-b"] {
        assert!(
            joined.contains(&format!("子代理开始:{id}")),
            "{joined}"
        );
        assert!(
            joined.contains(&format!("子代理完成:{id}"))
                || joined.contains(&format!("子代理失败:{id}")),
            "{joined}"
        );
    }
    assert!(!marker_dir.join("lead-prompt").exists());
}

fn e2e_config_with_models(executable: String) -> DshConfig {
    let mut cfg = e2e_config(executable);
    if !cfg
        .models
        .iter()
        .any(|m| m.provider == "deepseek-account" && m.model == "deepseek-v4-pro")
    {
        cfg.models
            .push(DshModel::new("deepseek-account", "deepseek-v4-pro", vec![]));
    }
    cfg.allowed
        .insert(dsh_model_key("deepseek-account", "deepseek-v4-pro"), true);
    cfg
}

fn parse_role_report(raw: &str) -> Value {
    let extracted = crate::llm::extract_json(raw).unwrap_or_else(|| panic!("no json in {raw}"));
    let value: Value = serde_json::from_str(&extracted).unwrap();
    for field in ["stance", "summary"] {
        assert!(
            value.get(field).and_then(Value::as_str).is_some(),
            "missing {field} in {raw}"
        );
    }
    for field in ["points", "evidence"] {
        let items = value
            .get(field)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("missing {field} in {raw}"));
        for item in items {
            assert!(item.is_string(), "non-string {field} item in {raw}");
        }
    }
    assert!(
        value.get("missing_data").and_then(Value::as_u64).is_some(),
        "missing missing_data in {raw}"
    );
    value
}

fn joined_strings(value: &Value, field: &str) -> String {
    value
        .get(field)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn event_trace(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Trace(line) => Some(line.clone()),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_team_parallel_isolation_real_data_verdict_and_prepare() {
    let executable = require_real_dsh_runtime();

    let tmp = TempDir::new("e2e-team");
    let library = Library::new(tmp.path().join("agent"));
    library
        .save(&test_role(
            "iso-market",
            "量价分析员",
            "你是量价分析员。必须且只能调用一次 strategies 工具，读取真实返回的策略目录。\
             summary 用一句中文说明你查阅了策略目录；evidence 必须原样包含真实返回的策略 ID“vq01”与对应名称“小盘均线回归”，\
             并再列出两个真实策略 ID；points 至少一条。禁止编造工具未返回的内容，不要调用其他工具。",
            &["strategies"],
            &[],
            &[],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    library
        .save(&test_role(
            "iso-factor",
            "因子分析员",
            "你是因子分析员。必须且只能调用一次 factors 工具，读取真实返回的因子目录。\
             summary 用一句中文说明你查阅了因子目录；evidence 必须包含工具返回的真实因子总数（count 数值）\
             以及至少三个真实因子 ID（如 roe、ret20、close）；points 至少一条。禁止编造工具未返回的内容，不要调用其他工具。",
            &["factors"],
            &[],
            &[],
            Some("deepseek-account/deepseek-v4-pro"),
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "iso-team",
            "你是投研团队主控。必须综合两个角色的真实报告，裁决中明确区分两者的真实工具证据；\
             不得虚构角色报告、工具数据或价格。",
            &["strategies", "factors"],
            &[],
            &["iso-market", "iso-factor"],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    let snapshot = agent_team::snapshot(&library, "iso-team").unwrap();
    assert_eq!(snapshot.team_id(), "iso-team");
    let expected_roles: Vec<(String, String)> = snapshot
        .roles()
        .map(|(id, title)| (id.to_string(), title.to_string()))
        .collect();
    assert_eq!(
        expected_roles,
        vec![
            ("iso-market".to_string(), "量价分析员".to_string()),
            ("iso-factor".to_string(), "因子分析员".to_string()),
        ]
    );

    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    assert!(sessions.list().unwrap().is_empty());
    let before_temp = runtime_temp_workspace_names();
    let tap_log = tmp.path().join("bridge-tap.jsonl");
    let tapped = write_dsh_tap_wrapper(&tmp.path(), &executable, &tap_log);
    let config = e2e_config_with_models(tapped);

    let events = Arc::new(Mutex::new(Vec::new()));
    let events_emit = Arc::clone(&events);
    let output = team(
        &config,
        &server,
        &library,
        &sessions,
        "iso-team",
        "600519",
        Arc::new(AtomicBool::new(false)),
        move |event| events_emit.lock().unwrap().push(event),
    )
    .expect("真实双角色团队应完成");

    assert_eq!(output.reports.len(), 2);
    assert_eq!(output.reports[0].0, "iso-market");
    assert_eq!(output.reports[1].0, "iso-factor");
    let market_raw = output.reports[0].1.as_ref().expect("market role success");
    let factor_raw = output.reports[1].1.as_ref().expect("factor role success");
    let market_json = parse_role_report(market_raw);
    let factor_json = parse_role_report(factor_raw);
    let market_evidence = joined_strings(&market_json, "evidence");
    assert!(
        market_evidence.contains("vq01"),
        "market report must cite real strategies data: {market_raw}"
    );
    let factor_evidence = joined_strings(&factor_json, "evidence");
    let factor_names = ["roe", "ret20", "close", "pe", "pb", "cap"];
    assert!(
        factor_names.iter().any(|name| factor_evidence.contains(name)),
        "factor report must cite real factor ids: {factor_raw}"
    );
    assert!(
        factor_evidence.chars().any(|c| c.is_ascii_digit()),
        "factor report must cite real count: {factor_raw}"
    );

    let trace = output.trace.join(" | ");
    for id in ["iso-market", "iso-factor"] {
        assert!(trace.contains(&format!("子代理开始:{id}")), "{trace}");
        assert!(trace.contains(&format!("子代理完成:{id}")), "{trace}");
        assert!(!trace.contains(&format!("子代理失败:{id}")), "{trace}");
    }
    for (id, name, tool) in [
        ("iso-market", "量价分析员", "strategies"),
        ("iso-factor", "因子分析员", "factors"),
    ] {
        assert!(
            trace.contains(&format!("[{id}] {name}：调用工具：{tool}")),
            "role tool trace must be attributed with role prefix: {trace}"
        );
        assert!(
            trace.contains(&format!("[{id}] {name}：工具返回：{tool}")),
            "每个角色的真实 MCP 工具必须成功返回，不能仅调用或失败: {trace}"
        );
        assert!(
            !trace.contains(&format!("[{id}] {name}：工具失败：{tool}")),
            "角色工具调用失败: {trace}"
        );
    }
    assert_no_credential_markers(&trace, "真实团队 trace");
    assert_no_credential_markers(&output.verdict, "真实团队 verdict");

    // 真实桥接事件（测试侧只读透传日志）：核对角色隔离、工具成功与实际时间重叠。
    let tap = read_dsh_tap_events(&tap_log);
    assert!(!tap.is_empty(), "未捕获到真实桥接角色事件");
    assert!(
        !tap.iter().any(|event| event.kind == "team-role-failed"),
        "真实桥接报告了角色失败事件"
    );
    let expected_tapped = [
        (
            "iso-market",
            public_tool_name("strategies"),
            "deepseek-flash",
        ),
        ("iso-factor", public_tool_name("factors"), "deepseek-v4-pro"),
    ];
    for (role_id, expected_tool, expected_model) in expected_tapped {
        let creation = tap
            .iter()
            .find(|event| event.kind == "team-role" && event.role_id == role_id)
            .unwrap_or_else(|| panic!("缺少 {role_id} 的真实桥接团队角色事件"));
        assert_eq!(
            creation.model_provider, "deepseek-account",
            "角色 {role_id} 模型提供方不符合快照"
        );
        assert_eq!(
            creation.model_name, expected_model,
            "角色 {role_id} 模型不符合快照"
        );
        let mut actual_tools = creation.tools.clone();
        actual_tools.sort();
        assert_eq!(
            actual_tools,
            vec![expected_tool.to_string()],
            "角色 {role_id} 实际加载工具必须严格等于快照授权"
        );
        let role_events: Vec<&DshTapEvent> = tap
            .iter()
            .filter(|event| event.role_id == role_id)
            .collect();
        assert!(
            role_events.iter().any(|event| event.kind == "turn-start"),
            "角色 {role_id} 缺少真实 turn-start 事件"
        );
        assert!(
            role_events
                .iter()
                .any(|event| event.kind == "turn-end" && event.reason == "completed"),
            "角色 {role_id} 未正常完成真实轮次"
        );
        let calls: Vec<&DshTapEvent> = role_events
            .iter()
            .copied()
            .filter(|event| event.kind == "tool-call")
            .collect();
        let results: Vec<&DshTapEvent> = role_events
            .iter()
            .copied()
            .filter(|event| event.kind == "tool-result")
            .collect();
        assert!(!calls.is_empty(), "角色 {role_id} 未调用其 MCP 工具");
        assert!(
            calls.iter().all(|event| event.tool == expected_tool),
            "角色 {role_id} 调用了未授权工具: {calls:?}"
        );
        assert!(!results.is_empty(), "角色 {role_id} 缺少真实工具结果事件");
        assert!(
            results.iter().all(|event| event.tool == expected_tool),
            "角色 {role_id} 工具结果归属异常: {results:?}"
        );
        assert!(
            results.iter().any(|event| !event.is_error),
            "角色 {role_id} 的 MCP 工具必须真实成功返回结果"
        );
        assert!(
            results.iter().all(|event| !event.is_error),
            "角色 {role_id} 的 MCP 工具不得出现失败结果: {results:?}"
        );
    }
    let market_creation = tap
        .iter()
        .find(|event| event.kind == "team-role" && event.role_id == "iso-market")
        .unwrap();
    let factor_creation = tap
        .iter()
        .find(|event| event.kind == "team-role" && event.role_id == "iso-factor")
        .unwrap();
    assert!(!market_creation.session_id.is_empty());
    assert!(!factor_creation.session_id.is_empty());
    assert_ne!(
        market_creation.session_id, factor_creation.session_id,
        "两个真实角色必须拥有独立会话"
    );
    let role_start = |role_id: &str| {
        tap.iter()
            .position(|event| event.kind == "turn-start" && event.role_id == role_id)
            .unwrap_or_else(|| panic!("缺少 {role_id} 的真实 turn-start 事件"))
    };
    let role_end = |role_id: &str| {
        tap.iter()
            .rposition(|event| event.kind == "turn-end" && event.role_id == role_id)
            .unwrap_or_else(|| panic!("缺少 {role_id} 的真实 turn-end 事件"))
    };
    let overlap_start = role_start("iso-market").max(role_start("iso-factor"));
    let overlap_end = role_end("iso-market").min(role_end("iso-factor"));
    assert!(
        overlap_start < overlap_end,
        "真实双角色必须并行重叠执行：iso-market=[{},{}], iso-factor=[{},{}]",
        role_start("iso-market"),
        role_end("iso-market"),
        role_start("iso-factor"),
        role_end("iso-factor")
    );
    let market_lines: Vec<&str> = output
        .trace
        .iter()
        .filter(|line| line.contains("[iso-market]"))
        .map(String::as_str)
        .collect();
    assert!(
        market_lines.iter().all(|line| !line.contains(" factores ") && !line.contains("：factors")),
        "market role must not see factor tool traces: {market_lines:?}"
    );
    let factor_lines: Vec<&str> = output
        .trace
        .iter()
        .filter(|line| line.contains("[iso-factor]"))
        .map(String::as_str)
        .collect();
    assert!(
        factor_lines.iter().all(|line| !line.contains("：strategies")),
        "factor role must not see strategies tool traces: {factor_lines:?}"
    );
    assert!(
        trace.contains("调用工具：strategies") || trace.contains("调用工具：factors"),
        "lead phase trace should retain tool traces: {trace}"
    );

    // 联调真实快照 prepare：校验角色结构、主控裁决 JSON 与 Eastmoney 真实价格。
    let allowed_ratings = ["买入", "增持", "持有", "减持", "卖出"];
    let prepared = agent_team::prepare_snapshot(&svc, &snapshot, "600519", output.clone())
        .expect("prepare_snapshot 应接受真实团队输出并获取可信行情");
    assert_eq!(
        prepared.analysis.symbol,
        crate::util::normalize_symbol("600519")
    );
    assert_eq!(prepared.analysis.analysts.len(), expected_roles.len());
    assert_eq!(prepared.analysis.llm_roles_ok, 2);
    assert!(prepared.price > 0.0 && prepared.price.is_finite());
    assert!(!prepared.analysis.name.trim().is_empty());
    assert!(
        prepared.analysis.mode.contains("DSH") && prepared.analysis.mode.contains("团队"),
        "mode={}",
        prepared.analysis.mode
    );
    assert!(!prepared.analysis.generated_at.trim().is_empty());
    for (idx, (role_id, title)) in expected_roles.iter().enumerate() {
        let analyst = &prepared.analysis.analysts[idx];
        assert_eq!(&analyst.role, role_id);
        assert_eq!(&analyst.title, title);
        assert!(!analyst.summary.trim().is_empty());
        assert!(!analyst.points.is_empty());
        assert!(!analyst.evidence.is_empty());
        assert_ne!(
            analyst.quality, "F",
            "真实角色解析失败：{} {}",
            role_id, analyst.summary
        );
    }
    assert_eq!(prepared.analysis.analysts[0].evidence.join("\n"), market_evidence);
    assert_eq!(prepared.analysis.analysts[1].evidence.join("\n"), factor_evidence);
    let verdict = &prepared.analysis.final_decision;
    assert!(
        allowed_ratings.contains(&verdict.rating.as_str()),
        "评级未归一：{}",
        verdict.rating
    );
    assert!(!verdict.summary.trim().is_empty());
    assert!(!verdict.thesis.trim().is_empty());
    assert!(!verdict.horizon.trim().is_empty());
    assert!(!verdict.confidence.trim().is_empty());
    assert!(
        prepared
            .analysis
            .quality_notes
            .iter()
            .any(|note| note.contains("成功解析 2/2 个角色")),
        "quality_notes={:?}",
        prepared.analysis.quality_notes
    );
    assert_eq!(
        prepared.analysis.llm_note.as_deref(),
        Some("DSH 团队完成 2/2 个角色")
    );
    assert_eq!(
        prepared.analysis.trace.len(),
        output.trace.len(),
        "prepare 应完整保留团队 trace"
    );
    for (idx, step) in prepared.analysis.trace.iter().enumerate() {
        assert_eq!(step.stage, "DSH 团队");
        assert_eq!(step.tool, "agent_runtime::team");
        assert_eq!(step.status, "trace");
        assert_eq!(step.detail, output.trace[idx]);
    }

    let emitted = events.lock().unwrap().clone();
    assert_eq!(event_trace(&emitted), output.trace);
    assert!(
        sessions.list().unwrap().is_empty(),
        "team 运行不得写入可见 sessions 历史"
    );
    let after_temp = runtime_temp_workspace_names();
    let leaked: Vec<String> = after_temp.difference(&before_temp).cloned().collect();
    assert!(leaked.is_empty(), "team 结束后残留临时目录：{leaked:?}");

    // 真实归档联调：写入空库并核对内容、重复归档幂等与同日同标的去重。
    let store_dir = Store::new(&data);
    assert!(!store_dir.root().join("agents.json").exists());
    assert!(!store_dir.root().join("decisions.json").exists());
    agent_team::archive(&store_dir, &prepared).expect("归档应成功");
    let agents: Vec<crate::domain::AgentAnalysis> = store_dir
        .read_strict::<Vec<crate::domain::AgentAnalysis>>("agents.json")
        .unwrap()
        .expect("归档后应存在 agents.json");
    assert_eq!(agents.len(), 1);
    let archived = &agents[0];
    assert_eq!(archived.symbol, prepared.analysis.symbol);
    assert_eq!(archived.name, prepared.analysis.name);
    assert_eq!(archived.generated_at, prepared.analysis.generated_at);
    assert_eq!(archived.mode, prepared.analysis.mode);
    assert_eq!(archived.llm_roles_ok, 2);
    assert_eq!(archived.analysts.len(), expected_roles.len());
    for (idx, (role_id, title)) in expected_roles.iter().enumerate() {
        assert_eq!(&archived.analysts[idx].role, role_id);
        assert_eq!(&archived.analysts[idx].title, title);
        assert_eq!(
            archived.analysts[idx].summary,
            prepared.analysis.analysts[idx].summary
        );
        assert_eq!(
            archived.analysts[idx].evidence,
            prepared.analysis.analysts[idx].evidence
        );
        assert_eq!(
            archived.analysts[idx].quality,
            prepared.analysis.analysts[idx].quality
        );
    }
    assert_eq!(archived.final_decision.rating, verdict.rating);
    assert_eq!(archived.final_decision.summary, verdict.summary);
    assert_eq!(archived.final_decision.thesis, verdict.thesis);
    assert_eq!(archived.trace.len(), output.trace.len());
    assert_eq!(archived.llm_note, prepared.analysis.llm_note);

    let decisions: Vec<crate::domain::DecisionRecord> = store_dir
        .read_strict::<Vec<crate::domain::DecisionRecord>>("decisions.json")
        .unwrap()
        .expect("归档后应存在 decisions.json");
    assert_eq!(decisions.len(), 1);
    let decision = &decisions[0];
    assert_eq!(decision.date, crate::util::today_str());
    assert_eq!(decision.symbol, "600519");
    assert_eq!(decision.name, prepared.analysis.name);
    assert_eq!(decision.rating, verdict.rating);
    assert_eq!(decision.price, crate::util::round2(prepared.price));
    assert!(decision.forward_5d_return.is_none());
    assert!(decision.alpha_5d.is_none());
    assert!(decision.resolved_date.is_none());
    assert!(decision.reflection.is_empty());

    // 完全相同结果重复归档：两份文件保持幂等，不产生重复分析或重复决策。
    let agents_json_before = fs::read_to_string(store_dir.root().join("agents.json")).unwrap();
    let decisions_json_before =
        fs::read_to_string(store_dir.root().join("decisions.json")).unwrap();
    agent_team::archive(&store_dir, &prepared).expect("重复归档应成功且去重");
    assert_eq!(
        fs::read_to_string(store_dir.root().join("agents.json")).unwrap(),
        agents_json_before
    );
    assert_eq!(
        fs::read_to_string(store_dir.root().join("decisions.json")).unwrap(),
        decisions_json_before
    );

    // 同日同标的稍后再次完成：决策仍去重为一条，分析历史保留不同生成时间。
    let mut same_day_later = prepared.clone();
    let date_prefix: String = prepared.analysis.generated_at.chars().take(10).collect();
    let mut later_stamp = format!("{date_prefix} 23:59:59");
    if later_stamp == prepared.analysis.generated_at {
        later_stamp = format!("{date_prefix} 23:59:58");
    }
    same_day_later.analysis.generated_at = later_stamp.clone();
    agent_team::archive(&store_dir, &same_day_later).expect("同日再次归档应成功");
    let decisions_after: Vec<crate::domain::DecisionRecord> = store_dir
        .read_strict::<Vec<crate::domain::DecisionRecord>>("decisions.json")
        .unwrap()
        .expect("归档后应存在 decisions.json");
    assert_eq!(decisions_after.len(), 1, "同日同标的决策必须去重");
    assert_eq!(decisions_after[0].symbol, "600519");
    assert_eq!(decisions_after[0].rating, verdict.rating);
    assert_eq!(decisions_after[0].price, crate::util::round2(prepared.price));
    let agents_after: Vec<crate::domain::AgentAnalysis> = store_dir
        .read_strict::<Vec<crate::domain::AgentAnalysis>>("agents.json")
        .unwrap()
        .expect("归档后应存在 agents.json");
    assert_eq!(agents_after.len(), 2, "不同生成时间的分析历史应保留");
    assert_eq!(agents_after[0].generated_at, later_stamp);
    assert!(agents_after.iter().all(|item| item.symbol == "600519"));
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_default_seven_roles_smoke_prepare_archive() {
    let executable = require_real_dsh_runtime();
    let expected_roles = [
        ("market", "市场技术分析师"),
        ("fundamentals", "基本面分析师"),
        ("news", "新闻舆情分析师"),
        ("policy", "政策分析师"),
        ("hot_money", "游资资金分析师"),
        ("lockup", "解禁减持观察员"),
        ("sentiment", "筹码情绪分析师"),
    ];

    let tmp = TempDir::new("e2e-default7");
    let library = Library::new(tmp.path().join("agent"));
    library.seed().unwrap();
    let team_asset = library.get(Kind::Team, "default").unwrap();
    assert_eq!(
        team_asset.subagents,
        expected_roles
            .iter()
            .map(|(id, _)| (*id).to_string())
            .collect::<Vec<_>>()
    );
    let snapshot = agent_team::snapshot(&library, "default").unwrap();
    assert_eq!(snapshot.team_id(), "default");
    assert_eq!(snapshot.team_name(), "默认投研团队");
    let snapshot_roles: Vec<(String, String)> = snapshot
        .roles()
        .map(|(id, title)| (id.to_string(), title.to_string()))
        .collect();
    assert_eq!(
        snapshot_roles,
        expected_roles
            .iter()
            .map(|(id, title)| ((*id).to_string(), (*title).to_string()))
            .collect::<Vec<_>>()
    );

    let tap_log = tmp.path().join("bridge-tap.jsonl");
    let tapped = write_dsh_tap_wrapper(&tmp.path(), &executable, &tap_log);
    let config = e2e_config(tapped);
    let resolved = resolve_team(&config, &library, &safe_tools(), "default", "600519").unwrap();
    assert_eq!(resolved.roles.len(), expected_roles.len());
    assert_eq!(resolved.role_specs.len(), expected_roles.len());
    let expected_role_tools: Vec<Vec<String>> = resolved
        .roles
        .iter()
        .map(|role| {
            let (_, mut tools) = role.spec.expected_public_tools();
            tools.sort();
            tools
        })
        .collect();

    // 临时空库：不读取任何既有分析/决策/私有数据。
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    assert!(store.list_agents().is_empty());
    assert!(store.decisions().is_empty());
    assert!(!store.root().join("agents.json").exists());
    assert!(!store.root().join("decisions.json").exists());
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    assert!(sessions.list().unwrap().is_empty());
    let before_temp = runtime_temp_workspace_names();

    let events = Arc::new(Mutex::new(Vec::new()));
    let events_emit = Arc::clone(&events);
    let output = team(
        &config,
        &server,
        &library,
        &sessions,
        "default",
        "600519",
        Arc::new(AtomicBool::new(false)),
        move |event| events_emit.lock().unwrap().push(event),
    )
    .expect("默认七人真实团队应完成");

    assert_eq!(output.reports.len(), expected_roles.len());
    for (idx, (role_id, _)) in expected_roles.iter().enumerate() {
        assert_eq!(output.reports[idx].0, *role_id);
        let raw = output.reports[idx]
            .1
            .as_ref()
            .unwrap_or_else(|error| panic!("默认角色 {role_id} 失败：{error}"));
        parse_role_report(raw);
    }
    let trace = output.trace.join(" | ");
    for (role_id, _) in expected_roles {
        assert!(
            output.trace.iter().any(|line| line == &format!("子代理开始:{role_id}")),
            "缺少角色 {role_id} 开始轨迹: {trace}"
        );
        assert!(
            output.trace.iter().any(|line| line == &format!("子代理完成:{role_id}")),
            "缺少角色 {role_id} 完成轨迹: {trace}"
        );
        assert!(
            !output
                .trace
                .iter()
                .any(|line| line.starts_with(&format!("子代理失败:{role_id}"))),
            "默认角色 {role_id} 失败: {trace}"
        );
    }
    assert!(
        !output.trace.iter().any(|line| line.starts_with("子代理失败:")),
        "默认七人团队不应有失败角色: {trace}"
    );
    assert_no_credential_markers(&trace, "默认七人团队 trace");
    assert_no_credential_markers(&output.verdict, "默认七人团队 verdict");

    // 核对真实桥接事件：七人工具/模型隔离、每人真实开始与完成状态。
    let tap = read_dsh_tap_events(&tap_log);
    assert!(!tap.is_empty(), "未捕获到默认七人真实桥接事件");
    assert!(
        !tap.iter().any(|event| event.kind == "team-role-failed" || event.kind == "spawn-error"),
        "真实桥接出现角色失败或进程错误"
    );
    for (idx, (role_id, _)) in expected_roles.iter().enumerate() {
        let creation = tap
            .iter()
            .find(|event| event.kind == "team-role" && event.role_id == *role_id)
            .unwrap_or_else(|| panic!("缺少默认角色 {role_id} 的真实桥接事件"));
        assert_eq!(creation.model_provider, "deepseek-account");
        assert_eq!(creation.model_name, "deepseek-flash");
        let mut actual_tools = creation.tools.clone();
        actual_tools.sort();
        assert_eq!(
            actual_tools, expected_role_tools[idx],
            "默认角色 {role_id} 实际工具与授权不一致"
        );
        assert!(
            tap.iter()
                .any(|event| event.kind == "turn-start" && event.role_id == *role_id),
            "默认角色 {role_id} 缺少真实 turn-start 事件"
        );
        assert!(
            tap.iter().any(|event| {
                event.kind == "turn-end"
                    && event.role_id == *role_id
                    && event.reason == "completed"
            }),
            "默认角色 {role_id} 未正常完成真实轮次"
        );
    }
    for event in tap
        .iter()
        .filter(|event| (event.kind == "tool-call" || event.kind == "tool-result") && !event.role_id.is_empty())
    {
        let Some(idx) = expected_roles
            .iter()
            .position(|(id, _)| *id == event.role_id)
        else {
            panic!("未知角色调用工具：{}", event.role_id);
        };
        assert!(
            expected_role_tools[idx].contains(&event.tool),
            "角色 {} 调用了未授权工具 {}",
            event.role_id,
            event.tool
        );
    }

    let prepared = agent_team::prepare_snapshot(&svc, &snapshot, "600519", output.clone())
        .expect("默认七人真实输出应通过 prepare_snapshot");
    assert_eq!(prepared.analysis.symbol, "600519");
    assert_eq!(prepared.analysis.analysts.len(), expected_roles.len());
    assert_eq!(prepared.analysis.llm_roles_ok, 7, "默认七人成功数应为 7");
    assert!(prepared.price > 0.0 && prepared.price.is_finite());
    assert!(!prepared.analysis.name.trim().is_empty());
    assert!(prepared.analysis.mode.contains("DSH"));
    for (idx, (role_id, title)) in expected_roles.iter().enumerate() {
        let analyst = &prepared.analysis.analysts[idx];
        assert_eq!(&analyst.role, role_id);
        assert_eq!(&analyst.title, title);
        assert!(!analyst.summary.trim().is_empty());
        assert!(!analyst.points.is_empty());
        assert_ne!(analyst.quality, "F", "默认角色 {role_id} 解析失败");
        assert!(
            !analyst.summary.starts_with("角色失败"),
            "默认角色 {role_id} 返回失败卡片"
        );
    }
    let verdict = &prepared.analysis.final_decision;
    assert!(
        ["买入", "增持", "持有", "减持", "卖出"].contains(&verdict.rating.as_str()),
        "评级未归一：{}",
        verdict.rating
    );
    assert!(!verdict.summary.trim().is_empty());
    assert!(!verdict.thesis.trim().is_empty());
    assert!(!verdict.horizon.trim().is_empty());
    assert!(!verdict.confidence.trim().is_empty());
    assert!(prepared
        .analysis
        .quality_notes
        .iter()
        .any(|note| note.contains("成功解析 7/7 个角色")));
    assert_eq!(
        prepared.analysis.llm_note.as_deref(),
        Some("DSH 团队完成 7/7 个角色")
    );
    assert_eq!(prepared.analysis.trace.len(), output.trace.len(), "prepare 应完整保留 trace");

    // 空库真实归档：内容完整且重复归档去重。
    let store_dir = Store::new(&data);
    assert!(!store_dir.root().join("agents.json").exists());
    assert!(!store_dir.root().join("decisions.json").exists());
    agent_team::archive(&store_dir, &prepared).expect("默认七人归档应成功");
    let agents: Vec<crate::domain::AgentAnalysis> = store_dir
        .read_strict::<Vec<crate::domain::AgentAnalysis>>("agents.json")
        .unwrap()
        .expect("归档后应存在 agents.json");
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].symbol, "600519");
    assert_eq!(agents[0].analysts.len(), expected_roles.len());
    assert_eq!(agents[0].llm_roles_ok, 7);
    for (idx, (role_id, title)) in expected_roles.iter().enumerate() {
        assert_eq!(&agents[0].analysts[idx].role, role_id);
        assert_eq!(&agents[0].analysts[idx].title, title);
        assert_ne!(agents[0].analysts[idx].quality, "F");
    }
    let decisions: Vec<crate::domain::DecisionRecord> = store_dir
        .read_strict::<Vec<crate::domain::DecisionRecord>>("decisions.json")
        .unwrap()
        .expect("归档后应存在 decisions.json");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].date, crate::util::today_str());
    assert_eq!(decisions[0].symbol, "600519");
    assert_eq!(decisions[0].name, prepared.analysis.name);
    assert_eq!(decisions[0].rating, verdict.rating);
    assert_eq!(decisions[0].price, crate::util::round2(prepared.price));
    let agents_before = fs::read_to_string(store_dir.root().join("agents.json")).unwrap();
    let decisions_before = fs::read_to_string(store_dir.root().join("decisions.json")).unwrap();
    agent_team::archive(&store_dir, &prepared).expect("默认七人重复归档应成功且去重");
    assert_eq!(
        fs::read_to_string(store_dir.root().join("agents.json")).unwrap(),
        agents_before
    );
    assert_eq!(
        fs::read_to_string(store_dir.root().join("decisions.json")).unwrap(),
        decisions_before
    );

    let emitted = events.lock().unwrap().clone();
    assert_eq!(event_trace(&emitted), output.trace);
    assert!(
        sessions.list().unwrap().is_empty(),
        "默认七人团队不得写入可见 sessions 历史"
    );
    let after_temp = runtime_temp_workspace_names();
    let leaked: Vec<String> = after_temp.difference(&before_temp).cloned().collect();
    assert!(leaked.is_empty(), "默认七人团队结束后残留临时目录：{leaked:?}");
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_default_seven_roles_cancel_tree_no_residue() {
    let executable = require_real_dsh_runtime();
    let expected_roles = [
        ("market", "市场技术分析师"),
        ("fundamentals", "基本面分析师"),
        ("news", "新闻舆情分析师"),
        ("policy", "政策分析师"),
        ("hot_money", "游资资金分析师"),
        ("lockup", "解禁减持观察员"),
        ("sentiment", "筹码情绪分析师"),
    ];

    let tmp = TempDir::new("e2e-default7-cancel");
    let library = Library::new(tmp.path().join("agent"));
    library.seed().unwrap();
    let snapshot = agent_team::snapshot(&library, "default").unwrap();
    assert_eq!(
        snapshot
            .roles()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>(),
        expected_roles
            .iter()
            .map(|(id, _)| (*id).to_string())
            .collect::<Vec<_>>()
    );

    let tap_log = tmp.path().join("bridge-tap.jsonl");
    let tapped = write_dsh_tap_wrapper(&tmp.path(), &executable, &tap_log);
    let config = e2e_config(tapped);
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    assert!(store.list_agents().is_empty());
    assert!(store.decisions().is_empty());
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(Arc::clone(&svc), Arc::clone(&store)).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let before_temp = runtime_temp_workspace_names();
    let cancel = Arc::new(AtomicBool::new(false));
    let events = Arc::new(Mutex::new(Vec::new()));
    let cancel_worker = Arc::clone(&cancel);
    let events_worker = Arc::clone(&events);
    let expected_ids: Vec<&str> = expected_roles.iter().map(|(id, _)| *id).collect();

    let (all_started, result) = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            team(
                &config,
                &server,
                &library,
                &sessions,
                "default",
                "600519",
                cancel_worker,
                move |event| events_worker.lock().unwrap().push(event),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut all_started = false;
        while Instant::now() < deadline {
            let tap = read_dsh_tap_events(&tap_log);
            let started: HashSet<String> = tap
                .iter()
                .filter(|event| event.kind == "turn-start")
                .map(|event| event.role_id.clone())
                .collect();
            if expected_ids.iter().all(|id| started.contains(*id)) {
                all_started = true;
                break;
            }
            if handle.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if !handle.is_finished() {
            cancel.store(true, Ordering::SeqCst);
        }
        let result = handle.join().unwrap();
        (all_started, result)
    });

    assert!(
        all_started,
        "取消前默认七人必须全部真实进入 turn-start；trace={:?}",
        event_trace(&events.lock().unwrap())
    );
    let err = result.expect_err("取消后默认七人团队必须失败");
    assert!(err.contains("取消"), "err={err}");
    let emitted = events.lock().unwrap().clone();
    let trace = event_trace(&emitted);
    let joined = trace.join(" | ");
    assert_no_credential_markers(&joined, "默认七人取消 trace");
    for (role_id, _) in expected_roles {
        assert!(
            trace.iter().any(|line| line == &format!("子代理开始:{role_id}")),
            "取消后缺少角色 {role_id} 开始轨迹: {joined}"
        );
        assert!(
            trace.iter().any(|line| {
                line == &format!("子代理完成:{role_id}")
                    || line == &format!("子代理失败:{role_id}")
                    || line.starts_with(&format!("子代理失败:{role_id}:"))
            }),
            "取消后缺少角色 {role_id} 终态轨迹: {joined}"
        );
    }
    let tap = read_dsh_tap_events(&tap_log);
    assert!(!tap.iter().any(|event| event.kind == "spawn-error"));
    for (role_id, _) in expected_roles {
        assert!(
            tap.iter()
                .any(|event| event.kind == "team-role" && event.role_id == role_id),
            "取消前未观察到默认角色 {role_id} 的真实创建事件"
        );
        assert!(
            tap.iter()
                .any(|event| event.kind == "turn-start" && event.role_id == role_id),
            "取消前未观察到默认角色 {role_id} 的真实 turn-start"
        );
    }
    assert!(
        !data.join("agents.json").exists(),
        "取消的默认七人团队不得归档 agents.json"
    );
    assert!(
        !data.join("decisions.json").exists(),
        "取消的默认七人团队不得归档 decisions.json"
    );
    let store_dir = Store::new(&data);
    assert!(store_dir.list_agents().is_empty());
    assert!(store_dir.decisions().is_empty());
    assert!(
        sessions.list().unwrap().is_empty(),
        "取消的默认七人团队不得写入可见 sessions 历史"
    );
    let after_temp = runtime_temp_workspace_names();
    let leaked: Vec<String> = after_temp.difference(&before_temp).cloned().collect();
    assert!(leaked.is_empty(), "默认七人团队取消后残留临时目录：{leaked:?}");
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_default_assistant_delegates_market_subagent_with_real_data() {
    let executable = require_real_dsh_runtime();

    let tmp = TempDir::new("e2e-chat-delegate");
    let library = Library::new(tmp.path().join("agent"));
    library.seed().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let session = sessions.create("default").unwrap();
    let config = e2e_config(executable);
    let before_temp = runtime_temp_workspace_names();

    let (result, events) = run_chat_collecting(
        &config,
        &server,
        &library,
        &sessions,
        &session.id,
        "请调用 subagent_market 子代理工具（description 与 prompt 必填），把任务交给它：\
         调用 quote 工具查询股票代码 600519 的最新价与证券名称，并原样报告工具返回的证券名称。\
         收到子代理结果后，只用一句中文回复该证券名称；不要自己调用 quote 或其他工具。",
        Arc::new(AtomicBool::new(false)),
    );
    let turn = result.expect("默认助手应能调用授权子代理并得到真实结果");
    let trace = turn.trace.join(" | ");
    assert!(
        trace.contains("调用工具：subagent_market"),
        "root trace must show delegated subagent tool call: {trace}"
    );
    assert!(
        trace.contains("工具返回：subagent_market"),
        "root trace must show delegated subagent tool result: {trace}"
    );
    assert!(
        turn.answer.contains("贵州茅台"),
        "root answer should include real quote name from subagent: {}",
        turn.answer
    );
    assert!(
        !trace.contains("调用工具：quote"),
        "root must not directly call the subagent-internal tool: {trace}"
    );
    assert_eq!(sessions.load(&session.id).unwrap().turns.len(), 1);
    assert!(events
        .iter()
        .any(|event| matches!(event, Event::Delta(text) if !text.is_empty())));
    let after_temp = runtime_temp_workspace_names();
    let leaked: Vec<String> = after_temp.difference(&before_temp).cloned().collect();
    assert!(leaked.is_empty(), "助手委派结束后残留临时目录：{leaked:?}");
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_assistant_cancel_cancels_delegated_subagent_tree() {
    let executable = require_real_dsh_runtime();

    let tmp = TempDir::new("e2e-chat-cancel");
    let library = Library::new(tmp.path().join("agent"));
    library.seed().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let session = sessions.create("default").unwrap();
    let config = e2e_config(executable);
    let before_temp = runtime_temp_workspace_names();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_worker = Arc::clone(&events);
    let sessions_id = session.id.clone();
    let result = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            chat(
                &config,
                &server,
                &library,
                &sessions,
                &sessions_id,
                "请调用 subagent_market 子代理工具（description 与 prompt 必填），把任务交给它：\
                 不要调用任何工具，直接从 1 数到 100000，每行一个数字。不要自己回答，等待子代理结果。",
                cancel_worker,
                move |event| events_worker.lock().unwrap().push(event),
            )
        });
        let start = Instant::now();
        let mut delegated = false;
        while start.elapsed() < Duration::from_secs(60) {
            if events.lock().unwrap().iter().any(
                |event| matches!(event, Event::Trace(line) if line.contains("调用工具：subagent_market")),
            ) {
                delegated = true;
                break;
            }
            if handle.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        if !handle.is_finished() {
            thread::sleep(Duration::from_millis(350));
            cancel.store(true, Ordering::SeqCst);
        }
        let result = handle.join().unwrap();
        (delegated, result)
    });
    let (delegated, result) = result;
    assert!(
        delegated,
        "root must start delegated subagent before cancellation; trace={:?}",
        event_trace(&events.lock().unwrap())
    );
    let err = result.expect_err("取消后助手轮次必须失败");
    assert!(err.contains("取消"), "err={err}");
    assert!(
        sessions.load(&session.id).unwrap().turns.is_empty(),
        "取消的助手轮次不得写入历史"
    );
    let after_temp = runtime_temp_workspace_names();
    let leaked: Vec<String> = after_temp.difference(&before_temp).cloned().collect();
    assert!(leaked.is_empty(), "取消后残留临时目录：{leaked:?}");
}

#[test]
#[ignore = "真实 DSH 端到端测试：需要本机 DSH 与已登录 deepseek-account 凭据"]
fn real_dsh_e2e_team_cancel_emits_terminal_trace_for_all_roles() {
    let executable = require_real_dsh_runtime();

    let tmp = TempDir::new("e2e-team-cancel");
    let library = Library::new(tmp.path().join("agent"));
    library
        .save(&test_role(
            "slow-a",
            "慢速分析员 A",
            "不要调用任何工具，直接从 1 数到 100000，每行一个数字。",
            &["strategies"],
            &[],
            &[],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    library
        .save(&test_role(
            "slow-b",
            "慢速分析员 B",
            "不要调用任何工具，直接从 1 数到 100000，每行一个数字。",
            &["strategies"],
            &[],
            &[],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    library
        .save(&test_team_asset(
            "slow-team",
            "你是投研团队主控。只依据真实报告裁决。",
            &["strategies"],
            &[],
            &["slow-a", "slow-b"],
            Some("deepseek-account/deepseek-flash"),
        ))
        .unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::new(&data));
    let svc = Arc::new(MarketService::new(None, &data));
    let server = Server::start(svc, store).unwrap();
    let sessions = Sessions::new(tmp.path().join("runtime"));
    let config = e2e_config(executable);
    let before_temp = runtime_temp_workspace_names();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_worker = Arc::clone(&events);
    let result = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            team(
                &config,
                &server,
                &library,
                &sessions,
                "slow-team",
                "600519",
                cancel_worker,
                move |event| events_worker.lock().unwrap().push(event),
            )
        });
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if events.lock().unwrap().iter().any(|event| {
                matches!(event, Event::Trace(line) if line.contains("子代理开始:slow-a"))
            }) {
                break;
            }
            if handle.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        if !handle.is_finished() {
            // 给桥时间创建并提示真实角色，再触发整树取消。
            thread::sleep(Duration::from_millis(1200));
            cancel.store(true, Ordering::SeqCst);
        }
        handle.join().unwrap()
    });
    let err = result.expect_err("取消后团队必须失败");
    assert!(err.contains("取消"), "err={err}");
    let list = events.lock().unwrap().clone();
    let trace = event_trace(&list);
    let joined = trace.join(" | ");
    for id in ["slow-a", "slow-b"] {
        assert!(
            joined.contains(&format!("子代理开始:{id}")),
            "missing start trace for {id}: {joined}"
        );
        assert!(
            joined.contains(&format!("子代理完成:{id}"))
                || joined.contains(&format!("子代理失败:{id}")),
            "missing terminal trace for {id}: {joined}"
        );
    }
    assert!(
        sessions.list().unwrap().is_empty(),
        "团队取消不得写入可见 sessions 历史"
    );
    let after_temp = runtime_temp_workspace_names();
    let leaked: Vec<String> = after_temp.difference(&before_temp).cloned().collect();
    assert!(leaked.is_empty(), "团队取消后残留临时目录：{leaked:?}");
}

#[test]
fn active_subagent_tracking_defers_wait_turn_end_until_children_finish() {
    let mut active = ActiveSubagents::default();
    let started = json!({
        "parentSessionId": "root-session",
        "childSessionId": "child-session"
    });
    active.on_notification("subagent.started", &started);
    assert!(active.has_active_children("root-session"));
    assert!(!active.has_active_children("child-session"));

    let completed_end = json!({
        "type": "turn/end",
        "seq": 7,
        "data": {"reason": {"kind": "completed"}}
    });
    assert!(is_deferred_wait_turn_end(
        &completed_end,
        "root-session",
        &active
    ));
    assert!(!is_deferred_wait_turn_end(
        &completed_end,
        "other-session",
        &active
    ));
    let failed_end = json!({
        "type": "turn/end",
        "seq": 8,
        "data": {"reason": {"kind": "max-tokens"}}
    });
    assert!(!is_deferred_wait_turn_end(
        &failed_end,
        "root-session",
        &active
    ));

    let finished = json!({
        "parentSessionId": "root-session",
        "childSessionId": "child-session",
        "status": "ok"
    });
    active.on_notification("subagent.finished", &finished);
    assert!(!active.has_active_children("root-session"));
    assert!(!is_deferred_wait_turn_end(
        &completed_end,
        "root-session",
        &active
    ));
}
