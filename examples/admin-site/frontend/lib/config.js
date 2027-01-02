import { html, useSignal, useMemo, useEffect, link, navigate } from "tessera";
import { apiGet, apiPost, formatError } from "./api.js";

function trimmedValue(value) {
  return String(value === undefined || value === null ? "" : value).trim();
}

function optionalText(value) {
  const text = trimmedValue(value);
  return text.length > 0 ? text : null;
}

function optionalNumber(value) {
  const text = trimmedValue(value);
  if (text.length === 0) {
    return null;
  }
  const number = Number(text);
  return isFinite(number) ? number : null;
}

function splitDomainList(text) {
  const parts = String(text || "").split(/[\s,]+/);
  const out = [];
  for (let i = 0; i < parts.length; i += 1) {
    const item = parts[i].trim();
    if (item.length > 0) {
      out.push(item);
    }
  }
  return out;
}

function splitLines(text) {
  const parts = String(text || "").split(/\r?\n/);
  const out = [];
  for (let i = 0; i < parts.length; i += 1) {
    const item = parts[i].trim();
    if (item.length > 0) {
      out.push(item);
    }
  }
  return out;
}

function parseSettings(text) {
  const trimmed = String(text || "").trim();
  if (trimmed.length === 0) {
    return { ok: true, value: {} };
  }
  let parsed;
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

function emptyWasmState() {
  return {
    maxMemory: "",
    fuel: "",
    schedule: "",
    workers: "",
    envRows: [],
    mountRows: [],
    sharedKvEnabled: false,
    kvMaxEntries: "",
    kvMaxBytes: "",
    kvEviction: "tiny-lfu",
    kvDefaultTtl: "",
    kvMaxKeyBytes: "",
    kvMaxValueBytes: ""
  };
}

function createConfigState() {
  return {
    requestedId: "",
    siteId: "",
    loading: true,
    loadError: "",
    activeTab: "visual",
    revision: "",
    entryKind: "—",
    configToml: "",
    baseUrl: "",
    timeout: "",
    isDefault: false,
    domainsRows: [{ host: "", path: "", certificate: "" }],
    certRows: [],
    dbRows: [],
    wasmEnabled: false,
    wasm: emptyWasmState(),
    settingsText: "{}",
    notice: null,
    savingVisual: false,
    savingRaw: false,
    deleting: false,
    deleteConfirm: ""
  };
}

function field(labelText, controlFn, wide, id, hidden) {
  html.div(
    { class: wide ? "field span-2" : "field", hidden: hidden === true },
    () => {
      html.label({ class: "field-label", for: id || null }, labelText);
      controlFn();
    }
  );
}

function fieldHint(text) {
  html.p({ class: "field-hint" }, text);
}

function sectionHeading(title, hint) {
  html.div({ class: "form-section-head span-2" }, () => {
    html.h3(title);
    if (hint) {
      fieldHint(hint);
    }
  });
}

function checkbox(labelText, inputClass, id, checked, onChange) {
  html.label({ class: "checkbox" }, () => {
    html.input({
      class: inputClass || null,
      id: id || null,
      type: "checkbox",
      checked: checked === true,
      onChange: onChange
    });
    html.span(labelText);
  });
}

function renderMessages(notice) {
  html.div({ class: "messages" }, () => {
    if (notice) {
      html.div(
        {
          class:
            "notice " +
            (notice.kind === "error" ? "notice-error" : "notice-success"),
          role: notice.kind === "error" ? "alert" : null
        },
        notice.text
      );
    }
  });
}

function selectInput(className, options, value, ariaLabel, onChange) {
  html.select(
    {
      class: className,
      "aria-label": ariaLabel,
      value: value,
      onChange: onChange
    },
    () => {
      for (let i = 0; i < options.length; i += 1) {
        const option = options[i];
        html.option(
          {
            value: option.value,
            selected: option.value === value,
            key: option.value
          },
          option.label
        );
      }
    }
  );
}

function rowsToCertState(name, initialCert) {
  const cert = initialCert && typeof initialCert === "object" ? initialCert : {};
  const dns = cert.dns && typeof cert.dns === "object" ? cert.dns : {};
  const deploy = cert.deploy && typeof cert.deploy === "object" ? cert.deploy : {};
  return {
    name: typeof name === "string" ? name : "",
    challenge: typeof cert.challenge === "string" ? cert.challenge : "dns-01",
    zone: typeof cert.zone === "string" ? cert.zone : "",
    extraDomains:
      Array.isArray(cert.extra_domains) && cert.extra_domains.length > 0
        ? cert.extra_domains.join(", ")
        : "",
    dnsType: typeof dns.type === "string" ? dns.type : "aliyun",
    dnsEndpoint: typeof dns.endpoint === "string" ? dns.endpoint : "",
    dnsTtl: typeof dns.ttl === "number" ? String(dns.ttl) : "",
    dnsAkId: typeof dns.access_key_id === "string" ? dns.access_key_id : "",
    dnsAkSecret:
      typeof dns.access_key_secret === "string" ? dns.access_key_secret : "",
    dnsSecretId: typeof dns.secret_id === "string" ? dns.secret_id : "",
    dnsSecretKey: typeof dns.secret_key === "string" ? dns.secret_key : "",
    deployDriver:
      typeof deploy.driver === "string" ? deploy.driver : "local",
    deployListener:
      typeof deploy.listener_id === "string" ? deploy.listener_id : "",
    deployRegion: typeof deploy.region === "string" ? deploy.region : "",
    deployDefault: deploy.default === true,
    deployAkId:
      typeof deploy.access_key_id === "string" ? deploy.access_key_id : "",
    deployAkSecret:
      typeof deploy.access_key_secret === "string" ? deploy.access_key_secret : ""
  };
}

function rowsToDbState(name, initialDb) {
  const db = initialDb && typeof initialDb === "object" ? initialDb : {};
  return {
    name: typeof name === "string" ? name : "",
    driver: typeof db.driver === "string" ? db.driver : "sqlite",
    dsn: typeof db.dsn === "string" ? db.dsn : "",
    readDsns:
      Array.isArray(db.read_dsns) && db.read_dsns.length > 0
        ? db.read_dsns.join("\n")
        : "",
    maxOpen: typeof db.max_open_conns === "number" ? String(db.max_open_conns) : "",
    maxIdle: typeof db.max_idle_conns === "number" ? String(db.max_idle_conns) : "",
    lifetime: typeof db.conn_max_lifetime === "string" ? db.conn_max_lifetime : "",
    idleTime: typeof db.conn_max_idle_time === "string" ? db.conn_max_idle_time : "",
    isDefault: db.default === true
  };
}

function rowsToWasmState(initial) {
  const wasm = initial && typeof initial === "object" ? initial : {};
  const next = emptyWasmState();
  if (typeof wasm.max_memory_bytes === "number") {
    next.maxMemory = String(wasm.max_memory_bytes);
  }
  if (typeof wasm.fuel === "number") {
    next.fuel = String(wasm.fuel);
  }
  next.schedule = typeof wasm.schedule_interval === "string" ? wasm.schedule_interval : "";
  if (typeof wasm.workers === "number") {
    next.workers = String(wasm.workers);
  }
  if (wasm.env && typeof wasm.env === "object" && !Array.isArray(wasm.env)) {
    const keys = Object.keys(wasm.env);
    for (let i = 0; i < keys.length; i += 1) {
      const value = wasm.env[keys[i]];
      next.envRows.push({
        key: keys[i],
        value: value === undefined || value === null ? "" : String(value)
      });
    }
  }
  if (
    wasm.fs &&
    typeof wasm.fs === "object" &&
    Array.isArray(wasm.fs.mounts)
  ) {
    for (let i = 0; i < wasm.fs.mounts.length; i += 1) {
      const mount = wasm.fs.mounts[i] || {};
      next.mountRows.push({
        guest: typeof mount.guest === "string" ? mount.guest : "",
        path: typeof mount.path === "string" ? mount.path : "",
        writable: mount.writable === true
      });
    }
  }
  next.sharedKvEnabled = !!wasm.shared_kv;
  const kv = wasm.shared_kv && typeof wasm.shared_kv === "object" ? wasm.shared_kv : {};
  next.kvMaxEntries = typeof kv.max_entries === "number" ? String(kv.max_entries) : "";
  next.kvMaxBytes = typeof kv.max_bytes === "number" ? String(kv.max_bytes) : "";
  next.kvEviction = typeof kv.eviction === "string" ? kv.eviction : "tiny-lfu";
  next.kvDefaultTtl = typeof kv.default_ttl === "string" ? kv.default_ttl : "";
  next.kvMaxKeyBytes =
    typeof kv.max_key_bytes === "number" ? String(kv.max_key_bytes) : "";
  next.kvMaxValueBytes =
    typeof kv.max_value_bytes === "number" ? String(kv.max_value_bytes) : "";
  return next;
}

export function ConfigPage(props) {
  const requestedId = props.params && props.params.id ? props.params.id : "";
  const tick = useSignal(0);
  tick();
  const state = useMemo(createConfigState, []);
  state.requestedId = requestedId;

  function refresh() {
    tick.set(tick.peek() + 1);
  }

  function currentSiteId() {
    return state.siteId || requestedId;
  }

  function applyData(data, notice) {
    const info = data && typeof data === "object" ? data : {};
    state.siteId = typeof info.id === "string" ? info.id : requestedId;
    state.loading = false;
    state.loadError = "";
    state.revision = typeof info.revision === "string" ? info.revision : "";
    state.entryKind = typeof info.entry_kind === "string" ? info.entry_kind : "—";
    state.configToml = typeof info.config_toml === "string" ? info.config_toml : "";
    const draft = info.draft && typeof info.draft === "object" ? info.draft : {};
    state.baseUrl = typeof draft.base_url === "string" ? draft.base_url : "";
    state.timeout =
      typeof draft.runtime_timeout === "string" ? draft.runtime_timeout : "";
    state.isDefault = draft.default === true;
    const domainList = Array.isArray(draft.domains) ? draft.domains : [];
    if (domainList.length === 0) {
      state.domainsRows = [{ host: "", path: "", certificate: "" }];
    } else {
      state.domainsRows = domainList.map(function (domain) {
        const item = domain && typeof domain === "object" ? domain : {};
        return {
          host: typeof item.host === "string" ? item.host : "",
          path: typeof item.path === "string" ? item.path : "",
          certificate: typeof item.certificate === "string" ? item.certificate : ""
        };
      });
    }
    const certificates =
      draft.certificates && typeof draft.certificates === "object"
        ? draft.certificates
        : {};
    state.certRows = Object.keys(certificates).map(function (name) {
      return rowsToCertState(name, certificates[name]);
    });
    const databases =
      draft.databases && typeof draft.databases === "object" ? draft.databases : {};
    state.dbRows = Object.keys(databases).map(function (name) {
      return rowsToDbState(name, databases[name]);
    });
    state.wasmEnabled = !!draft.wasm && typeof draft.wasm === "object";
    state.wasm = rowsToWasmState(draft.wasm);
    const settingsValue =
      draft.settings && typeof draft.settings === "object" ? draft.settings : {};
    try {
      state.settingsText = JSON.stringify(settingsValue, null, 2);
    } catch (ignored) {
      state.settingsText = "{}";
    }
    state.notice = notice && notice.text ? notice : null;
    state.savingVisual = false;
    state.savingRaw = false;
    state.deleting = false;
    state.deleteConfirm = "";
  }

  function loadConfig(notice) {
    const targetId = requestedId;
    state.loading = true;
    state.loadError = "";
    state.notice = null;
    refresh();
    apiGet("/api/site?site_id=" + encodeURIComponent(targetId)).then(
      function (data) {
        if (state.requestedId !== targetId) {
          return;
        }
        applyData(data, notice);
        refresh();
      },
      function (err) {
        if (state.requestedId !== targetId) {
          return;
        }
        state.loading = false;
        state.loadError = formatError(err);
        state.notice = null;
        refresh();
      }
    );
  }

  useEffect(
    function () {
      state.siteId = "";
      state.loadError = "";
      state.activeTab = "visual";
      loadConfig(null);
    },
    [requestedId]
  );

  function buildDomains() {
    const out = [];
    for (let i = 0; i < state.domainsRows.length; i += 1) {
      const row = state.domainsRows[i] || {};
      let path = trimmedValue(row.path);
      if (!path) {
        path = "/";
      }
      const host = trimmedValue(row.host);
      const certificate = trimmedValue(row.certificate);
      if (!host && !certificate) {
        continue;
      }
      out.push({ host: host, path: path, certificate: certificate || null });
    }
    return out;
  }

  function buildCertificates() {
    const out = {};
    for (let i = 0; i < state.certRows.length; i += 1) {
      const row = state.certRows[i] || {};
      const name = trimmedValue(row.name);
      const challenge = row.challenge || "dns-01";
      const zone = optionalText(row.zone);
      const extras = splitDomainList(row.extraDomains);
      let dns = null;
      if (challenge === "dns-01") {
        const dnsType = row.dnsType || "aliyun";
        dns = {
          type: dnsType,
          access_key_id: dnsType === "aliyun" ? optionalText(row.dnsAkId) : null,
          access_key_secret:
            dnsType === "aliyun" ? optionalText(row.dnsAkSecret) : null,
          secret_id: dnsType === "dnspod" ? optionalText(row.dnsSecretId) : null,
          secret_key: dnsType === "dnspod" ? optionalText(row.dnsSecretKey) : null,
          endpoint: optionalText(row.dnsEndpoint),
          ttl: optionalNumber(row.dnsTtl)
        };
      }
      const deployDriver = row.deployDriver || "local";
      const deploy =
        deployDriver === "aliyun-alb"
          ? {
              driver: "aliyun-alb",
              listener_id: optionalText(row.deployListener),
              region: optionalText(row.deployRegion),
              default: row.deployDefault === true,
              access_key_id: optionalText(row.deployAkId),
              access_key_secret: optionalText(row.deployAkSecret)
            }
          : { driver: "local" };
      const hasContent =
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

  function buildDatabases() {
    const out = {};
    for (let i = 0; i < state.dbRows.length; i += 1) {
      const row = state.dbRows[i] || {};
      const name = trimmedValue(row.name);
      const dsn = trimmedValue(row.dsn);
      const readDsns = splitLines(row.readDsns);
      const driver = row.driver || "sqlite";
      const hasContent = name || dsn || readDsns.length > 0 || driver !== "sqlite";
      if (!hasContent) {
        continue;
      }
      out[name] = {
        driver: driver,
        dsn: dsn,
        read_dsns: readDsns,
        default: row.isDefault === true,
        max_open_conns: optionalNumber(row.maxOpen),
        max_idle_conns: optionalNumber(row.maxIdle),
        conn_max_lifetime: optionalText(row.lifetime),
        conn_max_idle_time: optionalText(row.idleTime)
      };
    }
    return out;
  }

  function buildWasm() {
    if (!state.wasmEnabled) {
      return {};
    }
    const wasm = state.wasm;
    const env = {};
    for (let i = 0; i < wasm.envRows.length; i += 1) {
      const key = trimmedValue(wasm.envRows[i].key);
      if (!key) {
        continue;
      }
      env[key] = String(wasm.envRows[i].value || "");
    }
    const mounts = [];
    for (let i = 0; i < wasm.mountRows.length; i += 1) {
      const row = wasm.mountRows[i] || {};
      const guest = trimmedValue(row.guest);
      const path = trimmedValue(row.path);
      if (!guest && !path) {
        continue;
      }
      mounts.push({ guest: guest, path: path, writable: row.writable === true });
    }
    return {
      max_memory_bytes: optionalNumber(wasm.maxMemory),
      fuel: optionalNumber(wasm.fuel),
      schedule_interval: optionalText(wasm.schedule),
      workers: optionalNumber(wasm.workers),
      env: env,
      fs: { mounts: mounts },
      shared_kv: wasm.sharedKvEnabled
        ? {
            max_entries: optionalNumber(wasm.kvMaxEntries),
            max_bytes: optionalNumber(wasm.kvMaxBytes),
            eviction: wasm.kvEviction || "tiny-lfu",
            default_ttl: optionalText(wasm.kvDefaultTtl),
            max_key_bytes: optionalNumber(wasm.kvMaxKeyBytes),
            max_value_bytes: optionalNumber(wasm.kvMaxValueBytes)
          }
        : null
    };
  }

  function buildVisualDraft(settingsValue) {
    const timeout = String(state.timeout || "").trim();
    const draft = {
      base_url: String(state.baseUrl || "").trim(),
      default: state.isDefault === true,
      runtime_timeout: timeout.length > 0 ? timeout : null,
      domains: buildDomains(),
      settings: settingsValue,
      certificates: buildCertificates(),
      databases: buildDatabases()
    };
    if (state.entryKind === "wasm") {
      draft.wasm = buildWasm();
    }
    return draft;
  }

  function saveVisual(event) {
    if (event && typeof event.preventDefault === "function") {
      event.preventDefault();
    }
    if (state.savingVisual || state.loading) {
      return;
    }
    state.notice = null;
    const parsed = parseSettings(state.settingsText);
    if (!parsed.ok) {
      state.notice = { kind: "error", text: parsed.message };
      refresh();
      return;
    }
    state.savingVisual = true;
    refresh();
    apiPost("/api/site/config", {
      site_id: currentSiteId(),
      draft: buildVisualDraft(parsed.value),
      expected_revision: state.revision
    }).then(
      function () {
        state.savingVisual = false;
        loadConfig({ kind: "success", text: "配置已保存" });
      },
      function (err) {
        state.savingVisual = false;
        state.notice = { kind: "error", text: formatError(err) };
        refresh();
      }
    );
  }

  function saveRaw(event) {
    if (event && typeof event.preventDefault === "function") {
      event.preventDefault();
    }
    if (state.savingRaw || state.loading) {
      return;
    }
    state.notice = null;
    state.savingRaw = true;
    refresh();
    apiPost("/api/site/config/raw", {
      site_id: currentSiteId(),
      config_toml: state.configToml,
      expected_revision: state.revision
    }).then(
      function () {
        state.savingRaw = false;
        loadConfig({ kind: "success", text: "原始配置已保存" });
      },
      function (err) {
        state.savingRaw = false;
        state.notice = { kind: "error", text: formatError(err) };
        refresh();
      }
    );
  }

  function deleteSite(event) {
    if (event && typeof event.preventDefault === "function") {
      event.preventDefault();
    }
    const siteId = currentSiteId();
    state.notice = null;
    if (state.deleteConfirm !== siteId) {
      state.notice = {
        kind: "error",
        text: "invalid_argument: 确认 ID 与要删除的站点 ID 不一致"
      };
      refresh();
      return;
    }
    if (state.deleting) {
      return;
    }
    state.deleting = true;
    refresh();
    apiPost("/api/site/delete", {
      id: siteId,
      confirm_id: state.deleteConfirm
    }).then(
      function () {
        state.deleting = false;
        navigate("/");
      },
      function (err) {
        state.deleting = false;
        state.notice = { kind: "error", text: formatError(err) };
        refresh();
      }
    );
  }

  function switchTab(key) {
    if (state.activeTab === key) {
      return;
    }
    state.activeTab = key;
    loadConfig(null);
  }

  function updateDomain(index, key, value) {
    if (state.domainsRows[index]) {
      state.domainsRows[index][key] = value;
    }
  }

  function updateCert(index, key, value) {
    if (state.certRows[index]) {
      state.certRows[index][key] = value;
    }
  }

  function updateDb(index, key, value) {
    if (state.dbRows[index]) {
      state.dbRows[index][key] = value;
    }
  }

  function updateEnv(index, key, value) {
    if (state.wasm.envRows[index]) {
      state.wasm.envRows[index][key] = value;
    }
  }

  function updateMount(index, key, value) {
    if (state.wasm.mountRows[index]) {
      state.wasm.mountRows[index][key] = value;
    }
  }

  function createDomainsEditor() {
    html.div({ class: "domains-editor" }, () => {
      html.div({ class: "domain-rows" }, () => {
        for (let index = 0; index < state.domainsRows.length; index += 1) {
          const row = state.domainsRows[index];
          html.div(
            { class: "domain-row", key: "config-domain-" + index },
            () => {
              html.input({
                type: "text",
                class: "domain-host",
                placeholder: "域名 host，例如 example.com",
                "aria-label": "域名 host",
                value: row.host,
                onInput: function (event) {
                  updateDomain(index, "host", event.target.value);
                }
              });
              html.input({
                type: "text",
                class: "domain-path",
                placeholder: "/",
                "aria-label": "挂载路径 path，例如 /inkos，默认 /",
                value: row.path,
                onInput: function (event) {
                  updateDomain(index, "path", event.target.value);
                }
              });
              html.input({
                type: "text",
                class: "domain-cert",
                placeholder: "证书分组名（可选）",
                "aria-label": "证书分组名",
                value: row.certificate,
                onInput: function (event) {
                  updateDomain(index, "certificate", event.target.value);
                }
              });
              html.button(
                {
                  class: "secondary small",
                  type: "button",
                  onClick: function () {
                    state.domainsRows.splice(index, 1);
                    refresh();
                  }
                },
                "移除"
              );
            }
          );
        }
      });
      html.button(
        {
          class: "secondary small",
          type: "button",
          onClick: function () {
            state.domainsRows.push({ host: "", path: "", certificate: "" });
            refresh();
          }
        },
        "添加域名"
      );
    });
  }

  function createCertificatesEditor() {
    html.div({ class: "config-editor" }, () => {
      html.p(
        { class: "muted config-empty", hidden: state.certRows.length > 0 },
        "未配置证书分组。"
      );
      html.div({ class: "config-items" }, () => {
        for (let index = 0; index < state.certRows.length; index += 1) {
          const row = state.certRows[index];
          const isDns = row.challenge === "dns-01";
          const aliyunVisible = row.dnsType === "aliyun";
          const dnspodVisible = row.dnsType === "dnspod";
          const albVisible = row.deployDriver === "aliyun-alb";
          html.div(
            { class: "config-item", key: "cert-" + index },
            () => {
              html.div({ class: "config-item-head" }, () => {
                html.input({
                  type: "text",
                  class: "cert-name",
                  placeholder: "证书名，例如 website",
                  "aria-label": "证书分组名",
                  value: row.name,
                  onInput: function (event) {
                    updateCert(index, "name", event.target.value);
                  }
                });
                selectInput(
                  "cert-challenge",
                  [
                    { value: "dns-01", label: "dns-01（DNS 验证）" },
                    { value: "http-01", label: "http-01（HTTP 验证）" },
                    { value: "tls-alpn-01", label: "tls-alpn-01（TLS-ALPN 验证）" }
                  ],
                  row.challenge,
                  "证书验证方式 challenge",
                  function (event) {
                    updateCert(index, "challenge", event.target.value);
                    refresh();
                  }
                );
                html.button(
                  {
                    class: "secondary small",
                    type: "button",
                    onClick: function () {
                      state.certRows.splice(index, 1);
                      refresh();
                    }
                  },
                  "移除"
                );
              });
              field(
                "zone（dns-01 必填）",
                () => {
                  html.input({
                    type: "text",
                    class: "cert-zone",
                    placeholder: "DNS zone，例如 example.com",
                    "aria-label": "证书 zone",
                    value: row.zone,
                    onInput: function (event) {
                      updateCert(index, "zone", event.target.value);
                    }
                  });
                },
                false,
                null,
                !isDns
              );
              field(
                "extra_domains（可选）",
                () => {
                  html.input({
                    type: "text",
                    class: "cert-extra-domains",
                    placeholder: "额外 SAN 域名，逗号分隔（可选）",
                    "aria-label": "额外证书域名 extra_domains",
                    value: row.extraDomains,
                    onInput: function (event) {
                      updateCert(index, "extraDomains", event.target.value);
                    }
                  });
                },
                false
              );
              html.div(
                { class: "config-subsection", hidden: !isDns },
                () => {
                  html.h4("DNS 服务商");
                  html.div({ class: "form-grid" }, () => {
                    field("dns.type", () => {
                      selectInput(
                        "cert-dns-type",
                        [
                          { value: "aliyun", label: "阿里云 DNS（aliyun）" },
                          { value: "dnspod", label: "DNSPod（dnspod）" }
                        ],
                        row.dnsType,
                        "DNS 服务商类型",
                        function (event) {
                          updateCert(index, "dnsType", event.target.value);
                          refresh();
                        }
                      );
                    });
                    field(
                      "dns.endpoint（可选）",
                      () => {
                        html.input({
                          type: "text",
                          class: "cert-dns-endpoint",
                          placeholder: "API endpoint（可选）",
                          "aria-label": "DNS API endpoint",
                          value: row.dnsEndpoint,
                          onInput: function (event) {
                            updateCert(index, "dnsEndpoint", event.target.value);
                          }
                        });
                      }
                    );
                    field(
                      "dns.ttl（可选）",
                      () => {
                        html.input({
                          type: "number",
                          class: "cert-dns-ttl",
                          placeholder: "60–86400，默认 600",
                          "aria-label": "DNS TTL",
                          min: "60",
                          max: "86400",
                          step: "1",
                          value: row.dnsTtl,
                          onInput: function (event) {
                            updateCert(index, "dnsTtl", event.target.value);
                          }
                        });
                      }
                    );
                    html.div(
                      { class: "form-grid span-2", hidden: !aliyunVisible },
                      () => {
                        field("dns.access_key_id", () => {
                          html.input({
                            type: "text",
                            class: "cert-dns-ak-id",
                            placeholder: "阿里云 AccessKey ID",
                            "aria-label": "阿里云 DNS AccessKey ID",
                            value: row.dnsAkId,
                            onInput: function (event) {
                              updateCert(index, "dnsAkId", event.target.value);
                            }
                          });
                        });
                        field("dns.access_key_secret", () => {
                          html.input({
                            type: "text",
                            class: "cert-dns-ak-secret",
                            placeholder: "阿里云 AccessKey Secret",
                            "aria-label": "阿里云 DNS AccessKey Secret",
                            value: row.dnsAkSecret,
                            onInput: function (event) {
                              updateCert(index, "dnsAkSecret", event.target.value);
                            }
                          });
                        });
                      }
                    );
                    html.div(
                      { class: "form-grid span-2", hidden: !dnspodVisible },
                      () => {
                        field("dns.secret_id", () => {
                          html.input({
                            type: "text",
                            class: "cert-dns-secret-id",
                            placeholder: "DNSPod SecretId",
                            "aria-label": "DNSPod SecretId",
                            value: row.dnsSecretId,
                            onInput: function (event) {
                              updateCert(index, "dnsSecretId", event.target.value);
                            }
                          });
                        });
                        field("dns.secret_key", () => {
                          html.input({
                            type: "text",
                            class: "cert-dns-secret-key",
                            placeholder: "DNSPod SecretKey",
                            "aria-label": "DNSPod SecretKey",
                            value: row.dnsSecretKey,
                            onInput: function (event) {
                              updateCert(index, "dnsSecretKey", event.target.value);
                            }
                          });
                        });
                      }
                    );
                  });
                }
              );
              html.div({ class: "config-subsection" }, () => {
                html.h4("证书部署");
                html.div({ class: "form-grid" }, () => {
                  field("deploy.driver", () => {
                    selectInput(
                      "cert-deploy-driver",
                      [
                        { value: "local", label: "本地部署（local）" },
                        { value: "aliyun-alb", label: "阿里云 ALB（aliyun-alb）" }
                      ],
                      row.deployDriver,
                      "证书部署驱动",
                      function (event) {
                        updateCert(index, "deployDriver", event.target.value);
                        refresh();
                      }
                    );
                  });
                  html.div(
                    { class: "form-grid span-2", hidden: !albVisible },
                    () => {
                      field("deploy.listener_id", () => {
                        html.input({
                          type: "text",
                          class: "cert-deploy-listener",
                          placeholder: "ALB listener_id",
                          "aria-label": "ALB listener_id",
                          value: row.deployListener,
                          onInput: function (event) {
                            updateCert(index, "deployListener", event.target.value);
                          }
                        });
                      });
                      field("deploy.region（可选）", () => {
                        html.input({
                          type: "text",
                          class: "cert-deploy-region",
                          placeholder: "cn-hangzhou",
                          "aria-label": "ALB region",
                          value: row.deployRegion,
                          onInput: function (event) {
                            updateCert(index, "deployRegion", event.target.value);
                          }
                        });
                      });
                      field("deploy 默认证书", () => {
                        checkbox(
                          "设为该 listener 的默认证书",
                          "cert-deploy-default",
                          null,
                          row.deployDefault,
                          function (event) {
                            updateCert(index, "deployDefault", !!event.target.checked);
                          }
                        );
                      });
                      field("deploy.access_key_id", () => {
                        html.input({
                          type: "text",
                          class: "cert-deploy-ak-id",
                          placeholder: "阿里云 AccessKey ID",
                          "aria-label": "ALB AccessKey ID",
                          value: row.deployAkId,
                          onInput: function (event) {
                            updateCert(index, "deployAkId", event.target.value);
                          }
                        });
                      });
                      field("deploy.access_key_secret", () => {
                        html.input({
                          type: "text",
                          class: "cert-deploy-ak-secret",
                          placeholder: "阿里云 AccessKey Secret",
                          "aria-label": "ALB AccessKey Secret",
                          value: row.deployAkSecret,
                          onInput: function (event) {
                            updateCert(index, "deployAkSecret", event.target.value);
                          }
                        });
                      });
                    }
                  );
                });
              });
            }
          );
        }
      });
      html.button(
        {
          class: "secondary small",
          type: "button",
          onClick: function () {
            state.certRows.push(rowsToCertState("", null));
            refresh();
          }
        },
        "添加证书分组"
      );
    });
  }

  function createDatabasesEditor() {
    html.div({ class: "config-editor" }, () => {
      html.p(
        { class: "muted config-empty", hidden: state.dbRows.length > 0 },
        "未配置数据库连接。"
      );
      html.div({ class: "config-items" }, () => {
        for (let index = 0; index < state.dbRows.length; index += 1) {
          const row = state.dbRows[index];
          html.div(
            { class: "config-item", key: "db-" + index },
            () => {
              html.div({ class: "config-item-head" }, () => {
                html.input({
                  type: "text",
                  class: "db-name",
                  placeholder: "连接名，例如 main",
                  "aria-label": "数据库连接名",
                  value: row.name,
                  onInput: function (event) {
                    updateDb(index, "name", event.target.value);
                  }
                });
                selectInput(
                  "db-driver",
                  [
                    { value: "sqlite", label: "sqlite" },
                    { value: "mysql", label: "mysql" },
                    { value: "postgres", label: "postgres" }
                  ],
                  row.driver,
                  "数据库驱动",
                  function (event) {
                    updateDb(index, "driver", event.target.value);
                  }
                );
                html.button(
                  {
                    class: "secondary small",
                    type: "button",
                    onClick: function () {
                      state.dbRows.splice(index, 1);
                      refresh();
                    }
                  },
                  "移除"
                );
              });
              html.div({ class: "form-grid" }, () => {
                field(
                  "dsn",
                  () => {
                    html.input({
                      type: "text",
                      class: "db-dsn",
                      placeholder: "sqlite://... / postgres://...",
                      "aria-label": "数据库 DSN",
                      value: row.dsn,
                      onInput: function (event) {
                        updateDb(index, "dsn", event.target.value);
                      }
                    });
                  },
                  true
                );
                field(
                  "read_dsns（可选，每行一个）",
                  () => {
                    html.textarea({
                      class: "db-read-dsns",
                      rows: 2,
                      placeholder: "只读 DSN，每行一个（可选）",
                      "aria-label": "只读 DSN 列表",
                      value: row.readDsns,
                      onInput: function (event) {
                        updateDb(index, "readDsns", event.target.value);
                      }
                    });
                  },
                  true
                );
                field("max_open_conns", () => {
                  html.input({
                    type: "number",
                    class: "db-max-open",
                    placeholder: "默认 10",
                    "aria-label": "max_open_conns",
                    min: "1",
                    step: "1",
                    value: row.maxOpen,
                    onInput: function (event) {
                      updateDb(index, "maxOpen", event.target.value);
                    }
                  });
                });
                field("max_idle_conns", () => {
                  html.input({
                    type: "number",
                    class: "db-max-idle",
                    placeholder: "默认 5",
                    "aria-label": "max_idle_conns",
                    min: "0",
                    step: "1",
                    value: row.maxIdle,
                    onInput: function (event) {
                      updateDb(index, "maxIdle", event.target.value);
                    }
                  });
                });
                field("conn_max_lifetime", () => {
                  html.input({
                    type: "text",
                    class: "db-lifetime",
                    placeholder: "默认 30m",
                    "aria-label": "conn_max_lifetime",
                    value: row.lifetime,
                    onInput: function (event) {
                      updateDb(index, "lifetime", event.target.value);
                    }
                  });
                });
                field("conn_max_idle_time", () => {
                  html.input({
                    type: "text",
                    class: "db-idle-time",
                    placeholder: "默认 5m",
                    "aria-label": "conn_max_idle_time",
                    value: row.idleTime,
                    onInput: function (event) {
                      updateDb(index, "idleTime", event.target.value);
                    }
                  });
                });
                field(
                  "默认连接",
                  () => {
                    checkbox(
                      "默认数据库连接",
                      "db-default",
                      null,
                      row.isDefault,
                      function (event) {
                        updateDb(index, "isDefault", !!event.target.checked);
                      }
                    );
                  },
                  true
                );
              });
            }
          );
        }
      });
      html.button(
        {
          class: "secondary small",
          type: "button",
          onClick: function () {
            state.dbRows.push(rowsToDbState("", null));
            refresh();
          }
        },
        "添加数据库连接"
      );
    });
  }

  function createKeyValueEditor() {
    const wasm = state.wasm;
    html.div({ class: "config-kv-editor" }, () => {
      html.p(
        { class: "muted config-empty", hidden: wasm.envRows.length > 0 },
        "暂无环境变量。"
      );
      html.div({ class: "config-kv-rows" }, () => {
        for (let index = 0; index < wasm.envRows.length; index += 1) {
          const row = wasm.envRows[index];
          html.div(
            { class: "config-kv-row", key: "env-" + index },
            () => {
              html.input({
                type: "text",
                class: "kv-key",
                placeholder: "变量名，例如 APP_ENV",
                "aria-label": "环境变量名",
                value: row.key,
                onInput: function (event) {
                  updateEnv(index, "key", event.target.value);
                }
              });
              html.input({
                type: "text",
                class: "kv-value",
                placeholder: "变量值",
                "aria-label": "环境变量值",
                value: row.value,
                onInput: function (event) {
                  updateEnv(index, "value", event.target.value);
                }
              });
              html.button(
                {
                  class: "secondary small",
                  type: "button",
                  onClick: function () {
                    wasm.envRows.splice(index, 1);
                    refresh();
                  }
                },
                "移除"
              );
            }
          );
        }
      });
      html.button(
        {
          class: "secondary small",
          type: "button",
          onClick: function () {
            wasm.envRows.push({ key: "", value: "" });
            refresh();
          }
        },
        "添加环境变量"
      );
    });
  }

  function createWasmMountsEditor() {
    const wasm = state.wasm;
    html.div({ class: "config-editor" }, () => {
      html.p(
        { class: "muted config-empty", hidden: wasm.mountRows.length > 0 },
        "未配置文件系统挂载。"
      );
      html.div({ class: "config-items" }, () => {
        for (let index = 0; index < wasm.mountRows.length; index += 1) {
          const row = wasm.mountRows[index];
          html.div(
            { class: "config-mount-row", key: "mount-" + index },
            () => {
              html.input({
                type: "text",
                class: "mount-guest",
                placeholder: "容器路径，例如 /data",
                "aria-label": "挂载 guest 路径",
                value: row.guest,
                onInput: function (event) {
                  updateMount(index, "guest", event.target.value);
                }
              });
              html.input({
                type: "text",
                class: "mount-path",
                placeholder: "站点路径，例如 site:public 或 data:cache",
                "aria-label": "挂载源路径",
                value: row.path,
                onInput: function (event) {
                  updateMount(index, "path", event.target.value);
                }
              });
              checkbox(
                "可写（data: 挂载）",
                "mount-writable",
                null,
                row.writable,
                function (event) {
                  updateMount(index, "writable", !!event.target.checked);
                }
              );
              html.button(
                {
                  class: "secondary small",
                  type: "button",
                  onClick: function () {
                    wasm.mountRows.splice(index, 1);
                    refresh();
                  }
                },
                "移除"
              );
            }
          );
        }
      });
      html.button(
        {
          class: "secondary small",
          type: "button",
          onClick: function () {
            wasm.mountRows.push({ guest: "", path: "", writable: false });
            refresh();
          }
        },
        "添加挂载"
      );
    });
  }

  function createWasmEditor() {
    const wasm = state.wasm;
    html.div({ class: "config-editor" }, () => {
      checkbox(
        "启用 wasm 配置段（WASM 站点使用）",
        "wasm-enabled",
        null,
        state.wasmEnabled,
        function (event) {
          state.wasmEnabled = !!event.target.checked;
          refresh();
        }
      );
      html.div(
        { class: "config-subsection", hidden: !state.wasmEnabled },
        () => {
          html.div({ class: "form-grid" }, () => {
            field("max_memory_bytes（可选）", () => {
              html.input({
                type: "number",
                class: "wasm-max-memory",
                placeholder: "默认 67108864（64 MiB）",
                "aria-label": "wasm.max_memory_bytes",
                min: "1",
                step: "1",
                value: wasm.maxMemory,
                onInput: function (event) {
                  wasm.maxMemory = event.target.value;
                }
              });
            });
            field("fuel（可选）", () => {
              html.input({
                type: "number",
                class: "wasm-fuel",
                placeholder: "可选，正整数",
                "aria-label": "wasm.fuel",
                min: "1",
                step: "1",
                value: wasm.fuel,
                onInput: function (event) {
                  wasm.fuel = event.target.value;
                }
              });
            });
            field("schedule_interval（可选）", () => {
              html.input({
                type: "text",
                class: "wasm-schedule",
                placeholder: "例如 60s（100ms–1h）",
                "aria-label": "wasm.schedule_interval",
                value: wasm.schedule,
                onInput: function (event) {
                  wasm.schedule = event.target.value;
                }
              });
            });
            field("workers（可选）", () => {
              html.input({
                type: "number",
                class: "wasm-workers",
                placeholder: "1–32，默认 1",
                "aria-label": "wasm.workers",
                min: "1",
                max: "32",
                step: "1",
                value: wasm.workers,
                onInput: function (event) {
                  wasm.workers = event.target.value;
                }
              });
            });
          });
          html.h4("环境变量 env");
          createKeyValueEditor();
          html.h4("文件系统挂载 fs.mounts");
          createWasmMountsEditor();
          html.h4("共享 KV shared_kv");
          checkbox(
            "启用 shared_kv（站点内共享 KV 配置）",
            "wasm-shared-kv-enabled",
            null,
            wasm.sharedKvEnabled,
            function (event) {
              wasm.sharedKvEnabled = !!event.target.checked;
              refresh();
            }
          );
          html.div(
            { class: "config-subsection", hidden: !wasm.sharedKvEnabled },
            () => {
              html.div({ class: "form-grid" }, () => {
                field("max_entries（可选）", () => {
                  html.input({
                    type: "number",
                    class: "wasm-kv-max-entries",
                    placeholder: "可选，正整数",
                    "aria-label": "shared_kv.max_entries",
                    min: "1",
                    step: "1",
                    value: wasm.kvMaxEntries,
                    onInput: function (event) {
                      wasm.kvMaxEntries = event.target.value;
                    }
                  });
                });
                field("max_bytes（可选）", () => {
                  html.input({
                    type: "number",
                    class: "wasm-kv-max-bytes",
                    placeholder: "可选，正整数",
                    "aria-label": "shared_kv.max_bytes",
                    min: "1",
                    step: "1",
                    value: wasm.kvMaxBytes,
                    onInput: function (event) {
                      wasm.kvMaxBytes = event.target.value;
                    }
                  });
                });
                field("eviction", () => {
                  selectInput(
                    "wasm-kv-eviction",
                    [
                      { value: "tiny-lfu", label: "tiny-lfu（默认）" },
                      { value: "lru", label: "lru" }
                    ],
                    wasm.kvEviction,
                    "shared_kv.eviction",
                    function (event) {
                      wasm.kvEviction = event.target.value;
                    }
                  );
                });
                field("default_ttl（可选）", () => {
                  html.input({
                    type: "text",
                    class: "wasm-kv-default-ttl",
                    placeholder: "例如 60s（可选）",
                    "aria-label": "shared_kv.default_ttl",
                    value: wasm.kvDefaultTtl,
                    onInput: function (event) {
                      wasm.kvDefaultTtl = event.target.value;
                    }
                  });
                });
                field("max_key_bytes（可选）", () => {
                  html.input({
                    type: "number",
                    class: "wasm-kv-max-key-bytes",
                    placeholder: "可选，正整数",
                    "aria-label": "shared_kv.max_key_bytes",
                    min: "1",
                    step: "1",
                    value: wasm.kvMaxKeyBytes,
                    onInput: function (event) {
                      wasm.kvMaxKeyBytes = event.target.value;
                    }
                  });
                });
                field("max_value_bytes（可选）", () => {
                  html.input({
                    type: "number",
                    class: "wasm-kv-max-value-bytes",
                    placeholder: "可选，正整数",
                    "aria-label": "shared_kv.max_value_bytes",
                    min: "1",
                    step: "1",
                    value: wasm.kvMaxValueBytes,
                    onInput: function (event) {
                      wasm.kvMaxValueBytes = event.target.value;
                    }
                  });
                });
              });
            }
          );
        }
      );
    });
  }

  const siteId = currentSiteId();
  const encoded = encodeURIComponent(siteId);
  const message =
    !state.loading && state.loadError
      ? { kind: "error", text: state.loadError }
      : state.notice;

  return html.div({}, () => {
    html.div({ class: "page-head" }, () => {
      html.div({ class: "page-head-main" }, () => {
        html.p({ class: "eyebrow" }, "站点配置");
        html.h1("站点配置：" + siteId);
        html.p(
          { class: "page-sub" },
          state.loadError
            ? "读取站点配置失败。"
            : "可视化维护基础字段、域名、证书、数据库与 WASM 配置，或在下方直接维护完整 site.toml。"
        );
      });
      link("/", { class: "back-link" }, "← 返回站点列表");
      link(
        "/sites/" + encoded + "/files",
        { class: "button-link secondary" },
        "源码管理"
      );
    });
    if (state.loading) {
      html.p({ class: "muted" }, "正在加载配置…");
    } else if (state.loadError) {
      renderMessages(message);
    } else {
      html.div({}, () => {
        html.p({ class: "meta-line" }, () => {
          html.span({ class: "meta-item" }, "入口：" + state.entryKind);
          html.span(
            { class: "meta-item mono" },
            "revision：" + (state.revision || "—")
          );
        });
        renderMessages(message);
        html.div({ class: "tabs", role: "tablist" }, () => {
          html.button(
            {
              class: "tab" + (state.activeTab === "visual" ? " active" : ""),
              type: "button",
              role: "tab",
              "aria-selected": state.activeTab === "visual" ? "true" : "false",
              onClick: function () {
                switchTab("visual");
              }
            },
            "基础配置"
          );
          html.button(
            {
              class: "tab" + (state.activeTab === "raw" ? " active" : ""),
              type: "button",
              role: "tab",
              "aria-selected": state.activeTab === "raw" ? "true" : "false",
              onClick: function () {
                switchTab("raw");
              }
            },
            "原始 TOML"
          );
          html.button(
            {
              class: "tab" + (state.activeTab === "danger" ? " active" : ""),
              type: "button",
              role: "tab",
              "aria-selected": state.activeTab === "danger" ? "true" : "false",
              onClick: function () {
                switchTab("danger");
              }
            },
            "危险操作"
          );
        });
        if (state.activeTab === "visual") {
          html.section({ class: "card" }, () => {
            html.h2("可视化配置");
            html.form(
              {
                class: "form-grid",
                novalidate: true,
                onSubmit: saveVisual
              },
              () => {
                field(
                  "base_url",
                  () => {
                    html.input({
                      id: "config-base-url",
                      type: "text",
                      placeholder: "https://example.com",
                      value: state.baseUrl,
                      onInput: function (event) {
                        state.baseUrl = event.target.value;
                      }
                    });
                  },
                  false,
                  "config-base-url"
                );
                field(
                  "runtime_timeout",
                  () => {
                    html.input({
                      id: "config-timeout",
                      type: "text",
                      placeholder: "2s",
                      value: state.timeout,
                      onInput: function (event) {
                        state.timeout = event.target.value;
                      }
                    });
                  },
                  false,
                  "config-timeout"
                );
                field("默认站点", () => {
                  checkbox(
                    "设为默认站点（default）",
                    null,
                    "config-default",
                    state.isDefault,
                    function (event) {
                      state.isDefault = !!event.target.checked;
                    }
                  );
                });
                field(
                  "domains（host / path / certificate）",
                  () => {
                    createDomainsEditor();
                  },
                  true
                );
                sectionHeading(
                  "证书与 TLS 部署",
                  "对应 [certificates.<name>]，需通过 domains 的 certificate 字段绑定；dns-01 需要 zone、DNS 服务商与部署方式。"
                );
                field(
                  "certificates（可选）",
                  () => {
                    createCertificatesEditor();
                  },
                  true
                );
                sectionHeading(
                  "数据库连接",
                  "对应 [databases.<name>]，支持 sqlite、mysql、postgres；最多一个默认连接，仅一个连接时自动作为默认。"
                );
                field(
                  "databases（可选）",
                  () => {
                    createDatabasesEditor();
                  },
                  true
                );
                if (state.entryKind === "wasm") {
                  sectionHeading(
                    "WASM 运行时",
                    "对应 [wasm]；挂载源使用 site: 或 data: 相对路径，[wasm] 仅允许出现在 WASM 站点。"
                  );
                }
                if (state.entryKind === "wasm") {
                  field(
                    "wasm（可选）",
                    () => {
                      createWasmEditor();
                    },
                    true
                  );
                }
                sectionHeading(
                  "自定义配置 settings",
                  "对应 [settings]，需为合法 JSON 对象；保存时保留其余未在表单中展示的 TOML 配置段。"
                );
                field(
                  "settings（JSON 对象）",
                  () => {
                    html.textarea({
                      id: "config-settings",
                      rows: 8,
                      placeholder: "{}",
                      value: state.settingsText,
                      onInput: function (event) {
                        state.settingsText = event.target.value;
                      }
                    });
                  },
                  true,
                  "config-settings"
                );
                html.div({ class: "form-actions" }, () => {
                  html.button(
                    {
                      type: "submit",
                      disabled: state.savingVisual
                    },
                    "保存配置"
                  );
                });
              }
            );
          });
        } else if (state.activeTab === "raw") {
          html.section({ class: "card" }, () => {
            html.h2("高级：原始 site.toml");
            html.p(
              { class: "muted" },
              "直接编辑完整 site.toml 会保留注释与高级配置段；保存后可视化表单将按新内容刷新。"
            );
            html.form(
              {
                class: "stack-form",
                novalidate: true,
                onSubmit: saveRaw
              },
              () => {
                html.textarea({
                  id: "config-raw-toml",
                  class: "code-input",
                  rows: 16,
                  spellcheck: false,
                  value: state.configToml,
                  onInput: function (event) {
                    state.configToml = event.target.value;
                  }
                });
                html.div({ class: "form-actions" }, () => {
                  html.button(
                    {
                      type: "submit",
                      disabled: state.savingRaw
                    },
                    "保存原始 TOML"
                  );
                });
              }
            );
          });
        } else if (state.activeTab === "danger") {
          html.section({ class: "card danger-zone" }, () => {
            html.h2("删除站点");
            html.p(
              { class: "muted" },
              "删除会将站点移出 sites_root 并停止其路由。请输入要删除的站点 ID 以确认。"
            );
            html.form(
              {
                class: "stack-form",
                novalidate: true,
                onSubmit: deleteSite
              },
              () => {
                field(
                  "输入站点 ID 确认删除",
                  () => {
                    html.input({
                      id: "delete-confirm-id",
                      type: "text",
                      autocomplete: "off",
                      placeholder: siteId,
                      value: state.deleteConfirm,
                      onInput: function (event) {
                        state.deleteConfirm = event.target.value;
                      }
                    });
                  },
                  false,
                  "delete-confirm-id"
                );
                html.div({ class: "form-actions" }, () => {
                  html.button(
                    {
                      class: "danger",
                      type: "submit",
                      disabled: state.deleting
                    },
                    "删除站点"
                  );
                });
              }
            );
          });
        }
      });
    }
  });
}
