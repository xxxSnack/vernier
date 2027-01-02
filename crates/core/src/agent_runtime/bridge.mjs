// Vernier-owned temporary Cordis bridge for isolated DSH agent-runtime sessions.
// Written into a unique private temp directory per call; never stored in DSH_HOME.
// Only stdio JSON lines are used. No credentials, headers or configuration are emitted.
import { readdirSync, readFileSync, unlinkSync } from 'node:fs'
import { randomUUID } from 'node:crypto'

export const name = 'vernier-agent-runtime'
export const inject = ['agents', 'tools']

function emit(method, params) {
  try {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n')
  } catch {
    // Never break the host event loop.
  }
}

function safeError(error) {
  let text = String(error && error.message !== undefined ? error.message : error)
  text = text.replace(/[\r\n\t]+/g, ' ').trim()
  text = text.replace(/((?:api[_-]?key|token|secret|authorization|bearer)\s*[:=]\s*)\S+/gi, '$1[redacted]')
  return text.slice(0, 240)
}

function toolNames(ctx, agent) {
  try {
    const defs = ctx.tools.getAll(agent)
    if (!Array.isArray(defs)) return null
    const names = []
    for (const def of defs) {
      if (def && typeof def.name === 'string' && def.name) names.push(def.name)
    }
    names.sort()
    return names
  } catch {
    return null
  }
}

function modelOf(agent) {
  try {
    const current = agent && agent.model && typeof agent.model.current === 'function'
      ? agent.model.current()
      : undefined
    if (!current || typeof current !== 'object') return null
    const out = { provider: String(current.provider || ''), model: String(current.model || '') }
    if (typeof current.reasoningEffort === 'string' && current.reasoningEffort) {
      out.reasoningEffort = current.reasoningEffort
    }
    return out
  } catch {
    return null
  }
}

function sameTools(actual, expected) {
  if (!Array.isArray(actual) || !Array.isArray(expected)) return false
  if (actual.length !== expected.length) return false
  const want = expected.slice().sort()
  for (let i = 0; i < actual.length; i++) {
    if (actual[i] !== want[i]) return false
  }
  return true
}

function normalizeExpectedModel(raw) {
  if (!raw || typeof raw !== 'object') return null
  const provider = typeof raw.provider === 'string' ? raw.provider.trim() : ''
  const model = typeof raw.model === 'string' ? raw.model.trim() : ''
  if (!provider || !model) return null
  const out = { provider, model }
  if (typeof raw.reasoningEffort === 'string' && raw.reasoningEffort.trim()) {
    out.reasoningEffort = raw.reasoningEffort.trim()
  }
  return out
}

function sameModel(actual, expected) {
  if (!actual || !expected) return false
  if (String(actual.provider || '') !== String(expected.provider || '')) return false
  if (String(actual.model || '') !== String(expected.model || '')) return false
  const actualEffort = typeof actual.reasoningEffort === 'string' ? actual.reasoningEffort : ''
  const expectedEffort = typeof expected.reasoningEffort === 'string' ? expected.reasoningEffort : ''
  return actualEffort === expectedEffort
}

function normalizeRoleSpec(raw) {
  if (!raw || typeof raw !== 'object') return null
  const id = typeof raw.id === 'string' ? raw.id.trim() : ''
  const presetId = typeof raw.presetId === 'string' ? raw.presetId.trim() : ''
  const prompt = typeof raw.prompt === 'string' ? raw.prompt : ''
  if (!id || !presetId || !prompt.trim()) return null
  if (!/^[A-Za-z0-9_.-]{1,64}$/.test(id)) return null
  if (!/^[A-Za-z0-9_.-]{1,96}$/.test(presetId)) return null
  if (!Array.isArray(raw.expectedTools)) return null
  const expectedTools = []
  for (const name of raw.expectedTools) {
    if (typeof name !== 'string' || !name) return null
    expectedTools.push(name)
  }
  expectedTools.sort()
  const model = raw.expectedModel
  if (!model || typeof model !== 'object') return null
  const expectedModel = {
    provider: String(model.provider || ''),
    model: String(model.model || ''),
  }
  if (!expectedModel.provider || !expectedModel.model) return null
  if (typeof model.reasoningEffort === 'string' && model.reasoningEffort) {
    expectedModel.reasoningEffort = model.reasoningEffort
  }
  return {
    id,
    name: typeof raw.name === 'string' && raw.name ? raw.name : id,
    presetId,
    prompt,
    expectedTools,
    expectedModel,
  }
}

