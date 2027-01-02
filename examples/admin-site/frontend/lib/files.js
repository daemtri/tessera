import { html, useSignal, useMemo, useEffect, link } from "tessera";
import { apiGet, apiPost, formatError } from "./api.js";
import { icon } from "./icons.js";
import { highlightCode } from "./highlight.js";

const CHUNK = 512 * 1024;
const INDENT = "  ";

function formatBytes(value) {
  const size = typeof value === "number" && isFinite(value) ? value : 0;
  if (size < 1024) {
    return String(size) + " B";
  }
  if (size < 1024 * 1024) {
    return (size / 1024).toFixed(1) + " KiB";
  }
  return (size / (1024 * 1024)).toFixed(2) + " MiB";
}

function baseName(path) {
  const slash = path.lastIndexOf("/");
  return slash >= 0 ? path.slice(slash + 1) : path;
}

function dirName(path) {
  const slash = path.lastIndexOf("/");
  return slash >= 0 ? path.slice(0, slash) : "";
}

function languageFor(path) {
  const name = baseName(path).toLowerCase();
  const dot = name.lastIndexOf(".");
  const ext = dot >= 0 ? name.slice(dot + 1) : "";
  if (ext === "js" || ext === "mjs" || ext === "cjs") return "javascript";
  if (ext === "json") return "json";
  if (ext === "toml") return "toml";
  if (ext === "html" || ext === "htm") return "html";
  if (ext === "css") return "css";
  if (ext === "md" || ext === "markdown") return "markdown";
  if (ext === "wasm") return "wasm";
  return "text";
}

function languageLabel(language) {
  switch (language) {
    case "javascript": return "JavaScript";
    case "json": return "JSON";
    case "toml": return "TOML";
    case "html": return "HTML";
    case "css": return "CSS";
    case "markdown": return "Markdown";
    case "wasm": return "WebAssembly";
    default: return "Plain Text";
  }
}

function fileBadgeInfo(path, binary) {
  const name = baseName(path).toLowerCase();
  const dot = name.lastIndexOf(".");
  const ext = dot >= 0 ? name.slice(dot + 1) : "";
  let label = "TXT";
  let kind = "text";
  if (binary) {
    label = "BIN";
    kind = "binary";
  } else if (ext === "js" || ext === "mjs" || ext === "cjs") {
    label = "JS";
    kind = "js";
  } else if (ext === "json") {
    label = "{}";
    kind = "json";
  } else if (ext === "toml") {
    label = "TOML";
    kind = "toml";
  } else if (ext === "html" || ext === "htm") {
    label = "<>";
    kind = "html";
  } else if (ext === "css") {
    label = "CSS";
    kind = "css";
  } else if (ext === "md" || ext === "markdown") {
    label = "MD";
    kind = "md";
  } else if (ext === "wasm") {
    label = "WASM";
    kind = "wasm";
  } else if (
    ext === "png" || ext === "jpg" || ext === "jpeg" ||
    ext === "gif" || ext === "webp" || ext === "svg" || ext === "ico"
  ) {
    label = "IMG";
    kind = "image";
  } else if (ext === "jsx" || ext === "tsx" || ext === "ts") {
    label = ext.toUpperCase();
    kind = "js";
  } else if (ext === "yaml" || ext === "yml") {
    label = "YML";
    kind = "yaml";
  } else if (ext === "txt" || name === "") {
    label = "TXT";
    kind = "text";
  } else {
    label = ext.slice(0, 4).toUpperCase();
    kind = "text";
  }
  return { label: label, kind: kind };
}

function fileBadge(path, binary) {
  const info = fileBadgeInfo(path, binary);
  html.span(
    {
      class: "file-badge file-badge-" + info.kind,
      "aria-hidden": "true"
    },
    info.label
  );
}

function countLines(content) {
  return String(content).split("\n").length;
}

function normalizeText(content) {
  return String(content).replace(/\r\n?/g, "\n");
}

function buildFileTree(files, rootName) {
  const root = { type: "dir", name: rootName, path: "", children: [] };
  const dirs = { "": root };
  function ensureDir(dirPath) {
    if (dirs[dirPath]) {
      return dirs[dirPath];
    }
    const slash = dirPath.lastIndexOf("/");
    const parentPath = slash >= 0 ? dirPath.slice(0, slash) : "";
    const parent = ensureDir(parentPath);
    const node = {
      type: "dir",
      name: slash >= 0 ? dirPath.slice(slash + 1) : dirPath,
      path: dirPath,
      children: []
    };
    dirs[dirPath] = node;
    parent.children.push(node);
    return node;
  }
  for (let i = 0; i < files.length; i += 1) {
    const file = files[i];
    if (!file || typeof file.path !== "string") continue;
    const dirPath = dirName(file.path);
    const parent = ensureDir(dirPath);
    parent.children.push({
      type: "file",
      name: baseName(file.path),
      path: file.path,
      file: file
    });
  }
  function sortNode(node) {
    if (node.type !== "dir") return;
    node.children.sort(function (a, b) {
      if (a.type !== b.type) return a.type === "dir" ? -1 : 1;
      const an = a.name.toLowerCase();
      const bn = b.name.toLowerCase();
      if (an < bn) return -1;
      if (an > bn) return 1;
      return a.name < b.name ? -1 : 1;
    });
    for (let c = 0; c < node.children.length; c += 1) {
      sortNode(node.children[c]);
    }
  }
  sortNode(root);
  return root;
}

function filterTree(node, queryLower) {
  if (node.type === "file") {
    return node.path.toLowerCase().indexOf(queryLower) !== -1 ? node : null;
  }
  const children = [];
  for (let i = 0; i < node.children.length; i += 1) {
    const filtered = filterTree(node.children[i], queryLower);
    if (filtered) children.push(filtered);
  }
  if (children.length === 0 && node.path !== "") {
    return null;
  }
  return {
    type: "dir",
    name: node.name,
    path: node.path,
    children: children
  };
}

function findMatches(content, query, caseSensitive) {
  const matches = [];
  if (!query) return matches;
  const haystack = caseSensitive ? content : content.toLowerCase();
  const needle = caseSensitive ? query : query.toLowerCase();
  if (!needle) return matches;
  let from = 0;
  while (from <= haystack.length) {
    const found = haystack.indexOf(needle, from);
    if (found < 0) break;
    matches.push({ start: found, end: found + needle.length });
    from = found + Math.max(1, needle.length);
  }
  return matches;
}

function bytesToBase64(bytes) {
  let binary = "";
  const step = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += step) {
    const slice = bytes.subarray(offset, Math.min(offset + step, bytes.length));
    binary += String.fromCharCode.apply(null, slice);
  }
  return btoa(binary);
}

function createFilesState(siteId) {
  return {
    siteId: siteId,
    messages: null,
    files: [],
    treeReady: false,
    refreshingFiles: false,
    expanded: Object.create(null),
    filter: "",
    openTabs: [],
    docs: Object.create(null),
    activePath: null,
    deleteEnabled: false,
    findOpen: false,
    findQuery: "",
    replaceQuery: "",
    findCase: false,
    findMatches: [],
    findIndex: -1,
    focusFind: false,
    focusFilter: false,
    focusEditor: false,
    restoreEditor: false,
    focusDrawerClose: false,
    editorNotice: "",
    newPathInput: "",
    uploadOpen: false,
    uploadItems: [],
    deleteItems: [],
    uploadId: null,
    uploading: false,
    uploadTargetDir: "",
    deletePathInput: "",
    abortBusy: false,
    reverting: false,
    deletingFile: false,
    lastTreeScrollPath: null
  };
}

function resetFilesState(state, siteId) {
  const fresh = createFilesState(siteId);
  const keys = Object.keys(fresh);
  for (let i = 0; i < keys.length; i += 1) {
    state[keys[i]] = fresh[keys[i]];
  }
}

function renderMessages(messages) {
  html.div({ class: "messages" }, () => {
    if (messages) {
      html.div(
        {
          class:
            "notice " +
            (messages.kind === "error" ? "notice-error" : "notice-success"),
          role: messages.kind === "error" ? "alert" : null
        },
        messages.text
      );
    }
  });
}

function appendHighlightedName(name, query) {
  if (!query) {
    html.text(name);
    return;
  }
  const lower = name.toLowerCase();
  const index = lower.indexOf(query.toLowerCase());
  if (index < 0) {
    html.text(name);
    return;
  }
  html.text(name.slice(0, index));
  html.mark({ class: "tree-match" }, name.slice(index, index + query.length));
  html.text(name.slice(index + query.length));
}

function lineIndexAt(text, position) {
  const value = String(text || "");
  const pos = Math.max(0, Math.min(Number(position) || 0, value.length));
  return value.slice(0, pos).split("\n").length - 1;
}

function lineColumnAt(text, position) {
  const value = String(text || "");
  const pos = Math.max(0, Math.min(Number(position) || 0, value.length));
  const lineParts = value.slice(0, pos).split("\n");
  return { line: lineParts.length, column: lineParts[lineParts.length - 1].length + 1 };
}

function byteLengthOf(text) {
  try {
    return new TextEncoder().encode(text).length;
  } catch (ignored) {
    return text.length;
  }
}

