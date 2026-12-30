(function () {
  "use strict";

  var appRoot = document.getElementById("app");
  var viewRoot = null;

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

    var header = document.createElement("header");
    header.className = "topbar";

    var brand = document.createElement("a");
    brand.className = "brand";
    brand.href = "#/sites";
    brand.textContent = "Tessera 站点管理";

    var nav = document.createElement("nav");
    nav.className = "nav";

    var sitesLink = document.createElement("a");
    sitesLink.href = "#/sites";
    sitesLink.textContent = "站点列表";

    var logoutButton = document.createElement("button");
    logoutButton.type = "button";
    logoutButton.className = "secondary";
    logoutButton.textContent = "退出登录";
    logoutButton.addEventListener("click", logout);

    nav.appendChild(sitesLink);
    nav.appendChild(logoutButton);
    header.appendChild(brand);
    header.appendChild(nav);

    var main = document.createElement("main");
    main.className = "content";
    main.id = "view";

    appRoot.appendChild(header);
    appRoot.appendChild(main);
    viewRoot = main;
    return viewRoot;
  }

  function render() {
    if (!appRoot) {
      return;
    }
    var route = parseRoute(window.location.hash);
    var view = ensureShell();
    view.textContent = "";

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
    var heading = document.createElement("h1");
    heading.textContent = "Tessera 站点管理";
    var notice = document.createElement("p");
    notice.className = "notice notice-error";
    notice.setAttribute("role", "alert");
    notice.textContent = message;
    root.appendChild(heading);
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
