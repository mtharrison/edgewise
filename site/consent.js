// Loads the Google Ads tag only after the visitor accepts advertising cookies.
(function () {
  var TAG_ID = 'AW-924687247';
  // Label of the "Download" conversion action in Google Ads. Nothing is sent while empty.
  var DOWNLOAD_LABEL = '';
  var RELEASE_LINK = /^https:\/\/github\.com\/mtharrison\/edgewise\/releases(\/|$)/;
  var KEY = 'edgewise-ad-consent';
  var choice = null;
  var loaded = false;
  var banner = null;
  var opener = null;

  try { choice = localStorage.getItem(KEY); } catch (e) {}

  window.dataLayer = window.dataLayer || [];
  function gtag() { window.dataLayer.push(arguments); }
  window.gtag = gtag;

  function consent(command, value) {
    gtag('consent', command, {
      ad_storage: value,
      ad_user_data: value,
      ad_personalization: value,
      analytics_storage: 'denied'
    });
  }
  consent('default', 'denied');

  function loadTag() {
    if (loaded) return;
    loaded = true;
    consent('update', 'granted');
    gtag('js', new Date());
    var s = document.createElement('script');
    s.async = true;
    s.src = 'https://www.googletagmanager.com/gtm.js?id=' + TAG_ID;
    document.head.appendChild(s);
  }

  // Google's advertising cookies are first-party, set on the host or its parent domain.
  function clearAdCookies() {
    var domains = [''];
    var parts = location.hostname.split('.');
    for (var i = 0; i < parts.length - 1; i++) {
      domains.push('; domain=.' + parts.slice(i).join('.'));
    }
    document.cookie.split(';').forEach(function (pair) {
      var name = pair.split('=')[0].trim();
      if (!/^(_gcl_|_gac_)/.test(name)) return;
      domains.forEach(function (d) {
        document.cookie = name + '=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/' + d;
      });
    });
  }

  function choose(value) {
    choice = value;
    try { localStorage.setItem(KEY, value); } catch (e) {}
    banner.hidden = true;
    if (opener) opener.focus();
    opener = null;
    if (value === 'granted') {
      loadTag();
    } else {
      if (loaded) consent('update', 'denied');
      clearAdCookies();
      // A loaded tag cannot be unloaded, so start again without it.
      if (loaded) location.reload();
    }
  }

  function init() {
    banner = document.getElementById('consent-banner');
    if (!banner) return;
    banner.querySelector('[data-consent-accept]').addEventListener('click', function () { choose('granted'); });
    banner.querySelector('[data-consent-decline]').addEventListener('click', function () { choose('denied'); });
    var settings = document.getElementById('cookie-settings');
    settings.hidden = false;
    settings.addEventListener('click', function () {
      opener = settings;
      banner.hidden = false;
      banner.focus();
    });
    if (choice !== 'granted' && choice !== 'denied') banner.hidden = false;
  }

  // Counts direct downloads and clicks through to the GitHub releases page,
  // where the tag cannot run. auxclick covers middle-click.
  function trackDownload(event) {
    if (!DOWNLOAD_LABEL || !loaded || choice !== 'granted') return;
    if (event.type === 'auxclick' && event.button !== 1) return;
    var link = event.target.closest && event.target.closest('a[href]');
    if (!link || !RELEASE_LINK.test(link.href)) return;
    gtag('event', 'conversion', { send_to: TAG_ID + '/' + DOWNLOAD_LABEL });
  }
  document.addEventListener('click', trackDownload);
  document.addEventListener('auxclick', trackDownload);

  if (choice === 'granted') loadTag();
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
