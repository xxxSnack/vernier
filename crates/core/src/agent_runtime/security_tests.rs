use super::*;
use crate::llm::dsh_model_key;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static SEC_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = SEC_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "vernier-agent-security-{tag}-{}-{}-{}",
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

fn security_config() -> DshConfig {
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

fn role_asset(
    id: &str,
    tools: &[&str],
    skills: &[&str],
    subagents: &[&str],
    model: Option<&str>,
) -> Asset {
    Asset {
        kind: Kind::Subagent,
        id: id.into(),
        name: format!("角色 {id}"),
        body: "你是受限测试角色。".into(),
        skills: skills.iter().map(|s| (*s).to_string()).collect(),
        subagents: subagents.iter().map(|s| (*s).to_string()).collect(),
        tools: tools.iter().map(|s| (*s).to_string()).collect(),
        model: model.map(str::to_string),
    }
}

fn assistant_asset(tools: &[&str], skills: &[&str], subagents: &[&str]) -> Asset {
    Asset {
        kind: Kind::Assistant,
        id: "default".into(),
        name: "测试助理".into(),
        body: "你是测试助理。".into(),
        skills: skills.iter().map(|s| (*s).to_string()).collect(),
        subagents: subagents.iter().map(|s| (*s).to_string()).collect(),
        tools: tools.iter().map(|s| (*s).to_string()).collect(),
        model: None,
    }
}

#[test]
fn isolated_child_env_whitelist_filters_launcher_envs_and_runs_clean_process() {
    let tmp = TempDir::new("env");
    let workspace = TempWorkspace::create().unwrap();
    let workspace_root = workspace.root().to_path_buf();
    let dsh_home = tmp.path().join("persistent-home");
    fs::create_dir(&dsh_home).unwrap();
    let mut cmd = Command::new("dummy");
    let launcher_envs = vec![
        (OsString::from("ELECTRON_RUN_AS_NODE"), OsString::from("1")),
        (
            OsString::from("HTTP_PROXY"),
            OsString::from("http://127.0.0.1:7890"),
        ),
        (OsString::from("DSH_HOME"), OsString::from("C:\\evil")),
        (OsString::from("OPENAI_API_KEY"), OsString::from("must-not-pass")),
        (
            OsString::from("VERNIER_MCP_TOKEN"),
            OsString::from("launcher-must-not-override-grant"),
        ),
    ];
    let tokens = vec![(
        "VERNIER_MCP_TOKEN".to_string(),
        "runtime-grant-token".to_string(),
    )];
    apply_isolated_child_env(
        &mut cmd,
        &workspace_root,
        &dsh_home,
        &launcher_envs,
        &tokens,
    )
    .unwrap();
    let envs: HashMap<String, String> = cmd
        .get_envs()
        .filter_map(|(key, value)| {
            Some((
                key.to_string_lossy().into_owned(),
                value?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    assert_eq!(
        envs.get("ELECTRON_RUN_AS_NODE").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        envs.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:7890")
    );
    assert_eq!(
        PathBuf::from(envs.get("DSH_HOME").unwrap()),
        dsh_home,
        "launcher env must not override isolated DSH_HOME"
    );
    assert_eq!(
        envs.get("VERNIER_MCP_TOKEN").map(String::as_str),
        Some("runtime-grant-token"),
        "explicit grant env must win over launcher env"
    );
    assert!(!envs.contains_key("OPENAI_API_KEY"));
    assert_eq!(
        envs.get("DSH_PERMISSION_MODE").map(String::as_str),
        Some("read-only")
    );
    assert_eq!(
        envs.get("DSH_TELEMETRY_DISABLED").map(String::as_str),
        Some("1")
    );
    for (key, sub) in [
        ("HOME", "home"),
        ("USERPROFILE", "home"),
        ("APPDATA", "appdata"),
        ("LOCALAPPDATA", "localappdata"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_STATE_HOME", "state"),
        ("TEMP", "tmp"),
        ("TMP", "tmp"),
        ("TMPDIR", "tmp"),
        ("DSH_AGENTS_HOME", "agents"),
    ] {
        let expected = workspace_root.join("sandbox").join(sub);
        assert_eq!(
            PathBuf::from(envs.get(key).unwrap()),
            expected,
            "{key} must be isolated in the per-run sandbox"
        );
        assert!(expected.is_dir(), "{key} directory must exist");
    }
    #[cfg(windows)]
    for key in ["SystemRoot", "ComSpec", "PATH"] {
        assert!(
            envs.get(key).is_some_and(|value| !value.is_empty()),
            "missing Windows startup variable {key}"
        );
    }
    let mut cmd_bad = Command::new("dummy");
    let bad_tokens = vec![("DEEPSEEK_API_KEY".to_string(), "must-not-set".to_string())];
    assert!(
        apply_isolated_child_env(
            &mut cmd_bad,
            &workspace_root,
            &dsh_home,
            &[],
            &bad_tokens
        )
        .is_err(),
        "non-grant environment variables must be rejected"
    );

    // 真实启动子进程，确认进程环境只含白名单/临时授权/隔离目录，没有继承父进程秘密。
    let marker = tmp.path().join("child-env.json");
    let script = tmp.path().join("dump-env.mjs");
    let marker_js = serde_json::to_string(&dsh::path_str(&marker)).unwrap();
    fs::write(
        &script,
        format!(
            r#"
import fs from 'node:fs'
const out = {{}}
for (const key of Object.keys(process.env).sort()) out[key] = process.env[key]
fs.writeFileSync({marker_js}, JSON.stringify(out))
process.stdin.resume()
process.stdin.on('data', () => process.exit(0))
"#
        ),
    )
    .unwrap();
    let launcher = match dsh::resolve_launcher(&script.to_string_lossy()) {
        Ok(launcher) => launcher,
        Err(_) => {
            eprintln!("跳过进程环境实测：当前环境没有可用 node");
            return;
        }
    };
    let overlay = tmp.path().join("overlay.json");
    fs::write(&overlay, "[]").unwrap();
    let tokens = vec![
        (
            "VERNIER_MCP_TOKEN".to_string(),
            "grant-root-lifecycle".to_string(),
        ),
        (
            "VERNIER_MCP_TOKEN_ROLE_0".to_string(),
            "grant-role-lifecycle".to_string(),
        ),
    ];
    let rt = Runtime::spawn(
        &launcher,
        workspace,
        &dsh_home,
        &tmp.path(),
        &[],
        &overlay,
        &tokens,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !marker.is_file() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    rt.close();
    let raw = fs::read_to_string(&marker).expect("子进程未启动或未写入环境快照");
    let child_env: HashMap<String, String> = serde_json::from_str(&raw).unwrap();
    for forbidden in [
        "DSH_SESSION_ID",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "DEEPSEEK_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_ACCESS_KEY_ID",
        "VERNIER_DSH_AGENT_TEST_EXECUTABLE",
        "DSH_TOOLS_MODE",
        "DSH_PROFILE",
        "DSH_DESKTOP_DSH_DIR",
        "NODE_OPTIONS",
    ] {
        assert!(
            !child_env.contains_key(forbidden),
            "子进程继承了不应存在的环境变量：{forbidden}"
        );
    }
    assert_eq!(
        child_env
            .keys()
            .filter(|key| key.starts_with("VERNIER_"))
            .count(),
        2,
        "仅允许显式临时 grant 环境变量"
    );
    assert_eq!(
        child_env.get("VERNIER_MCP_TOKEN").map(String::as_str),
        Some("grant-root-lifecycle")
    );
    assert_eq!(
        child_env
            .get("VERNIER_MCP_TOKEN_ROLE_0")
            .map(String::as_str),
        Some("grant-role-lifecycle")
    );
    assert_eq!(
        PathBuf::from(child_env.get("DSH_HOME").unwrap()),
        dsh_home,
        "子进程 DSH_HOME 必须保持隔离，不能继承真实用户 DSH_HOME"
    );
    assert!(
        !child_env
            .get("USERPROFILE")
            .is_some_and(|value| Some(PathBuf::from(value)) == std::env::var_os("USERPROFILE").map(PathBuf::from)),
        "USERPROFILE 不能指向真实用户目录"
    );
    assert!(
        PathBuf::from(child_env.get("USERPROFILE").unwrap()).starts_with(workspace_root.join("sandbox")),
        "USERPROFILE 必须位于本轮私有沙盒"
    );
    assert!(child_env.contains_key("DSH_TELEMETRY_DISABLED"));
    assert!(child_env.contains_key("DSH_PERMISSION_MODE"));
    #[cfg(windows)]
    for key in ["SystemRoot", "ComSpec", "PATH"] {
        assert!(
            child_env.get(key).is_some_and(|value| !value.is_empty()),
            "子进程缺少 Windows 启动变量 {key}"
        );
    }
}

#[test]
fn skill_is_readonly_independent_role_mount_without_expanding_tool_permissions() {
    let tmp = TempDir::new("skill-role");
    let library = Library::new(tmp.path().join("agent"));
    library
        .save_raw(
            Kind::Skill,
            "role-method",
            "---\nname: role-method\ndescription: \"只读方法论\"\ntools: [\"factors\"]\nsubagents: [\"evil\"]\n---\n只读方法正文\n",
        )
        .unwrap();
    library
        .save(&role_asset("role-with-skill", &["strategies"], &["role-method"], &[], None))
        .unwrap();
    library
        .save(&assistant_asset(&["strategies"], &[], &["role-with-skill"]))
        .unwrap();
    let cfg = security_config();
    let safe: HashSet<String> = agent_mcp::tool_names().into_iter().collect();
    let resolved = resolve_assets(&cfg, &library, &safe, "default").unwrap();
    assert_eq!(resolved.tools, vec!["strategies".to_string()]);
    assert!(resolved.skills.is_empty(), "父级未选择技能");
    assert_eq!(resolved.roles.len(), 1);
    let role = &resolved.roles[0];
    assert_eq!(
        role.tools,
        vec!["strategies".to_string()],
        "技能 frontmatter 不得扩大角色 MCP 工具权限"
    );
    assert_eq!(role.skills.len(), 1);
    assert_eq!(role.skills[0].id, "role-method");
    let (_, role_public) = role.expected_public_tools();
    assert!(role_public.contains(&"skill".to_string()));
    assert!(role_public.contains(&public_tool_name("strategies")));
    assert!(!role_public.contains(&public_tool_name("factors")));
    assert!(!role_public.iter().any(|name| name.contains("shell") || name.contains("fs")));
    let (_, root_public) = resolved.root_spec().expected_public_tools();
    assert!(
        !root_public.contains(&"skill".to_string()),
        "父级未挂载技能时不应被角色技能扩大"
    );
    assert!(root_public.contains(&delegate_tool_name("role-with-skill")));

    let workspace = TempWorkspace::create().unwrap();
    let root = resolved.root_spec();
    let prepared = prepare_workspace(
        &workspace,
        &library,
        &root,
        &resolved.roles,
        "http://127.0.0.1:4567/mcp",
        "skill-role-sid",
        &tmp.path(),
        None,
    )
    .unwrap();
    let overlay_text = fs::read_to_string(&prepared.overlay).unwrap();
    let rows: Value = serde_json::from_str(&overlay_text).unwrap();
    let rows = rows.as_array().unwrap();
    let flat: Vec<&Value> = rows
        .iter()
        .flat_map(|row| {
            row.get("insert")
                .and_then(Value::as_array)
                .map(|items| items.iter().collect::<Vec<_>>())
                .unwrap_or_else(|| vec![row])
        })
        .collect();
    let role_preset = flat
        .iter()
        .copied()
        .find(|row| {
            row.get("id").and_then(Value::as_str)
                == Some(&format!("preset-{}", role.preset_id))
        })
        .expect("role preset missing");
    let role_plugins = role_preset
        .pointer("/config/plugins")
        .and_then(Value::as_array)
        .unwrap();
    let role_names: Vec<&str> = role_plugins
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str))
        .collect();
    assert!(role_names.contains(&"@deepseek-ai/dsh-skill-filesystem"));
    assert!(role_names.contains(&"@deepseek-ai/dsh-tool-skill"));
    assert!(!role_names.iter().any(|name| {
        name.contains("dsh-tool-fs")
            || name.contains("dsh-tool-bash")
            || name.contains("dsh-tool-pwsh")
            || name.contains("dsh-tool-web")
    }));
    let skill_provider = role_plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some("@deepseek-ai/dsh-skill-filesystem"))
        .unwrap();
    assert_eq!(
        skill_provider
            .pointer("/config/includeDefaultRoots")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        skill_provider
            .pointer("/config/customSkillDirs/0")
            .and_then(Value::as_str),
        Some(dsh::path_str(&workspace.root().join("skills-role-0")).as_str())
    );
    let bridge = flat
        .iter()
        .copied()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(BRIDGE_ROW_ID))
        .unwrap();
    let specs = bridge
        .pointer("/config/roleSpecs")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(
        bridge
            .pointer("/config/expectedModel/provider")
            .and_then(Value::as_str),
        Some(root.model.provider.as_str())
    );
    assert_eq!(
        bridge
            .pointer("/config/expectedModel/model")
            .and_then(Value::as_str),
        Some(root.model.model.as_str())
    );
    let default_model = rows
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some("agent-default-model"))
        .expect("agent-default-model missing in overlay");
    assert_eq!(
        default_model
            .pointer("/config/provider")
            .and_then(Value::as_str),
        Some(root.model.provider.as_str())
    );
    assert_eq!(
        default_model
            .pointer("/config/model")
            .and_then(Value::as_str),
        Some(root.model.model.as_str())
    );
    for disabled_id in ["web", "web-search-deepseek", "web-deepseek-api", "llm-deepseek"] {
        let row = rows
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(disabled_id))
            .unwrap_or_else(|| panic!("missing disabled row {disabled_id}"));
        assert_eq!(row.get("disabled").and_then(Value::as_bool), Some(true));
    }
    assert_eq!(specs.len(), 1);
    assert_eq!(
        specs[0].get("presetId").and_then(Value::as_str),
        Some(role.preset_id.as_str())
    );
    let tools: Vec<&str> = specs[0]
        .get("expectedTools")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut expected = tools.clone();
    expected.sort();
    assert_eq!(expected, tools);
    assert_eq!(tools.len(), 2);
    assert!(tools.contains(&"skill"));
    assert!(tools.contains(&public_tool_name("strategies").as_str()));
    assert!(!overlay_text.contains("只读方法正文"));
}

#[test]
fn bridge_verifies_delegated_roles_cancels_orphans_and_suppresses_output() {
    let tmp = TempDir::new("bridge-security");
    let root_dir = tmp.path();
    fs::write(root_dir.join("bridge.mjs"), BRIDGE_MJS).unwrap();
    let runner = root_dir.join("bridge-security-test.mjs");
    let runner_source = r#"
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { apply } from './bridge.mjs'

const rootDir = process.cwd()
const controlDir = path.join(rootDir, 'control')
fs.mkdirSync(controlDir, { recursive: true })

const originalWrite = process.stdout.write.bind(process.stdout)
let captured = ''
process.stdout.write = (chunk) => {
  captured += String(chunk)
  return true
}
function events() {
  return captured.split('\n').filter(Boolean).map((line) => JSON.parse(line))
}
function clearEvents() { captured = '' }

const agents = new Map()
const toolsByAgent = new Map()
const handlers = new Map()
const disposers = []
let interrupts = []
let drainCalls = []

function makeAgent(sid, header, model) {
  return {
    id: sid,
    session: { id: sid, header },
    model: { current: () => model },
    cancelCalls: [],
    cancel(cause, opts) { this.cancelCalls.push([cause, opts]) },
  }
}
function registerAgent(agent, tools) {
  agents.set(agent.session.id, agent)
  toolsByAgent.set(agent.session.id, tools)
}
const ctx = {
  on(name, fn) {
    if (!handlers.has(name)) handlers.set(name, [])
    handlers.get(name).push(fn)
  },
  effect(fn) {
    const dispose = fn()
    if (typeof dispose === 'function') disposers.push(dispose)
  },
  get(name) {
    if (name === 'subagents') {
      return {
        interrupt(id, authority) { interrupts.push([id, authority]) },
        drainDescendants(roots) {
          drainCalls.push(roots.map((root) => root.id))
          return Promise.resolve()
        },
      }
    }
    return undefined
  },
  agents: {
    get(id) { return agents.get(id) },
    list() { return [...agents.values()] },
  },
  tools: {
    getAll(agent) {
      const names = toolsByAgent.get(agent.session.id)
      return names ? names.map((name) => ({ name })) : undefined
    },
  },
}
async function fireCreated(agent) {
  for (const fn of handlers.get('agent/created') || []) {
    await fn({ agent, source: 'startup' })
  }
}
function fireStream(sessionId, text) {
  for (const fn of handlers.get('agent/assistant-stream') || []) {
    fn({
      agent: { session: { id: sessionId } },
      frame: { type: 'chunk', chunk: { type: 'text-delta', text } },
    })
  }
}

const roleMarket = {
  id: 'market',
  presetId: 'vernier-role-market',
  expectedTools: ['mcp__vernier__quote', 'subagent_helper', 'skill'],
  expectedModel: { provider: 'deepseek-account', model: 'deepseek-flash' },
}
const roleHelper = {
  id: 'helper',
  presetId: 'vernier-role-helper',
  expectedTools: ['mcp__vernier__quote'],
  expectedModel: { provider: 'deepseek-account', model: 'deepseek-flash' },
}
apply(ctx, {
  controlDir,
  sessionId: 'root-1',
  cwd: rootDir,
  mode: 'chat',
  expectedModel: { provider: 'deepseek-account', model: 'deepseek-flash' },
  roleSpecs: [roleMarket, roleHelper],
})

const modelFlash = { provider: 'deepseek-account', model: 'deepseek-flash' }
const modelPro = { provider: 'deepseek-account', model: 'deepseek-v4-pro' }
const rootTools = ['mcp__vernier__quote', 'subagent_market']
const rootAgent = makeAgent('root-1', { id: 'root-1' }, modelFlash)
registerAgent(rootAgent, rootTools)
await fireCreated(rootAgent)
let evs = events()
const rootEvent = evs.find((e) => e.method === 'vernier/agent' && e.params.sessionId === 'root-1')
assert(rootEvent, 'root verification event missing')
assert.deepEqual(rootEvent.params.tools, ['mcp__vernier__quote', 'subagent_market'])
assert.equal(rootEvent.params.model.provider, 'deepseek-account')
clearEvents()

// 根代理缺失模型或模型不匹配均必须在创建期（提示前） fail-closed 拒绝。
const rootNullModel = makeAgent('root-1', { id: 'root-1' }, null)
toolsByAgent.set('root-1', rootTools)
await assert.rejects(() => fireCreated(rootNullModel), /主控模型不可用/)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.sessionId === 'root-1' && e.params.error === 'model-unavailable'))
clearEvents()

