// Cookieless click-event telemetry for edgewiselogic.dev marketing pages.
// Sends aggregate CTA/download counts to metrics.edgewiselogic.dev without
// cookies, localStorage, or PII. Not loaded in /viewer/.
(function () {
  var ENDPOINT = 'https://metrics.edgewiselogic.dev/event';
  var CF_BEACON_SRC = 'https://static.cloudflareinsights.com/beacon.min.js';
  var CF_BEACON_TOKEN = '15cd6bf95fec4aed99fdd6e8d9b76a21';
  var PROD_HOSTS = { 'edgewiselogic.dev': true, 'www.edgewiselogic.dev': true };
  var REPO_HOST = 'github.com';
  var REPO_PREFIX = '/mtharrison/edgewise';

  function detectLocale(langAttr) {
    var lang = String(langAttr || '').toLowerCase();
    if (/^zh-(hant|tw|hk|mo)\b/.test(lang)) return 'zh-hant';
    if (/^zh\b/.test(lang)) return 'zh-hans';
    if (/^en\b/.test(lang)) return 'en';
    return 'other';
  }

  function detectPlacement(el) {
    if (!el || typeof el.closest !== 'function') return 'body';
    if (el.closest('.downloads-strip')) return 'strip';
    if (el.closest('header, nav')) return 'nav';
    if (el.closest('.hero')) return 'hero';
    if (el.closest('#will-it-work')) return 'will-it-work';
    if (el.closest('footer')) return 'footer';
    return 'body';
  }

  function inferAssetTarget(pathname, osKey) {
    if (osKey) return String(osKey).toLowerCase();
    var lower = pathname.toLowerCase();
    if (/-mac-arm64\.dmg$/.test(lower)) return 'mac-arm64';
    if (/-mac-x64\.dmg$/.test(lower)) return 'mac-x64';
    if (/-win-x64\.exe$/.test(lower)) return 'win-x64';
    if (/\.appimage$/.test(lower)) return 'linux-appimage';
    if (/\.deb$/.test(lower)) return 'linux-deb';
    return 'release-asset';
  }

  function classifyLink(opts) {
    var href = opts && opts.href;
    if (!href || href.charAt(0) === '#') return null;
    if (opts.hasHreflang) return null;

    var base = opts.baseUrl || 'https://edgewiselogic.dev/';
    var url;
    try {
      url = new URL(href, base);
    } catch (e) {
      return null;
    }

    var baseUrl;
    try {
      baseUrl = new URL(base);
    } catch (e) {
      return null;
    }

    var placement = opts.placement || 'body';

    if (url.hostname === REPO_HOST) {
      var p = url.pathname.replace(/\/+$/, '');
      if (p !== REPO_PREFIX && p.indexOf(REPO_PREFIX + '/') !== 0) return null;
      var rest = p.slice(REPO_PREFIX.length);

      if (rest.indexOf('/releases/download/') === 0) {
        return {
          event: 'download',
          target: inferAssetTarget(rest, opts.osKey)
        };
      }
      if (rest === '/releases' || rest.indexOf('/releases/tag/') === 0) {
        if (opts.isPrimaryDownload) {
          return { event: 'download', target: 'releases-fallback' };
        }
        if (placement === 'strip') {
          return { event: 'releases', target: 'standalone-cli' };
        }
        return { event: 'releases', target: 'releases' };
      }
      if (rest.indexOf('/blob/') === 0) {
        if (/\/docs\/cli\.md$/i.test(rest)) return { event: 'github', target: 'cli-docs' };
        if (/\/examples\/scripts\//i.test(rest)) return { event: 'github', target: 'scripts-docs' };
        if (/\/docs\/browser-niche-decoders\.md$/i.test(rest)) {
          return { event: 'github', target: 'niche-decoders-docs' };
        }
        if (/60-edgewise\.rules$/i.test(rest)) return { event: 'github', target: 'linux-udev-rules' };
      }
      return { event: 'github', target: 'repo' };
    }

    if (url.origin === baseUrl.origin) {
      if (url.pathname === '/viewer' || url.pathname.indexOf('/viewer/') === 0) {
        return { event: 'viewer', target: 'web-viewer' };
      }
      if (/\/pulseview-alternative\.html$/i.test(url.pathname)) {
        return { event: 'guide', target: 'pulseview-alternative' };
      }
    }

    return null;
  }

  function isProductionHost(hostname) {
    return Boolean(PROD_HOSTS[String(hostname || '').toLowerCase()]);
  }

  function sendEvent(payload) {
    var body = JSON.stringify(payload);
    try {
      if (typeof navigator !== 'undefined' && typeof navigator.sendBeacon === 'function') {
        var sent = navigator.sendBeacon(ENDPOINT, new Blob([body], { type: 'text/plain' }));
        if (sent) return;
      }
    } catch (e) {}

    try {
      if (typeof fetch === 'function') {
        fetch(ENDPOINT, {
          method: 'POST',
          headers: { 'Content-Type': 'text/plain' },
          body: body,
          keepalive: true,
          mode: 'cors',
          credentials: 'omit'
        }).catch(function () {});
      }
    } catch (e) {}
  }

  function loadCloudflareWebAnalytics() {
    if (document.querySelector('script[data-cf-beacon]')) return;
    var s = document.createElement('script');
    s.type = 'module';
    s.src = CF_BEACON_SRC;
    s.setAttribute('data-cf-beacon', JSON.stringify({ token: CF_BEACON_TOKEN }));
    (document.head || document.documentElement).appendChild(s);
  }

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = {
      ENDPOINT: ENDPOINT,
      CF_BEACON_SRC: CF_BEACON_SRC,
      CF_BEACON_TOKEN: CF_BEACON_TOKEN,
      classifyLink: classifyLink,
      detectLocale: detectLocale,
      detectPlacement: detectPlacement,
      isProductionHost: isProductionHost
    };
    return;
  }

  if (typeof document === 'undefined' || typeof location === 'undefined') return;
  if (!isProductionHost(location.hostname)) return;

  loadCloudflareWebAnalytics();

  function handlePointerClick(e) {
    if (e.type === 'click' && e.button !== 0) return;
    if (e.type === 'auxclick' && e.button !== 1) return;

    var rawTarget = e.target;
    var el = rawTarget && rawTarget.nodeType === 1 ? rawTarget : (rawTarget && rawTarget.parentElement);
    if (!el || typeof el.closest !== 'function') return;
    var anchor = el.closest('a[href]');
    if (!anchor) return;

    var placement = detectPlacement(anchor);
    var match = classifyLink({
      href: anchor.getAttribute('href'),
      baseUrl: location.href,
      osKey: anchor.getAttribute('data-os-key'),
      isPrimaryDownload: anchor.hasAttribute('data-os-download'),
      hasHreflang: anchor.hasAttribute('hreflang'),
      placement: placement
    });
    if (!match) return;

    sendEvent({
      event: match.event,
      target: match.target,
      page: location.pathname || '/',
      locale: detectLocale(document.documentElement.getAttribute('lang')),
      placement: placement
    });
  }

  document.addEventListener('click', handlePointerClick, true);
  document.addEventListener('auxclick', handlePointerClick, true);
})();
