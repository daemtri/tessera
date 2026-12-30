(function () {
  "use strict";

  var appRoot = document.getElementById("app");
  var viewRoot = null;
  var sitesLink = null;

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) {
      node.className = className;
    }
    if (text !== undefined && text !== null) {
      node.textContent = String(text);
    }
    return node;
  }

  function parseRoute(hash) {
    var raw = typeof hash === "string" && hash.length > 0 ? hash : "#/sites";
    var configMatch = /^#\/sites\/([^/]+)\/config$/.exec(raw);
    if (configMatch) {
      return { name: "config", id: decodeId(configMatch[1]) };
    }
    var filesMatch = /^#\/sites\/([^/]+)\/files$/.exec(raw);
    if (filesMatch) {
      return { name: "files", id: decodeId(filesMatch[1]) };
    }
    return { name: "sites" };
  }

  function decodeId(encoded) {
    try {
      return decodeURIComponent(encoded);
    } catch (ignored) {
      return encoded;
    }
  }

  function logout() {
    fetch("/logout", {
      method: "POST",
      credentials: "same-origin",
      headers: { "X-Tessera-Admin": "1" }
    }).then(
      function () {
        window.location.href = "/login";
      },
      function () {
        window.location.href = "/login";
      }
    );
  }

  function ensureShell() {
    if (viewRoot) {
      return viewRoot;
    }
    appRoot.textContent = "";

    var shell = el("div", "shell");

    var sidebar = el("aside", "topbar");
    var brand = el("a", "brand");
    brand.href = "#/sites";
    brand.appendChild(el("span", "brand-mark", "T"));
    var wordmark = el("span", "brand-wordmark");
    wordmark.appendChild(el("span", "brand-name", "TESSERA"));
    wordmark.appendChild(el("span", "brand-sub", "SITE ATELIER"));
    brand.appendChild(wordmark);

    var nav = el("nav", "nav");
    sitesLink = el("a", "nav-link");
    sitesLink.href = "#/sites";
    sitesLink.appendChild(el("span", "nav-index", "01"));
    sitesLink.appendChild(el("span", "nav-label", "站点列表"));
    nav.appendChild(sitesLink);

    var railFooter = el("div", "rail-footer");
    railFooter.appendChild(el("p", "rail-tag", "PRIVATE CONSOLE"));
    var logoutButton = el("button", "secondary rail-logout", "退出登录");
    logoutButton.type = "button";
    logoutButton.addEventListener("click", logout);
    railFooter.appendChild(logoutButton);

    sidebar.appendChild(brand);
    sidebar.appendChild(nav);
    sidebar.appendChild(railFooter);

    var main = el("main", "content");
    main.id = "view";

    shell.appendChild(sidebar);
    shell.appendChild(main);
    appRoot.appendChild(shell);
    viewRoot = main;
    return viewRoot;
  }

  function updateNav() {
    if (!sitesLink) {
      return;
    }
    sitesLink.className = "nav-link active";
    sitesLink.setAttribute("aria-current", "page");
  }

  function render() {
    if (!appRoot) {
      return;
    }
    var route = parseRoute(window.location.hash);
    var view = ensureShell();
    view.textContent = "";
    updateNav();

    if (route.name === "config") {
      if (window.TesseraAdminSites && typeof window.TesseraAdminSites.renderConfig === "function") {
        window.TesseraAdminSites.renderConfig(view, route.id);
      } else {
        renderUnavailable(view, "配置界面未加载");
      }
      return;
    }
    if (route.name === "files") {
      if (window.TesseraAdminFiles && typeof window.TesseraAdminFiles.render === "function") {
        window.TesseraAdminFiles.render(view, route.id);
      } else {
        renderUnavailable(view, "源码管理界面未加载");
      }
      return;
    }
    if (window.TesseraAdminSites && typeof window.TesseraAdminSites.renderSites === "function") {
      window.TesseraAdminSites.renderSites(view);
    } else {
      renderUnavailable(view, "站点列表界面未加载");
    }
  }

  function renderUnavailable(root, message) {
    var head = el("div", "page-head");
    var copy = el("div", "page-head-main");
    copy.appendChild(el("p", "eyebrow", "SYSTEM NOTICE"));
    copy.appendChild(el("h1", null, "界面暂不可用"));
    copy.appendChild(el("p", "page-sub", "管理界面资源未能正常加载，请刷新页面重试。"));
    head.appendChild(copy);
    root.appendChild(head);
    var notice = el("p", "notice notice-error", message);
    notice.setAttribute("role", "alert");
    root.appendChild(notice);
  }

  function start() {
    if (!appRoot) {
      return;
    }
    if (
      !window.location.hash ||
      window.location.hash === "#" ||
      window.location.hash === "#/"
    ) {
      window.history.replaceState(null, "", "#/sites");
    }
    render();
  }

  window.addEventListener("hashchange", render);

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start);
  } else {
    start();
  }
})();
