# `edgewise-site-metrics` Worker

Cookieless click-event collector for the `edgewiselogic.dev` marketing pages, deployed at `https://metrics.edgewiselogic.dev`.

## Privacy model

- **No cookies, no `localStorage`, no fingerprinting.**
- **No IP addresses, User-Agent strings, or query parameters** are stored.
- **Strict origin allowlist:** only accepts `POST /event` from `https://edgewiselogic.dev` and `https://www.edgewiselogic.dev`.
- **Web Viewer (`/viewer/`) is completely excluded** — zero analytics scripts are loaded there.

## Dataset schema (`edgewise_site_events`)

Stored in Cloudflare Workers Analytics Engine (3-month retention):

| Column | Field | Example values |
| --- | --- | --- |
| `index1` | `event` | `download`, `viewer`, `github`, `releases`, `guide` |
| `blob1` | `event` | `download`, `viewer`, `github`, `releases`, `guide` |
| `blob2` | `target` | `mac-arm64`, `mac-x64`, `win-x64`, `linux-appimage`, `linux-deb`, `web-viewer`, `repo`, `releases`, `standalone-cli`, `pulseview-alternative` |
| `blob3` | `page` | `/`, `/pulseview-alternative.html`, `/zh-hans/`, `/zh-hant/` |
| `blob4` | `locale` | `en`, `zh-hans`, `zh-hant`, `other` |
| `blob5` | `placement` | `nav`, `hero`, `strip`, `will-it-work`, `body`, `footer` |
| `blob6` | `country` | Two-letter ISO country code from Cloudflare edge (e.g. `US`, `GB`, `TW`, `XX`) |
| `double1` | `count` | `1` (aggregate with `SUM(_sample_interval * double1)`) |

## Example SQL queries

Run via Cloudflare's Workers Analytics Engine SQL API (`POST https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/analytics_engine/sql`):

```sql
-- Clicks by event & target over the last 30 days
SELECT
  blob1 AS event,
  blob2 AS target,
  SUM(_sample_interval * double1) AS clicks
FROM edgewise_site_events
WHERE timestamp >= NOW() - INTERVAL '30' DAY
GROUP BY event, target
ORDER BY clicks DESC
```

```sql
-- Installer download clicks by OS and page placement (last 30 days)
SELECT
  blob2 AS target,
  blob5 AS placement,
  blob4 AS locale,
  SUM(_sample_interval * double1) AS clicks
FROM edgewise_site_events
WHERE index1 = 'download'
  AND timestamp >= NOW() - INTERVAL '30' DAY
GROUP BY target, placement, locale
ORDER BY clicks DESC
```
