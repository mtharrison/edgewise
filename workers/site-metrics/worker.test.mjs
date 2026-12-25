import { createRequire } from 'node:module'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import worker, { validateEventPayload } from './worker.js'

const require = createRequire(import.meta.url)
const siteAnalytics = require('../../site/analytics.js')

const ROOT = resolve(import.meta.dirname, '../..')

function makeEnv() {
  return {
    SITE_EVENTS: {
      writeDataPoint: vi.fn(),
    },
  }
}

describe('edgewise-site-metrics worker', () => {
  it('returns 200 on GET /health without setting cookies', async () => {
    const res = await worker.fetch(new Request('https://metrics.edgewiselogic.dev/health'), makeEnv())
    expect(res.status).toBe(200)
    expect(res.headers.get('set-cookie')).toBeNull()
    expect(await res.json()).toEqual({ ok: true, service: 'edgewise-site-metrics' })
  })

  it('rejects requests from disallowed or missing origins with 403', async () => {
    const env = makeEnv()
    for (const headers of [{}, { Origin: 'https://evil.example' }, { Origin: 'http://edgewiselogic.dev' }]) {
      const res = await worker.fetch(
        new Request('https://metrics.edgewiselogic.dev/event', {
          method: 'POST',
          headers,
          body: JSON.stringify({ event: 'download', target: 'mac-arm64' }),
        }),
        env
      )
      expect(res.status).toBe(403)
    }
    expect(env.SITE_EVENTS.writeDataPoint).not.toHaveBeenCalled()
  })

  it('handles CORS preflight for allowed origins', async () => {
    const res = await worker.fetch(
      new Request('https://metrics.edgewiselogic.dev/event', {
        method: 'OPTIONS',
        headers: { Origin: 'https://edgewiselogic.dev' },
      }),
      makeEnv()
    )
    expect(res.status).toBe(204)
    expect(res.headers.get('access-control-allow-origin')).toBe('https://edgewiselogic.dev')
    expect(res.headers.get('vary')).toBe('Origin')
  })

  it('records valid events to Analytics Engine and strips query strings from page', async () => {
    const env = makeEnv()
    const req = new Request('https://metrics.edgewiselogic.dev/event', {
      method: 'POST',
      headers: {
        Origin: 'https://edgewiselogic.dev',
        'Content-Type': 'text/plain',
      },
      body: JSON.stringify({
        event: 'download',
        target: 'mac-arm64',
        page: '/zh-hant/?utm_source=hn#top',
        locale: 'zh-hant',
        placement: 'hero',
      }),
    })
    Object.defineProperty(req, 'cf', { value: { country: 'TW' } })

    const res = await worker.fetch(req, env)
    expect(res.status).toBe(204)
    expect(res.headers.get('set-cookie')).toBeNull()
    expect(res.headers.get('access-control-allow-origin')).toBe('https://edgewiselogic.dev')
    expect(env.SITE_EVENTS.writeDataPoint).toHaveBeenCalledWith({
      blobs: ['download', 'mac-arm64', '/zh-hant/', 'zh-hant', 'hero', 'TW'],
      doubles: [1],
      indexes: ['download'],
    })
  })

  it('rejects oversized bodies whether declared by header or streamed', async () => {
    const env = makeEnv()
    const bigBody = JSON.stringify({ event: 'download', target: 'a'.repeat(1200) })

    const resHeader = await worker.fetch(
      new Request('https://metrics.edgewiselogic.dev/event', {
        method: 'POST',
        headers: {
          Origin: 'https://edgewiselogic.dev',
          'Content-Length': String(bigBody.length),
        },
        body: bigBody,
      }),
      env
    )
    expect(resHeader.status).toBe(413)

    const stream = new ReadableStream({
      start(controller) {
        controller.enqueue(new TextEncoder().encode(bigBody))
        controller.close()
      },
    })
    const resStream = await worker.fetch(
      new Request('https://metrics.edgewiselogic.dev/event', {
        method: 'POST',
        headers: { Origin: 'https://edgewiselogic.dev' },
        body: stream,
        duplex: 'half',
      }),
      env
    )
    expect(resStream.status).toBe(413)
    expect(env.SITE_EVENTS.writeDataPoint).not.toHaveBeenCalled()
  })

  it('rejects malformed payloads and unknown event types with 400', async () => {
    const env = makeEnv()
    const badBodies = [
      'not-json',
      '[]',
      JSON.stringify({ event: 'arbitrary', target: 'foo' }),
      JSON.stringify({ event: 'download', target: 'bad target with spaces!' }),
    ]
    for (const body of badBodies) {
      const res = await worker.fetch(
        new Request('https://metrics.edgewiselogic.dev/event', {
          method: 'POST',
          headers: { Origin: 'https://edgewiselogic.dev' },
          body,
        }),
        env
      )
      expect(res.status).toBe(400)
    }
    expect(env.SITE_EVENTS.writeDataPoint).not.toHaveBeenCalled()
  })

  it('normalizes unknown locale/placement values safely', () => {
    const result = validateEventPayload({
      event: 'viewer',
      target: 'web-viewer',
      page: 'javascript:alert(1)',
      locale: 'fr',
      placement: 'unknown-spot',
    })
    expect(result).toEqual({
      data: {
        event: 'viewer',
        target: 'web-viewer',
        page: '/',
        locale: 'other',
        placement: 'body',
      },
    })
  })
})

