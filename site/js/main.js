/**
 * GerberKit static site interactions (vanilla JS, zero dependencies).
 * - Dark/Light theme persistence & theme-matched screenshots
 * - Mobile nav toggle
 * - Hero screenshot tab switcher
 * - Keyboard-accessible screenshot lightbox (Esc, Left, Right)
 * - Copy-to-clipboard buttons (HTTPS & file:// safe)
 * - Config-driven GitHub & release URL hydration
 * - OS auto-detection highlight & safe GitHub Releases API hydration
 */
(function () {
  "use strict";

  var cfg = window.GERBERKIT_CONFIG || {
    githubOwner: "YOUR_GITHUB_USER",
    githubRepo: "gerberkit",
    version: "0.1.0",
    defaultBranch: "main",
    useGitHubApi: false,
    assets: {}
  };

  var THEME_KEY = "gerberkit-theme";

  function getPreferredTheme() {
    try {
      var saved = window.localStorage.getItem(THEME_KEY);
      if (saved === "dark" || saved === "light") return saved;
    } catch (_) {
      // Ignore storage errors on restricted origins
    }
    if (window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches) {
      return "light";
    }
    return "dark";
  }

  function screenshotSrc(stem, theme) {
    return "assets/screenshots/" + theme + "/" + stem + ".webp";
  }

  function applyTheme(theme, persist) {
    document.documentElement.setAttribute("data-theme", theme);
    if (persist) {
      try {
        window.localStorage.setItem(THEME_KEY, theme);
      } catch (_) {
        // Ignore storage errors
      }
    }

    // Update theme-matched screenshots
    var imgs = document.querySelectorAll("img[data-screenshot]");
    for (var i = 0; i < imgs.length; i++) {
      var stem = imgs[i].getAttribute("data-screenshot");
      if (stem) {
        imgs[i].setAttribute("src", screenshotSrc(stem, theme));
      }
    }

    // Update theme toggle button state
    var toggleBtn = document.getElementById("theme-toggle");
    if (toggleBtn) {
      var isDark = theme === "dark";
      toggleBtn.setAttribute("aria-pressed", String(!isDark));
      toggleBtn.setAttribute("aria-label", isDark ? "Switch to light theme" : "Switch to dark theme");
      var label = toggleBtn.querySelector(".theme-label");
      if (label) {
        label.textContent = isDark ? "Light" : "Dark";
      }
      var sun = toggleBtn.querySelector(".icon-sun");
      var moon = toggleBtn.querySelector(".icon-moon");
      if (sun && moon) {
        sun.style.display = isDark ? "block" : "none";
        moon.style.display = isDark ? "none" : "block";
      }
    }
  }

  function initTheme() {
    var current = document.documentElement.getAttribute("data-theme") || getPreferredTheme();
    applyTheme(current, false);

    var toggleBtn = document.getElementById("theme-toggle");
    if (toggleBtn) {
      toggleBtn.addEventListener("click", function () {
        var now = document.documentElement.getAttribute("data-theme") === "dark" ? "light" : "dark";
        applyTheme(now, true);
      });
    }
  }

  /* ------------------------------------------------------------------------
     Mobile Nav Menu
     ------------------------------------------------------------------------ */
  function initMobileNav() {
    var btn = document.getElementById("nav-menu-btn");
    var links = document.getElementById("nav-links");
    if (!btn || !links) return;

    btn.addEventListener("click", function () {
      var open = links.classList.toggle("is-open");
      btn.setAttribute("aria-expanded", String(open));
    });

    links.addEventListener("click", function (ev) {
      if (ev.target && ev.target.tagName === "A") {
        links.classList.remove("is-open");
        btn.setAttribute("aria-expanded", "false");
      }
    });
  }

  /* ------------------------------------------------------------------------
     Hero Screenshot Tab Switcher
     ------------------------------------------------------------------------ */
  function initHeroTabs() {
    var tablist = document.querySelector(".showcase-tabs");
    var heroImg = document.getElementById("hero-screenshot");
    var heroCaption = document.getElementById("hero-caption");
    var zoomBtn = document.getElementById("hero-zoom-btn");
    if (!tablist || !heroImg) return;

    var tabs = Array.prototype.slice.call(tablist.querySelectorAll('[role="tab"]'));

    function activateTab(tab) {
      var stem = tab.getAttribute("data-stem");
      var alt = tab.getAttribute("data-alt") || "";
      var caption = tab.getAttribute("data-caption") || "";
      var galleryIndex = tab.getAttribute("data-gallery-index") || "0";
      var theme = document.documentElement.getAttribute("data-theme") || "dark";

      tabs.forEach(function (t) {
        var selected = t === tab;
        t.setAttribute("aria-selected", String(selected));
        t.setAttribute("tabindex", selected ? "0" : "-1");
      });

      heroImg.setAttribute("data-screenshot", stem);
      heroImg.setAttribute("src", screenshotSrc(stem, theme));
      heroImg.setAttribute("alt", alt);
      if (heroCaption) heroCaption.textContent = caption;
      if (zoomBtn) zoomBtn.setAttribute("data-open-lightbox", galleryIndex);
    }

    tabs.forEach(function (tab, idx) {
      tab.addEventListener("click", function () {
        activateTab(tab);
      });
      tab.addEventListener("keydown", function (ev) {
        var next = null;
        if (ev.key === "ArrowRight") next = tabs[(idx + 1) % tabs.length];
        else if (ev.key === "ArrowLeft") next = tabs[(idx - 1 + tabs.length) % tabs.length];
        else if (ev.key === "Home") next = tabs[0];
        else if (ev.key === "End") next = tabs[tabs.length - 1];
        if (next) {
          ev.preventDefault();
          next.focus();
          activateTab(next);
        }
      });
    });
  }

  /* ------------------------------------------------------------------------
     Accessible Screenshot Lightbox
     ------------------------------------------------------------------------ */
  function initLightbox() {
    var lightbox = document.getElementById("lightbox");
    if (!lightbox) return;

    var triggers = Array.prototype.slice.call(document.querySelectorAll(".gallery-trigger"));
    if (!triggers.length) return;

    var items = triggers.map(function (btn) {
      var img = btn.querySelector("img");
      var fig = btn.closest("figure");
      var titleEl = fig ? fig.querySelector(".gallery-title") : null;
      var descEl = fig ? fig.querySelector(".gallery-desc") : null;
      return {
        stem: img ? img.getAttribute("data-screenshot") : "",
        alt: img ? img.getAttribute("alt") : "",
        title: titleEl ? titleEl.textContent : "",
        desc: descEl ? descEl.textContent : ""
      };
    });

    var lbImg = document.getElementById("lightbox-img");
    var lbTitle = document.getElementById("lightbox-title");
    var lbDesc = document.getElementById("lightbox-desc");
    var lbCounter = document.getElementById("lightbox-counter");
    var btnPrev = document.getElementById("lightbox-prev");
    var btnNext = document.getElementById("lightbox-next");
    var btnClose = document.getElementById("lightbox-close");

    var currentIndex = 0;
    var lastFocused = null;

    function render(index) {
      currentIndex = (index + items.length) % items.length;
      var item = items[currentIndex];
      var theme = document.documentElement.getAttribute("data-theme") || "dark";
      lbImg.setAttribute("data-screenshot", item.stem);
      lbImg.setAttribute("src", screenshotSrc(item.stem, theme));
      lbImg.setAttribute("alt", item.alt);
      lbTitle.textContent = item.title;
      lbDesc.textContent = item.desc;
      lbCounter.textContent = (currentIndex + 1) + " / " + items.length;
    }

    function open(index, opener) {
      lastFocused = opener || document.activeElement;
      render(index);
      lightbox.hidden = false;
      document.body.style.overflow = "hidden";
      if (btnClose) btnClose.focus();
    }

    function close() {
      if (lightbox.hidden) return;
      lightbox.hidden = true;
      document.body.style.overflow = "";
      if (lastFocused && typeof lastFocused.focus === "function") {
        lastFocused.focus();
      }
    }

    triggers.forEach(function (btn, idx) {
      btn.addEventListener("click", function () {
        open(idx, btn);
      });
    });

    var heroZoom = document.getElementById("hero-zoom-btn");
    if (heroZoom) {
      heroZoom.addEventListener("click", function () {
        var idx = parseInt(heroZoom.getAttribute("data-open-lightbox") || "0", 10);
        open(isNaN(idx) ? 0 : idx, heroZoom);
      });
    }

    if (btnPrev) btnPrev.addEventListener("click", function () { render(currentIndex - 1); });
    if (btnNext) btnNext.addEventListener("click", function () { render(currentIndex + 1); });
    if (btnClose) btnClose.addEventListener("click", close);

    lightbox.addEventListener("click", function (ev) {
      if (ev.target === lightbox) close();
    });

    document.addEventListener("keydown", function (ev) {
      if (lightbox.hidden) return;
      if (ev.key === "Escape") {
        ev.preventDefault();
        close();
      } else if (ev.key === "ArrowLeft") {
        ev.preventDefault();
        render(currentIndex - 1);
      } else if (ev.key === "ArrowRight") {
        ev.preventDefault();
        render(currentIndex + 1);
      }
    });
  }

  /* ------------------------------------------------------------------------
     Copy-to-Clipboard Buttons
     ------------------------------------------------------------------------ */
  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      return navigator.clipboard.writeText(text);
    }
    return new Promise(function (resolve, reject) {
      try {
        var ta = document.createElement("textarea");
        ta.value = text;
        ta.style.position = "fixed";
        ta.style.left = "-9999px";
        document.body.appendChild(ta);
        ta.select();
        var ok = document.execCommand("copy");
        document.body.removeChild(ta);
        if (ok) resolve();
        else reject(new Error("copy failed"));
      } catch (err) {
        reject(err);
      }
    });
  }

  function initCopyButtons() {
    var buttons = document.querySelectorAll(".copy-btn[data-copy-target]");
    for (var i = 0; i < buttons.length; i++) {
      (function (btn) {
        btn.addEventListener("click", function () {
          var targetId = btn.getAttribute("data-copy-target");
          var target = targetId ? document.getElementById(targetId) : null;
          if (!target) return;
          var text = target.textContent.trim();
          copyText(text).then(function () {
            var orig = btn.getAttribute("data-label") || btn.textContent;
            btn.setAttribute("data-label", orig);
            btn.setAttribute("data-copied", "true");
            btn.textContent = "Copied";
            window.setTimeout(function () {
              btn.removeAttribute("data-copied");
              btn.textContent = orig;
            }, 1600);
          }).catch(function () {
            btn.textContent = "Failed";
            window.setTimeout(function () {
              btn.textContent = "Copy";
            }, 1600);
          });
        });
      })(buttons[i]);
    }
  }

  /* ------------------------------------------------------------------------
     Config-Driven URL Hydration & GitHub Releases API Enhancement
     ------------------------------------------------------------------------ */
  function repoBaseUrl() {
    return "https://github.com/" + cfg.githubOwner + "/" + cfg.githubRepo;
  }

  function releaseAssetUrl(version, filename) {
    return repoBaseUrl() + "/releases/download/v" + version + "/" + filename;
  }

  function resolveAssetName(key, version) {
    var tpl = (cfg.assets && cfg.assets[key]) || "";
    return tpl.replace(/\{version\}/g, version);
  }

  function hydrateStaticUrls(version) {
    var base = repoBaseUrl();
    var branch = cfg.defaultBranch || "main";

    var linkMap = {
      repo: base,
      releases: base + "/releases",
      latestRelease: base + "/releases/tag/v" + version,
      changelog: base + "/blob/" + branch + "/CHANGELOG.md",
      license: base + "/blob/" + branch + "/LICENSE",
      lucideLicense: base + "/blob/" + branch + "/crates/pcb-ui/assets/icons/LICENSE",
      issues: base + "/issues",
      contributing: base + "/blob/" + branch + "/CONTRIBUTING.md"
    };

    var links = document.querySelectorAll("a[data-gh]");
    for (var i = 0; i < links.length; i++) {
      var key = links[i].getAttribute("data-gh");
      if (key && linkMap[key]) {
        links[i].setAttribute("href", linkMap[key]);
      }
    }

    var verNodes = document.querySelectorAll("[data-version]");
    for (var j = 0; j < verNodes.length; j++) {
      verNodes[j].textContent = "v" + version;
    }

    var assetLinks = document.querySelectorAll("a[data-asset]");
    for (var k = 0; k < assetLinks.length; k++) {
      var aKey = assetLinks[k].getAttribute("data-asset");
      var fname = resolveAssetName(aKey, version);
      if (fname) {
        assetLinks[k].setAttribute("href", releaseAssetUrl(version, fname));
        var fileEl = assetLinks[k].querySelector(".download-btn-file");
        if (fileEl) fileEl.textContent = fname;
      }
    }

    // Update checksum commands containing version placeholder if present
    var verCmds = document.querySelectorAll("[data-version-inline]");
    for (var m = 0; m < verCmds.length; m++) {
      verCmds[m].textContent = version;
    }

    // Update git clone URL and repo folder name from config
    var cloneNodes = document.querySelectorAll("[data-gh-clone]");
    for (var c = 0; c < cloneNodes.length; c++) {
      cloneNodes[c].textContent = base + ".git";
    }
    var repoNodes = document.querySelectorAll("[data-gh-repo]");
    for (var r = 0; r < repoNodes.length; r++) {
      repoNodes[r].textContent = cfg.githubRepo;
    }
  }

  function formatBytes(bytes) {
    if (!bytes || bytes <= 0) return "";
    var mb = bytes / (1024 * 1024);
    if (mb >= 1) return mb.toFixed(1) + " MB";
    return Math.round(bytes / 1024) + " KB";
  }

  function hydrateFromGitHubApi() {
    if (!cfg.useGitHubApi) return;
    if (!document.getElementById("downloads-page")) return;
    if (window.location.protocol === "file:") return;
    if (!cfg.githubOwner || cfg.githubOwner === "YOUR_GITHUB_USER") return;
    if (typeof window.fetch !== "function") return;

    var url = "https://api.github.com/repos/" +
      encodeURIComponent(cfg.githubOwner) + "/" +
      encodeURIComponent(cfg.githubRepo) + "/releases/latest";

    var controller = typeof AbortController === "function" ? new AbortController() : null;
    var timer = controller ? window.setTimeout(function () { controller.abort(); }, 5000) : null;

    window.fetch(url, {
      headers: { Accept: "application/vnd.github+json" },
      signal: controller ? controller.signal : undefined
    })
      .then(function (res) {
        if (!res.ok) return null;
        return res.json();
      })
      .then(function (data) {
        if (timer) window.clearTimeout(timer);
        if (!data || !data.tag_name) return;

        var liveVersion = String(data.tag_name).replace(/^v/, "");
        hydrateStaticUrls(liveVersion);

        var latestLink = document.querySelector('a[data-gh="latestRelease"]');
        if (latestLink && data.html_url) {
          latestLink.setAttribute("href", data.html_url);
        }

        var dateEl = document.getElementById("release-date");
        if (dateEl && data.published_at) {
          var d = new Date(data.published_at);
          if (!isNaN(d.getTime())) {
            dateEl.textContent = "Published " + d.toISOString().slice(0, 10);
          }
        }

        if (Array.isArray(data.assets) && data.assets.length) {
          var byName = {};
          data.assets.forEach(function (a) {
            if (a && a.name) byName[a.name] = a;
          });

          var assetLinks = document.querySelectorAll("a[data-asset]");
          for (var i = 0; i < assetLinks.length; i++) {
            var aKey = assetLinks[i].getAttribute("data-asset");
            var expected = resolveAssetName(aKey, liveVersion);
            var matched = byName[expected];
            if (matched && matched.browser_download_url) {
              assetLinks[i].setAttribute("href", matched.browser_download_url);
              var metaEl = assetLinks[i].querySelector(".download-btn-meta");
              if (metaEl && matched.size) {
                metaEl.textContent = formatBytes(matched.size);
              }
            }
          }
        }
      })
      .catch(function () {
        if (timer) window.clearTimeout(timer);
        // Silent fallback to static URLs
      });
  }

  /* ------------------------------------------------------------------------
     OS Auto-Detection Highlight (downloads.html)
     ------------------------------------------------------------------------ */
  function initOsDetection() {
    var page = document.getElementById("downloads-page");
    if (!page) return;

    var platformStr = "";
    if (navigator.userAgentData && navigator.userAgentData.platform) {
      platformStr = navigator.userAgentData.platform;
    } else {
      platformStr = (navigator.platform || "") + " " + (navigator.userAgent || "");
    }
    platformStr = platformStr.toLowerCase();

    var detected = null;
    if (platformStr.indexOf("win") !== -1) detected = "windows";
    else if (platformStr.indexOf("mac") !== -1) detected = "macos";
    else if (platformStr.indexOf("linux") !== -1 && platformStr.indexOf("android") === -1) detected = "linux";

    if (!detected) return;
    var card = document.querySelector('.platform-card[data-os="' + detected + '"]');
    if (!card) return;

    card.classList.add("is-detected");
    var badge = card.querySelector(".os-detected-badge");
    if (badge) {
      badge.hidden = false;
    }
  }

  /* ------------------------------------------------------------------------
     Bootstrap
     ------------------------------------------------------------------------ */
  document.addEventListener("DOMContentLoaded", function () {
    initTheme();
    initMobileNav();
    initHeroTabs();
    initLightbox();
    initCopyButtons();
    hydrateStaticUrls(cfg.version || "0.1.0");
    initOsDetection();
    hydrateFromGitHubApi();
  });
})();