const rootBadModel = makeAgent('root-1', { id: 'root-1' }, modelPro)
toolsByAgent.set('root-1', rootTools)
await assert.rejects(() => fireCreated(rootBadModel), /主控模型隔离校验失败/)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.sessionId === 'root-1' && e.params.error === 'model-mismatch'))
clearEvents()

// 恢复合法根代理供后续子代理测试。
registerAgent(rootAgent, rootTools)
clearEvents()

// 未提供 expectedModel 配置时根代理也必须 fail-closed 拒绝。
const noExpectedHandlers = []
const noExpectedCtx = {
  on(event, fn) { if (event === 'agent/created') noExpectedHandlers.push(fn) },
  get() { return undefined },
  effect() {},
  agents: ctx.agents,
  tools: ctx.tools,
}
apply(noExpectedCtx, {
  controlDir,
  sessionId: 'root-no-exp',
  cwd: rootDir,
  mode: 'chat',
  roleSpecs: [],
})
const rootNoExp = makeAgent('root-no-exp', { id: 'root-no-exp' }, modelFlash)
registerAgent(rootNoExp, rootTools)
await assert.rejects(() => noExpectedHandlers[0]({ agent: rootNoExp }), /主控预期模型缺失/)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.sessionId === 'root-no-exp' && e.params.error === 'model-expected-missing'))
agents.delete('root-no-exp')
toolsByAgent.delete('root-no-exp')
clearEvents()