function normalizeVerifySpec(raw) {
  if (!raw || typeof raw !== 'object') return null
  const id = typeof raw.id === 'string' ? raw.id.trim() : ''
  const presetId = typeof raw.presetId === 'string' ? raw.presetId.trim() : ''
  if (!id || !presetId) return null
  if (!/^[A-Za-z0-9_.-]{1,64}$/.test(id)) return null
  if (!/^[A-Za-z0-9_.-]{1,96}$/.test(presetId)) return null
  if (!Array.isArray(raw.expectedTools)) return null
  const expectedTools = []
  for (const name of raw.expectedTools) {
    if (typeof name !== 'string' || !/^[A-Za-z0-9_.-]{1,128}$/.test(name)) return null
    expectedTools.push(name)
  }
  expectedTools.sort()
  const model = raw.expectedModel
  if (!model || typeof model !== 'object') return null
  const expectedModel = {
    provider: String(model.provider || ''),
    model: String(model.model || ''),
  }
  if (!expectedModel.provider || !expectedModel.model) return null
  if (typeof model.reasoningEffort === 'string' && model.reasoningEffort) {
    expectedModel.reasoningEffort = model.reasoningEffort
  }
  return { id, presetId, expectedTools, expectedModel }
}

function sessionHeaderOf(agent) {
  try {
    const header = agent && agent.session && agent.session.header
    return header && typeof header === 'object' ? header : null
  } catch {
    return null
  }
}

function isExplicitRoleTool(name) {
  return name === 'skill' || name.startsWith('subagent_')
}

