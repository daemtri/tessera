(function () {
  "use strict";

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

  function clear(node) {
    node.textContent = "";
  }

  function formatError(err) {
    if (err && typeof err.code === "string" && err.code.length > 0) {
      if (typeof err.message === "string" && err.message.indexOf(err.code + ":") === 0) {
        return err.message;
      }
      return err.code + ": " + (err.message || "请求失败");
    }
    if (err && typeof err.message === "string" && err.message.length > 0) {
      return "error: " + err.message;
    }
    return "error: 请求失败";
  }

  function createMessages() {
    var box = el("div", "messages");
    return {
      element: box,
      clear: function () {
        clear(box);
      },
      show: function (kind, text) {
        clear(box);
        var isError = kind === "error";
        var item = el(
          "div",
          "notice " + (isError ? "notice-error" : "notice-success"),
          text
        );
        if (isError) {
          item.setAttribute("role", "alert");
        }
        box.appendChild(item);
      }
    };
  }

  function createField(labelText, control, wide) {
    var wrap = el("div", wide ? "field span-2" : "field");
    var label = el("label", "field-label", labelText);
    if (control.id) {
      label.setAttribute("for", control.id);
    }
    wrap.appendChild(label);
    wrap.appendChild(control);
    return wrap;
  }

  function createInput(type, className, placeholder) {
    var input = document.createElement("input");
    input.type = type;
    if (className) {
      input.className = className;
    }
    if (placeholder) {
      input.setAttribute("placeholder", placeholder);
    }
    return input;
  }

  function createTextarea(className, rows, placeholder) {
    var area = document.createElement("textarea");
    if (className) {
      area.className = className;
    }
    if (rows) {
      area.rows = rows;
    }
    if (placeholder) {
      area.setAttribute("placeholder", placeholder);
    }
    return area;
  }

  function createCheckbox(labelText) {
    var wrap = el("label", "checkbox");
    var input = document.createElement("input");
    input.type = "checkbox";
    var text = el("span", null, labelText);
    wrap.appendChild(input);
    wrap.appendChild(text);
    return { element: wrap, input: input };
  }

  function createDomainsEditor(initialDomains) {
    var wrap = el("div", "domains-editor");
    var rows = el("div", "domain-rows");

    function addRow(domain) {
      var row = el("div", "domain-row");
      var host = createInput("text", "domain-host", "域名 host，例如 example.com");
      host.setAttribute("aria-label", "域名 host");
      var path = createInput("text", "domain-path", "/");
      path.setAttribute("aria-label", "挂载路径 path，例如 /inkos，默认 /");
      var certificate = createInput("text", "domain-cert", "证书路径（可选）");
      certificate.setAttribute("aria-label", "证书路径");
      if (domain && typeof domain === "object") {
        if (typeof domain.host === "string") {
          host.value = domain.host;
        }
        if (typeof domain.path === "string") {
          path.value = domain.path;
        }
        if (typeof domain.certificate === "string") {
          certificate.value = domain.certificate;
        }
      }
      var remove = el("button", "secondary small", "移除");
      remove.type = "button";
      remove.addEventListener("click", function () {
        rows.removeChild(row);
      });
      row.appendChild(host);
      row.appendChild(path);
      row.appendChild(certificate);
      row.appendChild(remove);
      rows.appendChild(row);
    }

    var list = Array.isArray(initialDomains) ? initialDomains : [];
    if (list.length === 0) {
      addRow(null);
    } else {
      for (var i = 0; i < list.length; i++) {
        addRow(list[i]);
      }
    }

    var addButton = el("button", "secondary small", "添加域名");
    addButton.type = "button";
    addButton.addEventListener("click", function () {
      addRow(null);
    });

    wrap.appendChild(rows);
    wrap.appendChild(addButton);

    return {
      element: wrap,
      value: function () {
        var out = [];
        var rowNodes = rows.querySelectorAll(".domain-row");
        for (var index = 0; index < rowNodes.length; index++) {
          var row = rowNodes[index];
          var hostInput = row.querySelector(".domain-host");
          var pathInput = row.querySelector(".domain-path");
          var certInput = row.querySelector(".domain-cert");
          var host = hostInput ? hostInput.value.trim() : "";
          var path = pathInput ? pathInput.value.trim() : "";
          if (!path) {
            path = "/";
          }
          var certificate = certInput ? certInput.value.trim() : "";
          if (!host && !certificate) {
            continue;
          }
          out.push({ host: host, path: path, certificate: certificate || null });
        }
        return out;
      }
    };
  }

  function parseSettings(text) {
    var trimmed = String(text || "").trim();
    if (trimmed.length === 0) {
      return { ok: true, value: {} };
    }
    var parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch (ignored) {
      return { ok: false, message: "invalid_argument: settings 不是合法 JSON" };
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { ok: false, message: "invalid_argument: settings 必须是 JSON 对象" };
    }
    return { ok: true, value: parsed };
  }

  function formatDomains(domains) {
    if (!Array.isArray(domains) || domains.length === 0) {
      return "—";
    }
    var parts = [];
    for (var i = 0; i < domains.length; i++) {
      var domain = domains[i];
      if (!domain || typeof domain !== "object") {
        continue;
      }
      var host = typeof domain.host === "string" ? domain.host : "";
      var path = typeof domain.path === "string" ? domain.path.trim() : "";
      var certificate =
        typeof domain.certificate === "string" ? domain.certificate : "";
      var label = host;
      if (path && path !== "/") {
        label += path.charAt(0) === "/" ? path : "/" + path;
      }
      if (certificate) {
        parts.push(label + " (" + certificate + ")");
      } else if (label) {
        parts.push(label);
      }
    }
    return parts.length > 0 ? parts.join(", ") : "—";
  }

  function createPageHeading(eyebrow, title, subtitle) {
    var head = el("div", "page-head");
    var copy = el("div", "page-head-main");
    copy.appendChild(el("p", "eyebrow", eyebrow));
    copy.appendChild(el("h1", null, title));
    if (subtitle) {
      copy.appendChild(el("p", "page-sub", subtitle));
    }
    head.appendChild(copy);
    return head;
  }

  function buildDraft(baseUrl, defaultInput, timeoutInput, domainsEditor, settings) {
    var timeout = timeoutInput.value.trim();
    return {
      base_url: baseUrl.value.trim(),
      default: defaultInput.checked,
      runtime_timeout: timeout.length > 0 ? timeout : null,
      domains: domainsEditor.value(),
      settings: settings
    };
  }

  function renderSites(root) {
    clear(root);

    var api = window.TesseraAdmin.api;
    var messages = createMessages();

    var head = createPageHeading(
      "管理后台",
      "站点管理",
      "管理已授权站点的配置、域名与源码，保存前会自动校验完整站点快照。"
    );
    var refresh = el("button", "secondary small", "刷新列表");
    refresh.type = "button";
    refresh.addEventListener("click", loadList);
    var newButton = el("button", null, "新建站点");
    newButton.type = "button";
    head.appendChild(refresh);
    head.appendChild(newButton);
    root.appendChild(head);
    root.appendChild(messages.element);

    var stats = el("div", "stat-strip");
    var totalValue = el("span", "stat-value", "—");
    var validValue = el("span", "stat-value", "—");
    var invalidValue = el("span", "stat-value", "—");
    function makeStat(label, valueNode) {
      var card = el("div", "stat-card");
      card.appendChild(el("span", "stat-label", label));
      card.appendChild(valueNode);
      return card;
    }
    stats.appendChild(makeStat("授权站点", totalValue));
    stats.appendChild(makeStat("运行正常", validValue));
    stats.appendChild(makeStat("需要处理", invalidValue));
    root.appendChild(stats);

    // Site table
    var listCard = el("section", "card");
    listCard.appendChild(el("h2", null, "授权站点"));
    var listBody = el("div", "table-wrap");
    listCard.appendChild(listBody);
    root.appendChild(listCard);

    // Create form in a modal dialog
    var createOverlay = el("div", "modal-backdrop");
    createOverlay.hidden = true;
    var createDialog = el("div", "modal");
    createDialog.setAttribute("role", "dialog");
    createDialog.setAttribute("aria-modal", "true");
    createDialog.setAttribute("aria-labelledby", "new-site-title");
    var dialogHead = el("div", "modal-head");
    var dialogTitle = el("h2", null, "新建站点");
    dialogTitle.id = "new-site-title";
    dialogHead.appendChild(dialogTitle);
    var dialogClose = el("button", "icon-button", "×");
    dialogClose.type = "button";
    dialogClose.setAttribute("aria-label", "关闭");
    dialogHead.appendChild(dialogClose);
    createDialog.appendChild(dialogHead);
    var createCard = el("div", "modal-body");
    createCard.appendChild(
      el("p", "modal-sub", "创建一个新的 JS 站点并生成 starter index.js，创建后进入站点配置。")
    );
    var createForm = el("form", "form-grid");
    createForm.setAttribute("novalidate", "novalidate");

    var idInput = createInput("text", null, "site-id");
    idInput.id = "new-site-id";
    idInput.required = true;
    var baseUrlInput = createInput("text", null, "https://example.com");
    baseUrlInput.id = "new-site-base-url";
    baseUrlInput.required = true;
    var timeoutInput = createInput("text", null, "2s");
    timeoutInput.id = "new-site-timeout";
    timeoutInput.value = "2s";
    var defaultBox = createCheckbox("设为默认站点（default）");
    defaultBox.input.id = "new-site-default";
    var domains = createDomainsEditor([]);
    var settingsArea = createTextarea(null, 6, "{}");
    settingsArea.id = "new-site-settings";
    settingsArea.value = "{}";

    createForm.appendChild(createField("站点 ID", idInput));
    createForm.appendChild(createField("base_url", baseUrlInput));
    createForm.appendChild(createField("runtime_timeout", timeoutInput));
    createForm.appendChild(createField("默认站点", defaultBox.element));
    createForm.appendChild(
      createField("domains（host / path / certificate）", domains.element, true)
    );
    createForm.appendChild(
      createField("settings（JSON 对象）", settingsArea, true)
    );

    var createActions = el("div", "form-actions");
    var createButton = el("button", null, "创建站点");
    createButton.type = "submit";
    var cancelButton = el("button", "secondary", "取消");
    cancelButton.type = "button";
    createActions.appendChild(createButton);
    createActions.appendChild(cancelButton);
    createForm.appendChild(createActions);

    function openCreate() {
      createOverlay.hidden = false;
      document.body.classList.add("modal-open");
      idInput.focus();
    }

    function closeCreate() {
      createOverlay.hidden = true;
      document.body.classList.remove("modal-open");
    }

    newButton.addEventListener("click", openCreate);
    dialogClose.addEventListener("click", closeCreate);
    cancelButton.addEventListener("click", closeCreate);
    createOverlay.addEventListener("click", function (event) {
      if (event.target === createOverlay) {
        closeCreate();
      }
    });
    createOverlay.addEventListener("keydown", function (event) {
      if (event.key === "Escape") {
        closeCreate();
      }
    });

    createForm.addEventListener("submit", function (event) {
      event.preventDefault();
      messages.clear();
      var parsed = parseSettings(settingsArea.value);
      if (!parsed.ok) {
        messages.show("error", parsed.message);
        return;
      }
      var id = idInput.value.trim();
      var draft = buildDraft(
        baseUrlInput,
        defaultBox.input,
        timeoutInput,
        domains,
        parsed.value
      );
      createButton.disabled = true;
      api("/api/sites/create", {
        method: "POST",
        body: { id: id, draft: draft }
      }).then(
        function () {
          createButton.disabled = false;
          closeCreate();
          window.location.hash =
            "#/sites/" + encodeURIComponent(id) + "/config";
        },
        function (err) {
          createButton.disabled = false;
          messages.show("error", formatError(err));
        }
      );
    });

    createCard.appendChild(createForm);
    createDialog.appendChild(createCard);
    createOverlay.appendChild(createDialog);
    root.appendChild(createOverlay);

    function renderTable(sites) {
      clear(listBody);
      var list = Array.isArray(sites) ? sites : [];
      var healthy = 0;
      for (var s = 0; s < list.length; s++) {
        if (list[s] && list[s].valid === true) {
          healthy += 1;
        }
      }
      totalValue.textContent = String(list.length).padStart(2, "0");
      validValue.textContent = String(healthy).padStart(2, "0");
      invalidValue.textContent = String(list.length - healthy).padStart(2, "0");
      if (list.length === 0) {
        listBody.appendChild(el("p", "empty-state", "暂无授权站点。从下方表单创建第一个站点。"));
        return;
      }
      var table = el("table", "sites-table");
      var thead = el("thead");
      var headerRow = el("tr");
      var columns = ["No.", "ID", "base_url", "domains", "入口", "状态", "操作"];
      for (var c = 0; c < columns.length; c++) {
        headerRow.appendChild(el("th", null, columns[c]));
      }
      thead.appendChild(headerRow);
      table.appendChild(thead);

      var tbody = el("tbody");
      for (var i = 0; i < list.length; i++) {
        var site = list[i] || {};
        var row = el("tr");
        row.appendChild(el("td", "index-cell mono", String(i + 1).padStart(2, "0")));
        var idText = typeof site.id === "string" ? site.id : "";
        row.appendChild(el("td", "site-id-cell", idText));
        row.appendChild(
          el(
            "td",
            "url-cell mono",
            typeof site.base_url === "string" ? site.base_url : "—"
          )
        );
        row.appendChild(el("td", "domains-cell", formatDomains(site.domains)));
        row.appendChild(
          el(
            "td",
            "entry-cell",
            typeof site.entry_kind === "string" ? site.entry_kind : "—"
          )
        );

        var statusCell = el("td");
        if (site.valid === true) {
          statusCell.appendChild(el("span", "badge badge-ok", "有效"));
        } else {
          var message =
            typeof site.error === "string" && site.error.length > 0
              ? site.error
              : "配置无效";
          statusCell.appendChild(el("span", "badge badge-bad", "无效"));
          statusCell.appendChild(el("div", "error-detail", message));
        }
        row.appendChild(statusCell);

        var actionsCell = el("td", "actions");
        if (idText) {
          var encoded = encodeURIComponent(idText);
          var configLink = el("a", "button-link", "配置");
          configLink.href = "#/sites/" + encoded + "/config";
          actionsCell.appendChild(configLink);
          if (site.valid === true) {
            var filesLink = el("a", "button-link secondary", "源码");
            filesLink.href = "#/sites/" + encoded + "/files";
            actionsCell.appendChild(filesLink);
          } else {
            actionsCell.appendChild(el("span", "muted", "源码不可用"));
          }
        }
        row.appendChild(actionsCell);
        tbody.appendChild(row);
      }
      table.appendChild(tbody);
      listBody.appendChild(table);
    }

    function loadList() {
      messages.clear();
      api("/api/sites").then(
        function (data) {
          renderTable(data && data.sites ? data.sites : []);
        },
        function (err) {
          renderTable([]);
          messages.show("error", formatError(err));
        }
      );
    }

    loadList();
  }

  function renderConfig(root, id) {
    clear(root);
    var api = window.TesseraAdmin.api;
    var activeTab = "visual";

    function load(notice) {
      clear(root);
      var loading = el("p", "muted", "正在加载配置…");
      root.appendChild(loading);

      api("/api/site?site_id=" + encodeURIComponent(id)).then(
        function (data) {
          renderView(data || {}, notice);
        },
        function (err) {
          clear(root);
          var head = createPageHeading(
            "站点配置",
            "站点配置：" + id,
            "读取站点配置失败。"
          );
          var back = el("a", "back-link", "← 返回站点列表");
          back.href = "#/sites";
          head.appendChild(back);
          root.appendChild(head);
          var errorMessages = createMessages();
          errorMessages.show("error", formatError(err));
          root.appendChild(errorMessages.element);
        }
      );
    }

    function renderView(data, notice) {
      clear(root);
      var siteId = typeof data.id === "string" ? data.id : id;
      var revision = typeof data.revision === "string" ? data.revision : "";
      var entryKind =
        typeof data.entry_kind === "string" ? data.entry_kind : "—";
      var draft =
        data.draft && typeof data.draft === "object" ? data.draft : {};

      var head = createPageHeading(
        "站点配置",
        "站点配置：" + siteId,
        "可视化修改基础字段，或在下方直接维护完整 site.toml。"
      );
      var back = el("a", "back-link", "← 返回站点列表");
      back.href = "#/sites";
      var filesLink = el("a", "button-link secondary", "源码管理");
      filesLink.href = "#/sites/" + encodeURIComponent(siteId) + "/files";
      head.appendChild(back);
      head.appendChild(filesLink);
      root.appendChild(head);

      var meta = el("p", "meta-line");
      meta.appendChild(el("span", "meta-item", "入口：" + entryKind));
      meta.appendChild(el("span", "meta-item mono", "revision：" + (revision || "—")));
      root.appendChild(meta);

      var messages = createMessages();
      root.appendChild(messages.element);
      if (notice && notice.text) {
        messages.show(notice.kind || "success", notice.text);
      }

      var tabs = el("div", "tabs");
      tabs.setAttribute("role", "tablist");
      function addTab(key, label) {
        var tab = el("button", "tab" + (activeTab === key ? " active" : ""), label);
        tab.type = "button";
        tab.setAttribute("role", "tab");
        tab.setAttribute("aria-selected", activeTab === key ? "true" : "false");
        tab.addEventListener("click", function () {
          if (activeTab === key) {
            return;
          }
          activeTab = key;
          load(null);
        });
        tabs.appendChild(tab);
      }
      addTab("visual", "基础配置");
      addTab("raw", "原始 TOML");
      addTab("danger", "危险操作");
      root.appendChild(tabs);

      // Visual form
      var visualCard = el("section", "card");
      visualCard.appendChild(el("h2", null, "可视化配置"));

      var visualForm = el("form", "form-grid");
      visualForm.setAttribute("novalidate", "novalidate");

      var baseUrlInput = createInput("text", null, "https://example.com");
      baseUrlInput.id = "config-base-url";
      baseUrlInput.value =
        typeof draft.base_url === "string" ? draft.base_url : "";

      var timeoutInput = createInput("text", null, "2s");
      timeoutInput.id = "config-timeout";
      timeoutInput.value =
        typeof draft.runtime_timeout === "string" ? draft.runtime_timeout : "";

      var defaultBox = createCheckbox("设为默认站点（default）");
      defaultBox.input.id = "config-default";
      defaultBox.input.checked = draft.default === true;

      var domains = createDomainsEditor(draft.domains);

      var settingsValue =
        draft.settings && typeof draft.settings === "object"
          ? draft.settings
          : {};
      var settingsArea = createTextarea(null, 8, "{}");
      settingsArea.id = "config-settings";
      try {
        settingsArea.value = JSON.stringify(settingsValue, null, 2);
      } catch (ignored) {
        settingsArea.value = "{}";
      }

      visualForm.appendChild(createField("base_url", baseUrlInput));
      visualForm.appendChild(createField("runtime_timeout", timeoutInput));
      visualForm.appendChild(createField("默认站点", defaultBox.element));
      visualForm.appendChild(
        createField("domains（host / path / certificate）", domains.element, true)
      );
      visualForm.appendChild(
        createField("settings（JSON 对象）", settingsArea, true)
      );

      var visualActions = el("div", "form-actions");
      var visualSave = el("button", null, "保存配置");
      visualSave.type = "submit";
      visualActions.appendChild(visualSave);
      visualForm.appendChild(visualActions);

      visualForm.addEventListener("submit", function (event) {
        event.preventDefault();
        messages.clear();
        var parsed = parseSettings(settingsArea.value);
        if (!parsed.ok) {
          messages.show("error", parsed.message);
          return;
        }
        var nextDraft = buildDraft(
          baseUrlInput,
          defaultBox.input,
          timeoutInput,
          domains,
          parsed.value
        );
        visualSave.disabled = true;
        api("/api/site/config", {
          method: "POST",
          body: {
            site_id: siteId,
            draft: nextDraft,
            expected_revision: revision
          }
        }).then(
          function () {
            visualSave.disabled = false;
            load({ kind: "success", text: "配置已保存" });
          },
          function (err) {
            visualSave.disabled = false;
            messages.show("error", formatError(err));
          }
        );
      });

      visualCard.appendChild(visualForm);
      if (activeTab === "visual") {
        root.appendChild(visualCard);
      }

      // Raw TOML form
      var rawCard = el("section", "card");
      rawCard.appendChild(el("h2", null, "高级：原始 site.toml"));
      rawCard.appendChild(
        el(
          "p",
          "muted",
          "直接编辑完整 site.toml 会保留注释与高级配置段；保存后可视化表单将按新内容刷新。"
        )
      );
      var rawForm = el("form", "stack-form");
      rawForm.setAttribute("novalidate", "novalidate");
      var rawArea = createTextarea("code-input", 16, null);
      rawArea.id = "config-raw-toml";
      rawArea.spellcheck = false;
      rawArea.value = typeof data.config_toml === "string" ? data.config_toml : "";
      rawForm.appendChild(rawArea);
      var rawActions = el("div", "form-actions");
      var rawSave = el("button", null, "保存原始 TOML");
      rawSave.type = "submit";
      rawActions.appendChild(rawSave);
      rawForm.appendChild(rawActions);

      rawForm.addEventListener("submit", function (event) {
        event.preventDefault();
        messages.clear();
        rawSave.disabled = true;
        api("/api/site/config/raw", {
          method: "POST",
          body: {
            site_id: siteId,
            config_toml: rawArea.value,
            expected_revision: revision
          }
        }).then(
          function () {
            rawSave.disabled = false;
            load({ kind: "success", text: "原始配置已保存" });
          },
          function (err) {
            rawSave.disabled = false;
            messages.show("error", formatError(err));
          }
        );
      });

      rawCard.appendChild(rawForm);
      if (activeTab === "raw") {
        root.appendChild(rawCard);
      }

      // Delete zone
      var deleteCard = el("section", "card danger-zone");
      deleteCard.appendChild(el("h2", null, "删除站点"));
      deleteCard.appendChild(
        el(
          "p",
          "muted",
          "删除会将站点移出 sites_root 并停止其路由。请输入要删除的站点 ID 以确认。"
        )
      );
      var deleteForm = el("form", "stack-form");
      deleteForm.setAttribute("novalidate", "novalidate");
      var confirmInput = createInput("text", null, siteId);
      confirmInput.id = "delete-confirm-id";
      confirmInput.autocomplete = "off";
      deleteForm.appendChild(createField("输入站点 ID 确认删除", confirmInput));
      var deleteActions = el("div", "form-actions");
      var deleteButton = el("button", "danger", "删除站点");
      deleteButton.type = "submit";
      deleteActions.appendChild(deleteButton);
      deleteForm.appendChild(deleteActions);

      deleteForm.addEventListener("submit", function (event) {
        event.preventDefault();
        messages.clear();
        if (confirmInput.value !== siteId) {
          messages.show(
            "error",
            "invalid_argument: 确认 ID 与要删除的站点 ID 不一致"
          );
          return;
        }
        deleteButton.disabled = true;
        api("/api/site/delete", {
          method: "POST",
          body: { id: siteId, confirm_id: confirmInput.value }
        }).then(
          function () {
            deleteButton.disabled = false;
            window.location.hash = "#/sites";
          },
          function (err) {
            deleteButton.disabled = false;
            messages.show("error", formatError(err));
          }
        );
      });

      deleteCard.appendChild(deleteForm);
      if (activeTab === "danger") {
        root.appendChild(deleteCard);
      }
    }

    load(null);
  }

  window.TesseraAdminSites = {
    renderSites: renderSites,
    renderConfig: renderConfig
  };
})();
