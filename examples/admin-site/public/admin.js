(function () {
  "use strict";

  var appRoot = document.getElementById("app");
  var viewRoot = null;
  var sitesLink = null;
  var siteContext = null;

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

  function brandIcon() {
    var mark = el("span", "brand-mark");
    mark.setAttribute("aria-hidden", "true");
    mark.innerHTML =
      '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' +
      '<rect x="3.5" y="3.5" width="7" height="7" rx="1.5"/>' +
      '<rect x="13.5" y="3.5" width="7" height="7" rx="1.5"/>' +
      '<rect x="3.5" y="13.5" width="7" height="7" rx="1.5"/>' +
      '<path d="M13.5 17h7M17 13.5v7"/>' +
      "</svg>";
    return mark;
  }

  function svgIcon(className, markup) {
    var span = el("span", "icon" + (className ? " " + className : ""));
    span.setAttribute("aria-hidden", "true");
    span.innerHTML =
      '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' +
      markup +
      "</svg>";
    return span;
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
    brand.appendChild(brandIcon());
    var wordmark = el("span", "brand-wordmark");
    wordmark.appendChild(el("span", "brand-name", "Tessera"));
    wordmark.appendChild(el("span", "brand-sub", "站点管理后台"));
    brand.appendChild(wordmark);

    var navGroup = el("div", "rail-group");
    navGroup.appendChild(el("p", "rail-label", "工作区"));
    var nav = el("nav", "nav");
    sitesLink = el("a", "nav-link");
    sitesLink.href = "#/sites";
    sitesLink.appendChild(
      svgIcon(
        "nav-icon",
        '<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 9h18M7 14h4"/>'
      )
    );
    sitesLink.appendChild(el("span", "nav-label", "站点列表"));
    nav.appendChild(sitesLink);
    navGroup.appendChild(nav);

    siteContext = el("div", "sidebar-context");
    siteContext.hidden = true;

    var railFooter = el("div", "rail-footer");
    var accountCard = el("div", "account-card");
    var avatar = el("span", "account-avatar", "A");
    avatar.setAttribute("aria-hidden", "true");
    var accountText = el("span", "account-text", "已登录 · 管理员");
    var logoutButton = el("button", "rail-logout", "");
    logoutButton.type = "button";
    logoutButton.title = "退出登录";
    logoutButton.appendChild(
      svgIcon(
        "logout-icon",
        '<path d="M10 17l5-5-5-5"/><path d="M15 12H3"/><path d="M15 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4"/>'
      )
    );
    logoutButton.appendChild(el("span", null, "退出登录"));
    logoutButton.addEventListener("click", logout);
    accountCard.appendChild(avatar);
    accountCard.appendChild(accountText);
    accountCard.appendChild(logoutButton);
    railFooter.appendChild(accountCard);

    sidebar.appendChild(brand);
    sidebar.appendChild(navGroup);
    sidebar.appendChild(siteContext);
    sidebar.appendChild(railFooter);

    var main = el("main", "content");
    main.id = "view";

    shell.appendChild(sidebar);
    shell.appendChild(main);
    appRoot.appendChild(shell);
    viewRoot = main;
    return viewRoot;
  }

  function updateNav(route) {
    if (!sitesLink) {
      return;
    }
    var onSites = route.name === "sites";
    sitesLink.className = "nav-link" + (onSites ? " active" : "");
    if (onSites) {
      sitesLink.setAttribute("aria-current", "page");
    } else {
      sitesLink.removeAttribute("aria-current");
    }
    siteContext.textContent = "";
    if (!route.id) {
      siteContext.hidden = true;
      return;
    }
    siteContext.hidden = false;
    siteContext.appendChild(el("p", "rail-label", "当前站点"));
    var siteCard = el("div", "sidebar-site-card");
    siteCard.appendChild(el("span", "sidebar-site-dot"));
    siteCard.appendChild(el("span", "sidebar-site-id mono", route.id));
    siteContext.appendChild(siteCard);
    var links = el("div", "sidebar-site-links");
    var encoded = encodeURIComponent(route.id);
    var configLink = el("a", "sidebar-site-link" + (route.name === "config" ? " active" : ""), "站点配置");
    configLink.href = "#/sites/" + encoded + "/config";
    var filesLink = el("a", "sidebar-site-link" + (route.name === "files" ? " active" : ""), "源码管理");
    filesLink.href = "#/sites/" + encoded + "/files";
    links.appendChild(configLink);
    links.appendChild(filesLink);
    siteContext.appendChild(links);
  }

  function render() {
    if (!appRoot) {
      return;
    }
    var route = parseRoute(window.location.hash);
    var view = ensureShell();
    view.textContent = "";
    view.className = "content" + (route.name === "files" ? " view-files" : "");
    document.body.classList.toggle("route-files", route.name === "files");
    updateNav(route);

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
    copy.appendChild(el("p", "eyebrow", "提示"));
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