// 子代理可以独立挂载只读技能（父级没有 skill），且技能不扩大 MCP/FS 权限。
const roleTools = ['mcp__vernier__quote', 'subagent_helper', 'skill']
const childAgent = makeAgent(
  'child-1',
  { id: 'child-1', origin: 'subagent', parentSession: 'root-1', agentPreset: 'vernier-role-market' },
  modelFlash,
)
registerAgent(childAgent, roleTools)
await fireCreated(childAgent)
evs = events()
const childEvent = evs.find((e) => e.method === 'vernier/agent' && e.params.sessionId === 'child-1')
assert(childEvent && childEvent.params.roleId === 'market' && !childEvent.params.error, 'child verification failed')
clearEvents()

const helperAgent = makeAgent(
  'child-2',
  { id: 'child-2', origin: 'subagent', parentSession: 'child-1', agentPreset: 'vernier-role-helper' },
  modelFlash,
)
registerAgent(helperAgent, ['mcp__vernier__quote'])
await fireCreated(helperAgent)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.sessionId === 'child-2' && e.params.roleId === 'helper'))
clearEvents()

// 额外工具在创建期（提示前）拒绝。
const badTools = makeAgent(
  'child-bad-tools',
  { id: 'child-bad-tools', origin: 'subagent', parentSession: 'root-1', agentPreset: 'vernier-role-market' },
  modelFlash,
)
toolsByAgent.set('child-bad-tools', [...roleTools, 'shell'])
await assert.rejects(() => fireCreated(badTools), /工具隔离/)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.error === 'tools-mismatch'))
clearEvents()

