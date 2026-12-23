import { createElement } from 'react'
import { createRoot } from 'react-dom/client'
import { installWebBridge } from './bridge'

async function boot() {
  const rootEl = document.getElementById('root')!
  try {
    // src/renderer/src/api.ts reads window.edgewise at module load time.
    await installWebBridge()
    await import('../renderer/src/styles.css')
    const { App } = await import('../renderer/src/App')
    createRoot(rootEl).render(createElement(App))
  } catch (err) {
    console.error('Failed to initialize Edgewise Web Viewer:', err)
    rootEl.innerHTML = `<div class="boot-screen"><div class="boot-title">Failed to load Web Viewer</div><div class="boot-sub">${String(
      (err as Error)?.message ?? err
    )}</div></div>`
  }
}

void boot()