describe('site/analytics.js link classification and page wiring', () => {
  it('classifies OS installer downloads, viewer CTAs, GitHub links, releases, and guide links', () => {
    expect(
      siteAnalytics.classifyLink({
        href: 'https://github.com/mtharrison/edgewise/releases/download/v1.0.0-beta.10/Edgewise-1.0.0-beta.10-mac-arm64.dmg',
        osKey: 'mac-arm64',
        placement: 'strip',
      })
    ).toEqual({ event: 'download', target: 'mac-arm64' })

    expect(
      siteAnalytics.classifyLink({
        href: 'https://github.com/mtharrison/edgewise/releases/download/v1.0.0-beta.10/Edgewise-1.0.0-beta.10-linux-amd64.deb',
        placement: 'strip',
      })
    ).toEqual({ event: 'download', target: 'linux-deb' })

    expect(
      siteAnalytics.classifyLink({
        href: 'https://github.com/mtharrison/edgewise/releases/tag/v1.0.0-beta.10',
        isPrimaryDownload: true,
        placement: 'hero',
      })
    ).toEqual({ event: 'download', target: 'releases-fallback' })

    expect(
      siteAnalytics.classifyLink({
        href: 'https://github.com/mtharrison/edgewise/releases/tag/v1.0.0-beta.10',
        placement: 'strip',
      })
    ).toEqual({ event: 'releases', target: 'standalone-cli' })

    expect(
      siteAnalytics.classifyLink({
        href: '../viewer/',
        baseUrl: 'https://edgewiselogic.dev/zh-hans/',
        placement: 'hero',
      })
    ).toEqual({ event: 'viewer', target: 'web-viewer' })

    expect(
      siteAnalytics.classifyLink({
        href: 'https://github.com/mtharrison/edgewise',
        placement: 'nav',
      })
    ).toEqual({ event: 'github', target: 'repo' })

    expect(
      siteAnalytics.classifyLink({
        href: 'https://github.com/mtharrison/edgewise/blob/main/docs/cli.md',
        placement: 'footer',
      })
    ).toEqual({ event: 'github', target: 'cli-docs' })

    expect(
      siteAnalytics.classifyLink({
        href: './pulseview-alternative.html',
        baseUrl: 'https://edgewiselogic.dev/zh-hant/',
        placement: 'nav',
      })
    ).toEqual({ event: 'guide', target: 'pulseview-alternative' })

    // Language switchers & in-page anchors should not be tracked as CTA events.
    expect(
      siteAnalytics.classifyLink({
        href: '../pulseview-alternative.html',
        baseUrl: 'https://edgewiselogic.dev/zh-hant/pulseview-alternative.html',
        hasHreflang: true,
        placement: 'nav',
      })
    ).toBeNull()
    expect(siteAnalytics.classifyLink({ href: '#features' })).toBeNull()
  })

  it('only enables sending on production hosts', () => {
    expect(siteAnalytics.isProductionHost('edgewiselogic.dev')).toBe(true)
    expect(siteAnalytics.isProductionHost('www.edgewiselogic.dev')).toBe(true)
    expect(siteAnalytics.isProductionHost('localhost')).toBe(false)
    expect(siteAnalytics.isProductionHost('')).toBe(false)
  })

  it('loads analytics.js (which host-guards Cloudflare Web Analytics) on all 6 marketing pages, and excludes /viewer/', () => {
    expect(siteAnalytics.CF_BEACON_SRC).toBe('https://static.cloudflareinsights.com/beacon.min.js')
    expect(siteAnalytics.CF_BEACON_TOKEN).toBe('15cd6bf95fec4aed99fdd6e8d9b76a21')

    const pages = [
      'site/index.html',
      'site/pulseview-alternative.html',
      'site/zh-hans/index.html',
      'site/zh-hans/pulseview-alternative.html',
      'site/zh-hant/index.html',
      'site/zh-hant/pulseview-alternative.html',
    ]
    for (const rel of pages) {
      const html = readFileSync(resolve(ROOT, rel), 'utf8')
      expect(html, rel).toMatch(/src="\.{1,2}\/analytics\.js" defer/)
      // Beacon must be injected by analytics.js only on production hosts so local
      // smoke tests (127.0.0.1) do not hit Cloudflare RUM CORS errors.
      expect(html, rel).not.toContain('cloudflareinsights.com')
    }

    const viewerHtml = readFileSync(resolve(ROOT, 'src/web/index.html'), 'utf8')
    expect(viewerHtml).not.toMatch(/cloudflareinsights|beacon\.min\.js|analytics\.js|metrics\.edgewiselogic\.dev/i)
  })
})
