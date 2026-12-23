import { spawn, spawnSync, type ChildProcessWithoutNullStreams } from 'node:child_process'
import { existsSync, readdirSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'

export const SIGROK_IPC_VERSION = 1
export const DEFAULT_MAX_TRANSITIONS = 5_000_000
export const DEFAULT_MAX_ANNOTATIONS = 2_500_000
export const DEFAULT_MAX_PYTHON_OUTPUTS = 2_500_000
export const DEFAULT_DECODE_TIMEOUT_MS = 120_000

export interface SigrokChannelDef {
  id: string
  name: string
  desc: string
  optional: boolean
}

export interface SigrokOptionDef {
  id: string
  desc: string
  default: string | number
  values?: (string | number)[]
}

export interface SigrokDecoderInfo {
  id: string
  name: string
  longname: string
  desc: string
  license: string
  inputs: string[]
  outputs: string[]
  tags: string[]
  channels: SigrokChannelDef[]
  optionalChannels: SigrokChannelDef[]
  options: SigrokOptionDef[]
  rows: string[]
  sourceDir?: string
}

export interface SigrokDecoderConfig {
  kind: 'sigrok'
  decoderId: string
  channels: Record<string, number | null>
  options: Record<string, string | number>
  /** When set, this decoder is stacked onto the parent decoder instance's structured frames. */
  parentId?: number | null
}

export interface ProtocolFrame {
  start: number
  end: number
  data: unknown
}

export interface SigrokAnnotation {
  start: number
  end: number
  row: number
  class: number
  text: string
}

export interface SigrokHostStatus {
  available: boolean
  protocolVersion: number
  pythonPath: string | null
  pythonVersion: string | null
  dirs: string[]
  customDir: string | null
  decoders: SigrokDecoderInfo[]
  error: string | null
}

export interface SigrokDecodePayload {
  decoderId: string
  samplerate: number
  totalSamples: number
  initialValue: number | bigint | string
  transitions: Buffer
  channels: Record<string, number | null>
  options: Record<string, string | number>
  maxAnnotations?: number
  maxPythonOutputs?: number
  capturePython?: boolean
  timeoutMs?: number
}

export interface SigrokStackedDecodePayload {
  decoderId: string
  samplerate: number
  totalSamples: number
  frames: ProtocolFrame[]
  options: Record<string, string | number>
  maxAnnotations?: number
  maxPythonOutputs?: number
  capturePython?: boolean
  timeoutMs?: number
}

export interface SigrokDecodeOutcome {
  ok: boolean
  cancelled?: boolean
  rows: SigrokAnnotation[][]
  rowNames?: string[]
  annotationCount: number
  truncated?: boolean
  pythonOutputs?: unknown[][]
  error?: string
}

export interface EngineExternalBridge {
  addExternalDecoder: (kind: string, name: string, rowNames: string[]) => number
  updateExternalDecoder: (id: number, name: string, rowNames: string[]) => void
  setExternalDecoderBusy: (id: number, busy: boolean) => void
  setExternalAnnotations: (id: number, rows: SigrokAnnotation[][]) => void
  setExternalAnnotationsJson?: (id: number, rowsJson: string) => void
  setExternalFrames?: (id: number, frames: ProtocolFrame[]) => void
  setExternalFramesJson?: (id: number, framesJson: string) => void
  decoderBusy?: (id: number) => boolean
  decoderFrames?: (id: number) => {
    captureId: number
    samplerate: number
    totalSamples: number
    busy: boolean
    frames: ProtocolFrame[]
  }
  decoderFramesJson?: (id: number) => string
  removeDecoder: (id: number) => void
  extractTransitions: (
    channelMask: bigint,
    maxTransitions?: number
  ) => {
    captureId: number
    samplerate: number
    totalSamples: number
    channels: number
    initialValue: string
    truncated: boolean
    transitionCount: number
    data: Buffer
  }
}

interface PendingReq {
  resolve: (v: any) => void
  reject: (err: Error) => void
  timer: ReturnType<typeof setTimeout> | null
}

class WorkerProcess {
  private proc: ChildProcessWithoutNullStreams | null = null
  private nextId = 1
  private pending = new Map<number, PendingReq>()
  private stderrBuf = ''
  public busy = false

  private readonly pythonPath: string
  private readonly workerScript: string

  constructor(pythonPath: string, workerScript: string) {
    this.pythonPath = pythonPath
    this.workerScript = workerScript
  }

  private ensureStarted() {
    if (this.proc && !this.proc.killed && this.proc.exitCode === null) return
    this.stderrBuf = ''
    const child = spawn(this.pythonPath, pythonWorkerArgs(this.pythonPath, this.workerScript), {
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1', PYTHONIOENCODING: 'utf-8' }
    })
    this.proc = child

    child.stderr.on('data', (chunk: Buffer) => {
      this.stderrBuf += chunk.toString('utf8')
      if (this.stderrBuf.length > 4096) this.stderrBuf = this.stderrBuf.slice(-4096)
    })

    const rl = createInterface({ input: child.stdout, crlfDelay: Infinity })
    rl.on('line', (line) => {
      const trimmed = line.trim()
      if (!trimmed) return
      let msg: any
      try {
        msg = JSON.parse(trimmed)
      } catch {
        return
      }
      const id = msg?.id
      const entry = typeof id === 'number' ? this.pending.get(id) : undefined
      if (!entry) return
      this.pending.delete(id)
      if (entry.timer) clearTimeout(entry.timer)
      this.busy = this.pending.size > 0
      entry.resolve(msg)
    })

    child.on('error', (err) => {
      this.failAll(new Error(`Sigrok worker error: ${err.message}`))
      if (this.proc === child) this.proc = null
    })

    child.on('exit', (code, signal) => {
      const detail = this.stderrBuf.trim()
      const msg = signal
        ? `Sigrok worker terminated by ${signal}`
        : `Sigrok worker exited with code ${code}${detail ? `: ${detail.split('\n').pop()}` : ''}`
      this.failAll(new Error(msg))
      if (this.proc === child) this.proc = null
    })
  }

  private failAll(err: Error) {
    this.busy = false
    for (const [, p] of this.pending) {
      if (p.timer) clearTimeout(p.timer)
      p.reject(err)
    }
    this.pending.clear()
  }

  request(payload: Record<string, unknown>, timeoutMs = DEFAULT_DECODE_TIMEOUT_MS): Promise<any> {
    this.ensureStarted()
    const id = this.nextId++
    const body = JSON.stringify({ v: SIGROK_IPC_VERSION, id, ...payload }) + '\n'
    this.busy = true
    return new Promise((resolve, reject) => {
      const timer =
        timeoutMs > 0
          ? setTimeout(() => {
              this.pending.delete(id)
              this.kill()
              reject(new Error(`Sigrok decoder timed out after ${Math.round(timeoutMs / 1000)}s`))
            }, timeoutMs)
          : null
      this.pending.set(id, { resolve, reject, timer })
      try {
        this.proc!.stdin.write(body)
      } catch (err) {
        this.pending.delete(id)
        if (timer) clearTimeout(timer)
        this.busy = this.pending.size > 0
        reject(err instanceof Error ? err : new Error(String(err)))
      }
    })
  }

  kill() {
    const child = this.proc
    this.proc = null
    this.failAll(new Error('Cancelled'))
    if (child && !child.killed && child.exitCode === null) {
      try {
        child.kill('SIGKILL')
      } catch {}
    }
  }
}

/** Return spawn args for launching `worker.py`, preserving Windows `py -3` selection. */
export function pythonWorkerArgs(pythonPath: string, workerScript: string): string[] {
  const base = pythonPath.replace(/^.*[\\/]/, '').toLowerCase()
  return base === 'py' || base === 'py.exe' ? ['-3', '-u', workerScript] : ['-u', workerScript]
}

/** Locate a working Python 3 executable on this host. */
export function findPythonExecutable(explicit?: string | null): { path: string; version: string } | null {
  const candidates = [
    explicit,
    process.env.EDGEWISE_PYTHON,
    process.platform === 'win32' ? 'python' : 'python3',
    process.platform === 'win32' ? 'py' : 'python',
    '/opt/homebrew/bin/python3',
    '/usr/local/bin/python3',
    '/usr/bin/python3'
  ].filter((c): c is string => Boolean(c && c.trim()))

  const seen = new Set<string>()
  for (const bin of candidates) {
    if (seen.has(bin)) continue
    seen.add(bin)
    try {
      const base = bin.replace(/^.*[\\/]/, '').toLowerCase()
      const isPyLauncher = base === 'py' || base === 'py.exe'
      const args = isPyLauncher
        ? ['-3', '-c', 'import sys; print(".".join(map(str, sys.version_info[:3])))']
        : ['-c', 'import sys; print(".".join(map(str, sys.version_info[:3])))']
      const res = spawnSync(bin, args, { encoding: 'utf8', timeout: 3000 })
      if (res.status === 0) {
        const ver = (res.stdout || '').trim()
        const major = Number(ver.split('.')[0])
        if (major >= 3) {
          return { path: bin, version: ver }
        }
      }
    } catch {}
  }
  return null
}

/** Resolve candidate sigrok decoder directories in priority order (first wins per decoder id). */
export function discoverSigrokDecoderDirs(opts: {
  customDir?: string | null
  userDataDir?: string | null
  resourcesDir?: string | null
  appPath?: string | null
  includeSystem?: boolean
}): string[] {
  const raw: string[] = []
  const pushWithSub = (base?: string | null) => {
    if (!base) return
    const sub = join(base, 'decoders')
    if (existsSync(sub)) raw.push(sub)
    if (existsSync(base)) raw.push(base)
  }

  if (opts.customDir) pushWithSub(opts.customDir)
  if (process.env.EDGEWISE_SIGROK_DECODERS_DIR) {
    for (const part of process.env.EDGEWISE_SIGROK_DECODERS_DIR.split(process.platform === 'win32' ? ';' : ':')) {
      pushWithSub(part.trim())
    }
  }
  if (opts.userDataDir) pushWithSub(join(opts.userDataDir, 'sigrok-decoders'))
  if (opts.resourcesDir) pushWithSub(join(opts.resourcesDir, 'sigrok-decoders'))
  if (opts.appPath) pushWithSub(join(opts.appPath, 'sigrok-decoders'))

  if (opts.includeSystem !== false) {
    if (process.platform === 'darwin') {
      try {
        for (const entry of readdirSync('/Applications')) {
          if (/pulseview/i.test(entry)) {
            raw.push(join('/Applications', entry, 'Contents/share/libsigrokdecode/decoders'))
          }
        }
      } catch {}
    }
    if (process.platform === 'win32') {
      raw.push(
        'C:\\Program Files\\sigrok\\PulseView\\share\\libsigrokdecode\\decoders',
        'C:\\Program Files (x86)\\sigrok\\PulseView\\share\\libsigrokdecode\\decoders',
        'C:\\Program Files\\sigrok\\sigrok-cli\\share\\libsigrokdecode\\decoders'
      )
    } else {
      raw.push(
        '/opt/homebrew/share/libsigrokdecode/decoders',
        '/usr/local/share/libsigrokdecode/decoders',
        '/usr/share/libsigrokdecode/decoders',
        join(homedir(), '.local/share/libsigrokdecode/decoders')
      )
    }
  }

  const seen = new Set<string>()
  const out: string[] = []
  for (const d of raw) {
    if (!d || seen.has(d) || !existsSync(d)) continue
    seen.add(d)
    out.push(d)
  }
  return out
}

export interface SigrokHostOptions {
  workerScript: string
  pythonPath?: string | null
  dirs?: string[]
  customDir?: string | null
  userDataDir?: string | null
  resourcesDir?: string | null
  appPath?: string | null
  includeSystemDirs?: boolean
}

interface InstanceState {
  config: SigrokDecoderConfig
  meta: SigrokDecoderInfo
  worker: WorkerProcess | null
  runToken: number
}

/**
 * Isolated out-of-process host managing sigrok Python protocol decoders over
 * versioned NDJSON IPC (`v: 1`) with preemptive cancellation per decoder instance.
 */
export class SigrokHost {
  private readonly workerScript: string
  private readonly fixedDirs: string[] | null
  private readonly userDataDir: string | null
  private readonly resourcesDir: string | null
  private readonly appPath: string | null
  private readonly includeSystemDirs: boolean
  private customDir: string | null
  private pythonInfo: { path: string; version: string } | null
  private catalogWorker: WorkerProcess | null = null
  private cachedCatalogKey: string | null = null
  private cachedCatalog: SigrokDecoderInfo[] = []
  private instances = new Map<number, InstanceState>()

  constructor(opts: SigrokHostOptions) {
    this.workerScript = opts.workerScript
    this.fixedDirs = opts.dirs ? [...opts.dirs] : null
    this.customDir = opts.customDir ?? null
    this.userDataDir = opts.userDataDir ?? null
    this.resourcesDir = opts.resourcesDir ?? null
    this.appPath = opts.appPath ?? null
    this.includeSystemDirs = opts.includeSystemDirs ?? true
    this.pythonInfo = findPythonExecutable(opts.pythonPath)
  }

  getDirs(): string[] {
    if (this.fixedDirs) {
      const merged = this.customDir ? [this.customDir, ...this.fixedDirs] : [...this.fixedDirs]
      return merged.filter((d) => existsSync(d))
    }
    return discoverSigrokDecoderDirs({
      customDir: this.customDir,
      userDataDir: this.userDataDir,
      resourcesDir: this.resourcesDir,
      appPath: this.appPath,
      includeSystem: this.includeSystemDirs
    })
  }

  setCustomDir(dir: string | null): void {
    this.customDir = dir && dir.trim() ? dir.trim() : null
    this.cachedCatalogKey = null
    this.cachedCatalog = []
  }

  getCustomDir(): string | null {
    return this.customDir
  }

  private ensureCatalogWorker(): WorkerProcess {
    if (!this.pythonInfo) {
      this.pythonInfo = findPythonExecutable()
    }
    if (!this.pythonInfo) {
      throw new Error('Python 3 executable not found on PATH (required for out-of-process sigrok decoders)')
    }
    if (!existsSync(this.workerScript)) {
      throw new Error(`Sigrok worker script missing: ${this.workerScript}`)
    }
    if (!this.catalogWorker) {
      this.catalogWorker = new WorkerProcess(this.pythonInfo.path, this.workerScript)
    }
    return this.catalogWorker
  }

  async ping(): Promise<{ ok: boolean; protocolVersion: number; pythonVersion: string | null; error?: string }> {
    try {
      const w = this.ensureCatalogWorker()
      const res = await w.request({ cmd: 'ping' }, 5000)
      return {
        ok: Boolean(res?.ok),
        protocolVersion: Number(res?.protocolVersion ?? SIGROK_IPC_VERSION),
        pythonVersion: typeof res?.pythonVersion === 'string' ? res.pythonVersion : this.pythonInfo?.version ?? null,
        ...(res?.error ? { error: String(res.error) } : {})
      }
    } catch (err) {
      return {
        ok: false,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonVersion: this.pythonInfo?.version ?? null,
        error: err instanceof Error ? err.message : String(err)
      }
    }
  }

  async listDecoders(forceRefresh = false): Promise<SigrokHostStatus> {
    const dirs = this.getDirs()
    if (!this.pythonInfo) {
      this.pythonInfo = findPythonExecutable()
    }
    if (!this.pythonInfo) {
      return {
        available: false,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonPath: null,
        pythonVersion: null,
        dirs,
        customDir: this.customDir,
        decoders: [],
        error: 'Python 3 not found. Install Python 3 to run sigrok protocol decoders.'
      }
    }
    if (!existsSync(this.workerScript)) {
      return {
        available: false,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonPath: this.pythonInfo.path,
        pythonVersion: this.pythonInfo.version,
        dirs,
        customDir: this.customDir,
        decoders: [],
        error: `Sigrok host worker missing at ${this.workerScript}`
      }
    }
    if (dirs.length === 0) {
      return {
        available: true,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonPath: this.pythonInfo.path,
        pythonVersion: this.pythonInfo.version,
        dirs: [],
        customDir: this.customDir,
        decoders: [],
        error: null
      }
    }

    const cacheKey = dirs.join('|')
    if (!forceRefresh && this.cachedCatalogKey === cacheKey) {
      return {
        available: true,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonPath: this.pythonInfo.path,
        pythonVersion: this.pythonInfo.version,
        dirs,
        customDir: this.customDir,
        decoders: this.cachedCatalog,
        error: null
      }
    }

    try {
      const w = this.ensureCatalogWorker()
      const res = await w.request({ cmd: 'list', dirs }, 15_000)
      if (!res?.ok) {
        return {
          available: false,
          protocolVersion: SIGROK_IPC_VERSION,
          pythonPath: this.pythonInfo.path,
          pythonVersion: this.pythonInfo.version,
          dirs,
          customDir: this.customDir,
          decoders: [],
          error: String(res?.error ?? 'Failed to list sigrok decoders')
        }
      }
      const decoders: SigrokDecoderInfo[] = Array.isArray(res.decoders) ? res.decoders : []
      this.cachedCatalogKey = cacheKey
      this.cachedCatalog = decoders
      return {
        available: true,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonPath: this.pythonInfo.path,
        pythonVersion: this.pythonInfo.version,
        dirs,
        customDir: this.customDir,
        decoders,
        error: null
      }
    } catch (err) {
      return {
        available: false,
        protocolVersion: SIGROK_IPC_VERSION,
        pythonPath: this.pythonInfo.path,
        pythonVersion: this.pythonInfo.version,
        dirs,
        customDir: this.customDir,
        decoders: [],
        error: err instanceof Error ? err.message : String(err)
      }
    }
  }

  /**
   * Run a sigrok decoder directly on a packed `<QQ` (16-byte) transition stream, with
   * preemptive cancellation keyed by `instanceId`.
   */
  async decodeDirect(instanceId: number, payload: SigrokDecodePayload): Promise<SigrokDecodeOutcome> {
    if (!this.pythonInfo) this.pythonInfo = findPythonExecutable()
    if (!this.pythonInfo) {
      return { ok: false, rows: [], annotationCount: 0, error: 'Python 3 not found' }
    }
    const dirs = this.getDirs()
    if (dirs.length === 0) {
      return { ok: false, rows: [], annotationCount: 0, error: 'No sigrok decoder directory configured' }
    }

    let inst = this.instances.get(instanceId)
    if (!inst) {
      inst = {
        config: { kind: 'sigrok', decoderId: payload.decoderId, channels: payload.channels, options: payload.options },
        meta: {
          id: payload.decoderId,
          name: payload.decoderId,
          longname: payload.decoderId,
          desc: '',
          license: '',
          inputs: ['logic'],
          outputs: [],
          tags: [],
          channels: [],
          optionalChannels: [],
          options: [],
          rows: ['Annotations']
        },
        worker: null,
        runToken: 0
      }
      this.instances.set(instanceId, inst)
    }

    // Preempt any in-flight decode on this instance immediately.
    inst.runToken += 1
    const myToken = inst.runToken
    if (inst.worker && inst.worker.busy) {
      inst.worker.kill()
      inst.worker = null
    }
    if (!inst.worker) {
      inst.worker = new WorkerProcess(this.pythonInfo.path, this.workerScript)
    }
    const worker = inst.worker

    try {
      const res = await worker.request(
        {
          cmd: 'decode',
          dirs,
          decoderId: payload.decoderId,
          samplerate: payload.samplerate,
          totalSamples: payload.totalSamples,
          initialValue: String(payload.initialValue),
          transitionsB64: payload.transitions.toString('base64'),
          channels: payload.channels,
          options: payload.options,
          maxAnnotations: payload.maxAnnotations ?? DEFAULT_MAX_ANNOTATIONS,
          maxPythonOutputs: payload.maxPythonOutputs ?? DEFAULT_MAX_PYTHON_OUTPUTS,
          capturePython: payload.capturePython ?? false
        },
        payload.timeoutMs ?? DEFAULT_DECODE_TIMEOUT_MS
      )
      const current = this.instances.get(instanceId)
      if (!current || current.runToken !== myToken) {
        return { ok: false, cancelled: true, rows: [], annotationCount: 0 }
      }
      if (!res?.ok) {
        return {
          ok: false,
          rows: [],
          annotationCount: 0,
          error: String(res?.error ?? 'Sigrok decoder failed')
        }
      }
      return {
        ok: true,
        rows: Array.isArray(res.rows) ? res.rows : [],
        rowNames: Array.isArray(res.rowNames) ? res.rowNames : undefined,
        annotationCount: Number(res.annotationCount ?? 0),
        truncated: Boolean(res.truncated),
        ...(Array.isArray(res.pythonOutputs) ? { pythonOutputs: res.pythonOutputs } : {})
      }
    } catch (err) {
      const current = this.instances.get(instanceId)
      if (!current || current.runToken !== myToken) {
        return { ok: false, cancelled: true, rows: [], annotationCount: 0 }
      }
      return {
        ok: false,
        rows: [],
        annotationCount: 0,
        error: err instanceof Error ? err.message : String(err)
      }
    }
  }

  /**
   * Run a stacked sigrok decoder directly on structured `OUTPUT_PYTHON`-style parent frames,
   * with preemptive cancellation keyed by `instanceId`.
   */
  async decodeStackedDirect(instanceId: number, payload: SigrokStackedDecodePayload): Promise<SigrokDecodeOutcome> {
    if (!this.pythonInfo) this.pythonInfo = findPythonExecutable()
    if (!this.pythonInfo) {
      return { ok: false, rows: [], annotationCount: 0, error: 'Python 3 not found' }
    }
    const dirs = this.getDirs()
    if (dirs.length === 0) {
      return { ok: false, rows: [], annotationCount: 0, error: 'No sigrok decoder directory configured' }
    }

    let inst = this.instances.get(instanceId)
    if (!inst) {
      inst = {
        config: { kind: 'sigrok', decoderId: payload.decoderId, channels: {}, options: payload.options, parentId: null },
        meta: {
          id: payload.decoderId,
          name: payload.decoderId,
          longname: payload.decoderId,
          desc: '',
          license: '',
          inputs: [],
          outputs: [],
          tags: [],
          channels: [],
          optionalChannels: [],
          options: [],
          rows: ['Annotations']
        },
        worker: null,
        runToken: 0
      }
      this.instances.set(instanceId, inst)
    }

    inst.runToken += 1
    const myToken = inst.runToken
    if (inst.worker && inst.worker.busy) {
      inst.worker.kill()
      inst.worker = null
    }
    if (!inst.worker) {
      inst.worker = new WorkerProcess(this.pythonInfo.path, this.workerScript)
    }
    const worker = inst.worker

    try {
      const compactFrames = payload.frames.map((f) => [f.start, f.end, f.data])
      const res = await worker.request(
        {
          cmd: 'decode_stacked',
          dirs,
          decoderId: payload.decoderId,
          samplerate: payload.samplerate,
          totalSamples: payload.totalSamples,
          frames: compactFrames,
          options: payload.options,
          maxAnnotations: payload.maxAnnotations ?? DEFAULT_MAX_ANNOTATIONS,
          maxPythonOutputs: payload.maxPythonOutputs ?? DEFAULT_MAX_PYTHON_OUTPUTS,
          capturePython: payload.capturePython ?? false
        },
        payload.timeoutMs ?? DEFAULT_DECODE_TIMEOUT_MS
      )
      const current = this.instances.get(instanceId)
      if (!current || current.runToken !== myToken) {
        return { ok: false, cancelled: true, rows: [], annotationCount: 0 }
      }
      if (!res?.ok) {
        return {
          ok: false,
          rows: [],
          annotationCount: 0,
          error: String(res?.error ?? 'Stacked sigrok decoder failed')
        }
      }
      return {
        ok: true,
        rows: Array.isArray(res.rows) ? res.rows : [],
        rowNames: Array.isArray(res.rowNames) ? res.rowNames : undefined,
        annotationCount: Number(res.annotationCount ?? 0),
        truncated: Boolean(res.truncated),
        ...(Array.isArray(res.pythonOutputs) ? { pythonOutputs: res.pythonOutputs } : {})
      }
    } catch (err) {
      const current = this.instances.get(instanceId)
      if (!current || current.runToken !== myToken) {
        return { ok: false, cancelled: true, rows: [], annotationCount: 0 }
      }
      return {
        ok: false,
        rows: [],
        annotationCount: 0,
        error: err instanceof Error ? err.message : String(err)
      }
    }
  }

  /** Register a sigrok decoder instance against the native Rust Engine's external annotation store. */
  addEngineInstance(engine: EngineExternalBridge, config: SigrokDecoderConfig, meta: SigrokDecoderInfo): number {
    const rowNames = meta.rows.length > 0 ? meta.rows : ['Annotations']
    const id = engine.addExternalDecoder(`sigrok:${config.decoderId}`, `${meta.name} (sigrok)`, rowNames)
    this.instances.set(id, {
      config: {
        kind: 'sigrok',
        decoderId: config.decoderId,
        channels: { ...config.channels },
        options: { ...config.options },
        ...(config.parentId != null ? { parentId: config.parentId } : {})
      },
      meta,
      worker: null,
      runToken: 0
    })
    return id
  }

  updateEngineInstance(engine: EngineExternalBridge, id: number, config: SigrokDecoderConfig): void {
    const inst = this.instances.get(id)
    if (!inst) return
    inst.config = {
      kind: 'sigrok',
      decoderId: config.decoderId,
      channels: { ...config.channels },
      options: { ...config.options },
      ...(config.parentId != null ? { parentId: config.parentId } : {})
    }
    this.cancelInstance(id)
    engine.setExternalDecoderBusy(id, false)
    engine.updateExternalDecoder(id, `${inst.meta.name} (sigrok)`, inst.meta.rows.length ? inst.meta.rows : ['Annotations'])
  }

  removeEngineInstance(engine: EngineExternalBridge, id: number): void {
    this.cancelInstance(id)
    const inst = this.instances.get(id)
    if (inst?.worker) inst.worker.kill()
    this.instances.delete(id)
    engine.removeDecoder(id)
  }

  cancelInstance(id: number): void {
    const inst = this.instances.get(id)
    if (!inst) return
    inst.runToken += 1
    if (inst.worker && inst.worker.busy) {
      inst.worker.kill()
      inst.worker = null
    }
  }

  cancelEngineInstance(engine: EngineExternalBridge, id: number): void {
    this.cancelInstance(id)
    engine.setExternalDecoderBusy(id, false)
  }

  /** Extract transitions or parent frames from Rust `Engine`, decode out-of-process, and store annotations & frames back in `Engine`. */
  async decodeEngineInstance(
    engine: EngineExternalBridge,
    id: number
  ): Promise<{ ok: boolean; cancelled?: boolean; annotationCount: number; truncated?: boolean; error?: string }> {
    const inst = this.instances.get(id)
    if (!inst) {
      return { ok: false, annotationCount: 0, error: `Unknown sigrok decoder instance ${id}` }
    }

    const emptyRows = () => inst.meta.rows.map(() => [])
    const storeAnnotations = (rows: SigrokAnnotation[][]) => {
      if (engine.setExternalAnnotationsJson) {
        engine.setExternalAnnotationsJson(id, JSON.stringify(rows))
      } else {
        engine.setExternalAnnotations(id, rows)
      }
    }
    const storeFrames = (frames: ProtocolFrame[]) => {
      if (engine.setExternalFramesJson) {
        engine.setExternalFramesJson(id, JSON.stringify(frames))
      } else {
        engine.setExternalFrames?.(id, frames)
      }
    }
    const loadParentFrames = (parentId: number) => {
      if (engine.decoderFramesJson) {
        return JSON.parse(engine.decoderFramesJson(parentId)) as {
          captureId: number
          samplerate: number
          totalSamples: number
          busy: boolean
          frames: ProtocolFrame[]
        }
      }
      return engine.decoderFrames!(parentId)
    }
    const toFrames = (raw?: unknown[][]): ProtocolFrame[] =>
      Array.isArray(raw)
        ? raw
            .filter((item): item is unknown[] => Array.isArray(item) && item.length >= 3)
            .map((item) => ({
              start: Math.max(0, Number(item[0] ?? 0)),
              end: Math.max(0, Number(item[1] ?? item[0] ?? 0)),
              data: item[2]
            }))
        : []

    // Stacked decoder: consume structured parent frames instead of raw logic transitions.
    if (inst.config.parentId != null) {
      const parentId = inst.config.parentId
      inst.runToken += 1
      let activeToken = inst.runToken
      if (inst.worker && inst.worker.busy) {
        inst.worker.kill()
        inst.worker = null
      }

      if (!engine.decoderFramesJson && !engine.decoderFrames) {
        storeFrames([])
        storeAnnotations(emptyRows())
        return { ok: false, annotationCount: 0, error: 'Engine does not expose parent protocol frames' }
      }

      engine.setExternalDecoderBusy(id, true)
      try {
        if (engine.decoderBusy) {
          const deadline = Date.now() + DEFAULT_DECODE_TIMEOUT_MS
          while (engine.decoderBusy(parentId)) {
            const cur = this.instances.get(id)
            if (!cur || cur.runToken !== activeToken) {
              return { ok: false, cancelled: true, annotationCount: 0 }
            }
            if (Date.now() > deadline) {
              storeFrames([])
              storeAnnotations(emptyRows())
              return { ok: false, annotationCount: 0, error: 'Timed out waiting for parent decoder to finish' }
            }
            await new Promise((r) => setTimeout(r, 15))
          }
        }

        const curAfterWait = this.instances.get(id)
        if (!curAfterWait || curAfterWait.runToken !== activeToken) {
          return { ok: false, cancelled: true, annotationCount: 0 }
        }

        const parent = loadParentFrames(parentId)
        if (parent.totalSamples === 0 || parent.frames.length === 0) {
          storeFrames([])
          storeAnnotations(emptyRows())
          return { ok: true, annotationCount: 0, truncated: false }
        }

        const outcomePromise = this.decodeStackedDirect(id, {
          decoderId: inst.config.decoderId,
          samplerate: parent.samplerate,
          totalSamples: parent.totalSamples,
          frames: parent.frames,
          options: inst.config.options,
          capturePython: inst.meta.outputs.length > 0
        })
        activeToken = inst.runToken
        const outcome = await outcomePromise

        if (outcome.cancelled || !this.instances.has(id)) {
          return { ok: false, cancelled: true, annotationCount: 0 }
        }
        if (!outcome.ok) {
          storeFrames([])
          storeAnnotations(emptyRows())
          return { ok: false, annotationCount: 0, error: outcome.error }
        }

        storeFrames(toFrames(outcome.pythonOutputs))
        storeAnnotations(outcome.rows)
        return {
          ok: true,
          annotationCount: outcome.annotationCount,
          truncated: Boolean(outcome.truncated)
        }
      } finally {
        const cur = this.instances.get(id)
        if (cur && cur.runToken === activeToken) {
          engine.setExternalDecoderBusy(id, false)
        }
      }
    }

    // Physical-layer sigrok decoder: validate required channels are assigned.
    const missingReq = inst.meta.channels.filter((ch) => {
      const assigned = inst.config.channels[ch.id]
      return typeof assigned !== 'number' || assigned < 0
    })
    if (missingReq.length > 0) {
      storeFrames([])
      storeAnnotations(emptyRows())
      return {
        ok: false,
        annotationCount: 0,
        error: `Assign required channel${missingReq.length > 1 ? 's' : ''}: ${missingReq.map((c) => c.name).join(', ')}`
      }
    }

    let channelMask = 0n
    for (const chIdx of Object.values(inst.config.channels)) {
      if (typeof chIdx === 'number' && Number.isInteger(chIdx) && chIdx >= 0 && chIdx < 64) {
        channelMask |= 1n << BigInt(chIdx)
      }
    }

    const stream = engine.extractTransitions(channelMask, DEFAULT_MAX_TRANSITIONS)
    if (stream.totalSamples === 0) {
      storeFrames([])
      storeAnnotations(emptyRows())
      return { ok: true, annotationCount: 0, truncated: Boolean(stream.truncated) }
    }

    engine.setExternalDecoderBusy(id, true)
    let activeToken = inst.runToken
    try {
      const outcomePromise = this.decodeDirect(id, {
        decoderId: inst.config.decoderId,
        samplerate: stream.samplerate,
        totalSamples: stream.totalSamples,
        initialValue: stream.initialValue,
        transitions: stream.data,
        channels: inst.config.channels,
        options: inst.config.options,
        capturePython: inst.meta.outputs.length > 0
      })
      activeToken = inst.runToken
      const outcome = await outcomePromise

      if (outcome.cancelled || !this.instances.has(id)) {
        return { ok: false, cancelled: true, annotationCount: 0 }
      }

      if (!outcome.ok) {
        storeFrames([])
        storeAnnotations(emptyRows())
        return { ok: false, annotationCount: 0, error: outcome.error }
      }

      storeFrames(toFrames(outcome.pythonOutputs))
      storeAnnotations(outcome.rows)
      return {
        ok: true,
        annotationCount: outcome.annotationCount,
        truncated: Boolean(stream.truncated || outcome.truncated)
      }
    } finally {
      const cur = this.instances.get(id)
      if (cur && cur.runToken === activeToken) {
        engine.setExternalDecoderBusy(id, false)
      }
    }
  }

  dispose(): void {
    if (this.catalogWorker) {
      this.catalogWorker.kill()
      this.catalogWorker = null
    }
    for (const [, inst] of this.instances) {
      inst.runToken += 1
      if (inst.worker) {
        inst.worker.kill()
        inst.worker = null
      }
    }
    this.instances.clear()
  }
}
