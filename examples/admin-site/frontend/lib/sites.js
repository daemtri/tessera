import { html, useSignal, useMemo, useEffect, link, navigate } from "tessera";
import { apiGet, apiPost, formatError } from "./api.js";
import { icon } from "./icons.js";

function siteMatchesQuery(site, query) {
  if (!query) {
    return true;
  }
  if (!site || typeof site !== "object") {
    return false;
  }
  const needle = query.toLowerCase();
  if (String(site.id || "").toLowerCase().indexOf(needle) !== -1) {
    return true;
  }
  if (String(site.base_url || "").toLowerCase().indexOf(needle) !== -1) {
    return true;
  }
  if (Array.isArray(site.domains)) {
    for (let i = 0; i < site.domains.length; i += 1) {
      const domain = site.domains[i];
      if (!domain || typeof domain !== "object") {
        continue;
      }
      if (String(domain.host || "").toLowerCase().indexOf(needle) !== -1) {
        return true;
      }
      if (String(domain.path || "").toLowerCase().indexOf(needle) !== -1) {
        return true;
      }
      if (String(domain.certificate || "").toLowerCase().indexOf(needle) !== -1) {
        return true;
      }
    }
  }
  return false;
}

function siteInitials(id) {
  const parts = String(id || "")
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

function formatDomains(domains) {
  if (!Array.isArray(domains) || domains.length === 0) {
    return "—";
  }
  const parts = [];
  for (let i = 0; i < domains.length; i += 1) {
    const domain = domains[i];
    if (!domain || typeof domain !== "object") {
      continue;
    }
    const host = typeof domain.host === "string" ? domain.host : "";
    let path = typeof domain.path === "string" ? domain.path.trim() : "";
    const certificate =
      typeof domain.certificate === "string" ? domain.certificate : "";
    let label = host;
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

function collectDomains(rows) {
  const out = [];
  for (let i = 0; i < rows.length; i += 1) {
    const row = rows[i] || {};
    let path = String(row.path || "").trim();
    if (!path) {
      path = "/";
    }
    const host = String(row.host || "").trim();
    const certificate = String(row.certificate || "").trim();
    if (!host && !certificate) {
      continue;
    }
    out.push({ host: host, path: path, certificate: certificate || null });
  }
  return out;
}

function fallbackCopyText(text, onDone, onFail) {
  if (typeof document === "undefined") {
    onFail();
    return;
  }
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.top = "-9999px";
  area.style.opacity = "0";
  document.body.appendChild(area);
  let ok = false;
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
  if (
    typeof navigator !== "undefined" &&
    navigator.clipboard &&
    typeof navigator.clipboard.writeText === "function"
  ) {
    navigator.clipboard.writeText(text).then(onDone, function () {
      fallbackCopyText(text, onDone, onFail);
    });
  } else {
    fallbackCopyText(text, onDone, onFail);
  }
}

function field(labelText, controlFn, wide, id) {
  html.div({ class: wide ? "field span-2" : "field" }, () => {
    html.label({ class: "field-label", for: id || null }, labelText);
    controlFn();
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

function renderDomainsEditor(rows, onUpdate, onAdd, onRemove) {
  html.div({ class: "domains-editor" }, () => {
    html.div({ class: "domain-rows" }, () => {
      for (let index = 0; index < rows.length; index += 1) {
        const row = rows[index];
        html.div({ class: "domain-row", key: "domain-" + index }, () => {
          html.input({
            type: "text",
            class: "domain-host",
            placeholder: "域名 host，例如 example.com",
            "aria-label": "域名 host",
            value: row.host || "",
            onInput: function (event) {
              onUpdate(index, "host", event.target.value);
            }
          });
          html.input({
            type: "text",
            class: "domain-path",
            placeholder: "/",
            "aria-label": "挂载路径 path，例如 /inkos，默认 /",
            value: row.path || "",
            onInput: function (event) {
              onUpdate(index, "path", event.target.value);
            }
          });
          html.input({
            type: "text",
            class: "domain-cert",
            placeholder: "证书分组名（可选）",
            "aria-label": "证书分组名",
            value: row.certificate || "",
            onInput: function (event) {
              onUpdate(index, "certificate", event.target.value);
            }
          });
          html.button(
            {
              class: "secondary small",
              type: "button",
              onClick: function () {
                onRemove(index);
              }
            },
            "移除"
          );
        });
      }
    });
    html.button(
      { class: "secondary small", type: "button", onClick: onAdd },
      "添加域名"
    );
  });
}

function renderSkeleton() {
  const widths = [
    "col-site",
    "col-url",
    "col-domains",
    "col-entry",
    "col-status",
    "col-actions"
  ];
  html.div({ class: "sites-table-wrap skeleton-wrap" }, () => {
    html.table({ class: "sites-table skeleton-table" }, () => {
      html.colgroup(() => {
        for (let index = 0; index < widths.length; index += 1) {
          html.col({ class: widths[index], key: "skel-col-" + index });
        }
      });
      html.thead(() => {
        html.tr(() => {
          html.th("站点");
          html.th("BASE_URL");
          html.th("DOMAINS");
          html.th("入口");
          html.th("状态");
          html.th("操作");
        });
      });
      html.tbody(() => {
        for (let r = 0; r < 5; r += 1) {
          html.tr({ key: "skeleton-row-" + r }, () => {
            html.td(() => {
              html.div({ class: "skeleton-site" }, () => {
                html.span({ class: "skeleton-square" });
                html.div({ class: "skeleton-stack" }, () => {
                  html.span({ class: "skeleton-line w-60" });
                  html.span({ class: "skeleton-line w-35" });
                });
              });
            });
            html.td(() => {
              html.span({ class: "skeleton-line w-85" });
            });
            html.td(() => {
              html.span({ class: "skeleton-line w-70" });
              html.span({ class: "skeleton-line w-45" });
            });
            html.td(() => {
              html.span({ class: "skeleton-pill" });
            });
            html.td(() => {
              html.span({ class: "skeleton-pill" });
            });
            html.td(() => {
              html.div({ class: "skeleton-actions" }, () => {
                for (let b = 0; b < 2; b += 1) {
                  html.span({
                    class: "skeleton-button",
                    key: "skeleton-button-" + b
                  });
                }
              });
            });
          });
        }
      });
    });
  });
}

function formatErrorLegacy(err) {
  return formatError(err);
}

function createSitesState() {
  return {
    sites: [],
    hasLoaded: false,
    loading: true,
    error: "",
    filter: "",
    notice: null,
    createOpen: false,
    creating: false,
    toast: "",
    toastTimer: null,
    copiedUrl: "",
    copyTimer: null,
    focusCreate: false,
    focusFilter: false,
    create: {
      id: "",
      baseUrl: "",
      timeout: "2s",
      default: false,
      settingsText: "{}",
      domains: [{ host: "", path: "", certificate: "" }]
    }
  };
}

export function SitesPage() {
  const tick = useSignal(0);
  tick();
  const state = useMemo(createSitesState, []);

  function refresh() {
    tick.set(tick.peek() + 1);
  }

  function clearMessages() {
    state.notice = null;
  }

  function showNotice(kind, text) {
    state.notice = { kind: kind, text: text };
  }

  function syncModalClass() {
    if (typeof document !== "undefined" && document.body) {
      document.body.classList.toggle("modal-open", state.createOpen);
    }
  }

  function showToast(text) {
    state.toast = text;
    if (state.toastTimer) {
      clearTimeout(state.toastTimer);
    }
    state.toastTimer = setTimeout(function () {
      state.toast = "";
      state.toastTimer = null;
      refresh();
    }, 1600);
    refresh();
  }

  function fetchSites() {
    state.loading = true;
    state.error = "";
    clearMessages();
    refresh();
    apiGet("/api/sites").then(
      function (data) {
        state.sites = data && Array.isArray(data.sites) ? data.sites : [];
        state.hasLoaded = true;
        state.loading = false;
        state.error = "";
        refresh();
      },
      function (err) {
        state.loading = false;
        state.error = formatErrorLegacy(err);
        if (!state.hasLoaded) {
          state.sites = [];
        }
        refresh();
      }
    );
  }

  function loadList() {
    if (state.loading) {
      return;
    }
    fetchSites();
  }

  useEffect(function () {
    fetchSites();
  }, []);

  useEffect(
    function () {
      return function () {
        if (state.toastTimer) {
          clearTimeout(state.toastTimer);
          state.toastTimer = null;
        }
        if (state.copyTimer) {
          clearTimeout(state.copyTimer);
          state.copyTimer = null;
        }
        if (typeof document !== "undefined" && document.body) {
          document.body.classList.remove("modal-open");
        }
      };
    },
    []
  );

  useEffect(function () {
    if (state.createOpen && state.focusCreate) {
      state.focusCreate = false;
      if (typeof document !== "undefined") {
        const input = document.getElementById("new-site-id");
        if (input && typeof input.focus === "function") {
          try {
            input.focus();
          } catch (ignored) {}
        }
      }
    }
    if (state.focusFilter) {
      state.focusFilter = false;
      if (typeof document !== "undefined") {
        const input = document.getElementById("site-filter-input");
        if (input && typeof input.focus === "function") {
          try {
            input.focus();
          } catch (ignored) {}
        }
      }
    }
  });

  function openCreate() {
    clearMessages();
    state.createOpen = true;
    state.focusCreate = true;
    syncModalClass();
    refresh();
  }

  function closeCreate() {
    if (state.creating) {
      return;
    }
    state.createOpen = false;
    syncModalClass();
    refresh();
  }

  function clearFilter() {
    state.filter = "";
    state.focusFilter = true;
    refresh();
  }

  function updateCreateDomain(index, key, value) {
    if (state.create.domains[index]) {
      state.create.domains[index][key] = value;
    }
  }

  function addCreateDomain() {
    state.create.domains.push({ host: "", path: "", certificate: "" });
    refresh();
  }

  function removeCreateDomain(index) {
    state.create.domains.splice(index, 1);
    refresh();
  }

  function submitCreate(event) {
    if (event && typeof event.preventDefault === "function") {
      event.preventDefault();
    }
    if (state.creating) {
      return;
    }
    clearMessages();
    const parsed = parseSettings(state.create.settingsText);
    if (!parsed.ok) {
      showNotice("error", parsed.message);
      refresh();
      return;
    }
    const id = String(state.create.id || "").trim();
    const timeout = String(state.create.timeout || "").trim();
    const draft = {
      base_url: String(state.create.baseUrl || "").trim(),
      default: state.create.default === true,
      runtime_timeout: timeout.length > 0 ? timeout : null,
      domains: collectDomains(state.create.domains),
      settings: parsed.value
    };
    state.creating = true;
    refresh();
    apiPost("/api/sites/create", { id: id, draft: draft }).then(
      function () {
        state.creating = false;
        state.createOpen = false;
        state.focusCreate = false;
        syncModalClass();
        navigate("/sites/" + encodeURIComponent(id) + "/config");
      },
      function (err) {
        state.creating = false;
        showNotice("error", formatError(err));
        refresh();
      }
    );
  }

  function handleCopyUrl(url) {
    if (!url) {
      return;
    }
    copyText(
      url,
      function () {
        state.copiedUrl = url;
        if (state.copyTimer) {
          clearTimeout(state.copyTimer);
        }
        state.copyTimer = setTimeout(function () {
          state.copiedUrl = "";
          state.copyTimer = null;
          refresh();
        }, 1500);
        showToast("已复制 BASE_URL");
      },
      function () {
        showNotice("error", "复制失败，请手动选择链接复制");
        refresh();
      }
    );
  }

  const allSites = state.sites;
  const total = allSites.length;
  let healthy = 0;
  for (let i = 0; i < allSites.length; i += 1) {
    if (allSites[i] && allSites[i].valid === true) {
      healthy += 1;
    }
  }
  const invalid = total - healthy;
  const query = String(state.filter || "").trim();
  const visible = [];
  for (let i = 0; i < allSites.length; i += 1) {
    if (siteMatchesQuery(allSites[i], query)) {
      visible.push({ site: allSites[i], index: i });
    }
  }
  const currentNotice = state.notice;
  const showSearch = state.hasLoaded && total > 0;

  function buildTableContent() {
    if (state.loading && !state.hasLoaded) {
      renderSkeleton();
    } else if (state.error && !state.hasLoaded) {
      html.div({ class: "state-panel state-error" }, () => {
        html.div({ class: "state-icon state-icon-error" }, () => {
          icon("alert");
        });
        html.h3("加载站点列表失败");
        html.p(state.error || "请求失败，请稍后重试。");
        html.button(
          { class: "wb-button primary", type: "button", onClick: loadList },
          () => {
            icon("refresh");
            html.text("重试");
          }
        );
      });
    } else if (total === 0) {
      html.div({ class: "state-panel state-empty" }, () => {
        html.div({ class: "state-icon" }, () => {
          icon("box");
        });
        html.h3("暂无授权站点");
        html.p("创建第一个站点后，将在这里管理配置、域名与源码。");
        html.button(
          { class: "wb-button primary", type: "button", onClick: openCreate },
          () => {
            icon("plus");
            html.text("新建站点");
          }
        );
      });
    } else if (visible.length === 0) {
      html.div({ class: "state-panel state-empty" }, () => {
        html.div({ class: "state-icon" }, () => {
          icon("search");
        });
        html.h3("没有匹配的站点");
        html.p("没有找到与 “" + query + "” 匹配的 ID 或域名。");
        html.button(
          { class: "wb-button secondary", type: "button", onClick: clearFilter },
          "清除筛选"
        );
      });
    } else {
      html.div({ class: "sites-table-wrap" }, () => {
        html.table({ class: "sites-table" }, () => {
          html.colgroup(() => {
            html.col({ class: "col-site" });
            html.col({ class: "col-url" });
            html.col({ class: "col-domains" });
            html.col({ class: "col-entry" });
            html.col({ class: "col-status" });
            html.col({ class: "col-actions" });
          });
          html.thead(() => {
            html.tr(() => {
              html.th("站点");
              html.th("BASE_URL");
              html.th("DOMAINS");
              html.th("入口");
              html.th("状态");
              html.th("操作");
            });
          });
          html.tbody(() => {
            for (let itemIndex = 0; itemIndex < visible.length; itemIndex += 1) {
              const item = visible[itemIndex];
              const site = item.site || {};
              const id = typeof site.id === "string" ? site.id : "";
              const encoded = encodeURIComponent(id);
              const url = typeof site.base_url === "string" ? site.base_url.trim() : "";
              const entryKind =
                typeof site.entry_kind === "string" ? site.entry_kind.trim() : "";
              const domains = Array.isArray(site.domains) ? site.domains : [];
              const domainLines = [];
              for (let d = 0; d < domains.length; d += 1) {
                const domain = domains[d];
                if (!domain || typeof domain !== "object") {
                  continue;
                }
                const host = typeof domain.host === "string" ? domain.host.trim() : "";
                let path = typeof domain.path === "string" ? domain.path.trim() : "";
                if (!path) {
                  path = "/";
                }
                if (path.charAt(0) !== "/") {
                  path = "/" + path;
                }
                const certificate =
                  typeof domain.certificate === "string"
                    ? domain.certificate.trim()
                    : "";
                if (!host && !certificate) {
                  continue;
                }
                domainLines.push({
                  index: d,
                  host: host,
                  path: path,
                  certificate: certificate
                });
              }
              const copied = state.copiedUrl === url && url.length > 0;
              const canCopy = url.length > 0;
              html.tr({ key: id || "site-" + item.index }, () => {
                html.td(() => {
                  html.div({ class: "site-cell" }, () => {
                    html.span({ class: "site-mark" }, siteInitials(id));
                    html.div({ class: "site-cell-info" }, () => {
                      html.span({ class: "site-id" }, id || "—");
                      html.span(
                        { class: "site-no mono" },
                        "NO. " + String(item.index + 1).padStart(2, "0")
                      );
                    });
                  });
                });
                html.td(() => {
                  if (url) {
                    html.div({ class: "base-url-cell" }, () => {
                      html.a(
                        {
                          class: "base-url-link mono",
                          href: url,
                          target: "_blank",
                          rel: "noopener noreferrer",
                          title: url
                        },
                        url
                      );
                      html.button(
                        {
                          class: "copy-button" + (copied ? " is-copied" : ""),
                          type: "button",
                          title: copied ? "已复制" : "复制 BASE_URL",
                          "aria-label": copied ? "已复制" : "复制 BASE_URL",
                          onClick: function (event) {
                            if (event && typeof event.preventDefault === "function") {
                              event.preventDefault();
                            }
                            if (event && typeof event.stopPropagation === "function") {
                              event.stopPropagation();
                            }
                            handleCopyUrl(url);
                          }
                        },
                        () => {
                          icon(copied ? "check" : "copy");
                        }
                      );
                    });
                  } else {
                    html.span({ class: "muted" }, "—");
                  }
                });
                html.td(() => {
                  if (domainLines.length > 0) {
                    html.div({ class: "domain-list" }, () => {
                      for (const line of domainLines) {
                        html.div(
                          { class: "domain-line", key: "domain-line-" + line.index },
                          () => {
                            if (line.host) {
                              html.span({ class: "domain-host" }, line.host);
                            }
                            html.span({ class: "domain-path mono" }, line.path);
                            if (line.certificate) {
                              html.span(
                                {
                                  class: "domain-cert",
                                  title: "证书分组：" + line.certificate
                                },
                                () => {
                                  icon("key");
                                  html.text(line.certificate);
                                }
                              );
                            }
                          }
                        );
                      }
                    });
                  } else {
                    html.span({ class: "muted" }, "—");
                  }
                });
                html.td(() => {
                  if (entryKind) {
                    html.span({ class: "entry-pill" }, () => {
                      icon("code");
                      html.span(entryKind.toUpperCase());
                    });
                  } else {
                    html.span({ class: "muted" }, "—");
                  }
                });
                html.td(() => {
                  html.div({ class: "status-cell" }, () => {
                    if (site.valid === true) {
                      html.span({ class: "status-pill status-ok" }, () => {
                        html.span({ class: "status-dot" });
                        html.text("有效");
                      });
                    } else {
                      html.span({ class: "status-pill status-bad" }, () => {
                        html.span({ class: "status-dot" });
                        html.text("无效");
                      });
                    }
                    if (site.valid !== true) {
                      html.div(
                        { class: "status-detail" },
                        typeof site.error === "string" && site.error.length > 0
                          ? site.error
                          : "配置无效"
                      );
                    }
                  });
                });
                html.td(() => {
                  if (id) {
                    html.div({ class: "row-actions" }, () => {
                      link(
                        "/sites/" + encoded + "/config",
                        { class: "table-action" },
                        () => {
                          icon("sliders");
                          html.span("配置");
                        }
                      );
                      if (site.valid === true) {
                        link(
                          "/sites/" + encoded + "/files",
                          { class: "table-action" },
                          () => {
                            icon("code");
                            html.span("源码");
                          }
                        );
                      } else {
                        html.span(
                          {
                            class: "row-unavailable",
                            title: "站点配置无效，无法打开源码管理"
                          },
                          "源码不可用"
                        );
                      }
                    });
                  } else {
                    html.span({ class: "muted" }, "—");
                  }
                });
              });
            }
          });
        });
      });
    }
  }

  return html.div(() => {
    html.div({ class: "sites-page-header" }, () => {
      html.div({ class: "sites-head-copy" }, () => {
        html.nav({ class: "page-breadcrumb", "aria-label": "面包屑" }, () => {
          html.span("管理后台");
          html.span({ class: "crumb-slash" }, "/");
          html.span({ class: "crumb-current" }, "站点管理");
        });
        html.h1({ class: "sites-title" }, "站点管理");
        html.p(
          { class: "sites-subtitle" },
          "管理已授权站点的配置、域名与源码，保存前会自动校验完整站点快照。"
        );
      });
      html.div({ class: "sites-header-actions" }, () => {
        html.button(
          {
            class:
              "wb-button secondary sites-refresh" +
              (state.loading ? " is-loading" : ""),
            type: "button",
            title: "刷新站点列表",
            "aria-busy": state.loading ? "true" : "false",
            disabled: state.loading,
            onClick: loadList
          },
          () => {
            icon("refresh");
            html.span(state.loading ? "刷新中…" : "刷新列表");
          }
        );
        html.button(
          {
            class: "wb-button primary sites-new",
            type: "button",
            onClick: openCreate
          },
          () => {
            icon("plus");
            html.text("新建站点");
          }
        );
      });
    });
    if (!state.createOpen) {
      renderMessages(currentNotice);
    }
    html.section({ class: "metric-bar", "aria-label": "站点概览" }, () => {
      html.div({ class: "metric-item metric-total" }, () => {
        html.span({ class: "metric-icon" }, () => {
          icon("globe");
        });
        html.div({ class: "metric-text" }, () => {
          html.span({ class: "metric-label" }, "授权站点");
          html.span(
            { class: "metric-value" },
            state.hasLoaded ? String(total) : "—"
          );
        });
      });
      html.div({ class: "metric-item metric-ok" }, () => {
        html.span({ class: "metric-icon" }, () => {
          icon("checkCircle");
        });
        html.div({ class: "metric-text" }, () => {
          html.span({ class: "metric-label" }, "运行正常");
          html.span(
            { class: "metric-value" },
            state.hasLoaded ? String(healthy) : "—"
          );
        });
      });
      html.div(
        {
          class:
            "metric-item " +
            (invalid > 0 && state.hasLoaded ? "metric-warn" : "metric-neutral")
        },
        () => {
          html.span({ class: "metric-icon" }, () => {
            icon("alert");
          });
          html.div({ class: "metric-text" }, () => {
            html.span({ class: "metric-label" }, "需要处理");
            html.span(
              { class: "metric-value" },
              state.hasLoaded ? String(invalid) : "—"
            );
          });
        }
      );
    });
    html.section(
      {
        class:
          "sites-panel" +
          (state.loading && state.hasLoaded ? " is-refreshing" : ""),
        "aria-busy": state.loading ? "true" : "false"
      },
      () => {
        html.div({ class: "list-progress" });
        html.div({ class: "sites-panel-head" }, () => {
          html.div({ class: "sites-panel-title" }, () => {
            html.h2("授权站点");
            html.span(
              { class: "count-badge" },
              state.hasLoaded ? String(total) : "—"
            );
          });
          html.div({ class: "list-search", hidden: !showSearch }, () => {
            icon("search");
            html.input({
              id: "site-filter-input",
              class: "list-search-input",
              type: "text",
              placeholder: "按 ID 或域名筛选…",
              "aria-label": "按 ID 或域名筛选站点",
              disabled: state.loading && !state.hasLoaded,
              value: state.filter,
              onInput: function (event) {
                state.filter = event.target.value;
                refresh();
              },
              onKeyDown: function (event) {
                if (event.key === "Escape" && state.filter.length > 0) {
                  if (typeof event.preventDefault === "function") {
                    event.preventDefault();
                  }
                  state.filter = "";
                  refresh();
                }
              }
            });
            html.button(
              {
                class: "search-clear",
                type: "button",
                title: "清空筛选",
                "aria-label": "清空筛选",
                hidden: state.filter.length === 0,
                onClick: clearFilter
              },
              () => {
                icon("x");
              }
            );
          });
        });
        if (state.error && state.hasLoaded) {
          html.div({ class: "inline-error" }, () => {
            html.div({ class: "inline-error-main" }, () => {
              icon("alert");
              html.div({ class: "inline-error-text" }, () => {
                html.strong("刷新失败");
                html.span(state.error);
              });
            });
            html.button(
              { class: "wb-button secondary small", type: "button", onClick: loadList },
              () => {
                html.text("重试");
                icon("refresh");
              }
            );
          });
        }
        html.div({ class: "sites-table-area" }, () => {
          buildTableContent();
        });
      }
    );
    html.div(
      {
        class: "copy-toast" + (state.toast ? " visible" : ""),
        role: "status"
      },
      state.toast
    );
    if (state.createOpen) {
      html.div(
        {
          class: "modal-backdrop",
          onClick: function (event) {
            if (event.target === event.currentTarget) {
              closeCreate();
            }
          },
          onKeyDown: function (event) {
            if (event.key === "Escape") {
              closeCreate();
            }
          }
        },
        () => {
          html.div(
            {
              class: "modal",
              role: "dialog",
              "aria-modal": "true",
              "aria-labelledby": "new-site-title"
            },
            () => {
              html.div({ class: "modal-head" }, () => {
                html.h2({ id: "new-site-title" }, "新建站点");
                html.button(
                  {
                    class: "icon-button",
                    type: "button",
                    "aria-label": "关闭",
                    onClick: closeCreate
                  },
                  "×"
                );
              });
              html.div({ class: "modal-body" }, () => {
                html.p(
                  { class: "modal-sub" },
                  "创建一个新的 JS 站点并生成 starter index.js；证书、数据库与 WASM 配置可在创建后进入站点配置维护。"
                );
                renderMessages(currentNotice);
                html.form(
                  {
                    class: "form-grid",
                    novalidate: true,
                    onSubmit: submitCreate
                  },
                  () => {
                    field(
                      "站点 ID",
                      () => {
                        html.input({
                          id: "new-site-id",
                          type: "text",
                          placeholder: "site-id",
                          required: true,
                          value: state.create.id,
                          onInput: function (event) {
                            state.create.id = event.target.value;
                          }
                        });
                      },
                      false,
                      "new-site-id"
                    );
                    field(
                      "base_url",
                      () => {
                        html.input({
                          id: "new-site-base-url",
                          type: "text",
                          placeholder: "https://example.com",
                          required: true,
                          value: state.create.baseUrl,
                          onInput: function (event) {
                            state.create.baseUrl = event.target.value;
                          }
                        });
                      },
                      false,
                      "new-site-base-url"
                    );
                    field(
                      "runtime_timeout",
                      () => {
                        html.input({
                          id: "new-site-timeout",
                          type: "text",
                          placeholder: "2s",
                          value: state.create.timeout,
                          onInput: function (event) {
                            state.create.timeout = event.target.value;
                          }
                        });
                      },
                      false,
                      "new-site-timeout"
                    );
                    field("默认站点", () => {
                      checkbox(
                        "设为默认站点（default）",
                        null,
                        "new-site-default",
                        state.create.default,
                        function (event) {
                          state.create.default = !!event.target.checked;
                        }
                      );
                    });
                    field(
                      "domains（host / path / certificate）",
                      () => {
                        renderDomainsEditor(
                          state.create.domains,
                          updateCreateDomain,
                          addCreateDomain,
                          removeCreateDomain
                        );
                      },
                      true
                    );
                    field(
                      "settings（JSON 对象）",
                      () => {
                        html.textarea({
                          id: "new-site-settings",
                          rows: 6,
                          placeholder: "{}",
                          value: state.create.settingsText,
                          onInput: function (event) {
                            state.create.settingsText = event.target.value;
                          }
                        });
                      },
                      true,
                      "new-site-settings"
                    );
                    html.div({ class: "form-actions" }, () => {
                      html.button(
                        { type: "submit", disabled: state.creating },
                        state.creating ? "创建中…" : "创建站点"
                      );
                      html.button(
                        { class: "secondary", type: "button", onClick: closeCreate },
                        "取消"
                      );
                    });
                  }
                );
              });
            }
          );
        }
      );
    }
  });
}

export { formatDomains };