function computeStatus(doc, fileMetaTarget) {
  const info = {
    language: "—",
    position: "行 1，列 1",
    selection: "",
    encoding: "—",
    size: "",
    sha: "",
    shaTitle: "",
    saveText: "",
    saveClass: "status-item status-save",
    fileMeta: ""
  };
  if (!doc) {
    return info;
  }
  info.language = languageLabel(doc.language);
  if (doc.loading) {
    info.position = "—";
    info.encoding = "—";
    info.saveText = "读取中";
    info.fileMeta = languageLabel(doc.language) + " · 加载中…";
    return info;
  }
  if (doc.binary) {
    info.position = "—";
    info.encoding = "—";
    info.size = formatBytes(doc.file.size);
    info.saveText = "二进制";
    info.fileMeta = languageLabel(doc.language) + " · " + formatBytes(doc.file.size);
    return info;
  }
  info.encoding = "UTF-8";
  const value = doc.content;
  const pos = typeof doc.cursorStart === "number" ? doc.cursorStart : 0;
  const end = typeof doc.cursorEnd === "number" ? doc.cursorEnd : pos;
  const lineColumn = lineColumnAt(value, pos);
  const selected = Math.abs(end - pos);
  info.position = "行 " + lineColumn.line + "，列 " + lineColumn.column;
  info.selection = selected > 0 ? "已选 " + selected + " 字符" : "";
  const byteLength = byteLengthOf(value);
  const lineCount = countLines(value);
  info.size = formatBytes(byteLength) + " · " + lineCount + " 行";
  info.fileMeta =
    languageLabel(doc.language) +
    " · " +
    formatBytes(byteLength) +
    " · " +
    lineCount +
    " 行";
  info.sha = doc.sha256 ? "sha " + doc.sha256.slice(0, 10) : "未保存";
  info.shaTitle = doc.sha256 ? "SHA-256: " + doc.sha256 : "尚未保存到服务器";
  if (doc.loading) {
    info.saveText = "读取中";
  } else if (doc.saving) {
    info.saveText = "保存中…";
  } else if (doc.isNew) {
    info.saveText = "新文件";
  } else if (isDirty(doc)) {
    info.saveText = "● 未保存";
  } else {
    info.saveText = "已保存";
  }
  info.saveClass =
    "status-item status-save" +
    (doc.saving
      ? " saving"
      : isDirty(doc)
        ? " dirty"
        : doc.isNew
          ? " new"
          : " saved");
  return info;
}

function isDirty(doc) {
  if (!doc || doc.binary || doc.loading || doc.loadError) return false;
  if (doc.isNew) return doc.content.length > 0;
  return doc.content !== doc.savedContent;
}

function canSave(doc) {
  if (!doc || doc.binary || doc.loading || doc.loadError || doc.saving) return false;
  if (doc.isNew) return true;
  return doc.content !== doc.savedContent;
}

