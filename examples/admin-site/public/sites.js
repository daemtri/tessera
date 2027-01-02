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
      var certificate = createInput("text", "domain-cert", "证书分组名（可选）");
      certificate.setAttribute("aria-label", "证书分组名");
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

  function createSelect(className, options, value) {
    var select = document.createElement("select");
    if (className) {
      select.className = className;
    }
    for (var i = 0; i < options.length; i += 1) {
      var option = document.createElement("option");
      option.value = options[i].value;
      option.textContent = options[i].label;
      if (options[i].value === value) {
        option.selected = true;
      }
      select.appendChild(option);
    }
    return select;
  }

  function trimmedValue(input) {
    return String(input && input.value !== undefined ? input.value : "").trim();
  }

  function optionalText(input) {
    var text = trimmedValue(input);
    return text.length > 0 ? text : null;
  }

  function optionalNumber(input) {
    var text = trimmedValue(input);
    if (text.length === 0) {
      return null;
    }
    var value = Number(text);
    return isFinite(value) ? value : null;
  }

  function splitDomainList(text) {
    var parts = String(text || "").split(/[\s,]+/);
    var out = [];
    for (var i = 0; i < parts.length; i += 1) {
      var item = parts[i].trim();
      if (item.length > 0) {
        out.push(item);
      }
    }
    return out;
  }

  function splitLines(text) {
    var parts = String(text || "").split(/\r?\n/);
    var out = [];
    for (var i = 0; i < parts.length; i += 1) {
      var item = parts[i].trim();
      if (item.length > 0) {
        out.push(item);
      }
    }
    return out;
  }

  function createFieldHint(text) {
    return el("p", "field-hint", text);
  }

  function createRemoveButton(onRemove) {
    var button = el("button", "secondary small", "移除");
    button.type = "button";
    button.addEventListener("click", onRemove);
    return button;
  }

  function createCertificatesEditor(initial) {
    var wrap = el("div", "config-editor");
    var items = el("div", "config-items");
    var emptyHint = el("p", "muted config-empty", "未配置证书分组。");

    function addItem(name, initialCert) {
      var cert = initialCert && typeof initialCert === "object" ? initialCert : {};
      var initialDns = cert.dns && typeof cert.dns === "object" ? cert.dns : {};
      var initialDeploy = cert.deploy && typeof cert.deploy === "object" ? cert.deploy : {};
      var card = el("div", "config-item");

      var head = el("div", "config-item-head");
      var nameInput = createInput("text", "cert-name", "证书名，例如 website");
      nameInput.setAttribute("aria-label", "证书分组名");
      nameInput.value = typeof name === "string" ? name : "";
      var challenge = createSelect(
        "cert-challenge",
        [
          { value: "dns-01", label: "dns-01（DNS 验证）" },
          { value: "http-01", label: "http-01（HTTP 验证）" },
          { value: "tls-alpn-01", label: "tls-alpn-01（TLS-ALPN 验证）" }
        ],
        typeof cert.challenge === "string" ? cert.challenge : "dns-01"
      );
      challenge.setAttribute("aria-label", "证书验证方式 challenge");
      var remove = createRemoveButton(function () {
        if (items.contains(card)) {
          items.removeChild(card);
          refreshEmpty();
        }
      });
      head.appendChild(nameInput);
      head.appendChild(challenge);
      head.appendChild(remove);
      card.appendChild(head);

      var zoneInput = createInput("text", "cert-zone", "DNS zone，例如 example.com");
      zoneInput.setAttribute("aria-label", "证书 zone");
      zoneInput.value = typeof cert.zone === "string" ? cert.zone : "";
      var zoneField = createField("zone（dns-01 必填）", zoneInput);

      var extrasInput = createInput(
        "text",
        "cert-extra-domains",
        "额外 SAN 域名，逗号分隔（可选）"
      );
      extrasInput.setAttribute("aria-label", "额外证书域名 extra_domains");
      extrasInput.value =
        Array.isArray(cert.extra_domains) && cert.extra_domains.length > 0
          ? cert.extra_domains.join(", ")
          : "";
      var extrasField = createField("extra_domains（可选）", extrasInput);

      var dnsWrap = el("div", "config-subsection");
      dnsWrap.appendChild(el("h4", null, "DNS 服务商"));
      var dnsGrid = el("div", "form-grid");
      var dnsType = createSelect(
        "cert-dns-type",
        [
          { value: "aliyun", label: "阿里云 DNS（aliyun）" },
          { value: "dnspod", label: "DNSPod（dnspod）" }
        ],
        typeof initialDns.type === "string" ? initialDns.type : "aliyun"
      );
      dnsType.setAttribute("aria-label", "DNS 服务商类型");
      dnsGrid.appendChild(createField("dns.type", dnsType));

      var endpointInput = createInput(
        "text",
        "cert-dns-endpoint",
        "API endpoint（可选）"
      );
      endpointInput.setAttribute("aria-label", "DNS API endpoint");
      endpointInput.value =
        typeof initialDns.endpoint === "string" ? initialDns.endpoint : "";
      dnsGrid.appendChild(createField("dns.endpoint（可选）", endpointInput));

      var ttlInput = createInput("number", "cert-dns-ttl", "60–86400，默认 600");
      ttlInput.setAttribute("aria-label", "DNS TTL");
      ttlInput.min = "60";
      ttlInput.max = "86400";
      ttlInput.step = "1";
      if (typeof initialDns.ttl === "number") {
        ttlInput.value = String(initialDns.ttl);
      }
      dnsGrid.appendChild(createField("dns.ttl（可选）", ttlInput));

      var aliyunWrap = el("div", "form-grid span-2");
      var akId = createInput("text", "cert-dns-ak-id", "阿里云 AccessKey ID");
      akId.setAttribute("aria-label", "阿里云 DNS AccessKey ID");
      akId.value =
        typeof initialDns.access_key_id === "string"
          ? initialDns.access_key_id
          : "";
      var akSecret = createInput(
        "text",
        "cert-dns-ak-secret",
        "阿里云 AccessKey Secret"
      );
      akSecret.setAttribute("aria-label", "阿里云 DNS AccessKey Secret");
      akSecret.value =
        typeof initialDns.access_key_secret === "string"
          ? initialDns.access_key_secret
          : "";
      aliyunWrap.appendChild(createField("dns.access_key_id", akId));
      aliyunWrap.appendChild(createField("dns.access_key_secret", akSecret));
      dnsGrid.appendChild(aliyunWrap);

      var dnspodWrap = el("div", "form-grid span-2");
      var secretId = createInput("text", "cert-dns-secret-id", "DNSPod SecretId");
      secretId.setAttribute("aria-label", "DNSPod SecretId");
      secretId.value =
        typeof initialDns.secret_id === "string" ? initialDns.secret_id : "";
      var secretKey = createInput(
        "text",
        "cert-dns-secret-key",
        "DNSPod SecretKey"
      );
      secretKey.setAttribute("aria-label", "DNSPod SecretKey");
      secretKey.value =
        typeof initialDns.secret_key === "string" ? initialDns.secret_key : "";
      dnspodWrap.appendChild(createField("dns.secret_id", secretId));
      dnspodWrap.appendChild(createField("dns.secret_key", secretKey));
      dnsGrid.appendChild(dnspodWrap);
      dnsWrap.appendChild(dnsGrid);

      var deployWrap = el("div", "config-subsection");
      deployWrap.appendChild(el("h4", null, "证书部署"));
      var deployGrid = el("div", "form-grid");
      var deployDriver = createSelect(
        "cert-deploy-driver",
        [
          { value: "local", label: "本地部署（local）" },
          { value: "aliyun-alb", label: "阿里云 ALB（aliyun-alb）" }
        ],
        typeof initialDeploy.driver === "string" ? initialDeploy.driver : "local"
      );
      deployDriver.setAttribute("aria-label", "证书部署驱动");
      deployGrid.appendChild(createField("deploy.driver", deployDriver));

      var albWrap = el("div", "form-grid span-2");
      var listenerId = createInput(
        "text",
        "cert-deploy-listener",
        "ALB listener_id"
      );
      listenerId.setAttribute("aria-label", "ALB listener_id");
      listenerId.value =
        typeof initialDeploy.listener_id === "string"
          ? initialDeploy.listener_id
          : "";
      var regionInput = createInput("text", "cert-deploy-region", "cn-hangzhou");
      regionInput.setAttribute("aria-label", "ALB region");
      regionInput.value =
        typeof initialDeploy.region === "string" ? initialDeploy.region : "";
      var certDeployDefault = createCheckbox("设为该 listener 的默认证书");
      certDeployDefault.input.className = "cert-deploy-default";
      certDeployDefault.input.checked = initialDeploy.default === true;
      var albAkId = createInput("text", "cert-deploy-ak-id", "阿里云 AccessKey ID");
      albAkId.setAttribute("aria-label", "ALB AccessKey ID");
      albAkId.value =
        typeof initialDeploy.access_key_id === "string"
          ? initialDeploy.access_key_id
          : "";
      var albAkSecret = createInput(
        "text",
        "cert-deploy-ak-secret",
        "阿里云 AccessKey Secret"
      );
      albAkSecret.setAttribute("aria-label", "ALB AccessKey Secret");
      albAkSecret.value =
        typeof initialDeploy.access_key_secret === "string"
          ? initialDeploy.access_key_secret
          : "";
      albWrap.appendChild(createField("deploy.listener_id", listenerId));
      albWrap.appendChild(createField("deploy.region（可选）", regionInput));
      albWrap.appendChild(createField("deploy 默认证书", certDeployDefault.element));
      albWrap.appendChild(createField("deploy.access_key_id", albAkId));
      albWrap.appendChild(createField("deploy.access_key_secret", albAkSecret));
      deployGrid.appendChild(albWrap);
      deployWrap.appendChild(deployGrid);

      function syncVisibility() {
        var challengeValue = challenge.value;
        var isDns = challengeValue === "dns-01";
        zoneField.hidden = !isDns;
        dnsWrap.hidden = !isDns;
        aliyunWrap.hidden = dnsType.value !== "aliyun";
        dnspodWrap.hidden = dnsType.value !== "dnspod";
        albWrap.hidden = deployDriver.value !== "aliyun-alb";
      }
      challenge.addEventListener("change", syncVisibility);
      dnsType.addEventListener("change", syncVisibility);
      deployDriver.addEventListener("change", syncVisibility);

      card.appendChild(zoneField);
      card.appendChild(extrasField);
      card.appendChild(dnsWrap);
      card.appendChild(deployWrap);
      items.appendChild(card);
      syncVisibility();
      refreshEmpty();
    }

    function refreshEmpty() {
      emptyHint.hidden = items.childElementCount > 0;
    }

    var list = initial && typeof initial === "object" ? Object.keys(initial) : [];
    for (var i = 0; i < list.length; i += 1) {
      addItem(list[i], initial[list[i]]);
    }
    refreshEmpty();

    var addButton = el("button", "secondary small", "添加证书分组");
    addButton.type = "button";
    addButton.addEventListener("click", function () {
      addItem("", null);
    });

    wrap.appendChild(emptyHint);
    wrap.appendChild(items);
    wrap.appendChild(addButton);

    return {
      element: wrap,
      value: function () {
        var out = {};
        var cards = items.querySelectorAll(".config-item");
        for (var c = 0; c < cards.length; c += 1) {
          var card = cards[c];
          var name = trimmedValue(card.querySelector(".cert-name"));
          var challenge = card.querySelector(".cert-challenge").value || "dns-01";
          var zone = optionalText(card.querySelector(".cert-zone"));
          var extras = splitDomainList(
            card.querySelector(".cert-extra-domains").value
          );
          var dns = null;
          if (challenge === "dns-01") {
            var dnsType = card.querySelector(".cert-dns-type").value || "aliyun";
            dns = {
              type: dnsType,
              access_key_id:
                dnsType === "aliyun"
                  ? optionalText(card.querySelector(".cert-dns-ak-id"))
                  : null,
              access_key_secret:
                dnsType === "aliyun"
                  ? optionalText(card.querySelector(".cert-dns-ak-secret"))
                  : null,
              secret_id:
                dnsType === "dnspod"
                  ? optionalText(card.querySelector(".cert-dns-secret-id"))
                  : null,
              secret_key:
                dnsType === "dnspod"
                  ? optionalText(card.querySelector(".cert-dns-secret-key"))
                  : null,
              endpoint: optionalText(card.querySelector(".cert-dns-endpoint")),
              ttl: optionalNumber(card.querySelector(".cert-dns-ttl"))
            };
          }
          var deployDriver =
            card.querySelector(".cert-deploy-driver").value || "local";
          var deploy =
            deployDriver === "aliyun-alb"
              ? {
                  driver: "aliyun-alb",
                  listener_id: optionalText(
                    card.querySelector(".cert-deploy-listener")
                  ),
                  region: optionalText(card.querySelector(".cert-deploy-region")),
                  default: card.querySelector(".cert-deploy-default").checked,
                  access_key_id: optionalText(
                    card.querySelector(".cert-deploy-ak-id")
                  ),
                  access_key_secret: optionalText(
                    card.querySelector(".cert-deploy-ak-secret")
                  )
                }
              : { driver: "local" };
          var hasContent =
            name ||
            zone ||
            extras.length > 0 ||
            deployDriver !== "local" ||
            deploy.listener_id ||
            deploy.access_key_id ||
            deploy.access_key_secret ||
            (dns &&
              (dns.type !== "aliyun" ||
                dns.access_key_id ||
                dns.access_key_secret ||
                dns.secret_id ||
                dns.secret_key ||
                dns.endpoint ||
                dns.ttl !== null));
          if (!hasContent) {
            continue;
          }
          out[name] = {
            challenge: challenge,
            zone: challenge === "dns-01" ? zone : null,
            extra_domains: extras,
            dns: dns,
            deploy: deploy
          };
        }
        return out;
      }
    };
  }

  function createDatabasesEditor(initial) {
    var wrap = el("div", "config-editor");
    var items = el("div", "config-items");
    var emptyHint = el("p", "muted config-empty", "未配置数据库连接。");

    function refreshEmpty() {
      emptyHint.hidden = items.childElementCount > 0;
    }

    function addItem(name, initialDb) {
      var db = initialDb && typeof initialDb === "object" ? initialDb : {};
      var card = el("div", "config-item");
      var head = el("div", "config-item-head");
      var nameInput = createInput("text", "db-name", "连接名，例如 main");
      nameInput.setAttribute("aria-label", "数据库连接名");
      nameInput.value = typeof name === "string" ? name : "";
      var driver = createSelect(
        "db-driver",
        [
          { value: "sqlite", label: "sqlite" },
          { value: "mysql", label: "mysql" },
          { value: "postgres", label: "postgres" }
        ],
        typeof db.driver === "string" ? db.driver : "sqlite"
      );
      driver.setAttribute("aria-label", "数据库驱动");
      head.appendChild(nameInput);
      head.appendChild(driver);
      head.appendChild(
        createRemoveButton(function () {
          if (items.contains(card)) {
            items.removeChild(card);
            refreshEmpty();
          }
        })
      );
      card.appendChild(head);

      var grid = el("div", "form-grid");
      var dsn = createInput("text", "db-dsn", "sqlite://... / postgres://...");
      dsn.setAttribute("aria-label", "数据库 DSN");
      dsn.value = typeof db.dsn === "string" ? db.dsn : "";
      grid.appendChild(createField("dsn", dsn, true));

      var readDsns = createTextarea("db-read-dsns", 2, "只读 DSN，每行一个（可选）");
      readDsns.setAttribute("aria-label", "只读 DSN 列表");
      readDsns.value =
        Array.isArray(db.read_dsns) && db.read_dsns.length > 0
          ? db.read_dsns.join("\n")
          : "";
      grid.appendChild(createField("read_dsns（可选，每行一个）", readDsns, true));

      var maxOpen = createInput("number", "db-max-open", "默认 10");
      maxOpen.setAttribute("aria-label", "max_open_conns");
      maxOpen.min = "1";
      maxOpen.step = "1";
      if (typeof db.max_open_conns === "number") {
        maxOpen.value = String(db.max_open_conns);
      }
      var maxIdle = createInput("number", "db-max-idle", "默认 5");
      maxIdle.setAttribute("aria-label", "max_idle_conns");
      maxIdle.min = "0";
      maxIdle.step = "1";
      if (typeof db.max_idle_conns === "number") {
        maxIdle.value = String(db.max_idle_conns);
      }
      var lifetime = createInput("text", "db-lifetime", "默认 30m");
      lifetime.setAttribute("aria-label", "conn_max_lifetime");
      lifetime.value =
        typeof db.conn_max_lifetime === "string" ? db.conn_max_lifetime : "";
      var idleTime = createInput("text", "db-idle-time", "默认 5m");
      idleTime.setAttribute("aria-label", "conn_max_idle_time");
      idleTime.value =
        typeof db.conn_max_idle_time === "string" ? db.conn_max_idle_time : "";
      var defaultBox = createCheckbox("默认数据库连接");
      defaultBox.input.className = "db-default";
      defaultBox.input.checked = db.default === true;
      grid.appendChild(createField("max_open_conns", maxOpen));
      grid.appendChild(createField("max_idle_conns", maxIdle));
      grid.appendChild(createField("conn_max_lifetime", lifetime));
      grid.appendChild(createField("conn_max_idle_time", idleTime));
      grid.appendChild(createField("默认连接", defaultBox.element, true));
      card.appendChild(grid);
      items.appendChild(card);
      refreshEmpty();
    }

    var list = initial && typeof initial === "object" ? Object.keys(initial) : [];
    for (var i = 0; i < list.length; i += 1) {
      addItem(list[i], initial[list[i]]);
    }
    refreshEmpty();

    var addButton = el("button", "secondary small", "添加数据库连接");
    addButton.type = "button";
    addButton.addEventListener("click", function () {
      addItem("", null);
    });
    wrap.appendChild(emptyHint);
    wrap.appendChild(items);
    wrap.appendChild(addButton);

    return {
      element: wrap,
      value: function () {
        var out = {};
        var cards = items.querySelectorAll(".config-item");
        for (var c = 0; c < cards.length; c += 1) {
          var card = cards[c];
          var name = trimmedValue(card.querySelector(".db-name"));
          var dsn = trimmedValue(card.querySelector(".db-dsn"));
          var readDsns = splitLines(
            card.querySelector(".db-read-dsns").value
          );
          var driver = card.querySelector(".db-driver").value || "sqlite";
          var hasContent =
            name || dsn || readDsns.length > 0 || driver !== "sqlite";
          if (!hasContent) {
            continue;
          }
          out[name] = {
            driver: driver,
            dsn: dsn,
            read_dsns: readDsns,
            default: card.querySelector(".db-default").checked,
            max_open_conns: optionalNumber(card.querySelector(".db-max-open")),
            max_idle_conns: optionalNumber(card.querySelector(".db-max-idle")),
            conn_max_lifetime: optionalText(card.querySelector(".db-lifetime")),
            conn_max_idle_time: optionalText(card.querySelector(".db-idle-time"))
          };
        }
        return out;
      }
    };
  }

  function createKeyValueEditor(initial, keyPlaceholder, valuePlaceholder, addLabel) {
    var wrap = el("div", "config-kv-editor");
    var rows = el("div", "config-kv-rows");
    var emptyHint = el("p", "muted config-empty", "暂无环境变量。");

    function refreshEmpty() {
      emptyHint.hidden = rows.childElementCount > 0;
    }

    function addRow(key, value) {
      var row = el("div", "config-kv-row");
      var keyInput = createInput("text", "kv-key", keyPlaceholder);
      keyInput.setAttribute("aria-label", "环境变量名");
      keyInput.value = typeof key === "string" ? key : "";
      var valueInput = createInput("text", "kv-value", valuePlaceholder);
      valueInput.setAttribute("aria-label", "环境变量值");
      valueInput.value = typeof value === "string" ? value : "";
      row.appendChild(keyInput);
      row.appendChild(valueInput);
      row.appendChild(
        createRemoveButton(function () {
          if (rows.contains(row)) {
            rows.removeChild(row);
            refreshEmpty();
          }
        })
      );
      rows.appendChild(row);
      refreshEmpty();
    }

    var list = initial && typeof initial === "object" ? Object.keys(initial) : [];
    for (var i = 0; i < list.length; i += 1) {
      addRow(list[i], initial[list[i]]);
    }
    refreshEmpty();
    var addButton = el("button", "secondary small", addLabel);
    addButton.type = "button";
    addButton.addEventListener("click", function () {
      addRow("", "");
    });
    wrap.appendChild(emptyHint);
    wrap.appendChild(rows);
    wrap.appendChild(addButton);
    return {
      element: wrap,
      value: function () {
        var out = {};
        var rowNodes = rows.querySelectorAll(".config-kv-row");
        for (var r = 0; r < rowNodes.length; r += 1) {
          var key = trimmedValue(rowNodes[r].querySelector(".kv-key"));
          if (!key) {
            continue;
          }
          out[key] = String(rowNodes[r].querySelector(".kv-value").value || "");
        }
        return out;
      }
    };
  }

  function createWasmMountsEditor(initial) {
    var wrap = el("div", "config-editor");
    var items = el("div", "config-items");
    var emptyHint = el("p", "muted config-empty", "未配置文件系统挂载。");

    function refreshEmpty() {
      emptyHint.hidden = items.childElementCount > 0;
    }

    function addItem(mount) {
      var info = mount && typeof mount === "object" ? mount : {};
      var row = el("div", "config-mount-row");
      var guest = createInput("text", "mount-guest", "容器路径，例如 /data");
      guest.setAttribute("aria-label", "挂载 guest 路径");
      guest.value = typeof info.guest === "string" ? info.guest : "";
      var path = createInput(
        "text",
        "mount-path",
        "站点路径，例如 site:public 或 data:cache"
      );
      path.setAttribute("aria-label", "挂载源路径");
      path.value = typeof info.path === "string" ? info.path : "";
      var writable = createCheckbox("可写（data: 挂载）");
      writable.input.className = "mount-writable";
      writable.input.checked = info.writable === true;
      row.appendChild(guest);
      row.appendChild(path);
      row.appendChild(writable.element);
      row.appendChild(
        createRemoveButton(function () {
          if (items.contains(row)) {
            items.removeChild(row);
            refreshEmpty();
          }
        })
      );
      items.appendChild(row);
      refreshEmpty();
    }

    var list = Array.isArray(initial) ? initial : [];
    for (var i = 0; i < list.length; i += 1) {
      addItem(list[i]);
    }
    refreshEmpty();
    var addButton = el("button", "secondary small", "添加挂载");
    addButton.type = "button";
    addButton.addEventListener("click", function () {
      addItem(null);
    });
    wrap.appendChild(emptyHint);
    wrap.appendChild(items);
    wrap.appendChild(addButton);
    return {
      element: wrap,
      value: function () {
        var out = [];
        var rows = items.querySelectorAll(".config-mount-row");
        for (var r = 0; r < rows.length; r += 1) {
          var guest = trimmedValue(rows[r].querySelector(".mount-guest"));
          var path = trimmedValue(rows[r].querySelector(".mount-path"));
          if (!guest && !path) {
            continue;
          }
          out.push({
            guest: guest,
            path: path,
            writable: rows[r].querySelector(".mount-writable").checked
          });
        }
        return out;
      }
    };
  }

  function createWasmEditor(initial) {
    var wasm = initial && typeof initial === "object" ? initial : {};
    var wrap = el("div", "config-editor");
    var enabledLabel = el("label", "checkbox");
    var enabled = document.createElement("input");
    enabled.type = "checkbox";
    enabled.className = "wasm-enabled";
    enabled.checked = !!initial && typeof initial === "object";
    enabledLabel.appendChild(enabled);
    enabledLabel.appendChild(el("span", null, "启用 wasm 配置段（WASM 站点使用）"));
    wrap.appendChild(enabledLabel);
    var body = el("div", "config-subsection");
    body.hidden = !enabled.checked;
    enabled.addEventListener("change", function () {
      body.hidden = !enabled.checked;
    });
    wrap.appendChild(body);
    var grid = el("div", "form-grid");

    var maxMemory = createInput("number", "wasm-max-memory", "默认 67108864（64 MiB）");
    maxMemory.setAttribute("aria-label", "wasm.max_memory_bytes");
    maxMemory.min = "1";
    maxMemory.step = "1";
    if (typeof wasm.max_memory_bytes === "number") {
      maxMemory.value = String(wasm.max_memory_bytes);
    }
    var fuel = createInput("number", "wasm-fuel", "可选，正整数");
    fuel.setAttribute("aria-label", "wasm.fuel");
    fuel.min = "1";
    fuel.step = "1";
    if (typeof wasm.fuel === "number") {
      fuel.value = String(wasm.fuel);
    }
    var schedule = createInput("text", "wasm-schedule", "例如 60s（100ms–1h）");
    schedule.setAttribute("aria-label", "wasm.schedule_interval");
    schedule.value =
      typeof wasm.schedule_interval === "string" ? wasm.schedule_interval : "";
    var workers = createInput("number", "wasm-workers", "1–32，默认 1");
    workers.setAttribute("aria-label", "wasm.workers");
    workers.min = "1";
    workers.max = "32";
    workers.step = "1";
    if (typeof wasm.workers === "number") {
      workers.value = String(wasm.workers);
    }
    grid.appendChild(createField("max_memory_bytes（可选）", maxMemory));
    grid.appendChild(createField("fuel（可选）", fuel));
    grid.appendChild(createField("schedule_interval（可选）", schedule));
    grid.appendChild(createField("workers（可选）", workers));
    body.appendChild(grid);

    body.appendChild(el("h4", null, "环境变量 env"));
    var envValue =
      wasm.env && typeof wasm.env === "object" && !Array.isArray(wasm.env)
        ? wasm.env
        : {};
    var envEditor = createKeyValueEditor(
      envValue,
      "变量名，例如 APP_ENV",
      "变量值",
      "添加环境变量"
    );
    body.appendChild(envEditor.element);

    body.appendChild(el("h4", null, "文件系统挂载 fs.mounts"));
    var mountsValue =
      wasm.fs && typeof wasm.fs === "object" && Array.isArray(wasm.fs.mounts)
        ? wasm.fs.mounts
        : [];
    var mountsEditor = createWasmMountsEditor(mountsValue);
    body.appendChild(mountsEditor.element);

    var kvEnabled = el("label", "checkbox");
    var kvToggle = document.createElement("input");
    kvToggle.type = "checkbox";
    kvToggle.className = "wasm-shared-kv-enabled";
    kvToggle.checked = !!wasm.shared_kv;
    kvEnabled.appendChild(kvToggle);
    kvEnabled.appendChild(el("span", null, "启用 shared_kv（站点内共享 KV 配置）"));
    body.appendChild(el("h4", null, "共享 KV shared_kv"));
    body.appendChild(kvEnabled);

    var kv = wasm.shared_kv && typeof wasm.shared_kv === "object" ? wasm.shared_kv : {};
    var kvGrid = el("div", "form-grid");
    var kvMaxEntries = createInput("number", "wasm-kv-max-entries", "可选，正整数");
    kvMaxEntries.setAttribute("aria-label", "shared_kv.max_entries");
    kvMaxEntries.min = "1";
    kvMaxEntries.step = "1";
    if (typeof kv.max_entries === "number") {
      kvMaxEntries.value = String(kv.max_entries);
    }
    var kvMaxBytes = createInput("number", "wasm-kv-max-bytes", "可选，正整数");
    kvMaxBytes.setAttribute("aria-label", "shared_kv.max_bytes");
    kvMaxBytes.min = "1";
    kvMaxBytes.step = "1";
    if (typeof kv.max_bytes === "number") {
      kvMaxBytes.value = String(kv.max_bytes);
    }
    var kvEviction = createSelect(
      "wasm-kv-eviction",
      [
        { value: "tiny-lfu", label: "tiny-lfu（默认）" },
        { value: "lru", label: "lru" }
      ],
      typeof kv.eviction === "string" ? kv.eviction : "tiny-lfu"
    );
    kvEviction.setAttribute("aria-label", "shared_kv.eviction");
    var kvDefaultTtl = createInput("text", "wasm-kv-default-ttl", "例如 60s（可选）");
    kvDefaultTtl.setAttribute("aria-label", "shared_kv.default_ttl");
    kvDefaultTtl.value =
      typeof kv.default_ttl === "string" ? kv.default_ttl : "";
    var kvMaxKeyBytes = createInput("number", "wasm-kv-max-key-bytes", "可选，正整数");
    kvMaxKeyBytes.setAttribute("aria-label", "shared_kv.max_key_bytes");
    kvMaxKeyBytes.min = "1";
    kvMaxKeyBytes.step = "1";
    if (typeof kv.max_key_bytes === "number") {
      kvMaxKeyBytes.value = String(kv.max_key_bytes);
    }
    var kvMaxValueBytes = createInput("number", "wasm-kv-max-value-bytes", "可选，正整数");
    kvMaxValueBytes.setAttribute("aria-label", "shared_kv.max_value_bytes");
    kvMaxValueBytes.min = "1";
    kvMaxValueBytes.step = "1";
    if (typeof kv.max_value_bytes === "number") {
      kvMaxValueBytes.value = String(kv.max_value_bytes);
    }
    kvGrid.appendChild(createField("max_entries（可选）", kvMaxEntries));
    kvGrid.appendChild(createField("max_bytes（可选）", kvMaxBytes));
    kvGrid.appendChild(createField("eviction", kvEviction));
    kvGrid.appendChild(createField("default_ttl（可选）", kvDefaultTtl));
    kvGrid.appendChild(createField("max_key_bytes（可选）", kvMaxKeyBytes));
    kvGrid.appendChild(createField("max_value_bytes（可选）", kvMaxValueBytes));
    var kvFields = el("div", "config-subsection");
    kvFields.appendChild(kvGrid);
    kvFields.hidden = !kvToggle.checked;
    kvToggle.addEventListener("change", function () {
      kvFields.hidden = !kvToggle.checked;
    });
    body.appendChild(kvFields);

    return {
      element: wrap,
      value: function () {
        if (!enabled.checked) {
          return {};
        }
        return {
          max_memory_bytes: optionalNumber(maxMemory),
          fuel: optionalNumber(fuel),
          schedule_interval: optionalText(schedule),
          workers: optionalNumber(workers),
          env: envEditor.value(),
          fs: { mounts: mountsEditor.value() },
          shared_kv: kvToggle.checked
            ? {
                max_entries: optionalNumber(kvMaxEntries),
                max_bytes: optionalNumber(kvMaxBytes),
                eviction: kvEviction.value,
                default_ttl: optionalText(kvDefaultTtl),
                max_key_bytes: optionalNumber(kvMaxKeyBytes),
                max_value_bytes: optionalNumber(kvMaxValueBytes)
              }
            : null
        };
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

  var ICONS = {
    sites: '<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 9h18M7 14h4"/>',
    refresh: '<path d="M20 11a8 8 0 1 0 1.8 6"/><path d="M20 4v7h-7"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>',
    check: '<path d="M5 12.5l4.5 4.5L19 6.5"/>',
    checkCircle: '<circle cx="12" cy="12" r="9"/><path d="M8 12.2l2.8 2.8L16.5 9"/>',
    alert: '<path d="M12 3l9 16H3z"/><path d="M12 9v5M12 17h.01"/>',
    copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
    sliders: '<path d="M4 7h10M18 7h2M4 17h2M10 17h10"/><circle cx="16" cy="7" r="2"/><circle cx="8" cy="17" r="2"/>',
    code: '<path d="M8 6l-5 6 5 6M16 6l5 6-5 6M14 4l-4 16"/>',
    search: '<circle cx="10.5" cy="10.5" r="6"/><path d="M15 15l5 5"/>',
    x: '<path d="M6 6l12 12M18 6L6 18"/>',
    key: '<circle cx="8" cy="16" r="3"/><path d="M10.5 13.5L19 5M16 8l2 2M13 11l2 2"/>',
    box: '<path d="M4 7l8-4 8 4v10l-8 4-8-4z"/><path d="M4 7l8 4 8-4M12 11v10"/>'
  };

  function createIcon(name, className) {
    var icon = el("span", "icon" + (className ? " " + className : ""));
    icon.setAttribute("aria-hidden", "true");
    icon.innerHTML =
      '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' +
      (ICONS[name] || "") +
      "</svg>";
    return icon;
  }

  function siteInitials(id) {
    var parts = String(id || "")
      .split(/[-_\s]+/)
      .filter(function (part) {
        return part.length > 0;
      });
    if (parts.length >= 2) {
      return (parts[0].charAt(0) + parts[1].charAt(0)).toUpperCase();
    }
    if (parts.length === 1) {
      return parts[0].slice(0, 2).toUpperCase();
    }
    return "S";
  }

  function siteMatchesQuery(site, query) {
    if (!query) return true;
    if (!site || typeof site !== "object") return false;
    var needle = query.toLowerCase();
    if (String(site.id || "").toLowerCase().indexOf(needle) !== -1) return true;
    if (String(site.base_url || "").toLowerCase().indexOf(needle) !== -1) return true;
    if (Array.isArray(site.domains)) {
      for (var i = 0; i < site.domains.length; i += 1) {
        var domain = site.domains[i];
        if (!domain || typeof domain !== "object") continue;
        if (String(domain.host || "").toLowerCase().indexOf(needle) !== -1) return true;
        if (String(domain.path || "").toLowerCase().indexOf(needle) !== -1) return true;
        if (String(domain.certificate || "").toLowerCase().indexOf(needle) !== -1) return true;
      }
    }
    return false;
  }

  function fallbackCopyText(text, onDone, onFail) {
    var area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-9999px";
    area.style.opacity = "0";
    document.body.appendChild(area);
    var ok = false;
    try {
      area.select();
      ok = document.execCommand("copy");
    } catch (ignored) {
      ok = false;
    }
    document.body.removeChild(area);
    if (ok) {
      onDone();
    } else {
      onFail();
    }
  }

  function copyText(text, onDone, onFail) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(text).then(onDone, function () {
        fallbackCopyText(text, onDone, onFail);
      });
    } else {
      fallbackCopyText(text, onDone, onFail);
    }
  }

  function createSectionHeading(title, hint) {
    var box = el("div", "form-section-head span-2");
    box.appendChild(el("h3", null, title));
    if (hint) {
      box.appendChild(createFieldHint(hint));
    }
    return box;
  }

  function buildDraft(
    baseUrl,
    defaultInput,
    timeoutInput,
    domainsEditor,
    settings,
    extra
  ) {
    var timeout = timeoutInput.value.trim();
    var draft = {
      base_url: baseUrl.value.trim(),
      default: defaultInput.checked,
      runtime_timeout: timeout.length > 0 ? timeout : null,
      domains: domainsEditor.value(),
      settings: settings
    };
    if (extra && typeof extra === "object") {
      if (Object.prototype.hasOwnProperty.call(extra, "certificates")) {
        draft.certificates = extra.certificates;
      }
      if (Object.prototype.hasOwnProperty.call(extra, "databases")) {
        draft.databases = extra.databases;
      }
      if (Object.prototype.hasOwnProperty.call(extra, "wasm")) {
        draft.wasm = extra.wasm;
      }
    }
    return draft;
  }

  function renderSites(root) {
    clear(root);

    var api = window.TesseraAdmin.api;
    var messages = createMessages();
    var state = {
      sites: [],
      hasLoaded: false,
      loading: false,
      error: null,
      filter: ""
    };
    var toastTimer = null;

    // Header
    var header = el("div", "sites-page-header");
    var headCopy = el("div", "sites-head-copy");
    var crumbs = el("nav", "page-breadcrumb");
    crumbs.setAttribute("aria-label", "面包屑");
    crumbs.appendChild(el("span", null, "管理后台"));
    crumbs.appendChild(el("span", "crumb-slash", "/"));
    crumbs.appendChild(el("span", "crumb-current", "站点管理"));
    headCopy.appendChild(crumbs);
    headCopy.appendChild(el("h1", "sites-title", "站点管理"));
    headCopy.appendChild(
      el(
        "p",
        "sites-subtitle",
        "管理已授权站点的配置、域名与源码，保存前会自动校验完整站点快照。"
      )
    );
    header.appendChild(headCopy);

    var headerActions = el("div", "sites-header-actions");
    var refreshButton = el("button", "wb-button secondary sites-refresh", "");
    refreshButton.type = "button";
    refreshButton.title = "刷新站点列表";
    refreshButton.appendChild(createIcon("refresh"));
    var refreshLabel = el("span", null, "刷新列表");
    refreshButton.appendChild(refreshLabel);
    var newButton = el("button", "wb-button primary sites-new", "");
    newButton.type = "button";
    newButton.appendChild(createIcon("plus"));
    newButton.appendChild(document.createTextNode("新建站点"));
    headerActions.appendChild(refreshButton);
    headerActions.appendChild(newButton);
    header.appendChild(headerActions);
    root.appendChild(header);
    root.appendChild(messages.element);

    // Overview metrics
    var metricBar = el("section", "metric-bar");
    metricBar.setAttribute("aria-label", "站点概览");
    var totalValue = el("span", "metric-value", "—");
    var validValue = el("span", "metric-value", "—");
    var invalidValue = el("span", "metric-value", "—");
    function createMetric(kind, iconName, label, valueNode) {
      var item = el("div", "metric-item metric-" + kind);
      var iconWrap = el("span", "metric-icon");
      iconWrap.appendChild(createIcon(iconName));
      var text = el("div", "metric-text");
      text.appendChild(el("span", "metric-label", label));
      text.appendChild(valueNode);
      item.appendChild(iconWrap);
      item.appendChild(text);
      return item;
    }
    var invalidMetric = createMetric("neutral", "alert", "需要处理", invalidValue);
    metricBar.appendChild(createMetric("total", "globe", "授权站点", totalValue));
    metricBar.appendChild(createMetric("ok", "checkCircle", "运行正常", validValue));
    metricBar.appendChild(invalidMetric);
    root.appendChild(metricBar);

    // Sites table panel
    var panel = el("section", "sites-panel");
    panel.appendChild(el("div", "list-progress"));
    var panelHead = el("div", "sites-panel-head");
    var panelTitle = el("div", "sites-panel-title");
    panelTitle.appendChild(el("h2", null, "授权站点"));
    var countBadge = el("span", "count-badge", "—");
    panelTitle.appendChild(countBadge);
    panelHead.appendChild(panelTitle);

    var searchWrap = el("div", "list-search");
    searchWrap.appendChild(createIcon("search"));
    var filterInput = createInput("text", "list-search-input", "按 ID 或域名筛选…");
    filterInput.setAttribute("aria-label", "按 ID 或域名筛选站点");
    var searchClear = el("button", "search-clear", "");
    searchClear.type = "button";
    searchClear.title = "清空筛选";
    searchClear.setAttribute("aria-label", "清空筛选");
    searchClear.appendChild(createIcon("x"));
    searchClear.hidden = true;
    searchWrap.appendChild(filterInput);
    searchWrap.appendChild(searchClear);
    panelHead.appendChild(searchWrap);
    panel.appendChild(panelHead);

    var inlineError = el("div", "inline-error");
    inlineError.hidden = true;
    panel.appendChild(inlineError);
    var tableArea = el("div", "sites-table-area");
    panel.appendChild(tableArea);
    root.appendChild(panel);

    var toast = el("div", "copy-toast", "");
    toast.setAttribute("role", "status");
    root.appendChild(toast);

    function showToast(text) {
      toast.textContent = text;
      toast.classList.add("visible");
      if (toastTimer) {
        clearTimeout(toastTimer);
      }
      toastTimer = setTimeout(function () {
        toast.classList.remove("visible");
      }, 1600);
    }

    function makeCopyButton(text) {
      var button = el("button", "copy-button", "");
      button.type = "button";
      button.title = "复制 BASE_URL";
      button.setAttribute("aria-label", "复制 BASE_URL");
      button.appendChild(createIcon("copy"));
      button.addEventListener("click", function (event) {
        event.preventDefault();
        event.stopPropagation();
        copyText(
          text,
          function () {
            button.classList.add("is-copied");
            clear(button);
            button.appendChild(createIcon("check"));
            button.title = "已复制";
            button.setAttribute("aria-label", "已复制");
            showToast("已复制 BASE_URL");
            if (button.__copyTimer) {
              clearTimeout(button.__copyTimer);
            }
            button.__copyTimer = setTimeout(function () {
              button.classList.remove("is-copied");
              clear(button);
              button.appendChild(createIcon("copy"));
              button.title = "复制 BASE_URL";
              button.setAttribute("aria-label", "复制 BASE_URL");
            }, 1500);
          },
          function () {
            messages.show("error", "复制失败，请手动选择链接复制");
          }
        );
      });
      return button;
    }

    function buildColgroup() {
      var colgroup = document.createElement("colgroup");
      var widths = [
        "col-site",
        "col-url",
        "col-domains",
        "col-entry",
        "col-status",
        "col-actions"
      ];
      for (var i = 0; i < widths.length; i += 1) {
        var col = document.createElement("col");
        col.className = widths[i];
        colgroup.appendChild(col);
      }
      return colgroup;
    }

    function buildTableHead() {
      var thead = el("thead");
      var row = el("tr");
      var labels = ["站点", "BASE_URL", "DOMAINS", "入口", "状态", "操作"];
      for (var i = 0; i < labels.length; i += 1) {
        row.appendChild(el("th", null, labels[i]));
      }
      thead.appendChild(row);
      return thead;
    }

    function updateHeaderState() {
      refreshButton.disabled = state.loading;
      refreshButton.classList.toggle("is-loading", state.loading);
      refreshButton.setAttribute("aria-busy", state.loading ? "true" : "false");
      refreshLabel.textContent = state.loading ? "刷新中…" : "刷新列表";
    }

    function updateStats() {
      var total = state.sites.length;
      var healthy = 0;
      for (var i = 0; i < state.sites.length; i += 1) {
        if (state.sites[i] && state.sites[i].valid === true) {
          healthy += 1;
        }
      }
      var invalid = total - healthy;
      if (state.hasLoaded) {
        totalValue.textContent = String(total);
        validValue.textContent = String(healthy);
        invalidValue.textContent = String(invalid);
      } else {
        totalValue.textContent = "—";
        validValue.textContent = "—";
        invalidValue.textContent = "—";
      }
      invalidMetric.className =
        "metric-item " + (invalid > 0 && state.hasLoaded ? "metric-warn" : "metric-neutral");
    }

    function updateFilterVisibility() {
      var showSearch = state.hasLoaded && state.sites.length > 0;
      searchWrap.hidden = !showSearch;
      filterInput.disabled = state.loading && !state.hasLoaded;
      searchClear.hidden = state.filter.length === 0;
    }

    function renderInlineError() {
      clear(inlineError);
      if (!state.error || !state.hasLoaded) {
        inlineError.hidden = true;
        return;
      }
      inlineError.hidden = false;
      var main = el("div", "inline-error-main");
      main.appendChild(createIcon("alert"));
      var text = el("div", "inline-error-text");
      text.appendChild(el("strong", null, "刷新失败"));
      text.appendChild(el("span", null, state.error));
      main.appendChild(text);
      var retry = el("button", "wb-button secondary small", "重试");
      retry.type = "button";
      retry.appendChild(createIcon("refresh"));
      retry.addEventListener("click", loadList);
      inlineError.appendChild(main);
      inlineError.appendChild(retry);
    }

    function renderSkeleton() {
      var wrap = el("div", "sites-table-wrap skeleton-wrap");
      var table = el("table", "sites-table skeleton-table");
      table.appendChild(buildColgroup());
      table.appendChild(buildTableHead());
      var tbody = el("tbody");
      for (var r = 0; r < 5; r += 1) {
        var row = el("tr");
        var siteCell = el("td");
        var siteSkel = el("div", "skeleton-site");
        siteSkel.appendChild(el("span", "skeleton-square"));
        var lines = el("div", "skeleton-stack");
        lines.appendChild(el("span", "skeleton-line w-60"));
        lines.appendChild(el("span", "skeleton-line w-35"));
        siteSkel.appendChild(lines);
        siteCell.appendChild(siteSkel);
        row.appendChild(siteCell);
        row.appendChild(skeletonLineCell("w-85"));
        var domainsCell = el("td");
        domainsCell.appendChild(el("span", "skeleton-line w-70"));
        domainsCell.appendChild(el("span", "skeleton-line w-45"));
        row.appendChild(domainsCell);
        row.appendChild(skeletonPillCell());
        row.appendChild(skeletonPillCell());
        var actionsCell = el("td");
        var actionSkel = el("div", "skeleton-actions");
        actionSkel.appendChild(el("span", "skeleton-button"));
        actionSkel.appendChild(el("span", "skeleton-button"));
        actionsCell.appendChild(actionSkel);
        row.appendChild(actionsCell);
        tbody.appendChild(row);
      }
      table.appendChild(tbody);
      wrap.appendChild(table);
      return wrap;
    }

    function skeletonLineCell(widthClass) {
      var td = el("td");
      td.appendChild(el("span", "skeleton-line " + widthClass));
      return td;
    }

    function skeletonPillCell() {
      var td = el("td");
      td.appendChild(el("span", "skeleton-pill"));
      return td;
    }

    function renderErrorState() {
      var box = el("div", "state-panel state-error");
      var icon = el("div", "state-icon state-icon-error");
      icon.appendChild(createIcon("alert"));
      box.appendChild(icon);
      box.appendChild(el("h3", null, "加载站点列表失败"));
      box.appendChild(el("p", null, state.error || "请求失败，请稍后重试。"));
      var retry = el("button", "wb-button primary", "");
      retry.type = "button";
      retry.appendChild(createIcon("refresh"));
      retry.appendChild(document.createTextNode("重试"));
      retry.addEventListener("click", loadList);
      box.appendChild(retry);
      return box;
    }

    function renderEmptyState() {
      var box = el("div", "state-panel state-empty");
      var icon = el("div", "state-icon");
      icon.appendChild(createIcon("box"));
      box.appendChild(icon);
      box.appendChild(el("h3", null, "暂无授权站点"));
      box.appendChild(
        el("p", null, "创建第一个站点后，将在这里管理配置、域名与源码。")
      );
      var create = el("button", "wb-button primary", "");
      create.type = "button";
      create.appendChild(createIcon("plus"));
      create.appendChild(document.createTextNode("新建站点"));
      create.addEventListener("click", openCreate);
      box.appendChild(create);
      return box;
    }

    function renderNoMatchState() {
      var box = el("div", "state-panel state-empty");
      var icon = el("div", "state-icon");
      icon.appendChild(createIcon("search"));
      box.appendChild(icon);
      box.appendChild(el("h3", null, "没有匹配的站点"));
      box.appendChild(
        el(
          "p",
          null,
          "没有找到与 “" + state.filter.trim() + "” 匹配的 ID 或域名。"
        )
      );
      var clearButton = el("button", "wb-button secondary", "清除筛选");
      clearButton.type = "button";
      clearButton.addEventListener("click", function () {
        state.filter = "";
        filterInput.value = "";
        searchClear.hidden = true;
        renderTable();
        filterInput.focus();
      });
      box.appendChild(clearButton);
      return box;
    }

    function buildSiteCell(site, index) {
      var td = el("td");
      var cell = el("div", "site-cell");
      var idText = typeof site.id === "string" ? site.id : "";
      cell.appendChild(el("span", "site-mark", siteInitials(idText)));
      var info = el("div", "site-cell-info");
      info.appendChild(el("span", "site-id", idText || "—"));
      info.appendChild(
        el("span", "site-no mono", "NO. " + String(index + 1).padStart(2, "0"))
      );
      cell.appendChild(info);
      td.appendChild(cell);
      return td;
    }

    function buildBaseUrlCell(site) {
      var td = el("td");
      var url = typeof site.base_url === "string" ? site.base_url.trim() : "";
      if (!url) {
        td.appendChild(el("span", "muted", "—"));
        return td;
      }
      var cell = el("div", "base-url-cell");
      var link = el("a", "base-url-link mono", url);
      link.href = url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.title = url;
      cell.appendChild(link);
      cell.appendChild(makeCopyButton(url));
      td.appendChild(cell);
      return td;
    }

    function buildDomainsCell(site) {
      var td = el("td");
      var domains = Array.isArray(site.domains) ? site.domains : [];
      var list = el("div", "domain-list");
      for (var i = 0; i < domains.length; i += 1) {
        var domain = domains[i];
        if (!domain || typeof domain !== "object") continue;
        var host = typeof domain.host === "string" ? domain.host.trim() : "";
        var path = typeof domain.path === "string" ? domain.path.trim() : "";
        if (!path) path = "/";
        if (path.charAt(0) !== "/") path = "/" + path;
        var certificate =
          typeof domain.certificate === "string" ? domain.certificate.trim() : "";
        if (!host && !certificate) continue;
        var line = el("div", "domain-line");
        if (host) line.appendChild(el("span", "domain-host", host));
        line.appendChild(el("span", "domain-path mono", path));
        if (certificate) {
          var cert = el("span", "domain-cert", "");
          cert.title = "证书分组：" + certificate;
          cert.appendChild(createIcon("key"));
          cert.appendChild(document.createTextNode(certificate));
          line.appendChild(cert);
        }
        list.appendChild(line);
      }
      if (list.childElementCount === 0) {
        td.appendChild(el("span", "muted", "—"));
      } else {
        td.appendChild(list);
      }
      return td;
    }

    function buildEntryCell(site) {
      var td = el("td");
      var kind =
        typeof site.entry_kind === "string" ? site.entry_kind.trim() : "";
      if (!kind) {
        td.appendChild(el("span", "muted", "—"));
        return td;
      }
      var pill = el("span", "entry-pill");
      pill.appendChild(createIcon("code"));
      pill.appendChild(el("span", null, kind.toUpperCase()));
      td.appendChild(pill);
      return td;
    }

    function buildStatusCell(site) {
      var td = el("td");
      var wrap = el("div", "status-cell");
      if (site.valid === true) {
        var ok = el("span", "status-pill status-ok");
        ok.appendChild(el("span", "status-dot"));
        ok.appendChild(document.createTextNode("有效"));
        wrap.appendChild(ok);
      } else {
        var bad = el("span", "status-pill status-bad");
        bad.appendChild(el("span", "status-dot"));
        bad.appendChild(document.createTextNode("无效"));
        wrap.appendChild(bad);
        var message =
          typeof site.error === "string" && site.error.length > 0
            ? site.error
            : "配置无效";
        wrap.appendChild(el("div", "status-detail", message));
      }
      td.appendChild(wrap);
      return td;
    }

    function buildActionsCell(site) {
      var td = el("td");
      var idText = typeof site.id === "string" ? site.id : "";
      if (!idText) {
        td.appendChild(el("span", "muted", "—"));
        return td;
      }
      var encoded = encodeURIComponent(idText);
      var actions = el("div", "row-actions");
      var configLink = el("a", "table-action", "");
      configLink.href = "#/sites/" + encoded + "/config";
      configLink.appendChild(createIcon("sliders"));
      configLink.appendChild(el("span", null, "配置"));
      actions.appendChild(configLink);
      if (site.valid === true) {
        var filesLink = el("a", "table-action", "");
        filesLink.href = "#/sites/" + encoded + "/files";
        filesLink.appendChild(createIcon("code"));
        filesLink.appendChild(el("span", null, "源码"));
        actions.appendChild(filesLink);
      } else {
        var unavailable = el("span", "row-unavailable", "源码不可用");
        unavailable.title = "站点配置无效，无法打开源码管理";
        actions.appendChild(unavailable);
      }
      td.appendChild(actions);
      return td;
    }

    function renderSitesTable(visible) {
      var wrap = el("div", "sites-table-wrap");
      var table = el("table", "sites-table");
      table.appendChild(buildColgroup());
      table.appendChild(buildTableHead());
      var tbody = el("tbody");
      for (var i = 0; i < visible.length; i += 1) {
        var item = visible[i];
        var site = item.site || {};
        var row = el("tr");
        row.appendChild(buildSiteCell(site, item.index));
        row.appendChild(buildBaseUrlCell(site));
        row.appendChild(buildDomainsCell(site));
        row.appendChild(buildEntryCell(site));
        row.appendChild(buildStatusCell(site));
        row.appendChild(buildActionsCell(site));
        tbody.appendChild(row);
      }
      table.appendChild(tbody);
      wrap.appendChild(table);
      return wrap;
    }

    function renderTable() {
      updateFilterVisibility();
      updateHeaderState();
      countBadge.textContent = state.hasLoaded ? String(state.sites.length) : "—";
      renderInlineError();
      panel.classList.toggle("is-refreshing", state.loading && state.hasLoaded);
      panel.setAttribute("aria-busy", state.loading ? "true" : "false");
      clear(tableArea);

      if (state.loading && !state.hasLoaded) {
        tableArea.appendChild(renderSkeleton());
        return;
      }
      if (state.error && !state.hasLoaded) {
        tableArea.appendChild(renderErrorState());
        return;
      }
      if (state.sites.length === 0) {
        tableArea.appendChild(renderEmptyState());
        return;
      }
      var query = state.filter.trim();
      var visible = [];
      for (var i = 0; i < state.sites.length; i += 1) {
        if (siteMatchesQuery(state.sites[i], query)) {
          visible.push({ site: state.sites[i], index: i });
        }
      }
      if (visible.length === 0) {
        tableArea.appendChild(renderNoMatchState());
        return;
      }
      tableArea.appendChild(renderSitesTable(visible));
    }

    function loadList() {
      if (state.loading) {
        return;
      }
      state.loading = true;
      state.error = null;
      messages.clear();
      updateHeaderState();
      renderTable();
      api("/api/sites").then(
        function (data) {
          state.sites = data && Array.isArray(data.sites) ? data.sites : [];
          state.hasLoaded = true;
          state.loading = false;
          state.error = null;
          updateStats();
          renderTable();
        },
        function (err) {
          state.loading = false;
          state.error = formatError(err);
          if (!state.hasLoaded) {
            state.sites = [];
          }
          updateStats();
          renderTable();
        }
      );
    }

    filterInput.addEventListener("input", function () {
      state.filter = filterInput.value;
      searchClear.hidden = state.filter.length === 0;
      renderTable();
    });
    filterInput.addEventListener("keydown", function (event) {
      if (event.key === "Escape" && state.filter.length > 0) {
        event.preventDefault();
        state.filter = "";
        filterInput.value = "";
        searchClear.hidden = true;
        renderTable();
      }
    });
    searchClear.addEventListener("click", function () {
      state.filter = "";
      filterInput.value = "";
      searchClear.hidden = true;
      renderTable();
      filterInput.focus();
    });
    refreshButton.addEventListener("click", loadList);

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
      el(
        "p",
        "modal-sub",
        "创建一个新的 JS 站点并生成 starter index.js；证书、数据库与 WASM 配置可在创建后进入站点配置维护。"
      )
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
        "可视化维护基础字段、域名、证书、数据库与 WASM 配置，或在下方直接维护完整 site.toml。"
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

      var certificatesEditor = createCertificatesEditor(draft.certificates);
      var databasesEditor = createDatabasesEditor(draft.databases);
      var wasmEditor = entryKind === "wasm" ? createWasmEditor(draft.wasm) : null;

      visualForm.appendChild(createField("base_url", baseUrlInput));
      visualForm.appendChild(createField("runtime_timeout", timeoutInput));
      visualForm.appendChild(createField("默认站点", defaultBox.element));
      visualForm.appendChild(
        createField("domains（host / path / certificate）", domains.element, true)
      );
      visualForm.appendChild(
        createSectionHeading(
          "证书与 TLS 部署",
          "对应 [certificates.<name>]，需通过 domains 的 certificate 字段绑定；dns-01 需要 zone、DNS 服务商与部署方式。"
        )
      );
      visualForm.appendChild(
        createField("certificates（可选）", certificatesEditor.element, true)
      );
      visualForm.appendChild(
        createSectionHeading(
          "数据库连接",
          "对应 [databases.<name>]，支持 sqlite、mysql、postgres；最多一个默认连接，仅一个连接时自动作为默认。"
        )
      );
      visualForm.appendChild(
        createField("databases（可选）", databasesEditor.element, true)
      );
      if (wasmEditor) {
        visualForm.appendChild(
          createSectionHeading(
            "WASM 运行时",
            "对应 [wasm]；挂载源使用 site: 或 data: 相对路径，[wasm] 仅允许出现在 WASM 站点。"
          )
        );
        visualForm.appendChild(
          createField("wasm（可选）", wasmEditor.element, true)
        );
      }
      visualForm.appendChild(
        createSectionHeading(
          "自定义配置 settings",
          "对应 [settings]，需为合法 JSON 对象；保存时保留其余未在表单中展示的 TOML 配置段。"
        )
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
        var extra = {
          certificates: certificatesEditor.value(),
          databases: databasesEditor.value()
        };
        if (wasmEditor) {
          extra.wasm = wasmEditor.value();
        }
        var nextDraft = buildDraft(
          baseUrlInput,
          defaultBox.input,
          timeoutInput,
          domains,
          parsed.value,
          extra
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
