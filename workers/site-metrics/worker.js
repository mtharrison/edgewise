// Cookieless click-event collector for edgewiselogic.dev.
// Stores aggregate counts in Cloudflare Workers Analytics Engine without
// cookies, IP addresses, User-Agent strings, or query parameters.

const ALLOWED_ORIGINS = new Set([
  'https://edgewiselogic.dev',
  'https://www.edgewiselogic.dev',
])

const ALLOWED_EVENTS = new Set([
  'download',
  'viewer',
  'github',
  'releases',
  'guide',
])

const ALLOWED_LOCALES = new Set(['en', 'zh-hans', 'zh-hant', 'other'])

const ALLOWED_PLACEMENTS = new Set([
  'nav',
  'hero',
  'strip',
  'will-it-work',
  'body',
  'footer',
])

const MAX_BODY_BYTES = 1024
const TARGET_RE = /^[a-z0-9._-]{1,64}$/i
const PAGE_RE = /^\/[a-z0-9/_.-]{0,95}$/i

function corsHeaders(origin) {
  return {
    'Access-Control-Allow-Origin': origin,
    'Access-Control-Allow-Methods': 'POST, OPTIONS',
    'Access-Control-Allow-Headers': 'Content-Type',
    'Access-Control-Max-Age': '86400',
    'Cache-Control': 'no-store',
    Vary: 'Origin',
  }
}

async function readBoundedText(request, maxBytes) {
  const lenHeader = request.headers.get('content-length')
  if (lenHeader !== null) {
    const declared = Number(lenHeader)
    if (!Number.isFinite(declared) || declared < 0 || declared > maxBytes) {
      return { tooLarge: true, text: '' }
    }
  }
  if (!request.body) return { tooLarge: false, text: '' }

  const reader = request.body.getReader()
  const chunks = []
  let total = 0
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      total += value.byteLength
      if (total > maxBytes) {
        await reader.cancel()
        return { tooLarge: true, text: '' }
      }
      chunks.push(value)
    }
  } finally {
    reader.releaseLock()
  }

  const merged = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    merged.set(chunk, offset)
    offset += chunk.byteLength
  }
  return { tooLarge: false, text: new TextDecoder().decode(merged) }
}

export function validateEventPayload(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return { error: 'Payload must be a JSON object' }
  }

  const event = typeof raw.event === 'string' ? raw.event.trim().toLowerCase() : ''
  if (!ALLOWED_EVENTS.has(event)) {
    return { error: 'Invalid event type' }
  }

  const target = typeof raw.target === 'string' ? raw.target.trim().toLowerCase() : ''
  if (!TARGET_RE.test(target)) {
    return { error: 'Invalid target' }
  }

  let page = typeof raw.page === 'string' ? raw.page.trim() : '/'
  page = page.split(/[?#]/, 1)[0] || '/'
  if (!PAGE_RE.test(page)) {
    page = '/'
  }

  const rawLocale = typeof raw.locale === 'string' ? raw.locale.trim().toLowerCase() : 'other'
  const locale = ALLOWED_LOCALES.has(rawLocale) ? rawLocale : 'other'

  const rawPlacement = typeof raw.placement === 'string' ? raw.placement.trim().toLowerCase() : 'body'
  const placement = ALLOWED_PLACEMENTS.has(rawPlacement) ? rawPlacement : 'body'

  return { data: { event, target, page, locale, placement } }
}

export default {
  async fetch(request, env) {
    try {
      const url = new URL(request.url)

      if (url.pathname === '/health' && request.method === 'GET') {
        return Response.json(
          { ok: true, service: 'edgewise-site-metrics' },
          { headers: { 'Cache-Control': 'no-store' } }
        )
      }

      if (url.pathname !== '/event') {
        return Response.json(
          { error: 'Not found' },
          { status: 404, headers: { 'Cache-Control': 'no-store' } }
        )
      }

      const origin = request.headers.get('origin') || ''
      if (!ALLOWED_ORIGINS.has(origin)) {
        return Response.json(
          { error: 'Origin not allowed' },
          { status: 403, headers: { 'Cache-Control': 'no-store' } }
        )
      }

      if (request.method === 'OPTIONS') {
        return new Response(null, { status: 204, headers: corsHeaders(origin) })
      }

      if (request.method !== 'POST') {
        return Response.json(
          { error: 'Method not allowed' },
          { status: 405, headers: { ...corsHeaders(origin), Allow: 'POST, OPTIONS' } }
        )
      }

      const { tooLarge, text } = await readBoundedText(request, MAX_BODY_BYTES)
      if (tooLarge) {
        return Response.json(
          { error: 'Payload too large' },
          { status: 413, headers: corsHeaders(origin) }
        )
      }

      let parsed
      try {
        parsed = JSON.parse(text)
      } catch {
        return Response.json(
          { error: 'Invalid JSON' },
          { status: 400, headers: corsHeaders(origin) }
        )
      }

      const validated = validateEventPayload(parsed)
      if (validated.error) {
        return Response.json(
          { error: validated.error },
          { status: 400, headers: corsHeaders(origin) }
        )
      }

      const { event, target, page, locale, placement } = validated.data
      const cfCountry = request.cf && typeof request.cf.country === 'string' ? request.cf.country : ''
      const country = /^[A-Z]{2}$/.test(cfCountry) ? cfCountry : 'XX'

      if (env && env.SITE_EVENTS && typeof env.SITE_EVENTS.writeDataPoint === 'function') {
        env.SITE_EVENTS.writeDataPoint({
          blobs: [event, target, page, locale, placement, country],
          doubles: [1],
          indexes: [event],
        })
      }

      console.log(
        JSON.stringify({
          message: 'site_event',
          event,
          target,
          page,
          locale,
          placement,
          country,
        })
      )

      return new Response(null, { status: 204, headers: corsHeaders(origin) })
    } catch (error) {
      console.error(
        JSON.stringify({
          message: 'unhandled_error',
          error: error instanceof Error ? error.message : String(error),
        })
      )
      return Response.json(
        { error: 'Internal server error' },
        { status: 500, headers: { 'Cache-Control': 'no-store' } }
      )
    }
  },
}
