/**
 * Dedicated ES module Web Worker executing Edgewise's 100% MIT Custom JS
 * Decoders and Scripts (API v1) off the main thread.
 *
 * Lazily spawned by `WebCustomDecoderHost` only after the user explicitly runs
 * a custom decoder or script in `/viewer/`.
 */

import {
  executeCustomDecoderPayload,
  executeUserScriptPayload,
  lockdownWorkerScope,
  type WorkerRequestMessage,
  type WorkerResponseMessage
} from './custom-decoder-runtime'

interface WorkerGlobalLike {
  postMessage: (message: unknown, transfer?: Transferable[]) => void
  addEventListener: (type: 'message', listener: (ev: MessageEvent<WorkerRequestMessage>) => void) => void
}

const hostScope = globalThis as unknown as WorkerGlobalLike
const hostPostMessage = hostScope.postMessage.bind(hostScope)
const hostAddEventListener = hostScope.addEventListener.bind(hostScope)

// Lock down network, storage, and worker IPC globals before any user script can run.
lockdownWorkerScope(globalThis as unknown as Record<string, unknown>)

hostAddEventListener('message', (ev: MessageEvent<WorkerRequestMessage>) => {
  const msg = ev.data
  if (!msg || typeof msg.id !== 'number') return

  if (msg.kind === 'decode') {
    const reply: WorkerResponseMessage = {
      id: msg.id,
      kind: 'decode',
      result: executeCustomDecoderPayload(msg.payload)
    }
    hostPostMessage(reply)
  } else if (msg.kind === 'script') {
    const reply: WorkerResponseMessage = {
      id: msg.id,
      kind: 'script',
      result: executeUserScriptPayload(msg.payload)
    }
    hostPostMessage(reply)
  }
})