export function FilesPage(props) {
  const siteId = props.params && props.params.id ? props.params.id : "";
  const encodedSite = encodeURIComponent(siteId);
  const tick = useSignal(0);
  tick();
  const state = useMemo(function () {
    return createFilesState(siteId);
  }, []);

  function refresh() {
    tick.set(tick.peek() + 1);
  }

  function getActiveDoc() {
    return state.activePath !== null ? state.docs[state.activePath] || null : null;
  }

  function hasUnsavedChanges() {
    for (let i = 0; i < state.openTabs.length; i += 1) {
      if (isDirty(state.docs[state.openTabs[i]])) return true;
    }
    return false;
  }

  function getEditorTextarea() {
    if (typeof document === "undefined") {
      return null;
    }
    return document.getElementById("file-code-textarea");
  }

  function clearMessages() {
    state.messages = null;
  }

  function showMessage(kind, text) {
    state.messages = { kind: kind, text: text };
    refresh();
  }

  useEffect(function () {
    if (typeof window === "undefined") {
      return;
    }
    window.TesseraAdminFiles = window.TesseraAdminFiles || {};
    const hasUnsaved = function () {
      const path = String(
        (window.location && window.location.pathname ? window.location.pathname : "") +
          (window.location && window.location.hash ? window.location.hash : "")
      );
      if (path.indexOf("/files") === -1) {
        return false;
      }
      return hasUnsavedChanges();
    };
    window.TesseraAdminFiles.hasUnsavedChanges = hasUnsaved;
    if (!window.__tesseraFilesBeforeUnload) {
      window.__tesseraFilesBeforeUnload = function (event) {
        const dirty =
          window.TesseraAdminFiles &&
          typeof window.TesseraAdminFiles.hasUnsavedChanges === "function" &&
          window.TesseraAdminFiles.hasUnsavedChanges();
        if (dirty) {
          event.preventDefault();
          event.returnValue = "";
        }
      };
      window.addEventListener("beforeunload", window.__tesseraFilesBeforeUnload);
    }
    return function () {
      if (
        window.TesseraAdminFiles &&
        window.TesseraAdminFiles.hasUnsavedChanges === hasUnsaved
      ) {
        window.TesseraAdminFiles.hasUnsavedChanges = function () {
          return false;
        };
      }
    };
  }, []);

  useEffect(
    function () {
      if (typeof document === "undefined" || !document.body) {
        return;
      }
      document.body.classList.add("route-files");
      return function () {
        document.body.classList.remove("route-files");
        document.body.classList.remove("drawer-open");
      };
    },
    []
  );

  useEffect(function () {
    if (typeof document !== "undefined" && document.body) {
      document.body.classList.toggle("drawer-open", state.uploadOpen);
    }
  });

  useEffect(function () {
    if (typeof document === "undefined") {
      return;
    }
    const doc = getActiveDoc();
    const textarea = getEditorTextarea();
    if (
      state.restoreEditor &&
      doc &&
      !doc.binary &&
      !doc.loading &&
      !doc.loadError &&
      textarea
    ) {
      const length = doc.content.length;
      const start = Math.min(
        typeof doc.cursorStart === "number" ? doc.cursorStart : 0,
        length
      );
      const end = Math.min(
        typeof doc.cursorEnd === "number" ? doc.cursorEnd : start,
        length
      );
      try {
        if (typeof textarea.setSelectionRange === "function") {
          textarea.setSelectionRange(start, end);
        }
      } catch (ignored) {}
      textarea.scrollTop = doc.scrollTop || 0;
      textarea.scrollLeft = doc.scrollLeft || 0;
      state.restoreEditor = false;
    } else if (state.restoreEditor && (!doc || doc.binary || doc.loadError)) {
      state.restoreEditor = false;
    }
    if (textarea) {
      if (state.focusEditor) {
        state.focusEditor = false;
        if (doc && !doc.binary && !doc.loading && !doc.loadError) {
          try {
            if (typeof textarea.focus === "function") textarea.focus();
          } catch (ignored) {}
        }
      }
      if (doc && !doc.binary && !doc.loading && !doc.loadError) {
        const pre = document.getElementById("code-highlight");
        if (pre) {
          pre.scrollTop = doc.scrollTop || 0;
          pre.scrollLeft = doc.scrollLeft || 0;
        }
        const gutter = document.getElementById("code-gutter-inner");
        if (gutter && gutter.style) {
          gutter.style.transform = "translateY(" + -(doc.scrollTop || 0) + "px)";
        }
      }
    }
    if (state.focusFind) {
      state.focusFind = false;
      const input = document.getElementById("file-find-input");
      if (input) {
        try {
          if (typeof input.focus === "function") input.focus();
          if (typeof input.select === "function") input.select();
        } catch (ignored) {}
      }
    }
    if (state.focusFilter) {
      state.focusFilter = false;
      const input = document.getElementById("file-filter-input");
      if (input) {
        try {
          if (typeof input.focus === "function") input.focus();
          if (typeof input.select === "function") input.select();
        } catch (ignored) {}
      }
    }
    if (state.focusDrawerClose) {
      state.focusDrawerClose = false;
      const button = document.getElementById("upload-drawer-close");
      if (button) {
        try {
          if (typeof button.focus === "function") button.focus();
        } catch (ignored) {}
      }
    }
    if (state.activePath && state.lastTreeScrollPath !== state.activePath) {
      state.lastTreeScrollPath = state.activePath;
      try {
        const row = document.querySelector(".file-tree .tree-file-row.active");
        if (row && typeof row.scrollIntoView === "function") {
          row.scrollIntoView({ block: "nearest" });
        }
      } catch (ignored) {}
    }
  });

  useEffect(
    function () {
      if (state.siteId !== siteId) {
        resetFilesState(state, siteId);
      }
      refresh();
      refreshFiles();
    },
    [siteId]
  );

  function refreshFiles() {
    const targetSite = state.siteId;
    return apiGet("/api/files?site_id=" + encodeURIComponent(targetSite))
      .then(
        function (data) {
          if (state.siteId !== targetSite) {
            return;
          }
          state.files = data && Array.isArray(data.files) ? data.files : [];
          state.treeReady = true;
          for (let i = 0; i < state.openTabs.length; i += 1) {
            const doc = state.docs[state.openTabs[i]];
            if (!doc) continue;
            for (let f = 0; f < state.files.length; f += 1) {
              if (state.files[f].path === doc.path) {
                doc.file = state.files[f];
                break;
              }
            }
          }
          refresh();
        },
        function (err) {
          if (state.siteId !== targetSite) {
            return;
          }
          state.treeReady = true;
          state.files = [];
          state.messages = {
            kind: "error",
            text: "无法加载文件列表：" + formatError(err)
          };
          refresh();
        }
      );
  }

  function ensureExpandedDefaults(rootNode) {
    function walk(node, depth) {
      if (node.type !== "dir") return;
      if (state.expanded[node.path] === undefined) {
        state.expanded[node.path] = depth <= 1;
      }
      for (let i = 0; i < node.children.length; i += 1) {
        walk(node.children[i], depth + 1);
      }
    }
    walk(rootNode, 0);
    state.expanded[""] = state.expanded[""] !== false;
  }

  function captureEditorState(doc) {
    if (!doc || doc.binary) return;
    const textarea = getEditorTextarea();
    if (!textarea) return;
    doc.cursorStart = textarea.selectionStart || 0;
    doc.cursorEnd = textarea.selectionEnd || 0;
    doc.scrollTop = textarea.scrollTop || 0;
    doc.scrollLeft = textarea.scrollLeft || 0;
  }

  function updateFindMatches(resetIndex) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) {
      state.findOpen = false;
      state.findMatches = [];
      state.findIndex = -1;
      return;
    }
    const query = state.findQuery;
    const matches = findMatches(doc.content, query, state.findCase);
    state.findMatches = matches;
    if (matches.length === 0) {
      state.findIndex = -1;
    } else if (resetIndex || state.findIndex >= matches.length) {
      state.findIndex = 0;
    }
  }

  function activateDoc(path) {
    const doc = state.docs[path];
    if (!doc) return;
    const previous = getActiveDoc();
    if (previous && previous.path !== path) {
      captureEditorState(previous);
    }
    state.activePath = path;
    state.deleteEnabled = !doc.isNew && !doc.loading && !doc.loadError;
    if (state.findOpen) {
      updateFindMatches(true);
    }
    state.restoreEditor = true;
    state.focusEditor = true;
    state.editorNotice = doc.loadError || "";
    refresh();
  }

  function openFile(file) {
    if (!file || typeof file.path !== "string") return;
    const existing = state.docs[file.path];
    if (existing) {
      activateDoc(file.path);
      return;
    }
    const doc = {
      path: file.path,
      file: file,
      binary: file.editable === false,
      loading: file.editable !== false,
      loadError: "",
      content: "",
      savedContent: "",
      sha256: null,
      isNew: false,
      language: languageFor(file.path),
      cursorStart: 0,
      cursorEnd: 0,
      scrollTop: 0,
      scrollLeft: 0,
      saving: false
    };
    state.docs[file.path] = doc;
    state.openTabs.push(file.path);
    state.activePath = file.path;
    state.deleteEnabled = false;
    state.editorNotice = "";
    state.restoreEditor = true;
    state.focusEditor = false;
    if (state.findOpen) {
      updateFindMatches(true);
    }
    if (doc.binary) {
      state.deleteEnabled = true;
      state.restoreEditor = false;
    }
    refresh();
    if (doc.binary) {
      return;
    }
    apiGet(
      "/api/file?site_id=" +
        encodedSite +
        "&path=" +
        encodeURIComponent(file.path)
    ).then(
      function (data) {
        if (state.docs[doc.path] !== doc) return;
        doc.content =
          data && typeof data.content === "string"
            ? normalizeText(data.content)
            : "";
        doc.savedContent = doc.content;
        doc.sha256 =
          data && typeof data.sha256 === "string" ? data.sha256 : null;
        doc.loading = false;
        if (state.activePath === doc.path) {
          state.deleteEnabled = true;
          state.restoreEditor = true;
          state.focusEditor = true;
        }
        refresh();
      },
      function (err) {
        if (state.docs[doc.path] !== doc) return;
        doc.loading = false;
        doc.loadError = formatError(err);
        if (state.activePath === doc.path) {
          state.restoreEditor = false;
          state.focusEditor = false;
          state.editorNotice = doc.loadError;
        }
        state.messages = {
          kind: "error",
          text: "读取文件失败：" + formatError(err)
        };
        refresh();
      }
    );
  }

  function closeTab(path, force) {
    const doc = state.docs[path];
    if (!doc) return;
    if (!force && isDirty(doc)) {
      if (
        typeof window === "undefined" ||
        !window.confirm("文件 " + path + " 有未保存更改，仍要关闭吗？")
      ) {
        return;
      }
    }
    const previous = getActiveDoc();
    if (previous && previous.path !== path) {
      captureEditorState(previous);
    }
    const index = state.openTabs.indexOf(path);
    if (index >= 0) {
      state.openTabs.splice(index, 1);
    }
    delete state.docs[path];
    if (state.activePath === path) {
      const next = state.openTabs.length
        ? state.openTabs[Math.min(index, state.openTabs.length - 1)]
        : null;
      state.activePath = next;
      const nextDoc = next ? state.docs[next] : null;
      state.deleteEnabled =
        !!nextDoc && !nextDoc.isNew && !nextDoc.loading && !nextDoc.loadError;
      state.restoreEditor = !!nextDoc && !nextDoc.binary;
      state.focusEditor = false;
    } else {
      state.restoreEditor = true;
      state.focusEditor = false;
    }
    state.editorNotice = "";
    if (state.findOpen) {
      updateFindMatches(true);
    }
    refresh();
  }

  function markContentChanged(textarea) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const element = textarea || getEditorTextarea();
    if (element) {
      doc.content = element.value;
      doc.cursorStart = element.selectionStart || 0;
      doc.cursorEnd = element.selectionEnd || 0;
      doc.scrollTop = element.scrollTop || 0;
      doc.scrollLeft = element.scrollLeft || 0;
    }
    if (doc.isNew) {
      doc.isNew = doc.content.length > 0 ? true : doc.isNew;
    }
    if (state.findOpen) {
      updateFindMatches(true);
    }
    refresh();
  }

  function updateCursorFromTextarea(textarea) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const element = textarea || getEditorTextarea();
    if (!element) return;
    doc.cursorStart = element.selectionStart || 0;
    doc.cursorEnd = element.selectionEnd || 0;
    doc.scrollTop = element.scrollTop || 0;
    doc.scrollLeft = element.scrollLeft || 0;
  }

  function updateActiveLineDom(doc, textarea) {
    if (!doc || !textarea || typeof document === "undefined") return;
    const lineIndex = lineIndexAt(doc.content, doc.cursorStart);
    const lineHeight = 22;
    const paddingTop = 16;
    const activeLine = document.getElementById("code-active-line");
    if (activeLine && activeLine.style) {
      activeLine.style.top =
        paddingTop + lineIndex * lineHeight - (textarea.scrollTop || 0) + "px";
      activeLine.style.height = lineHeight + "px";
    }
    const gutter = document.getElementById("code-gutter-inner");
    if (gutter && gutter.style) {
      gutter.style.transform = "translateY(" + -(textarea.scrollTop || 0) + "px)";
    }
  }

  function handleEditorScroll(event) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const textarea = event.target || event.currentTarget;
    doc.scrollTop = textarea.scrollTop || 0;
    doc.scrollLeft = textarea.scrollLeft || 0;
    if (typeof document !== "undefined") {
      const pre = document.getElementById("code-highlight");
      if (pre) {
        pre.scrollTop = doc.scrollTop;
        pre.scrollLeft = doc.scrollLeft;
      }
    }
    updateActiveLineDom(doc, textarea);
  }

  function insertTextAtCursor(text, textarea) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const start = textarea.selectionStart;
    const end = textarea.selectionEnd;
    if (typeof textarea.setRangeText === "function") {
      textarea.setRangeText(text, start, end, "end");
    } else {
      textarea.value =
        textarea.value.slice(0, start) + text + textarea.value.slice(end);
      const caret = start + text.length;
      textarea.setSelectionRange(caret, caret);
    }
    markContentChanged(textarea);
  }

  function indentSelection(indent, textarea) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const value = textarea.value;
    const start = textarea.selectionStart;
    const end = textarea.selectionEnd;
    const lineStart = value.lastIndexOf("\n", start - 1) + 1;
    let lineEnd = value.indexOf("\n", end);
    if (lineEnd < 0) lineEnd = value.length;
    const block = value.slice(lineStart, lineEnd);
    const lines = block.split("\n");
    let changed;
    if (indent) {
      changed = lines
        .map(function (line) {
          return INDENT + line;
        })
        .join("\n");
    } else {
      changed = lines
        .map(function (line) {
          if (line.indexOf(INDENT) === 0) return line.slice(INDENT.length);
          if (line.indexOf(" ") === 0) return line.slice(1);
          return line;
        })
        .join("\n");
    }
    textarea.value = value.slice(0, lineStart) + changed + value.slice(lineEnd);
    const newStart = lineStart;
    const newEnd = lineStart + changed.length;
    textarea.setSelectionRange(newStart, newEnd);
    markContentChanged(textarea);
  }

  function outdentCurrentLine(textarea) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const value = textarea.value;
    const pos = textarea.selectionStart;
    const lineStart = value.lastIndexOf("\n", pos - 1) + 1;
    if (value.slice(lineStart, lineStart + INDENT.length) === INDENT) {
      textarea.value = value.slice(0, lineStart) + value.slice(lineStart + INDENT.length);
      textarea.setSelectionRange(pos - INDENT.length, pos - INDENT.length);
      markContentChanged(textarea);
    } else if (value.charAt(lineStart) === " ") {
      textarea.value = value.slice(0, lineStart) + value.slice(lineStart + 1);
      textarea.setSelectionRange(pos - 1, pos - 1);
      markContentChanged(textarea);
    }
  }

  function insertNewlineWithIndent(textarea) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const value = textarea.value;
    const start = textarea.selectionStart;
    const end = textarea.selectionEnd;
    const lineStart = value.lastIndexOf("\n", start - 1) + 1;
    const currentLine = value.slice(lineStart, start);
    const indentMatch = /^[ \t]*/.exec(currentLine);
    const indent = indentMatch ? indentMatch[0] : "";
    const beforeChar = value.charAt(start - 1);
    const afterChar = value.charAt(end);
    const closing = { "{": "}", "[": "]", "(": ")" };
    const extra =
      beforeChar === "{" ||
      beforeChar === "[" ||
      beforeChar === "(" ||
      beforeChar === ":"
        ? INDENT
        : "";
    if (closing[beforeChar] && afterChar === closing[beforeChar]) {
      const insertion = "\n" + indent + INDENT + "\n" + indent;
      textarea.value = value.slice(0, start) + insertion + value.slice(end);
      const caret = start + 1 + indent.length + INDENT.length;
      textarea.setSelectionRange(caret, caret);
    } else {
      const insert = "\n" + indent + extra;
      textarea.value = value.slice(0, start) + insert + value.slice(end);
      const newCaret = start + insert.length;
      textarea.setSelectionRange(newCaret, newCaret);
    }
    markContentChanged(textarea);
  }

  function handleEditorKeyDown(event) {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const textarea = event.currentTarget || event.target;
    const key = event.key;
    const meta = event.ctrlKey || event.metaKey;
    if (meta && (key === "s" || key === "S")) {
      event.preventDefault();
      saveActive();
      return;
    }
    if (meta && (key === "f" || key === "F")) {
      event.preventDefault();
      openFind();
      return;
    }
    if (key === "Tab") {
      event.preventDefault();
      if (textarea.selectionStart !== textarea.selectionEnd) {
        indentSelection(!event.shiftKey, textarea);
      } else if (event.shiftKey) {
        outdentCurrentLine(textarea);
      } else {
        insertTextAtCursor(INDENT, textarea);
      }
      return;
    }
    if (key === "Enter" && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      insertNewlineWithIndent(textarea);
      return;
    }
    if (
      !meta &&
      !event.altKey &&
      (key === "{" ||
        key === "[" ||
        key === "(" ||
        key === '"' ||
        key === "'" ||
        key === "`")
    ) {
      if (textarea.selectionStart === textarea.selectionEnd) {
        const pairs = { "{": "}", "[": "]", "(": ")", '"': '"', "'": "'", "`": "`" };
        const closing = pairs[key];
        const value = textarea.value;
        const start = textarea.selectionStart;
        const next = value.charAt(start);
        if (next === closing) {
          event.preventDefault();
          textarea.setSelectionRange(start + 1, start + 1);
          return;
        }
        event.preventDefault();
        const before = value.slice(0, start);
        const after = value.slice(textarea.selectionEnd);
        textarea.value = before + key + closing + after;
        textarea.setSelectionRange(start + 1, start + 1);
        markContentChanged(textarea);
        return;
      }
    }
    if (
      !meta &&
      !event.altKey &&
      (key === "}" ||
        key === "]" ||
        key === ")" ||
        key === '"' ||
        key === "'" ||
        key === "`")
    ) {
      const value = textarea.value;
      const start = textarea.selectionStart;
      if (
        start === textarea.selectionEnd &&
        value.charAt(start) === key
      ) {
        event.preventDefault();
        textarea.setSelectionRange(start + 1, start + 1);
        updateCursorFromTextarea(textarea);
        refresh();
        return;
      }
    }
  }

  function refreshFindMatches(resetIndex) {
    updateFindMatches(resetIndex);
    refresh();
  }

  function selectMatch(index) {
    const matches = state.findMatches;
    if (!matches.length) return;
    state.findIndex = ((index % matches.length) + matches.length) % matches.length;
    const match = matches[state.findIndex];
    const textarea = getEditorTextarea();
    if (!textarea) return;
    textarea.setSelectionRange(match.start, match.end);
    const value = textarea.value;
    const line = value.slice(0, match.start).split("\n").length;
    let lineHeight = 22;
    let paddingTop = 16;
    try {
      if (typeof window !== "undefined" && window.getComputedStyle) {
        const style = window.getComputedStyle(textarea);
        const computedLineHeight = parseFloat(style.lineHeight);
        const computedPadding = parseFloat(style.paddingTop);
        if (isFinite(computedLineHeight) && computedLineHeight > 0) {
          lineHeight = computedLineHeight;
        }
        if (isFinite(computedPadding)) {
          paddingTop = computedPadding;
        }
      }
    } catch (ignored) {}
    const clientHeight =
      typeof textarea.clientHeight === "number" ? textarea.clientHeight : 0;
    const targetTop = (line - 1) * lineHeight - (clientHeight - lineHeight * 2) / 2;
    textarea.scrollTop = Math.max(0, targetTop + paddingTop);
    const doc = getActiveDoc();
    if (doc) {
      doc.scrollTop = textarea.scrollTop;
      doc.scrollLeft = textarea.scrollLeft || 0;
      doc.cursorStart = match.start;
      doc.cursorEnd = match.end;
    }
    const pre = document.getElementById("code-highlight");
    if (pre) {
      pre.scrollTop = textarea.scrollTop;
    }
    const gutter = document.getElementById("code-gutter-inner");
    if (gutter && gutter.style) {
      gutter.style.transform = "translateY(" + -textarea.scrollTop + "px)";
    }
    updateFindMatches(false);
    refresh();
  }

  function openFind() {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    state.findOpen = true;
    const textarea = getEditorTextarea();
    const selected =
      textarea && textarea.value
        ? textarea.value.slice(textarea.selectionStart, textarea.selectionEnd)
        : doc.content.slice(doc.cursorStart, doc.cursorEnd);
    if (selected && selected.indexOf("\n") === -1) {
      state.findQuery = selected;
    }
    updateFindMatches(true);
    state.focusFind = true;
    refresh();
  }

  function closeFind() {
    state.findOpen = false;
    state.focusEditor = true;
    refresh();
  }

  function replaceCurrent() {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    updateFindMatches(false);
    if (!state.findMatches.length) return;
    if (state.findIndex < 0) state.findIndex = 0;
    const match = state.findMatches[state.findIndex];
    const replacement = state.replaceQuery;
    const textarea = getEditorTextarea();
    const value = textarea ? textarea.value : doc.content;
    const nextValue = value.slice(0, match.start) + replacement + value.slice(match.end);
    const caret = match.start + replacement.length;
    if (textarea) {
      textarea.value = nextValue;
      textarea.setSelectionRange(caret, caret);
      markContentChanged(textarea);
    } else {
      doc.content = nextValue;
      doc.cursorStart = caret;
      doc.cursorEnd = caret;
      markContentChanged(null);
    }
    updateFindMatches(false);
    refresh();
  }

  function replaceAll() {
    const doc = getActiveDoc();
    if (!doc || doc.binary) return;
    const query = state.findQuery;
    if (!query) return;
    const matches = findMatches(doc.content, query, state.findCase);
    if (!matches.length) return;
    let value = doc.content;
    for (let i = matches.length - 1; i >= 0; i -= 1) {
      value =
        value.slice(0, matches[i].start) +
        state.replaceQuery +
        value.slice(matches[i].end);
    }
    const textarea = getEditorTextarea();
    if (textarea) {
      textarea.value = value;
      markContentChanged(textarea);
    } else {
      doc.content = value;
      markContentChanged(null);
    }
    updateFindMatches(true);
    refresh();
  }

  function saveActive() {
    const doc = getActiveDoc();
    if (!canSave(doc)) return;
    const textarea = getEditorTextarea();
    if (textarea) {
      doc.content = textarea.value;
    }
    const path = doc.path;
    const content = doc.content;
    const body = {
      site_id: state.siteId,
      path: path,
      content: content
    };
    if (!doc.isNew && doc.sha256 !== null) {
      body.expected_sha256 = doc.sha256;
    }
    doc.saving = true;
    refresh();
    apiPost("/api/file/save", body).then(
      function (data) {
        if (state.docs[path] !== doc) return;
        if (data && typeof data.sha256 === "string") {
          doc.sha256 = data.sha256;
        }
        doc.savedContent = doc.content;
        doc.isNew = false;
        doc.saving = false;
        if (state.activePath === path) {
          state.deleteEnabled = true;
        }
        state.messages = { kind: "success", text: "保存成功：" + path };
        if (state.findOpen) {
          updateFindMatches(true);
        }
        refresh();
        return refreshFiles();
      },
      function (err) {
        doc.saving = false;
        state.messages = {
          kind: "error",
          text: "保存失败：" + formatError(err)
        };
        if (err && err.code === "conflict") {
          state.editorNotice =
            "保存冲突：文件已被修改，请先刷新或重新打开后再保存。";
        }
        refresh();
      }
    );
  }

  function revertActive() {
    const doc = getActiveDoc();
    if (!doc || doc.binary || doc.loading || doc.loadError) return;
    if (doc.isNew) {
      if (
        doc.content.length > 0 &&
        typeof window !== "undefined" &&
        !window.confirm("放弃未保存的新文件内容？")
      ) {
        return;
      }
      const textarea = getEditorTextarea();
      if (textarea) textarea.value = "";
      doc.content = "";
      doc.isNew = true;
      doc.cursorStart = 0;
      doc.cursorEnd = 0;
      doc.sha256 = null;
      state.restoreEditor = true;
      state.editorNotice = "";
      if (state.findOpen) updateFindMatches(true);
      refresh();
      return;
    }
    if (
      isDirty(doc) &&
      typeof window !== "undefined" &&
      !window.confirm("放弃对 " + doc.path + " 的未保存更改并重新读取？")
    ) {
      return;
    }
    const path = doc.path;
    state.reverting = true;
    refresh();
    apiGet(
      "/api/file?site_id=" +
        encodedSite +
        "&path=" +
        encodeURIComponent(path)
    ).then(
      function (data) {
        if (state.docs[path] !== doc) return;
        doc.content =
          data && typeof data.content === "string"
            ? normalizeText(data.content)
            : "";
        doc.savedContent = doc.content;
        doc.sha256 =
          data && typeof data.sha256 === "string" ? data.sha256 : doc.sha256;
        doc.loadError = "";
        doc.loading = false;
        doc.cursorStart = 0;
        doc.cursorEnd = 0;
        doc.scrollTop = 0;
        doc.scrollLeft = 0;
        if (state.activePath === path) {
          const textarea = getEditorTextarea();
          if (textarea) {
            textarea.value = doc.content;
            if (typeof textarea.setSelectionRange === "function") {
              textarea.setSelectionRange(0, 0);
            }
            textarea.scrollTop = 0;
            textarea.scrollLeft = 0;
          }
          state.restoreEditor = true;
          state.focusEditor = false;
          state.editorNotice = "";
        }
        state.reverting = false;
        state.messages = { kind: "success", text: "已还原：" + path };
        if (state.findOpen) updateFindMatches(true);
        refresh();
      },
      function (err) {
        state.reverting = false;
        state.messages = {
          kind: "error",
          text: "还原失败：" + formatError(err)
        };
        refresh();
      }
    );
  }

  function deleteActive() {
    const doc = getActiveDoc();
    if (!doc) return;
    if (!state.deleteEnabled) return;
    if (doc.isNew) {
      closeTab(doc.path);
      return;
    }
    const path = doc.path;
    if (
      typeof window !== "undefined" &&
      !window.confirm("确认删除文件 " + path + " ？此操作会立即生效。")
    ) {
      return;
    }
    const body = {
      site_id: state.siteId,
      path: path
    };
    if (doc.sha256 !== null) {
      body.expected_sha256 = doc.sha256;
    }
    state.deletingFile = true;
    refresh();
    apiPost("/api/file/delete", body).then(
      function () {
        state.deletingFile = false;
        state.messages = { kind: "success", text: "已删除：" + path };
        closeTab(path, true);
        refresh();
        return refreshFiles();
      },
      function (err) {
        state.deletingFile = false;
        state.messages = {
          kind: "error",
          text: "删除失败：" + formatError(err)
        };
        refresh();
      }
    );
  }

  function handleRefreshFiles() {
    if (state.refreshingFiles) return;
    clearMessages();
    state.refreshingFiles = true;
    refresh();
    const activePath = state.activePath;
    refreshFiles().then(function () {
      state.refreshingFiles = false;
      if (!activePath) {
        state.messages = { kind: "success", text: "文件列表已更新" };
        refresh();
        return;
      }
      const doc = state.docs[activePath];
      if (!doc || doc.isNew) {
        state.messages = { kind: "success", text: "文件列表已更新" };
        refresh();
        return;
      }
      let exists = false;
      for (let i = 0; i < state.files.length; i += 1) {
        if (state.files[i].path === activePath) {
          exists = true;
          break;
        }
      }
      if (!exists) {
        closeTab(activePath, true);
        state.messages = {
          kind: "error",
          text: "文件已不存在：" + activePath
        };
        refresh();
        return;
      }
      if (!isDirty(doc)) {
        revertActive();
      } else {
        state.messages = {
          kind: "success",
          text: "文件列表已更新，未保存内容已保留"
        };
        refresh();
      }
    });
  }

  function createNewFile() {
    const path = String(state.newPathInput || "").trim();
    if (!path) {
      showMessage("error", "请输入新建文本文件路径");
      return;
    }
    if (state.docs[path]) {
      state.newPathInput = "";
      activateDoc(path);
      return;
    }
    const doc = {
      path: path,
      file: { path: path, size: 0, editable: true, kind: "text" },
      binary: false,
      loading: false,
      loadError: "",
      content: "",
      savedContent: "",
      sha256: null,
      isNew: true,
      language: languageFor(path),
      cursorStart: 0,
      cursorEnd: 0,
      scrollTop: 0,
      scrollLeft: 0,
      saving: false
    };
    state.docs[path] = doc;
    state.openTabs.push(path);
    state.activePath = path;
    state.deleteEnabled = false;
    state.newPathInput = "";
    state.restoreEditor = true;
    state.focusEditor = true;
    state.editorNotice = "";
    if (state.findOpen) updateFindMatches(true);
    refresh();
  }

  function clearFilterAndFocus() {
    state.filter = "";
    state.focusFilter = true;
    refresh();
  }

  function collapseAllDirectories() {
    state.filter = "";
    const keys = Object.keys(state.expanded);
    for (let i = 0; i < keys.length; i += 1) {
      state.expanded[keys[i]] = keys[i] === "";
    }
    refresh();
  }

  function handleWorkbenchKeyDown(event) {
    const meta = event.ctrlKey || event.metaKey;
    if (meta && (event.key === "p" || event.key === "P")) {
      const target = event.target;
      const tag =
        target && target.tagName ? String(target.tagName).toLowerCase() : "";
      if (tag === "textarea" || !event.shiftKey) {
        event.preventDefault();
        state.focusFilter = true;
        refresh();
      }
    }
    if (meta && (event.key === "s" || event.key === "S")) {
      const target = event.target;
      const tag =
        target && target.tagName ? String(target.tagName).toLowerCase() : "";
      if (tag !== "textarea") {
        event.preventDefault();
        saveActive();
      }
    }
  }

  function openUploadDrawer() {
    state.uploadOpen = true;
    state.focusDrawerClose = true;
    refresh();
  }

  function closeUploadDrawer() {
    state.uploadOpen = false;
    refresh();
  }

  function enqueueFiles(fileList) {
    if (!fileList || fileList.length === 0) return;
    const targetDir = String(state.uploadTargetDir || "")
      .trim()
      .replace(/^\/+|\/+$/g, "");
    for (let i = 0; i < fileList.length; i += 1) {
      const file = fileList[i];
      const relative =
        file.webkitRelativePath && file.webkitRelativePath.length > 0
          ? file.webkitRelativePath
          : file.name;
      const path = targetDir ? targetDir + "/" + relative : relative;
      let inDeleteQueue = false;
      for (let d = 0; d < state.deleteItems.length; d += 1) {
        if (state.deleteItems[d].path === path) {
          inDeleteQueue = true;
          break;
        }
      }
      if (inDeleteQueue) {
        state.messages = {
          kind: "error",
          text: "路径已在删除队列中，不能同时上传：" + path
        };
        continue;
      }
      state.uploadItems.push({
        file: file,
        path: path,
        progress: 0,
        status: "pending",
        statusText: "",
        message: ""
      });
    }
    refresh();
  }

  function addDeletePath() {
    const path = String(state.deletePathInput || "").trim();
    if (!path) {
      showMessage("error", "请输入待删除文件路径");
      return;
    }
    for (let i = 0; i < state.deleteItems.length; i += 1) {
      if (state.deleteItems[i].path === path) {
        showMessage("error", "该路径已在删除队列中");
        return;
      }
    }
    for (let u = 0; u < state.uploadItems.length; u += 1) {
      if (String(state.uploadItems[u].path || "").trim() === path) {
        showMessage("error", "该路径在上传队列中，不能同时删除");
        return;
      }
    }
    if (
      typeof window !== "undefined" &&
      !window.confirm("确认将删除 " + path + " 加入队列？将在提交上传时一起生效。")
    ) {
      return;
    }
    state.deleteItems.push({ path: path, status: "pending", message: "" });
    state.deletePathInput = "";
    clearMessages();
    refresh();
  }

  function sendChunks(item, start) {
    if (start >= item.file.size) return Promise.resolve();
    const end = Math.min(start + CHUNK, item.file.size);
    return item.file.slice(start, end).arrayBuffer().then(function (buffer) {
      const bytes = new Uint8Array(buffer);
      const encoded = bytesToBase64(bytes);
      return apiPost("/api/upload/chunk", {
        upload_id: state.uploadId,
        path: item.path,
        offset: start,
        data_base64: encoded
      }).then(function (data) {
        const next = data && typeof data.offset === "number" ? data.offset : -1;
        if (next !== end) {
          const mismatch = new Error("服务端上传偏移不匹配");
          mismatch.code = "upload_incomplete";
          throw mismatch;
        }
        item.progress = next;
        item.statusText = "上传中";
        refresh();
        return sendChunks(item, next);
      });
    });
  }

  function processFile(item) {
    item.path = String(item.path || "").trim();
    if (!item.path) {
      item.status = "failed";
      item.message = "路径不能为空";
      refresh();
      return Promise.reject(new Error("路径不能为空"));
    }
    item.status = "uploading";
    item.progress = 0;
    item.statusText = "上传中";
    refresh();
    return apiPost("/api/upload/add-file", {
      upload_id: state.uploadId,
      path: item.path,
      size: item.file.size
    })
      .then(function () {
        return sendChunks(item, 0);
      })
      .then(function () {
        return apiPost("/api/upload/finish-file", {
          upload_id: state.uploadId,
          path: item.path
        });
      })
      .then(
        function () {
          item.status = "done";
          item.progress = item.file.size;
          item.statusText = "完成";
          refresh();
        },
        function (err) {
          item.status = "failed";
          item.message = formatError(err);
          refresh();
          throw err;
        }
      );
  }

  function processDelete(item) {
    item.status = "pending";
    item.message = "";
    refresh();
    return apiPost("/api/upload/delete-path", {
      upload_id: state.uploadId,
      path: item.path
    }).then(
      function () {
        item.status = "submitted";
        refresh();
      },
      function (err) {
        item.status = "failed";
        item.message = formatError(err);
        refresh();
        throw err;
      }
    );
  }

  function startUpload() {
    if (state.uploading || state.uploadId !== null) return;
    if (state.uploadItems.length === 0 && state.deleteItems.length === 0) {
      showMessage("error", "上传队列为空");
      return;
    }
    for (let i = 0; i < state.uploadItems.length; i += 1) {
      state.uploadItems[i].path = String(state.uploadItems[i].path || "").trim();
      if (!state.uploadItems[i].path) {
        showMessage("error", "请为每个文件填写目标站点路径");
        return;
      }
      for (let d = 0; d < state.deleteItems.length; d += 1) {
        if (state.deleteItems[d].path === state.uploadItems[i].path) {
          showMessage(
            "error",
            "同一路径不能同时上传和删除：" + state.uploadItems[i].path
          );
          return;
        }
      }
    }
    state.uploading = true;
    clearMessages();
    refresh();
    apiPost("/api/upload/begin", { site_id: state.siteId })
      .then(function (data) {
        state.uploadId =
          data && typeof data.upload_id === "string" ? data.upload_id : null;
        if (!state.uploadId) {
          const missing = new Error("服务端未返回 upload_id");
          missing.code = "invalid_argument";
          throw missing;
        }
        refresh();
        let chain = Promise.resolve();
        for (let d = 0; d < state.deleteItems.length; d += 1) {
          const item = state.deleteItems[d];
          chain = chain.then(function () {
            return processDelete(item);
          });
        }
        for (let f = 0; f < state.uploadItems.length; f += 1) {
          const item = state.uploadItems[f];
          chain = chain.then(function () {
            return processFile(item);
          });
        }
        return chain.then(function () {
          return apiPost("/api/upload/commit", { upload_id: state.uploadId });
        });
      })
      .then(
        function () {
          state.messages = {
            kind: "success",
            text: "上传已提交，站点文件已更新"
          };
          state.uploadId = null;
          state.uploadItems = [];
          state.deleteItems = [];
          state.uploading = false;
          state.uploadOpen = false;
          state.abortBusy = false;
          refresh();
          return refreshFiles();
        },
        function (err) {
          state.uploading = false;
          const suffix =
            state.uploadId !== null
              ? "；可点击“中止上传”清理本次会话"
              : "";
          state.messages = {
            kind: "error",
            text: "上传失败：" + formatError(err) + suffix
          };
          refresh();
        }
      );
  }

  function clearLocalUploadSession(message) {
    state.uploadId = null;
    state.messages = { kind: "success", text: message };
    for (let i = 0; i < state.uploadItems.length; i += 1) {
      state.uploadItems[i].status = "pending";
      state.uploadItems[i].statusText = "";
      state.uploadItems[i].message = "";
      state.uploadItems[i].progress = 0;
    }
    for (let d = 0; d < state.deleteItems.length; d += 1) {
      state.deleteItems[d].status = "pending";
      state.deleteItems[d].message = "";
    }
    state.abortBusy = false;
    refresh();
  }

  function abortUpload() {
    if (state.uploadId === null || state.uploading) return;
    const id = state.uploadId;
    state.abortBusy = true;
    refresh();
    apiPost("/api/upload/abort", { upload_id: id }).then(
      function () {
        clearLocalUploadSession("已中止上传会话");
      },
      function (err) {
        if (err && err.code === "not_found") {
          clearLocalUploadSession("上传会话已失效，已清理本地队列状态");
          return;
        }
        state.abortBusy = false;
        state.messages = {
          kind: "error",
          text: "中止失败：" + formatError(err)
        };
        refresh();
      }
    );
  }

  const activeDoc = getActiveDoc();
  const activeLineIndex = activeDoc && !activeDoc.binary
    ? lineIndexAt(activeDoc.content, activeDoc.cursorStart)
    : -1;
  const status = computeStatus(activeDoc);
  const editorNoticeText =
    activeDoc && activeDoc.loadError
      ? activeDoc.loadError
      : state.editorNotice;

  let fullTree = null;
  let displayTree = null;
  const filterQuery = String(state.filter || "").trim();
  let explorerCount = state.files.length;
  let explorerTitle = "共 " + state.files.length + " 个文件";
  if (state.treeReady) {
    let totalBytes = 0;
    for (let i = 0; i < state.files.length; i += 1) {
      totalBytes += Number(state.files[i].size) || 0;
    }
    explorerTitle = "共 " + state.files.length + " 个文件 · " + formatBytes(totalBytes);
    fullTree = buildFileTree(state.files, siteId);
    ensureExpandedDefaults(fullTree);
    displayTree = filterQuery
      ? filterTree(fullTree, filterQuery.toLowerCase())
      : fullTree;
  }

  function renderTreeNode(node, query) {
    if (node.type === "dir") {
      const expanded = query ? true : !!state.expanded[node.path];
      const childCount = node.children.length;
      html.div(
        { class: "tree-branch", key: "tree-branch-" + node.path },
        () => {
          html.button(
            {
              class:
                "tree-row tree-dir-row" +
                (node.path === "" ? " tree-root-row" : ""),
              type: "button",
              role: "treeitem",
              "aria-expanded": expanded ? "true" : "false",
              title: node.path === "" ? siteId : node.path,
              onClick: function () {
                if (query) {
                  state.filter = "";
                }
                state.expanded[node.path] = !expanded;
                refresh();
              }
            },
            () => {
              icon("chevron", "tree-chevron" + (expanded ? " open" : ""));
              icon(
                expanded ? "folderOpen" : "folder",
                "tree-folder-icon"
              );
              html.span({ class: "tree-name" }, () => {
                appendHighlightedName(node.name, query);
              });
              html.span(
                { class: "tree-meta" },
                childCount > 0 ? String(childCount) : ""
              );
            }
          );
          if (expanded && childCount > 0) {
            html.div({ class: "tree-children" }, () => {
              for (let c = 0; c < node.children.length; c += 1) {
                renderTreeNode(node.children[c], query);
              }
            });
          }
        }
      );
      return;
    }
    const file = node.file || {};
    const active = state.activePath === node.path;
    html.button(
      {
        class:
          "tree-row tree-file-row" +
          (active ? " active" : "") +
          (file.editable === false ? " binary" : ""),
        type: "button",
        role: "treeitem",
        title: node.path,
        key: "tree-file-" + node.path,
        onClick: function () {
          openFile(file);
        }
      },
      () => {
        fileBadge(node.path, file.editable === false);
        html.span({ class: "tree-name" }, () => {
          appendHighlightedName(node.name, query);
        });
        html.span(
          { class: "tree-meta" },
          file.editable === false ? "二进制" : formatBytes(file.size)
        );
      }
    );
  }

  function renderEmptyState() {
    let title = "选择一个文件开始编辑";
    let description =
      "从左侧文件树打开文件，会在标签页中保持多个文件与未保存内容。";
    let hint = "Ctrl+S=保存|Ctrl+F=查找替换|Tab=缩进|Ctrl+P=筛选文件";
    if (activeDoc && activeDoc.loading) {
      title = "正在读取 " + activeDoc.path + " …";
      description = "从站点读取文件内容。";
      hint = "";
    } else if (activeDoc && activeDoc.loadError) {
      title = "无法打开文件";
      description = "读取失败，请检查文件状态或刷新后重试。";
      hint = "";
    }
    html.div(
      {
        class: "editor-empty",
        hidden: !!(activeDoc && (activeDoc.binary || (!activeDoc.loading && !activeDoc.loadError)))
      },
      () => {
        html.div({ class: "empty-visual" }, () => {
          icon("keyboard", "empty-icon");
        });
        html.h2(title);
        html.p(description);
        if (hint) {
          html.div({ class: "empty-hints" }, () => {
            const parts = hint.split("|");
            for (let i = 0; i < parts.length; i += 1) {
              const pieces = parts[i].split("=");
              html.span(
                { class: "key-hint", key: "key-hint-" + i },
                () => {
                  html.kbd(pieces[0]);
                  html.text(pieces[1] || "");
                }
              );
            }
          });
        }
      }
    );
  }

  function renderTabs() {
    if (state.openTabs.length === 0) {
      html.span({ class: "editor-tabs-empty" }, "尚未打开文件");
      return;
    }
    for (let i = 0; i < state.openTabs.length; i += 1) {
      const path = state.openTabs[i];
      const doc = state.docs[path];
      if (!doc) continue;
      const active = state.activePath === path;
      const dirty = isDirty(doc);
      html.div(
        {
          class:
            "editor-tab" +
            (active ? " active" : "") +
            (dirty ? " dirty" : ""),
          role: "tab",
          "aria-selected": active ? "true" : "false",
          tabindex: "0",
          title: path,
          key: "tab-" + path,
          onClick: function () {
            activateDoc(path);
          },
          onKeyDown: function (event) {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              activateDoc(path);
            }
          }
        },
        () => {
          fileBadge(path, doc.binary);
          html.span({ class: "editor-tab-label" }, baseName(path));
          if (dirty) {
            html.span(
              { class: "dirty-dot", "aria-label": "有未保存更改" },
              "●"
            );
          }
          html.button(
            {
              class: "editor-tab-close",
              type: "button",
              title: "关闭标签页",
              "aria-label": "关闭 " + baseName(path),
              onClick: function (event) {
                if (event && typeof event.stopPropagation === "function") {
                  event.stopPropagation();
                }
                closeTab(path);
              }
            },
            "×"
          );
        }
      );
    }
  }

  function renderBreadcrumb() {
    if (!activeDoc) {
      html.span({ class: "crumb-empty" }, "未打开文件");
      return;
    }
    const parts = activeDoc.path.split("/");
    for (let i = 0; i < parts.length; i += 1) {
      if (i > 0) {
        html.span({ class: "crumb-sep", key: "crumb-sep-" + i }, "/");
      }
      const isLast = i === parts.length - 1;
      html.span(
        { class: "crumb" + (isLast ? " current" : ""), key: "crumb-" + i },
        parts[i]
      );
    }
    if (activeDoc.isNew) {
      html.span({ class: "crumb-badge" }, "新文件");
    } else if (activeDoc.binary) {
      html.span({ class: "crumb-badge" }, "二进制");
    }
  }

  const findCountText = !state.findQuery
    ? ""
    : state.findMatches.length === 0
      ? "0 匹配"
      : state.findIndex >= 0
        ? state.findIndex + 1 + " / " + state.findMatches.length
        : state.findMatches.length + " 匹配";

  const hasDoc = !!activeDoc;
  const canFind = hasDoc && !activeDoc.binary && !activeDoc.loading && !activeDoc.loadError;
  const canRevert = canFind && !activeDoc.saving && !state.reverting;
  const canDelete =
    hasDoc &&
    state.deleteEnabled &&
    !activeDoc.loading &&
    !activeDoc.loadError &&
    !activeDoc.saving &&
    !state.deletingFile;
  const canSaveNow = canSave(activeDoc);

  const pendingUploadCount = state.uploadItems.filter(function (item) {
    return item.status !== "done";
  }).length;
  const pendingDeleteCount = state.deleteItems.filter(function (item) {
    return item.status !== "submitted";
  }).length;
  const startDisabled =
    state.uploading ||
    state.uploadId !== null ||
    (pendingUploadCount === 0 && pendingDeleteCount === 0);
  const abortDisabled =
    state.uploading || state.uploadId === null || state.abortBusy;
  const clearQueueDisabled = state.uploading || state.uploadId !== null;
  const addDeleteDisabled = state.uploading || state.uploadId !== null;

  const codeEditorVisible = !!(activeDoc && !activeDoc.binary && !activeDoc.loading && !activeDoc.loadError);
  const editorValue = activeDoc && !activeDoc.binary ? activeDoc.content : "";

  return html.fragment(() => {
    html.div({ class: "source-page-head" }, () => {
      html.div({ class: "source-head-main" }, () => {
        html.div({ class: "source-title-line" }, () => {
          html.h1("源码管理");
          html.span({ class: "site-pill" }, siteId);
        });
        html.p({ class: "page-sub" }, "浏览资源树，编辑并保存站点源码");
      });
      html.div({ class: "source-head-actions" }, () => {
        link("/", { class: "source-link" }, "返回站点列表");
        link(
          "/sites/" + encodedSite + "/config",
          { class: "source-link" },
          "站点配置"
        );
        html.button(
          { class: "wb-button secondary", type: "button", onClick: openUploadDrawer },
          () => {
            icon("upload");
            html.text("上传文件");
          }
        );
      });
    });
    renderMessages(state.messages);
    html.div(
      { class: "code-workbench", onKeyDown: handleWorkbenchKeyDown },
      () => {
        html.div({ class: "wb-main" }, () => {
          html.aside({ class: "explorer" }, () => {
            html.div({ class: "explorer-head" }, () => {
              html.div({ class: "explorer-title" }, () => {
                html.span("文件");
                html.span(
                  { class: "explorer-count", title: explorerTitle },
                  String(explorerCount)
                );
              });
              html.div({ class: "explorer-tools" }, () => {
                html.button(
                  {
                    class: "wb-icon-button",
                    type: "button",
                    title: "刷新文件列表",
                    "aria-label": "刷新文件列表",
                    disabled: state.refreshingFiles,
                    onClick: handleRefreshFiles
                  },
                  () => {
                    icon("refresh");
                  }
                );
                html.button(
                  {
                    class: "wb-icon-button",
                    type: "button",
                    title: "折叠全部目录",
                    "aria-label": "折叠全部目录",
                    onClick: collapseAllDirectories
                  },
                  () => {
                    icon("collapse");
                  }
                );
              });
            });
            html.div({ class: "explorer-search" }, () => {
              icon("search", "search-icon");
              html.input({
                id: "file-filter-input",
                class: "filter-input",
                type: "text",
                placeholder: "筛选文件…",
                "aria-label": "筛选文件",
                value: state.filter,
                onInput: function (event) {
                  state.filter = event.target.value;
                  refresh();
                }
              });
              html.button(
                {
                  class: "wb-icon-button filter-clear",
                  type: "button",
                  title: "清空筛选",
                  "aria-label": "清空筛选",
                  hidden: state.filter.length === 0,
                  onClick: clearFilterAndFocus
                },
                () => {
                  icon("close");
                }
              );
            });
            html.div(
              { class: "file-tree", role: "tree", "aria-label": "站点文件树" },
              () => {
                if (!state.treeReady) {
                  html.p({ class: "tree-empty muted" }, "正在读取站点文件…");
                } else if (
                  !displayTree ||
                  (filterQuery && displayTree.children.length === 0)
                ) {
                  html.p(
                    { class: "tree-empty muted" },
                    filterQuery
                      ? "没有匹配 “" + filterQuery + "” 的文件"
                      : "站点暂无可列出的文件"
                  );
                } else {
                  renderTreeNode(displayTree, filterQuery);
                }
              }
            );
            html.div({ class: "new-file-row" }, () => {
              html.input({
                class: "new-file-path",
                type: "text",
                placeholder: "新建文件，如 lib/new.js",
                "aria-label": "新建文本文件路径",
                value: state.newPathInput,
                onInput: function (event) {
                  state.newPathInput = event.target.value;
                }
              });
              html.button(
                {
                  class: "wb-button secondary small",
                  type: "button",
                  onClick: createNewFile
                },
                () => {
                  icon("plus");
                  html.text("新建");
                }
              );
            });
          });
          html.section(
            {
              class: "editor-panel",
              onKeyDown: function (event) {
                if (
                  event.key === "Escape" &&
                  state.findOpen &&
                  event.target &&
                  event.target.className !== "find-input" &&
                  event.target.className !== "replace-input"
                ) {
                  event.preventDefault();
                  closeFind();
                }
              }
            },
            () => {
              html.div(
                {
                  class: "editor-tabs",
                  role: "tablist",
                  "aria-label": "已打开文件"
                },
                () => {
                  renderTabs();
                }
              );
              html.div({ class: "editor-toolbar" }, () => {
                html.div(
                  { class: "editor-breadcrumb", title: activeDoc ? activeDoc.path : "" },
                  () => {
                    renderBreadcrumb();
                  }
                );
                html.span({ class: "editor-file-meta" }, status.fileMeta);
                html.div({ class: "editor-actions" }, () => {
                  html.button(
                    {
                      class: "wb-icon-button editor-tool-icon",
                      type: "button",
                      title: "查找 / 替换 (Ctrl+F)",
                      "aria-label": "查找 / 替换",
                      disabled: !canFind,
                      onClick: openFind
                    },
                    () => {
                      icon("find");
                    }
                  );
                  html.button(
                    {
                      class: "wb-button secondary small",
                      type: "button",
                      title: "重新从服务器读取当前文件",
                      disabled: !canRevert,
                      onClick: revertActive
                    },
                    () => {
                      icon("reset");
                      html.text("刷新");
                    }
                  );
                  html.button(
                    {
                      class: "wb-button primary small",
                      type: "button",
                      title: "保存 (Ctrl+S)",
                      disabled: !canSaveNow,
                      onClick: saveActive
                    },
                    () => {
                      icon("save");
                      html.text(activeDoc && activeDoc.saving ? "保存中…" : "保存");
                    }
                  );
                  html.button(
                    {
                      class: "wb-icon-button editor-delete-icon",
                      type: "button",
                      title: "删除当前文件",
                      "aria-label": "删除当前文件",
                      disabled: !canDelete,
                      onClick: deleteActive
                    },
                    () => {
                      icon("trash");
                    }
                  );
                });
              });
              html.div(
                { class: "find-bar", hidden: !state.findOpen },
                () => {
                  html.input({
                    id: "file-find-input",
                    class: "find-input",
                    type: "text",
                    placeholder: "查找…",
                    "aria-label": "查找内容",
                    value: state.findQuery,
                    onInput: function (event) {
                      state.findQuery = event.target.value;
                      refreshFindMatches(true);
                    },
                    onKeyDown: function (event) {
                      if (event.key === "Enter") {
                        event.preventDefault();
                        if (state.findMatches.length === 0) {
                          updateFindMatches(true);
                        }
                        if (state.findMatches.length > 0) {
                          selectMatch(state.findIndex + (event.shiftKey ? -1 : 1));
                        } else {
                          refresh();
                        }
                      } else if (event.key === "Escape") {
                        event.preventDefault();
                        closeFind();
                      }
                    }
                  });
                  html.span({ class: "find-count" }, findCountText);
                  html.button(
                    {
                      class: "wb-icon-button",
                      type: "button",
                      title: "上一个匹配",
                      onClick: function () {
                        if (state.findMatches.length === 0) {
                          updateFindMatches(true);
                        }
                        if (state.findMatches.length > 0) {
                          selectMatch(state.findIndex - 1);
                        } else {
                          refresh();
                        }
                      }
                    },
                    "↑"
                  );
                  html.button(
                    {
                      class: "wb-icon-button",
                      type: "button",
                      title: "下一个匹配",
                      onClick: function () {
                        if (state.findMatches.length === 0) {
                          updateFindMatches(true);
                        }
                        if (state.findMatches.length > 0) {
                          selectMatch(state.findIndex + 1);
                        } else {
                          refresh();
                        }
                      }
                    },
                    "↓"
                  );
                  html.label(
                    { class: "find-case" },
                    () => {
                      html.input({
                        type: "checkbox",
                        checked: state.findCase,
                        onChange: function (event) {
                          state.findCase = !!event.target.checked;
                          refreshFindMatches(true);
                        }
                      });
                      html.text("区分大小写");
                    }
                  );
                  html.input({
                    class: "replace-input",
                    type: "text",
                    placeholder: "替换为…",
                    "aria-label": "替换内容",
                    value: state.replaceQuery,
                    onInput: function (event) {
                      state.replaceQuery = event.target.value;
                    },
                    onKeyDown: function (event) {
                      if (event.key === "Enter") {
                        event.preventDefault();
                        replaceCurrent();
                      } else if (event.key === "Escape") {
                        event.preventDefault();
                        closeFind();
                      }
                    }
                  });
                  html.button(
                    {
                      class: "wb-button secondary small",
                      type: "button",
                      onClick: replaceCurrent
                    },
                    "替换"
                  );
                  html.button(
                    {
                      class: "wb-button secondary small",
                      type: "button",
                      onClick: replaceAll
                    },
                    "全部替换"
                  );
                  html.button(
                    {
                      class: "wb-icon-button",
                      type: "button",
                      title: "关闭查找 (Esc)",
                      "aria-label": "关闭查找",
                      onClick: closeFind
                    },
                    () => {
                      icon("close");
                    }
                  );
                }
              );
              html.div({ class: "editor-stage" }, () => {
                html.p(
                  {
                    class: "notice notice-error editor-notice",
                    hidden: !editorNoticeText
                  },
                  editorNoticeText
                );
                renderEmptyState();
                html.div(
                  { class: "binary-panel", hidden: !(activeDoc && activeDoc.binary) },
                  () => {
                    if (activeDoc && activeDoc.binary) {
                      html.div(() => {
                        html.div({ class: "binary-title" }, () => {
                          fileBadge(activeDoc.path, true);
                          html.div(() => {
                            html.h2(baseName(activeDoc.path));
                            html.p({ class: "muted" }, activeDoc.path);
                          });
                        });
                        html.div({ class: "binary-info" }, () => {
                          html.span("大小：" + formatBytes(activeDoc.file.size));
                          html.span("类型：" + (activeDoc.file.kind || "binary"));
                        });
                        html.p(
                          { class: "binary-hint" },
                          "二进制文件不支持在线文本编辑。可以通过“上传文件”替换，或使用工具栏中的删除按钮移除当前文件。"
                        );
                        html.button(
                          {
                            class: "wb-button secondary",
                            type: "button",
                            onClick: openUploadDrawer
                          },
                          "上传替换文件"
                        );
                      });
                    }
                  }
                );
                html.div({ class: "code-editor", hidden: !codeEditorVisible }, () => {
                  html.div({ class: "code-gutter", "aria-hidden": "true" }, () => {
                    html.div(
                      {
                        id: "code-gutter-inner",
                        class: "code-gutter-inner",
                        style: {
                          transform:
                            "translateY(" + -(activeDoc ? activeDoc.scrollTop || 0 : 0) + "px)"
                        }
                      },
                      () => {
                        if (codeEditorVisible) {
                          const lines = countLines(activeDoc.content);
                          for (let i = 0; i < lines; i += 1) {
                            html.div(
                              {
                                class: "gutter-line" + (i === activeLineIndex ? " active" : ""),
                                key: "gutter-" + i
                              },
                              String(i + 1)
                            );
                          }
                        }
                      }
                    );
                  });
                  html.div({ class: "code-area" }, () => {
                    html.div({
                      id: "code-active-line",
                      class: "code-active-line",
                      "aria-hidden": "true",
                      style: {
                        top:
                          16 +
                          Math.max(0, activeLineIndex) * 22 -
                          (activeDoc ? activeDoc.scrollTop || 0 : 0) +
                          "px",
                        height: "22px"
                      }
                    });
                    html.pre(
                      {
                        id: "code-highlight",
                        class: "code-highlight",
                        "aria-hidden": "true"
                      },
                      () => {
                        html.code(() => {
                          if (codeEditorVisible) {
                            highlightCode(activeDoc.content, activeDoc.language);
                          }
                          html.text("\u200b");
                        });
                      }
                    );
                    html.textarea({
                      id: "file-code-textarea",
                      class: "code-textarea",
                      spellcheck: false,
                      wrap: "off",
                      autocapitalize: "off",
                      autocomplete: "off",
                      autocorrect: "off",
                      "aria-label": "文件内容编辑器",
                      disabled: !codeEditorVisible,
                      value: editorValue,
                      onInput: function (event) {
                        markContentChanged(event.currentTarget || event.target);
                      },
                      onScroll: handleEditorScroll,
                      onKeyUp: function (event) {
                        updateCursorFromTextarea(event.currentTarget || event.target);
                        refresh();
                      },
                      onClick: function (event) {
                        updateCursorFromTextarea(event.currentTarget || event.target);
                        refresh();
                      },
                      onKeyDown: handleEditorKeyDown
                    });
                  });
                });
              });
              html.div({ class: "editor-statusbar" }, () => {
                html.div({ class: "status-group" }, () => {
                  html.span(
                    { class: "status-item status-language" },
                    status.language
                  );
                  html.span({ class: "status-item" }, status.position);
                  html.span(
                    { class: "status-item status-selection" },
                    status.selection
                  );
                  html.span({ class: "status-item" }, status.encoding);
                  html.span({ class: "status-item" }, "空格: 2");
                });
                html.div({ class: "status-group status-group-right" }, () => {
                  html.span({ class: "status-item" }, status.size);
                  html.span(
                    {
                      class: "status-item status-sha",
                      title: status.shaTitle || null
                    },
                    status.sha
                  );
                  html.span({ class: status.saveClass }, status.saveText);
                });
              });
            }
          );
        });
      }
    );
    html.div(
      {
        class: "drawer-backdrop",
        hidden: !state.uploadOpen,
        onClick: function (event) {
          if (event.target === event.currentTarget) {
            closeUploadDrawer();
          }
        },
        onKeyDown: function (event) {
          if (event.key === "Escape") {
            closeUploadDrawer();
          }
        }
      },
      () => {
        html.aside(
          {
            class: "drawer",
            role: "dialog",
            "aria-modal": "true",
            "aria-labelledby": "upload-drawer-title"
          },
          () => {
            html.div({ class: "drawer-head" }, () => {
              html.h2({ id: "upload-drawer-title" }, "上传文件");
              html.button(
                {
                  id: "upload-drawer-close",
                  class: "icon-button",
                  type: "button",
                  "aria-label": "关闭上传面板",
                  onClick: closeUploadDrawer
                },
                "×"
              );
            });
            html.section(
              { class: "drawer-content upload-card" },
              () => {
                html.p(
                  { class: "muted" },
                  "选择文件或目录后，为每个文件确认目标站点路径（最终以服务端白名单校验为准）。每块 " +
                    formatBytes(CHUNK) +
                    "，全部完成后一次提交。"
                );
                html.p(
                  { class: "muted" },
                  "切换 JS / Wasm 入口（index.js 与 index.wasm 互斥）时，请在同一上传会话中上传新入口，并把旧入口加入删除队列后一起提交。"
                );
                html.div({ class: "upload-controls" }, () => {
                  html.label(
                    { class: "field-label", for: "upload-files-input" },
                    "选择文件（可多选）"
                  );
                  html.input({
                    id: "upload-files-input",
                    type: "file",
                    multiple: true,
                    accept: "*/*",
                    disabled: state.uploading,
                    onChange: function (event) {
                      enqueueFiles(event.target.files);
                      try {
                        event.target.value = "";
                      } catch (ignored) {}
                    }
                  });
                  html.label(
                    { class: "field-label", for: "upload-dir-input" },
                    "选择目录"
                  );
                  html.input({
                    id: "upload-dir-input",
                    type: "file",
                    multiple: true,
                    webkitdirectory: true,
                    directory: true,
                    disabled: state.uploading,
                    onChange: function (event) {
                      enqueueFiles(event.target.files);
                      try {
                        event.target.value = "";
                      } catch (ignored) {}
                    }
                  });
                  html.label(
                    { class: "field-label", for: "upload-target-dir-input" },
                    "目标目录（可选，例如 public 或 lib/utils）"
                  );
                  html.input({
                    id: "upload-target-dir-input",
                    type: "text",
                    class: "upload-target-dir",
                    placeholder: "留空则使用文件名或目录相对路径",
                    value: state.uploadTargetDir,
                    onInput: function (event) {
                      state.uploadTargetDir = event.target.value;
                    }
                  });
                });
                html.h3("待上传文件");
                html.div({ class: "upload-queue" }, () => {
                  if (state.uploadItems.length === 0) {
                    html.p({ class: "muted" }, "队列为空");
                  }
                  for (let index = 0; index < state.uploadItems.length; index += 1) {
                    const item = state.uploadItems[index];
                    const percent =
                      item.file.size > 0
                        ? Math.floor(
                            (Math.min(item.progress, item.file.size) / item.file.size) * 100
                          )
                        : item.status === "done"
                          ? 100
                          : 0;
                    let statusClass = "upload-status muted";
                    if (item.status === "done") statusClass = "upload-status ok";
                    else if (item.status === "failed") statusClass = "upload-status error";
                    let statusText = item.statusText || "";
                    if (item.status === "pending") statusText = "等待上传";
                    else if (item.status === "uploading") statusText = "上传中 " + percent + "%";
                    else if (item.status === "done") statusText = "完成 100%";
                    else if (item.status === "failed") {
                      statusText = "失败：" + (item.message || "上传失败");
                    }
                    const removeVisible = !state.uploading && item.status !== "done";
                    html.div(
                      { class: "upload-row", key: "upload-row-" + index },
                      () => {
                        html.div({ class: "upload-row-info" }, () => {
                          html.span({ class: "upload-file-name mono" }, item.file.name);
                          html.span(
                            { class: "upload-file-size muted" },
                            formatBytes(item.file.size)
                          );
                        });
                        html.input({
                          type: "text",
                          class: "upload-path-input",
                          placeholder: "目标站点路径",
                          "aria-label": "目标站点路径",
                          value: item.path,
                          disabled: state.uploading || item.status === "done",
                          onInput: function (event) {
                            item.path = event.target.value;
                          }
                        });
                        html.progress({
                          class: "upload-progress",
                          max: item.file.size > 0 ? item.file.size : 1,
                          value: Math.min(item.progress, item.file.size)
                        });
                        html.span({ class: statusClass }, statusText);
                        if (removeVisible) {
                          html.button(
                            {
                              class: "secondary small",
                              type: "button",
                              onClick: function () {
                                const at = state.uploadItems.indexOf(item);
                                if (at >= 0) {
                                  state.uploadItems.splice(at, 1);
                                  refresh();
                                }
                              }
                            },
                            "移除"
                          );
                        }
                      }
                    );
                  }
                });
                html.h3("随本次上传删除已有文件（可选）");
                html.div({ class: "upload-delete-row" }, () => {
                  html.input({
                    type: "text",
                    class: "upload-delete-path",
                    placeholder: "已有文件路径，例如 public/old.css",
                    "aria-label": "待删除文件路径",
                    value: state.deletePathInput,
                    onInput: function (event) {
                      state.deletePathInput = event.target.value;
                    }
                  });
                  html.button(
                    {
                      class: "secondary small",
                      type: "button",
                      disabled: addDeleteDisabled,
                      onClick: addDeletePath
                    },
                    "加入删除队列"
                  );
                });
                html.div({ class: "delete-queue" }, () => {
                  if (state.deleteItems.length === 0) {
                    html.p({ class: "muted" }, "无待删除文件");
                  }
                  for (let index = 0; index < state.deleteItems.length; index += 1) {
                    const item = state.deleteItems[index];
                    let statusText = "等待提交删除";
                    let statusClass = "upload-status muted";
                    if (item.status === "submitted") {
                      statusText = "已加入本次提交";
                      statusClass = "upload-status ok";
                    } else if (item.status === "failed") {
                      statusText = "失败：" + (item.message || "删除失败");
                      statusClass = "upload-status error";
                    }
                    const removeVisible = !state.uploading && state.uploadId === null;
                    html.div(
                      { class: "upload-row delete-row", key: "delete-row-" + index },
                      () => {
                        html.span({ class: "upload-file-name mono" }, item.path);
                        html.span({ class: statusClass }, statusText);
                        if (removeVisible) {
                          html.button(
                            {
                              class: "secondary small",
                              type: "button",
                              onClick: function () {
                                const at = state.deleteItems.indexOf(item);
                                if (at >= 0) {
                                  state.deleteItems.splice(at, 1);
                                  refresh();
                                }
                              }
                            },
                            "移除"
                          );
                        }
                      }
                    );
                  }
                });
                html.div({ class: "actions upload-actions" }, () => {
                  html.button(
                    {
                      type: "button",
                      disabled: startDisabled,
                      onClick: startUpload
                    },
                    "开始上传"
                  );
                  html.button(
                    {
                      class: "secondary",
                      type: "button",
                      disabled: abortDisabled,
                      onClick: abortUpload
                    },
                    "中止上传"
                  );
                  html.button(
                    {
                      class: "secondary",
                      type: "button",
                      disabled: clearQueueDisabled,
                      onClick: function () {
                        if (state.uploading || state.uploadId !== null) return;
                        state.uploadItems = [];
                        state.deleteItems = [];
                        refresh();
                      }
                    },
                    "清空队列"
                  );
                });
              }
            );
          }
        );
      }
    );
  });
}