// 错误模型在创建期拒绝。
const badModel = makeAgent(
  'child-bad-model',
  { id: 'child-bad-model', origin: 'subagent', parentSession: 'root-1', agentPreset: 'vernier-role-market' },
  modelPro,
)
toolsByAgent.set('child-bad-model', roleTools)
await assert.rejects(() => fireCreated(badModel), /模型隔离/)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.error === 'model-mismatch'))
clearEvents()

// 未授权预设拒绝。
const unknownPreset = makeAgent(
  'child-unknown',
  { id: 'child-unknown', origin: 'subagent', parentSession: 'root-1', agentPreset: 'vernier-role-evil' },
  modelFlash,
)
toolsByAgent.set('child-unknown', ['mcp__vernier__quote'])
await assert.rejects(() => fireCreated(unknownPreset), /未授权/)
clearEvents()

// 角色 MCP 工具超出父级实际工具时拒绝（即使等于角色快照）。
const limitedParent = makeAgent('parent-limited', { id: 'parent-limited' }, modelFlash)
registerAgent(limitedParent, ['mcp__vernier__factors'])
const overreach = makeAgent(
  'child-overreach',
  { id: 'child-overreach', origin: 'subagent', parentSession: 'parent-limited', agentPreset: 'vernier-role-helper' },
  modelFlash,
)
toolsByAgent.set('child-overreach', ['mcp__vernier__quote'])
await assert.rejects(() => fireCreated(overreach), /超出父级授权/)
assert(events().some((e) => e.method === 'vernier/agent' && e.params.error === 'tools-exceed-parent'))
clearEvents()

