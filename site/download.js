(function () {
  var VERSION = '1.0.0-beta.1';
  var BASE = 'https://github.com/mtharrison/edgewise/releases/download/v' + VERSION + '/';
  var htmlLang = (document.documentElement.getAttribute('lang') || '').toLowerCase();
  var LOCALE = /^zh-(hant|tw|hk|mo)\b/.test(htmlLang)
    ? 'zh-hant'
    : (/^zh\b/.test(htmlLang) ? 'zh-hans' : 'en');
  var STRINGS = {
    en: {
      directTitle: 'Direct download: ',
      otherPlatforms: 'Other platforms:'
    },
    'zh-hant': {
      directTitle: '直接下載：',
      otherPlatforms: '其他平台：'
    },
    'zh-hans': {
      directTitle: '直接下载：',
      otherPlatforms: '其他平台：'
    }
  };
  var TARGETS = {
    'mac-arm64': {
      labels: {
        en: 'Download for macOS (Apple Silicon)',
        'zh-hant': '下載 macOS 版 (Apple Silicon)',
        'zh-hans': '下载 macOS 版 (Apple Silicon)'
      },
      href: BASE + 'Edgewise-' + VERSION + '-mac-arm64.dmg',
      file: 'Edgewise-' + VERSION + '-mac-arm64.dmg'
    },
    'mac-x64': {
      labels: {
        en: 'Download for macOS (Intel)',
        'zh-hant': '下載 macOS 版 (Intel)',
        'zh-hans': '下载 macOS 版 (Intel)'
      },
      href: BASE + 'Edgewise-' + VERSION + '-mac-x64.dmg',
      file: 'Edgewise-' + VERSION + '-mac-x64.dmg'
    },
    'win-x64': {
      labels: {
        en: 'Download for Windows (.exe)',
        'zh-hant': '下載 Windows 版 (.exe)',
        'zh-hans': '下载 Windows 版 (.exe)'
      },
      href: BASE + 'Edgewise-' + VERSION + '-win-x64.exe',
      file: 'Edgewise-' + VERSION + '-win-x64.exe'
    },
    'linux-appimage': {
      labels: {
        en: 'Download for Linux (.AppImage)',
        'zh-hant': '下載 Linux 版 (.AppImage)',
        'zh-hans': '下载 Linux 版 (.AppImage)'
      },
      href: BASE + 'Edgewise-' + VERSION + '-linux-x86_64.AppImage',
      file: 'Edgewise-' + VERSION + '-linux-x86_64.AppImage'
    }
  };

  function isAppleSiliconHeuristic() {
    try {
      var canvas = document.createElement('canvas');
      var gl = canvas.getContext('webgl') || canvas.getContext('experimental-webgl');
      if (gl) {
        var dbg = gl.getExtension('WEBGL_debug_renderer_info');
        var renderer = dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER);
        if (renderer && /Apple/i.test(String(renderer))) return true;
        if (renderer && /Intel|AMD|Radeon|NVIDIA/i.test(String(renderer))) return false;
      }
    } catch (e) {}
    return true; // Default modern macOS to Apple Silicon; Intel link remains visible right below.
  }

  function detectFallback() {
    var ua = navigator.userAgent || '';
    var plat = (navigator.platform || '').toLowerCase();
    if (/android|iphone|ipad|ipod|mobile/i.test(ua)) return null;
    if (/win/i.test(plat) || /windows/i.test(ua)) return 'win-x64';
    if (/mac/i.test(plat) || /macintosh|mac os x/i.test(ua)) {
      return isAppleSiliconHeuristic() ? 'mac-arm64' : 'mac-x64';
    }
    if (/linux/i.test(plat) || /linux/i.test(ua)) return 'linux-appimage';
    return null;
  }

  function applyTarget(key) {
    var target = key && TARGETS[key];
    if (!target) return;
    var s = STRINGS[LOCALE];
    var label = target.labels[LOCALE] || target.labels.en;
    var btns = document.querySelectorAll('[data-os-download]');
    for (var i = 0; i < btns.length; i++) {
      btns[i].textContent = label;
      btns[i].setAttribute('href', target.href);
      btns[i].setAttribute('title', s.directTitle + target.file);
    }
    var stripLabel = document.querySelector('[data-downloads-label]');
    if (stripLabel) stripLabel.textContent = s.otherPlatforms;
    var links = document.querySelectorAll('.downloads-strip a[data-os-key]');
    for (var j = 0; j < links.length; j++) {
      var isCurrent = links[j].getAttribute('data-os-key') === key;
      links[j].classList.toggle('is-current-os', isCurrent);
    }
  }

  function detectAndApply() {
    var fallbackKey = detectFallback();
    applyTarget(fallbackKey);

    var uad = navigator.userAgentData;
    if (!uad || typeof uad.getHighEntropyValues !== 'function') return;
    uad.getHighEntropyValues(['platform', 'architecture']).then(function (vals) {
      var p = String(vals.platform || uad.platform || '').toLowerCase();
      var arch = String(vals.architecture || '').toLowerCase();
      if (p.indexOf('android') !== -1 || p.indexOf('ios') !== -1) return;
      if (p.indexOf('win') !== -1) {
        applyTarget('win-x64');
      } else if (p.indexOf('mac') !== -1) {
        applyTarget(arch === 'x86' ? 'mac-x64' : 'mac-arm64');
      } else if (p.indexOf('linux') !== -1) {
        applyTarget('linux-appimage');
      }
    }).catch(function () {});
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', detectAndApply);
  } else {
    detectAndApply();
  }
})();
