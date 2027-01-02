// Vernier-owned temporary Cordis bridge. Written to a unique private temp directory
// per DSH child process and deleted on teardown; never persisted to DSH_HOME.
import { readdirSync, unlinkSync } from 'node:fs'

export const name = 'vernier-live'
export const inject = ['agents', 'llm']

function emit(method, params) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n')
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

export function apply(ctx, config = {}) {
  const ctrlDir = typeof config.controlDir === 'string' ? config.controlDir : ''
  const cancelled = new Set()
  const stops = new Map() // sessionId -> { firstAt, lastTry }
  const RETRY_WINDOW_MS = 10000
  const MAX_CANCELLED = 2048

  const tick = () => {
    if (!ctrlDir) return
    const now = Date.now()
    let names = []
    try {
      names = readdirSync(ctrlDir)
    } catch {
      return
    }
    for (const file of names) {
      if (!file.endsWith('.stop')) continue
      const sessionId = file.slice(0, -5)
      if (!sessionId || !/^[A-Za-z0-9_-]+$/.test(sessionId)) continue
      // Consume each marker once so it can never re-trigger cancellations later.
      try {
        unlinkSync(`${ctrlDir}/${file}`)
      } catch {
        // Another tick/host cleanup may already have removed it.
      }
      cancelled.add(sessionId)
      while (cancelled.size > MAX_CANCELLED) {
        const oldest = cancelled.values().next().value
        cancelled.delete(oldest)
      }
      if (!stops.has(sessionId)) {
        stops.set(sessionId, { firstAt: now, lastTry: 0 })
      }
    }
    for (const [sessionId, state] of stops) {
      if (now - state.firstAt > RETRY_WINDOW_MS) {
        stops.delete(sessionId)
        continue
      }
      if (now - state.lastTry < 120) continue
      state.lastTry = now
      let agent
      try {
        agent = ctx.agents.get(sessionId)
      } catch {
        continue
      }
      if (!agent || typeof agent.cancel !== 'function') continue
      try {
        agent.cancel({ kind: 'user' })
      } catch {
        // Agent may be disposing; bounded retry below covers this race.
        continue
      }
      stops.delete(sessionId)
    }
  }

  if (ctrlDir) {
    try {
      const timer = setInterval(tick, 50)
      timer.unref?.()
      ctx.effect(() => () => clearInterval(timer))
      tick()
    } catch {
      // Best-effort marker polling.
    }
  }

  if (config.discover !== true) {
    const expectedModel = normalizeExpectedModel(config.expectedModel)
    ctx.on('agent/created', ({ agent }) => {
      let sessionId = ''
      try {
        sessionId = agent && agent.session && agent.session.id != null ? String(agent.session.id) : ''
      } catch {
        sessionId = ''
      }
      if (!expectedModel) {
        emit('vernier/agent', { sessionId, error: 'model-expected-missing' })
        throw new Error('未指定预期模型，拒绝执行')
      }
      const actualModel = modelOf(agent)
      if (!actualModel || !actualModel.provider || !actualModel.model) {
        emit('vernier/agent', { sessionId, error: 'model-unavailable' })
        throw new Error('无法确认实际模型，拒绝执行')
      }
      if (!sameModel(actualModel, expectedModel)) {
        emit('vernier/agent', { sessionId, error: 'model-mismatch', model: actualModel })
        throw new Error('模型隔离校验失败')
      }
      emit('vernier/agent', { sessionId, model: actualModel })
    }, { global: true })
  }

  ctx.on('agent/assistant-stream', ({ agent, frame }) => {
    try {
      const sessionId = agent?.session?.id != null ? String(agent.session.id) : ''
      if (!sessionId || cancelled.has(sessionId)) return
      if (frame?.type === 'chunk' && frame.chunk?.type === 'text-delta' && typeof frame.chunk.text === 'string') {
        emit('vernier/delta', { sessionId, text: frame.chunk.text })
      }
    } catch {
      // Never break the host stream listener.
    }
  }, { global: true })

  if (config.discover === true) {
    const loader = ctx.get('loader')
    const run = () => setTimeout(() => { void discoverCatalog(ctx) }, 150)
    if (loader && typeof loader.await === 'function') {
      void loader.await().then(run, run)
    } else {
      run()
    }
  }
}

async function withTimeout(promise, ms) {
  let timer
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error('timeout')), ms)
        timer.unref?.()
      }),
    ])
  } finally {
    clearTimeout(timer)
  }
}

async function discoverCatalog(ctx) {
  try {
    const llm = ctx.llm
    const providers = llm.listProviders()
    const models = []
    const providerIds = []
    for (const provider of providers) {
      const pid = String(provider?.id ?? '')
      if (!pid) continue
      providerIds.push(pid)
      let list = []
      try {
        list = await withTimeout(Promise.resolve(llm.listModels(pid)), 20000)
      } catch {
        list = []
      }
      for (const model of list || []) {
        const mid = String(model?.id ?? '')
        if (!mid) continue
        let efforts = []
        try {
          const info = await withTimeout(Promise.resolve(llm.resolveModelInfo(pid, mid)), 20000)
          for (const effort of info?.reasoning?.efforts || []) {
            const id = typeof effort === 'string' ? effort : effort?.id
            if (typeof id === 'string' && id.trim() && !efforts.includes(id)) efforts.push(id)
          }
        } catch {
          // Keep model with empty effort list when metadata lookup fails.
        }
        models.push({ provider: pid, model: mid, supported_efforts: efforts })
      }
    }
    emit('vernier/catalog', { providers: providerIds, models })
  } catch (error) {
    emit('vernier/catalog-error', { message: error instanceof Error ? error.message : String(error) })
  }
}
