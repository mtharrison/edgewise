/**
 * Strictly allow-lists external URLs that Edgewise is permitted to open from the renderer.
 * Only HTTPS links under `https://github.com/mtharrison/edgewise` are permitted.
 */
export function validateAllowedExternalUrl(rawUrl: string): string {
  if (typeof rawUrl !== 'string' || !rawUrl.trim()) {
    throw new Error('Invalid URL')
  }
  let parsed: URL
  try {
    parsed = new URL(rawUrl)
  } catch {
    throw new Error('Invalid URL')
  }
  if (parsed.protocol !== 'https:') {
    throw new Error(`Disallowed URL protocol: ${parsed.protocol}`)
  }
  if (parsed.username || parsed.password) {
    throw new Error('Disallowed URL credentials')
  }
  if (parsed.hostname.toLowerCase() !== 'github.com') {
    throw new Error(`Disallowed URL host: ${parsed.hostname}`)
  }
  if (parsed.port !== '' && parsed.port !== '443') {
    throw new Error(`Disallowed URL port: ${parsed.port}`)
  }
  const path = parsed.pathname
  if (path !== '/mtharrison/edgewise' && !path.startsWith('/mtharrison/edgewise/')) {
    throw new Error(`Disallowed URL path: ${path}`)
  }
  return parsed.toString()
}