// 根代理丢失时仍清理后代，并且在取消后不再输出 UI 增量。
agents.delete('root-1')
for (const agent of agents.values()) agent.cancelCalls = []
interrupts = []
fireStream('root-1', 'before-cancel')
clearEvents()
fs.writeFileSync(path.join(controlDir, 'root-1.stop'), 'stop')
await new Promise((resolve) => setTimeout(resolve, 250))
assert(interrupts.some(([id]) => id === 'child-1'), 'root 丢失后 child-1 未被中断')
assert(interrupts.some(([id]) => id === 'child-2'), 'root 丢失后 child-2 未被中断')
assert(agents.get('child-1').cancelCalls.length > 0, 'root 丢失后 child-1 未被取消')
assert(agents.get('child-2').cancelCalls.length > 0, 'root 丢失后 child-2 未被取消')
fireStream('root-1', 'after-cancel-must-not-emit')
assert(!events().some((e) => e.method === 'vernier/delta'), '取消后不应继续输出 delta')

for (const dispose of disposers) dispose()
originalWrite(JSON.stringify({ ok: true }) + '\n')
"#;
    fs::write(&runner, runner_source).unwrap();
    let launcher = match dsh::resolve_launcher(&runner.to_string_lossy()) {
        Ok(launcher) => launcher,
        Err(_) => {
            eprintln!("跳过 bridge 安全测试：当前环境没有可用 node");
            return;
        }
    };
    let output = Command::new(&launcher.program)
        .arg(&runner)
        .current_dir(&root_dir)
        .stdin(Stdio::null())
        .output()
        .expect("启动 node bridge 测试失败");
    assert!(
        output.status.success(),
        "bridge 安全测试失败：stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\"ok\":true"), "unexpected stdout: {stdout}");
    assert!(root_dir.join("control").is_dir());
}