export function apply(ctx, config = {}) {
  const controlDir = typeof config.controlDir === 'string' ? config.controlDir : ''
  const rootSessionId = typeof config.sessionId === 'string' ? config.sessionId : ''
  const mode = config.mode === 'team' ? 'team' : 'chat'
  const cwd = typeof config.cwd === 'string' && config.cwd ? config.cwd : process.cwd()
  const rawTeamRoles = Array.isArray(config.roles) ? config.roles : []
  const expectedRootModel = normalizeExpectedModel(config.expectedModel)
  const verifySpecs = new Map()
  const ambiguousPresets = new Set()
  for (const raw of Array.isArray(config.roleSpecs) ? config.roleSpecs : []) {
    const spec = normalizeVerifySpec(raw)
    if (!spec) continue
    if (verifySpecs.has(spec.presetId) || ambiguousPresets.has(spec.presetId)) {
      verifySpecs.delete(spec.presetId)
      ambiguousPresets.add(spec.presetId)
      continue
    }
    verifySpecs.set(spec.presetId, spec)
  }
  const cancelled = new Set()
  const stopStates = new Map()
  const RETRY_WINDOW_MS = 10000
  const team = {
    started: false,
    stopped: false,
    roles: new Map(),
  }

  function rootCancelled() {
    return !!(rootSessionId && cancelled.has(rootSessionId))
  }

  function stopRequested() {
    return rootCancelled() || (mode === 'team' && team.stopped)
  }

  // Publish and verify actual tools/model for every created agent. Root metadata is
  // consumed by Rust before sending the prompt; non-root agents are only admitted
  // for pre-authorized role presets and rejected (before any prompt) on mismatch.
  ctx.on('agent/created', async ({ agent }) => {
    let sid = ''
    try {
      sid = agent && agent.session && agent.session.id != null ? String(agent.session.id) : ''
    } catch {
      return
    }
    if (!sid) return
    if (rootSessionId && sid === rootSessionId) {
      let names
      try {
        names = toolNames(ctx, agent)
      } catch {
        emit('vernier/agent', { sessionId: sid, error: 'tools-unavailable' })
        throw new Error('主控工具不可用')
      }
      if (names === null) {
        emit('vernier/agent', { sessionId: sid, error: 'tools-unavailable' })
        throw new Error('主控工具不可用')
      }
      if (!expectedRootModel) {
        emit('vernier/agent', { sessionId: sid, error: 'model-expected-missing' })
        throw new Error('主控预期模型缺失')
      }
      const model = modelOf(agent)
      if (!model || !model.provider || !model.model) {
        emit('vernier/agent', { sessionId: sid, error: 'model-unavailable' })
        throw new Error('主控模型不可用')
      }
      if (!sameModel(model, expectedRootModel)) {
        emit('vernier/agent', { sessionId: sid, error: 'model-mismatch', model })
        throw new Error('主控模型隔离校验失败')
      }
      emit('vernier/agent', { sessionId: sid, tools: names, model })
      return
    }
    if (stopRequested() || cancelled.has(sid)) {
      throw new Error('请求已取消')
    }
    const header = sessionHeaderOf(agent)
    const presetId = header && typeof header.agentPreset === 'string' ? header.agentPreset : ''
    const spec = presetId ? verifySpecs.get(presetId) : undefined
    if (!spec) {
      emit('vernier/agent', { sessionId: sid, error: 'role-preset-unavailable' })
      throw new Error('子代理角色预设未授权')
    }
    const names = toolNames(ctx, agent)
    if (names === null) {
      emit('vernier/agent', { sessionId: sid, error: 'tools-unavailable' })
      throw new Error('子代理工具不可用')
    }
    if (!sameTools(names, spec.expectedTools)) {
      emit('vernier/agent', { sessionId: sid, error: 'tools-mismatch' })
      throw new Error('子代理工具隔离校验失败')
    }
    const actualModel = modelOf(agent)
    if (!sameModel(actualModel, spec.expectedModel)) {
      emit('vernier/agent', { sessionId: sid, error: 'model-mismatch' })
      throw new Error('子代理模型隔离校验失败')
    }
    const parentId = header && header.parentSession !== undefined && header.parentSession !== null
      ? String(header.parentSession)
      : ''
    let parent
    try {
      parent = parentId ? ctx.agents.get(parentId) : undefined
    } catch {
      parent = undefined
    }
    if (!parent) {
      emit('vernier/agent', { sessionId: sid, error: 'parent-unavailable' })
      throw new Error('子代理父级不可用')
    }
    const parentTools = toolNames(ctx, parent)
    if (parentTools === null) {
      emit('vernier/agent', { sessionId: sid, error: 'parent-tools-unavailable' })
      throw new Error('子代理父级工具清单不可用')
    }
    for (const name of names) {
      if (isExplicitRoleTool(name)) continue
      if (!parentTools.includes(name)) {
        emit('vernier/agent', { sessionId: sid, error: 'tools-exceed-parent' })
        throw new Error('子代理工具超出父级授权')
      }
    }
    emit('vernier/agent', {
      sessionId: sid,
      roleId: spec.id,
      tools: names,
      model: actualModel || null,
    })
  }, { global: true })

  ctx.on('agent/assistant-stream', ({ agent, frame }) => {
    try {
      const sessionId = agent && agent.session && agent.session.id != null ? String(agent.session.id) : ''
      if (!sessionId) return
      if (rootSessionId && sessionId !== rootSessionId) return
      if (cancelled.has(sessionId) || stopRequested()) return
      if (frame && frame.type === 'chunk' && frame.chunk && frame.chunk.type === 'text-delta' && typeof frame.chunk.text === 'string') {
        emit('vernier/delta', { sessionId, text: frame.chunk.text })
      }
    } catch {
      // Never break the host stream listener.
    }
  }, { global: true })

  function emitRoleFailed(state, error) {
    if (!state || state.terminalEmitted) return
    state.terminalEmitted = true
    const payload = { roleId: state.spec.id, error: safeError(error) }
    if (state.sessionId) payload.sessionId = state.sessionId
    emit('vernier/team-role-failed', payload)
  }

  async function disposeState(state) {
    const handle = state && state.handle
    if (state) state.handle = null
    if (!handle || typeof handle.dispose !== 'function') return
    try {
      await handle.dispose()
    } catch {
      // Best-effort cleanup after cancellation/completion.
    }
  }

  function stopTeam() {
    team.stopped = true
    for (const state of team.roles.values()) {
      if (state.cancelled) continue
      state.cancelled = true
      state.aborted = true
      state.terminalEmitted = true
      if (state.agent && typeof state.agent.cancel === 'function') {
        try {
          state.agent.cancel({ kind: 'user' })
        } catch {
          // Agent may already be idle or disposed.
        }
      }
      if (state.handle) void disposeState(state)
    }
  }

  async function createRole(state) {
    if (team.stopped || rootCancelled() || state.aborted) {
      state.status = 'done'
      return
    }
    try {
      const presets = typeof ctx.get === 'function' ? ctx.get('agentPresets') : undefined
      if (!presets || typeof presets.mount !== 'function') {
        throw new Error('agent-presets service unavailable')
      }
      const sid = randomUUID()
      state.sessionId = sid
      const model = state.spec.expectedModel
      const agentOptions = { provider: model.provider, model: model.model }
      if (model.reasoningEffort) agentOptions.reasoningEffort = model.reasoningEffort
      const handle = await ctx.agents.create({
        sessionId: sid,
        meta: {
          cwd,
          parentSession: rootSessionId,
          origin: 'subagent',
          delegationDepth: 1,
          agentPreset: state.spec.presetId,
        },
        agentOptions,
        setup: async (agentCtx) => {
          await presets.mount(agentCtx, state.spec.presetId)
        },
      })
      state.handle = handle
      state.agent = handle && handle.agent ? handle.agent : null
      if (team.stopped || rootCancelled() || state.aborted || cancelled.has(sid)) {
        state.status = 'done'
        try {
          state.agent?.cancel?.({ kind: 'user' })
        } catch {
          // Ignore cancellation races.
        }
        await disposeState(state)
        return
      }
      const tools = toolNames(ctx, state.agent)
      const actualModel = modelOf(state.agent)
      state.tools = tools
      state.model = actualModel
      emit('vernier/team-role', {
        roleId: state.spec.id,
        sessionId: sid,
        tools: Array.isArray(tools) ? tools : [],
        model: actualModel || null,
      })
      const toolsOk = Array.isArray(tools) && sameTools(tools, state.spec.expectedTools)
      const modelOk = sameModel(actualModel, state.spec.expectedModel)
      if (!toolsOk || !modelOk) {
        state.status = 'failed'
        emitRoleFailed(state, !toolsOk ? '角色工具隔离校验失败' : '角色模型隔离校验失败')
        await disposeState(state)
        return
      }
      state.status = 'ready'
      state.verified = true
    } catch (error) {
      state.status = 'failed'
      emitRoleFailed(state, error)
      await disposeState(state)
    }
  }

  function startTeam() {
    if (mode !== 'team' || team.started) return
    if (team.stopped || rootCancelled()) {
      team.started = true
      team.stopped = true
      return
    }
    team.started = true
    for (const raw of rawTeamRoles) {
      const spec = normalizeRoleSpec(raw)
      if (!spec) {
        const id = raw && typeof raw.id === 'string' ? raw.id.trim() : ''
        if (id) emit('vernier/team-role-failed', { roleId: id, error: '角色配置无效' })
        continue
      }
      if (team.roles.has(spec.id)) continue
      const state = {
        spec,
        status: 'creating',
        handle: null,
        agent: null,
        sessionId: null,
        verified: false,
        aborted: false,
        cancelled: false,
        terminalEmitted: false,
      }
      team.roles.set(spec.id, state)
      void createRole(state)
    }
  }

  function promptRole(roleId, sessionId) {
    if (mode !== 'team' || team.stopped || rootCancelled()) return
    const state = team.roles.get(roleId)
    if (!state || state.status !== 'ready' || !state.verified) return
    if (state.sessionId !== sessionId || state.aborted || state.cancelled) return
    state.status = 'prompted'
    const agent = state.agent
    try {
      if (!agent || typeof agent.followup !== 'function') {
        throw new Error('agent followup unavailable')
      }
      const maybe = agent.followup({
        id: randomUUID(),
        role: 'user',
        content: [{ type: 'text', text: state.spec.prompt }],
        source: { kind: 'user' },
      })
      if (maybe && typeof maybe.then === 'function') {
        maybe.catch((error) => {
          state.status = 'failed'
          emitRoleFailed(state, error)
          void disposeState(state)
        })
      }
      Promise.resolve()
        .then(async () => {
          try {
            if (typeof agent.whenIdle === 'function') await agent.whenIdle()
          } catch {
            // Terminal status comes from session events; keep the handle until stop.
          }
          // Keep the role agent resident until the process is torn down so that
          // delegated descendants (tool-subagent) can deliver results in later turns.
          if (state.status === 'prompted') state.status = 'done'
        })
        .catch(() => {})
    } catch (error) {
      state.status = 'failed'
      emitRoleFailed(state, error)
      void disposeState(state)
    }
  }

  function abortRole(roleId, sessionId) {
    if (mode !== 'team') return
    const state = team.roles.get(roleId)
    if (!state) return
    if (state.sessionId && sessionId && state.sessionId !== sessionId) return
    state.aborted = true
    if (!state.terminalEmitted) state.terminalEmitted = true
    if (state.status === 'creating' || state.status === 'ready' || state.status === 'prompted') {
      state.status = 'failed'
      if (state.agent && typeof state.agent.cancel === 'function') {
        try {
          state.agent.cancel({ kind: 'user' })
        } catch {
          // Ignore cancellation races.
        }
      }
      if (state.handle) void disposeState(state)
    }
  }

  function findRootAgent() {
    if (!rootSessionId) return undefined
    try {
      return ctx.agents.get(rootSessionId)
    } catch {
      return undefined
    }
  }

  function descendantAgents(rootId) {
    const result = new Map()
    let agents = []
    try {
      agents = ctx.agents.list()
    } catch {
      return result
    }
    if (!Array.isArray(agents)) return result
    const byParent = new Map()
    for (const agent of agents) {
      try {
        const id = agent && agent.session && agent.session.id != null ? String(agent.session.id) : ''
        if (!id) continue
        const parent = agent.session.header && agent.session.header.parentSession !== undefined
          ? String(agent.session.header.parentSession)
          : ''
        if (!parent) continue
        if (!byParent.has(parent)) byParent.set(parent, [])
        byParent.get(parent).push({ id, agent })
      } catch {
        // Skip malformed host agent entries.
      }
    }
    const queue = [rootId]
    const seen = new Set([rootId])
    while (queue.length > 0) {
      const parent = queue.shift()
      for (const entry of byParent.get(parent) || []) {
        if (seen.has(entry.id)) continue
        seen.add(entry.id)
        result.set(entry.id, entry.agent)
        queue.push(entry.id)
      }
    }
    return result
  }

  function cancelRootTree(rootId, state) {
    const root = findRootAgent()
    if (root && !state.cancelledIds.has(rootId)) {
      state.cancelledIds.add(rootId)
      try {
        if (typeof root.cancel === 'function') root.cancel({ kind: 'user' })
      } catch {
        // Root may already be idle or disposed.
      }
    }
    const descendants = descendantAgents(rootId)
    for (const [id, agent] of descendants) {
      state.cancelledIds.add(id)
      try {
        const subagents = typeof ctx.get === 'function' ? ctx.get('subagents') : undefined
        if (subagents && typeof subagents.interrupt === 'function') {
          subagents.interrupt(id, { kind: 'user' })
        }
      } catch {
        // Best effort; still cancel the live agent directly below.
      }
      try {
        if (agent && typeof agent.cancel === 'function') {
          agent.cancel({ kind: 'user' }, { keepInbox: true })
        }
      } catch {
        // Ignore cancellation races.
      }
    }
    if (!state.drained) {
      state.drained = true
      try {
        const subagents = typeof ctx.get === 'function' ? ctx.get('subagents') : undefined
        if (subagents && typeof subagents.drainDescendants === 'function') {
          const roots = root ? [root] : [...descendants.values()].filter(Boolean)
          if (roots.length > 0) {
            const pending = subagents.drainDescendants(roots)
            if (pending && typeof pending.then === 'function') pending.catch(() => {})
          }
        }
      } catch {
        // Best-effort subtree teardown.
      }
    }
  }

  function handleCommand(cmd) {
    if (!cmd || typeof cmd !== 'object') return
    if (cmd.op === 'team.start') {
      if (mode === 'team') startTeam()
    } else if (cmd.op === 'team.prompt') {
      if (mode === 'team' && typeof cmd.roleId === 'string' && typeof cmd.sessionId === 'string') {
        promptRole(cmd.roleId, cmd.sessionId)
      }
    } else if (cmd.op === 'team.abort') {
      if (mode === 'team' && typeof cmd.roleId === 'string') {
        abortRole(cmd.roleId, typeof cmd.sessionId === 'string' ? cmd.sessionId : '')
      }
    }
  }

  const tick = () => {
    if (!controlDir) return
    const now = Date.now()
    let names = []
    try {
      names = readdirSync(controlDir)
    } catch {
      return
    }
    for (const file of names) {
      if (!file.endsWith('.stop')) continue
      const sessionId = file.slice(0, -5)
      if (!sessionId || !/^[A-Za-z0-9_-]+$/.test(sessionId)) continue
      try {
        unlinkSync(`${controlDir}/${file}`)
      } catch {
        // Another tick or host cleanup may already have removed it.
      }
      cancelled.add(sessionId)
      while (cancelled.size > 2048) {
        const oldest = cancelled.values().next().value
        cancelled.delete(oldest)
      }
      if (!stopStates.has(sessionId)) {
        stopStates.set(sessionId, {
          firstAt: now,
          lastTry: 0,
          cancelledIds: new Set(),
          drained: false,
        })
      }
      if (mode === 'team' && sessionId === rootSessionId) stopTeam()
    }

    const stopped = rootCancelled() || (mode === 'team' && team.stopped)
    for (const file of names) {
      if (!file.endsWith('.cmd')) continue
      const path = `${controlDir}/${file}`
      let raw
      try {
        raw = readFileSync(path, 'utf8')
      } catch {
        continue
      }
      try {
        unlinkSync(path)
      } catch {
        // Best effort command consumption.
      }
      if (stopped) continue
      let cmd
      try {
        cmd = JSON.parse(raw)
      } catch {
        continue
      }
      handleCommand(cmd)
    }

    for (const [sessionId, state] of stopStates) {
      if (now - state.firstAt > RETRY_WINDOW_MS) {
        stopStates.delete(sessionId)
        continue
      }
      if (now - state.lastTry < 25) continue
      state.lastTry = now
      if (sessionId === rootSessionId) {
        if (mode === 'team') stopTeam()
        cancelRootTree(sessionId, state)
      } else {
        let agent
        try {
          agent = ctx.agents.get(sessionId)
        } catch {
          continue
        }
        if (agent && typeof agent.cancel === 'function') {
          try {
            agent.cancel({ kind: 'user' })
            stopStates.delete(sessionId)
          } catch {
            // Retry until the bounded window expires.
          }
        }
      }
    }
  }

  if (controlDir) {
    try {
      const timer = setInterval(tick, 25)
      timer.unref?.()
      ctx.effect(() => () => clearInterval(timer))
      tick()
    } catch {
      // Best-effort local marker polling.
    }
  }
}
