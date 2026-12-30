(function () {
  "use strict";

  var CHUNK = 512 * 1024;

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

  function formatBytes(value) {
    var size = typeof value === "number" && isFinite(value) ? value : 0;
    if (size < 1024) {
      return String(size) + " B";
    }
    if (size < 1024 * 1024) {
      return (size / 1024).toFixed(1) + " KiB";
    }
    return (size / (1024 * 1024)).toFixed(2) + " MiB";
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

  function apiGet(path) {
    return window.TesseraAdmin.api(path, { method: "GET" });
  }

  function apiPost(path, body) {
    return window.TesseraAdmin.api(path, { method: "POST", body: body });
  }

  function groupFiles(files) {
    var map = Object.create(null);
    var dirs = [];
    for (var i = 0; i < files.length; i++) {
      var file = files[i];
      if (!file || typeof file.path !== "string") {
        continue;
      }
      var slash = file.path.lastIndexOf("/");
      var dir = slash >= 0 ? file.path.slice(0, slash) : "";
      if (!map[dir]) {
        map[dir] = [];
        dirs.push(dir);
      }
      map[dir].push(file);
    }
    dirs.sort(function (a, b) {
      if (a === b) {
        return 0;
      }
      if (a === "") {
        return -1;
      }
      if (b === "") {
        return 1;
      }
      return a < b ? -1 : 1;
    });
    var groups = [];
    for (var d = 0; d < dirs.length; d++) {
      var list = map[dirs[d]].slice();
      list.sort(function (a, b) {
        return a.path < b.path ? -1 : a.path > b.path ? 1 : 0;
      });
      groups.push({ dir: dirs[d], files: list });
    }
    return groups;
  }

  function baseName(path) {
    var slash = path.lastIndexOf("/");
    return slash >= 0 ? path.slice(slash + 1) : path;
  }

  function render(root, siteId) {
    if (!root) {
      return;
    }
    clear(root);
    var encodedSite = encodeURIComponent(siteId);
    var messages = createMessages();

    var head = el("div", "page-head");
    var headCopy = el("div", "page-head-main");
    headCopy.appendChild(el("p", "eyebrow", "源码管理"));
    headCopy.appendChild(el("h1", null, "源码管理：" + siteId));
    headCopy.appendChild(
      el("p", "page-sub", "浏览并编辑文本文件，或通过分块上传替换源码与二进制入口。")
    );
    var back = el("a", "back-link", "← 返回站点列表");
    back.href = "#/sites";
    var configLink = el("a", "button-link secondary", "站点配置");
    configLink.href = "#/sites/" + encodedSite + "/config";
    var uploadButton = el("button", null, "上传 / 删除文件");
    uploadButton.type = "button";
    head.appendChild(headCopy);
    head.appendChild(back);
    head.appendChild(configLink);
    head.appendChild(uploadButton);
    root.appendChild(head);
    root.appendChild(messages.element);

    var state = {
      files: [],
      selectedPath: null,
      currentSha: null,
      editorEditable: false,
      deleteEnabled: false,
      loadToken: 0
    };

    var layout = el("div", "file-manager-grid");

    // File tree panel
    var treeCard = el("section", "card file-tree-card");
    var treeTitle = el("h2", null, "站点文件");
    var tree = el("div", "file-tree");
    var treeEmpty = el("p", "muted", "加载中…");
    tree.appendChild(treeEmpty);
    var newFileRow = el("div", "new-file-row");
    var newPathInput = createInput("text", "new-file-path", "新建文本文件路径，例如 lib/new.js");
    newPathInput.setAttribute("aria-label", "新建文本文件路径");
    var newFileButton = el("button", "secondary small", "新建文本文件");
    newFileButton.type = "button";
    newFileRow.appendChild(newPathInput);
    newFileRow.appendChild(newFileButton);
    treeCard.appendChild(treeTitle);
    treeCard.appendChild(tree);
    treeCard.appendChild(newFileRow);

    // Editor panel
    var editorCard = el("section", "card editor-card");
    var editorTitle = el("h2", null, "文件编辑器");
    var editorPath = el("p", "editor-path mono muted", "请选择左侧文件");
    var editorMeta = el("p", "editor-meta muted");
    var editorNotice = el("p", "notice notice-error editor-notice");
    editorNotice.hidden = true;
    var textarea = document.createElement("textarea");
    textarea.className = "code-input editor-textarea";
    textarea.rows = 22;
    textarea.spellcheck = false;
    textarea.disabled = true;
    var editorActions = el("div", "actions editor-actions");
    var saveButton = el("button", null, "保存");
    saveButton.type = "button";
    saveButton.disabled = true;
    var deleteButton = el("button", "danger", "删除");
    deleteButton.type = "button";
    deleteButton.disabled = true;
    var refreshButton = el("button", "secondary", "刷新");
    refreshButton.type = "button";
    editorActions.appendChild(saveButton);
    editorActions.appendChild(deleteButton);
    editorActions.appendChild(refreshButton);
    editorCard.appendChild(editorTitle);
    editorCard.appendChild(editorPath);
    editorCard.appendChild(editorMeta);
    editorCard.appendChild(editorNotice);
    editorCard.appendChild(textarea);
    editorCard.appendChild(editorActions);

    layout.appendChild(treeCard);
    layout.appendChild(editorCard);

    // Upload drawer
    var uploadCard = el("section", "drawer-content upload-card");
    var uploadHint = el(
      "p",
      "muted",
      "选择文件或目录后，为每个文件确认目标站点路径（最终以服务端白名单校验为准）。每块 " +
        formatBytes(CHUNK) +
        "，全部完成后一次提交。"
    );
    uploadCard.appendChild(uploadHint);
    uploadCard.appendChild(
      el(
        "p",
        "muted",
        "切换 JS / Wasm 入口（index.js 与 index.wasm 互斥）时，请在同一上传会话中上传新入口，并把旧入口加入删除队列后一起提交。"
      )
    );

    var uploadControls = el("div", "upload-controls");
    var filesLabel = el("label", "field-label", "选择文件（可多选）");
    var filesInput = document.createElement("input");
    filesInput.type = "file";
    filesInput.multiple = true;
    filesInput.accept = "*/*";
    filesLabel.setAttribute("for", "upload-files-input");
    filesInput.id = "upload-files-input";
    uploadControls.appendChild(filesLabel);
    uploadControls.appendChild(filesInput);

    var dirLabel = el("label", "field-label", "选择目录");
    var dirInput = document.createElement("input");
    dirInput.type = "file";
    dirInput.multiple = true;
    dirInput.setAttribute("webkitdirectory", "");
    dirInput.setAttribute("directory", "");
    dirLabel.setAttribute("for", "upload-dir-input");
    dirInput.id = "upload-dir-input";
    uploadControls.appendChild(dirLabel);
    uploadControls.appendChild(dirInput);

    var targetLabel = el("label", "field-label", "目标目录（可选，例如 public 或 lib/utils）");
    var targetDirInput = createInput("text", "upload-target-dir", "留空则使用文件名或目录相对路径");
    targetLabel.setAttribute("for", "upload-target-dir-input");
    targetDirInput.id = "upload-target-dir-input";
    uploadControls.appendChild(targetLabel);
    uploadControls.appendChild(targetDirInput);
    uploadCard.appendChild(uploadControls);

    var queueTitle = el("h3", null, "待上传文件");
    var queueBox = el("div", "upload-queue");
    var emptyQueue = el("p", "muted", "队列为空");
    queueBox.appendChild(emptyQueue);
    uploadCard.appendChild(queueTitle);
    uploadCard.appendChild(queueBox);

    var deleteTitle = el("h3", null, "待删除文件（随本次上传一起提交）");
    var deleteRow = el("div", "upload-delete-row");
    var deletePathInput = createInput(
      "text",
      "upload-delete-path",
      "已有文件路径，例如 public/old.css"
    );
    deletePathInput.setAttribute("aria-label", "待删除文件路径");
    var addDeleteButton = el("button", "secondary small", "加入删除队列");
    addDeleteButton.type = "button";
    deleteRow.appendChild(deletePathInput);
    deleteRow.appendChild(addDeleteButton);
    var deleteQueueBox = el("div", "delete-queue");
    uploadCard.appendChild(deleteTitle);
    uploadCard.appendChild(deleteRow);
    uploadCard.appendChild(deleteQueueBox);

    var uploadActions = el("div", "actions upload-actions");
    var startButton = el("button", null, "开始上传");
    startButton.type = "button";
    var abortButton = el("button", "secondary", "中止上传");
    abortButton.type = "button";
    abortButton.disabled = true;
    var clearQueueButton = el("button", "secondary", "清空队列");
    clearQueueButton.type = "button";
    uploadActions.appendChild(startButton);
    uploadActions.appendChild(abortButton);
    uploadActions.appendChild(clearQueueButton);
    uploadCard.appendChild(uploadActions);

    root.appendChild(layout);

    var uploadOverlay = el("div", "drawer-backdrop");
    uploadOverlay.hidden = true;
    var uploadDrawer = el("aside", "drawer");
    uploadDrawer.setAttribute("role", "dialog");
    uploadDrawer.setAttribute("aria-modal", "true");
    uploadDrawer.setAttribute("aria-labelledby", "upload-drawer-title");
    var drawerHead = el("div", "drawer-head");
    var drawerTitle = el("h2", null, "上传与删除文件");
    drawerTitle.id = "upload-drawer-title";
    var drawerClose = el("button", "icon-button", "×");
    drawerClose.type = "button";
    drawerClose.setAttribute("aria-label", "关闭上传面板");
    drawerHead.appendChild(drawerTitle);
    drawerHead.appendChild(drawerClose);
    uploadDrawer.appendChild(drawerHead);
    uploadDrawer.appendChild(uploadCard);
    uploadOverlay.appendChild(uploadDrawer);
    root.appendChild(uploadOverlay);

    function openUploadDrawer() {
      uploadOverlay.hidden = false;
      document.body.classList.add("drawer-open");
      drawerClose.focus();
    }

    function closeUploadDrawer() {
      uploadOverlay.hidden = true;
      document.body.classList.remove("drawer-open");
    }

    uploadButton.addEventListener("click", openUploadDrawer);
    drawerClose.addEventListener("click", closeUploadDrawer);
    uploadOverlay.addEventListener("click", function (event) {
      if (event.target === uploadOverlay) {
        closeUploadDrawer();
      }
    });
    uploadOverlay.addEventListener("keydown", function (event) {
      if (event.key === "Escape") {
        closeUploadDrawer();
      }
    });

    var uploadItems = [];
    var deleteItems = [];
    var uploadId = null;
    var uploading = false;

    function updateEditorButtons() {
      var editable = state.editorEditable && state.selectedPath !== null;
      saveButton.disabled = !editable || uploading;
      textarea.disabled = !editable;
      deleteButton.disabled = state.selectedPath === null || !state.deleteEnabled;
    }

    function renderTree() {
      clear(tree);
      if (state.files.length === 0) {
        tree.appendChild(el("p", "muted", "站点暂无可列出的文件"));
        return;
      }
      var groups = groupFiles(state.files);
      for (var g = 0; g < groups.length; g++) {
        var group = el("div", "tree-group");
        var groupDir = groups[g].dir;
        group.appendChild(el("div", "tree-dir mono", groupDir === "" ? "/" : groupDir));
        var list = el("div", "tree-files");
        for (var i = 0; i < groups[g].files.length; i++) {
          (function (file) {
            var button = el(
              "button",
              "tree-item" + (state.selectedPath === file.path ? " active" : ""),
              null
            );
            button.type = "button";
            button.title = file.path;
            var name = el("span", "tree-item-name mono", baseName(file.path));
            var meta = el("span", "tree-item-meta muted", formatBytes(file.size));
            if (file.editable === false) {
              var badge = el("span", "badge badge-bad", "二进制");
              button.appendChild(badge);
            }
            button.appendChild(name);
            button.appendChild(meta);
            button.addEventListener("click", function () {
              selectFile(file);
            });
            list.appendChild(button);
          })(groups[g].files[i]);
        }
        group.appendChild(list);
        tree.appendChild(group);
      }
    }

    function refreshFiles() {
      return apiGet("/api/files?site_id=" + encodedSite)
        .then(function (data) {
          state.files = data && Array.isArray(data.files) ? data.files : [];
          renderTree();
        })
        .catch(function (err) {
          clear(tree);
          tree.appendChild(el("p", "error", formatError(err)));
          messages.show("error", "无法加载文件列表：" + formatError(err));
        });
    }

    function resetEditor() {
      state.loadToken += 1;
      state.selectedPath = null;
      state.currentSha = null;
      state.editorEditable = false;
      state.deleteEnabled = false;
      editorPath.textContent = "请选择左侧文件";
      editorMeta.textContent = "";
      editorNotice.hidden = true;
      editorNotice.textContent = "";
      textarea.value = "";
      textarea.disabled = true;
      saveButton.disabled = true;
      deleteButton.disabled = true;
      renderTree();
    }

    function selectFile(file) {
      state.loadToken += 1;
      var token = state.loadToken;
      state.selectedPath = file.path;
      state.currentSha = null;
      state.editorEditable = false;
      state.deleteEnabled = false;
      renderTree();
      editorPath.textContent = file.path;
      editorMeta.textContent = "大小：" + formatBytes(file.size);
      editorNotice.hidden = true;
      editorNotice.textContent = "";
      textarea.value = "";
      textarea.disabled = true;
      saveButton.disabled = true;
      deleteButton.disabled = true;

      if (file.editable === false) {
        editorNotice.textContent = "仅支持上传替换/删除";
        editorNotice.hidden = false;
        editorMeta.textContent = "大小：" + formatBytes(file.size) + "（二进制文件）";
        state.deleteEnabled = true;
        deleteButton.disabled = false;
        return;
      }

      apiGet(
        "/api/file?site_id=" +
          encodedSite +
          "&path=" +
          encodeURIComponent(file.path)
      )
        .then(function (data) {
          if (token !== state.loadToken) {
            return;
          }
          state.selectedPath = typeof data.path === "string" ? data.path : file.path;
          state.currentSha = typeof data.sha256 === "string" ? data.sha256 : null;
          state.editorEditable = true;
          state.deleteEnabled = true;
          textarea.value = typeof data.content === "string" ? data.content : "";
          textarea.disabled = false;
          editorPath.textContent = state.selectedPath;
          editorMeta.textContent =
            "大小：" + formatBytes(file.size) + "  SHA-256：" + (state.currentSha || "—");
          saveButton.disabled = false;
          deleteButton.disabled = false;
        })
        .catch(function (err) {
          if (token !== state.loadToken) {
            return;
          }
          editorNotice.textContent = formatError(err);
          editorNotice.hidden = false;
          messages.show("error", "读取文件失败：" + formatError(err));
        });
    }

    saveButton.addEventListener("click", function () {
      if (!state.selectedPath || !state.editorEditable) {
        return;
      }
      var path = state.selectedPath;
      var body = {
        site_id: siteId,
        path: path,
        content: textarea.value
      };
      if (state.currentSha !== null) {
        body.expected_sha256 = state.currentSha;
      }
      saveButton.disabled = true;
      apiPost("/api/file/save", body)
        .then(function (data) {
          if (state.selectedPath === path) {
            if (data && typeof data.sha256 === "string") {
              state.currentSha = data.sha256;
              editorMeta.textContent =
                "大小：" + formatBytes(textarea.value.length) + "  SHA-256：" + state.currentSha;
            }
            deleteButton.disabled = false;
          }
          messages.show("success", "已保存：" + path);
          return refreshFiles();
        })
        .catch(function (err) {
          messages.show("error", "保存失败：" + formatError(err));
        })
        .then(function () {
          updateEditorButtons();
        });
    });

    deleteButton.addEventListener("click", function () {
      if (!state.selectedPath) {
        return;
      }
      var path = state.selectedPath;
      if (!window.confirm("确认删除文件 " + path + " ？此操作会立即生效。")) {
        return;
      }
      var body = {
        site_id: siteId,
        path: path,
        expected_sha256: state.currentSha
      };
      deleteButton.disabled = true;
      apiPost("/api/file/delete", body)
        .then(function () {
          messages.show("success", "已删除：" + path);
          resetEditor();
          return refreshFiles();
        })
        .catch(function (err) {
          messages.show("error", "删除失败：" + formatError(err));
          deleteButton.disabled = state.selectedPath === null || !state.deleteEnabled;
        });
    });

    refreshButton.addEventListener("click", function () {
      messages.clear();
      var openPath = state.selectedPath;
      var reloadOpen = openPath !== null && state.editorEditable;
      refreshFiles().then(function () {
        if (!reloadOpen || state.selectedPath !== openPath) {
          return;
        }
        for (var i = 0; i < state.files.length; i++) {
          if (state.files[i].path === openPath) {
            selectFile(state.files[i]);
            return;
          }
        }
        if (state.selectedPath === openPath) {
          resetEditor();
          messages.show("error", "文件已不存在：" + openPath);
        }
      });
    });

    newFileButton.addEventListener("click", function () {
      var path = newPathInput.value.trim();
      if (!path) {
        messages.show("error", "请输入新建文本文件路径");
        return;
      }
      state.loadToken += 1;
      state.selectedPath = path;
      state.currentSha = null;
      state.editorEditable = true;
      state.deleteEnabled = false;
      renderTree();
      editorPath.textContent = path;
      editorMeta.textContent = "新文本文件（尚未保存）";
      editorNotice.hidden = true;
      editorNotice.textContent = "";
      textarea.value = "";
      textarea.disabled = false;
      saveButton.disabled = false;
      deleteButton.disabled = true;
      textarea.focus();
    });

    function updateUploadControls() {
      var pendingCount = 0;
      for (var i = 0; i < uploadItems.length; i++) {
        if (uploadItems[i].status !== "done") {
          pendingCount += 1;
        }
      }
      var deletePending = 0;
      for (var d = 0; d < deleteItems.length; d++) {
        if (deleteItems[d].status !== "submitted") {
          deletePending += 1;
        }
      }
      startButton.disabled =
        uploading ||
        uploadId !== null ||
        (pendingCount === 0 && deletePending === 0);
      abortButton.disabled = uploading || uploadId === null;
      clearQueueButton.disabled = uploading || uploadId !== null;
      filesInput.disabled = uploading;
      dirInput.disabled = uploading;
      addDeleteButton.disabled = uploading || uploadId !== null;
      updateEditorButtons();
    }

    function renderQueue() {
      clear(queueBox);
      if (uploadItems.length === 0) {
        queueBox.appendChild(el("p", "muted", "队列为空"));
      }
      for (var i = 0; i < uploadItems.length; i++) {
        (function (item) {
          var row = el("div", "upload-row");
          var info = el("div", "upload-row-info");
          var name = el("span", "upload-file-name mono", item.file.name);
          var size = el("span", "upload-file-size muted", formatBytes(item.file.size));
          info.appendChild(name);
          info.appendChild(size);
          row.appendChild(info);

          var pathInput = createInput("text", "upload-path-input", "目标站点路径");
          pathInput.setAttribute("aria-label", "目标站点路径");
          pathInput.value = item.path;
          pathInput.disabled = uploading || item.status === "done";
          pathInput.addEventListener("input", function () {
            item.path = pathInput.value;
          });
          row.appendChild(pathInput);

          var progress = document.createElement("progress");
          progress.className = "upload-progress";
          progress.max = item.file.size > 0 ? item.file.size : 1;
          progress.value = Math.min(item.progress, item.file.size);
          row.appendChild(progress);

          var percent = item.file.size > 0
            ? Math.floor((Math.min(item.progress, item.file.size) / item.file.size) * 100)
            : (item.status === "done" ? 100 : 0);
          var statusClass = "upload-status muted";
          if (item.status === "done") {
            statusClass = "upload-status ok";
          } else if (item.status === "failed") {
            statusClass = "upload-status error";
          }
          var statusText = item.statusText || "";
          if (item.status === "pending") {
            statusText = "等待上传";
          } else if (item.status === "uploading") {
            statusText = "上传中 " + percent + "%";
          } else if (item.status === "done") {
            statusText = "完成 100%";
          } else if (item.status === "failed") {
            statusText = "失败：" + (item.message || "上传失败");
          }
          var status = el("span", statusClass, statusText);
          row.appendChild(status);

          if (!uploading && item.status !== "done") {
            var removeButton = el("button", "secondary small", "移除");
            removeButton.type = "button";
            removeButton.addEventListener("click", function () {
              var index = uploadItems.indexOf(item);
              if (index >= 0) {
                uploadItems.splice(index, 1);
                renderQueue();
                updateUploadControls();
              }
            });
            row.appendChild(removeButton);
          }
          queueBox.appendChild(row);
        })(uploadItems[i]);
      }
      updateUploadControls();
    }

    function renderDeleteQueue() {
      clear(deleteQueueBox);
      if (deleteItems.length === 0) {
        deleteQueueBox.appendChild(el("p", "muted", "无待删除文件"));
        return;
      }
      for (var i = 0; i < deleteItems.length; i++) {
        (function (item) {
          var row = el("div", "upload-row delete-row");
          var path = el("span", "upload-file-name mono", item.path);
          row.appendChild(path);
          var statusText = "等待提交删除";
          var statusClass = "upload-status muted";
          if (item.status === "submitted") {
            statusText = "已加入本次提交";
            statusClass = "upload-status ok";
          } else if (item.status === "failed") {
            statusText = "失败：" + (item.message || "删除失败");
            statusClass = "upload-status error";
          }
          row.appendChild(el("span", statusClass, statusText));
          if (!uploading && uploadId === null) {
            var removeButton = el("button", "secondary small", "移除");
            removeButton.type = "button";
            removeButton.addEventListener("click", function () {
              var index = deleteItems.indexOf(item);
              if (index >= 0) {
                deleteItems.splice(index, 1);
                renderDeleteQueue();
                updateUploadControls();
              }
            });
            row.appendChild(removeButton);
          }
          deleteQueueBox.appendChild(row);
        })(deleteItems[i]);
      }
      updateUploadControls();
    }

    function enqueueFiles(fileList) {
      if (!fileList || fileList.length === 0) {
        return;
      }
      var targetDir = targetDirInput.value.trim().replace(/^\/+|\/+$/g, "");
      for (var i = 0; i < fileList.length; i++) {
        var file = fileList[i];
        var relative =
          file.webkitRelativePath && file.webkitRelativePath.length > 0
            ? file.webkitRelativePath
            : file.name;
        var path = targetDir ? targetDir + "/" + relative : relative;
        var inDeleteQueue = false;
        for (var d = 0; d < deleteItems.length; d++) {
          if (deleteItems[d].path === path) {
            inDeleteQueue = true;
            break;
          }
        }
        if (inDeleteQueue) {
          messages.show("error", "路径已在删除队列中，不能同时上传：" + path);
          continue;
        }
        uploadItems.push({
          file: file,
          path: path,
          progress: 0,
          status: "pending",
          statusText: "",
          message: ""
        });
      }
      renderQueue();
    }

    filesInput.addEventListener("change", function () {
      enqueueFiles(filesInput.files);
      filesInput.value = "";
    });

    dirInput.addEventListener("change", function () {
      enqueueFiles(dirInput.files);
      dirInput.value = "";
    });

    clearQueueButton.addEventListener("click", function () {
      if (uploading || uploadId !== null) {
        return;
      }
      uploadItems = [];
      deleteItems = [];
      renderQueue();
      renderDeleteQueue();
    });

    addDeleteButton.addEventListener("click", function () {
      var path = deletePathInput.value.trim();
      if (!path) {
        messages.show("error", "请输入待删除文件路径");
        return;
      }
      for (var i = 0; i < deleteItems.length; i++) {
        if (deleteItems[i].path === path) {
          messages.show("error", "该路径已在删除队列中");
          return;
        }
      }
      for (var u = 0; u < uploadItems.length; u++) {
        if (String(uploadItems[u].path || "").trim() === path) {
          messages.show("error", "该路径在上传队列中，不能同时删除");
          return;
        }
      }
      if (!window.confirm("确认将删除 " + path + " 加入队列？将在提交上传时一起生效。")) {
        return;
      }
      deleteItems.push({ path: path, status: "pending", message: "" });
      deletePathInput.value = "";
      messages.clear();
      renderDeleteQueue();
    });

    function bytesToBase64(bytes) {
      var binary = "";
      var step = 0x8000;
      for (var offset = 0; offset < bytes.length; offset += step) {
        var slice = bytes.subarray(offset, Math.min(offset + step, bytes.length));
        binary += String.fromCharCode.apply(null, slice);
      }
      return btoa(binary);
    }

    function sendChunks(item, start) {
      if (start >= item.file.size) {
        return Promise.resolve();
      }
      var end = Math.min(start + CHUNK, item.file.size);
      return item.file.slice(start, end).arrayBuffer().then(function (buffer) {
          var bytes = new Uint8Array(buffer);
          var encoded = bytesToBase64(bytes);
          return apiPost("/api/upload/chunk", {
            upload_id: uploadId,
            path: item.path,
            offset: start,
            data_base64: encoded
          }).then(function (data) {
            var next = data && typeof data.offset === "number" ? data.offset : -1;
            if (next !== end) {
              var mismatch = new Error("服务端上传偏移不匹配");
              mismatch.code = "upload_incomplete";
              throw mismatch;
            }
            item.progress = next;
            item.statusText = "上传中";
            renderQueue();
            return sendChunks(item, next);
          });
        });
    }

    function processFile(item) {
      item.path = String(item.path || "").trim();
      if (!item.path) {
        item.status = "failed";
        item.message = "路径不能为空";
        renderQueue();
        return Promise.reject(new Error("路径不能为空"));
      }
      item.status = "uploading";
      item.progress = 0;
      item.statusText = "上传中";
      renderQueue();
      return apiPost("/api/upload/add-file", {
        upload_id: uploadId,
        path: item.path,
        size: item.file.size
      })
        .then(function () {
          return sendChunks(item, 0);
        })
        .then(function () {
          return apiPost("/api/upload/finish-file", {
            upload_id: uploadId,
            path: item.path
          });
        })
        .then(function () {
          item.status = "done";
          item.progress = item.file.size;
          item.statusText = "完成";
          renderQueue();
        })
        .catch(function (err) {
          item.status = "failed";
          item.message = formatError(err);
          renderQueue();
          throw err;
        });
    }

    function processDelete(item) {
      item.status = "pending";
      item.message = "";
      renderDeleteQueue();
      return apiPost("/api/upload/delete-path", {
        upload_id: uploadId,
        path: item.path
      })
        .then(function () {
          item.status = "submitted";
          renderDeleteQueue();
        })
        .catch(function (err) {
          item.status = "failed";
          item.message = formatError(err);
          renderDeleteQueue();
          throw err;
        });
    }

    startButton.addEventListener("click", function () {
      if (uploading || uploadId !== null) {
        return;
      }
      if (uploadItems.length === 0 && deleteItems.length === 0) {
        messages.show("error", "上传队列为空");
        return;
      }
      for (var i = 0; i < uploadItems.length; i++) {
        uploadItems[i].path = String(uploadItems[i].path || "").trim();
        if (!uploadItems[i].path) {
          messages.show("error", "请为每个文件填写目标站点路径");
          return;
        }
        for (var d = 0; d < deleteItems.length; d++) {
          if (deleteItems[d].path === uploadItems[i].path) {
            messages.show("error", "同一路径不能同时上传和删除：" + uploadItems[i].path);
            return;
          }
        }
      }
      uploading = true;
      updateUploadControls();
      messages.clear();
      apiPost("/api/upload/begin", { site_id: siteId })
        .then(function (data) {
          uploadId = data && typeof data.upload_id === "string" ? data.upload_id : null;
          if (!uploadId) {
            var missing = new Error("服务端未返回 upload_id");
            missing.code = "invalid_argument";
            throw missing;
          }
          renderQueue();
          renderDeleteQueue();
          var chain = Promise.resolve();
          for (var d = 0; d < deleteItems.length; d++) {
            (function (item) {
              chain = chain.then(function () {
                return processDelete(item);
              });
            })(deleteItems[d]);
          }
          for (var f = 0; f < uploadItems.length; f++) {
            (function (item) {
              chain = chain.then(function () {
                return processFile(item);
              });
            })(uploadItems[f]);
          }
          return chain.then(function () {
            return apiPost("/api/upload/commit", { upload_id: uploadId });
          });
        })
        .then(function () {
          messages.show("success", "上传已提交，站点文件已更新");
          uploadId = null;
          uploadItems = [];
          deleteItems = [];
          uploading = false;
          renderQueue();
          renderDeleteQueue();
          closeUploadDrawer();
          return refreshFiles();
        })
        .catch(function (err) {
          uploading = false;
          var suffix = uploadId !== null ? "；可点击“中止上传”清理本次会话" : "";
          messages.show("error", "上传失败：" + formatError(err) + suffix);
          renderQueue();
          renderDeleteQueue();
        });
    });

    function clearLocalUploadSession(message) {
      uploadId = null;
      messages.show("success", message);
      for (var i = 0; i < uploadItems.length; i++) {
        uploadItems[i].status = "pending";
        uploadItems[i].statusText = "";
        uploadItems[i].message = "";
        uploadItems[i].progress = 0;
      }
      for (var d = 0; d < deleteItems.length; d++) {
        deleteItems[d].status = "pending";
        deleteItems[d].message = "";
      }
      renderQueue();
      renderDeleteQueue();
    }

    abortButton.addEventListener("click", function () {
      if (uploadId === null || uploading) {
        return;
      }
      var id = uploadId;
      abortButton.disabled = true;
      apiPost("/api/upload/abort", { upload_id: id })
        .then(function () {
          clearLocalUploadSession("已中止上传会话");
        })
        .catch(function (err) {
          if (err && err.code === "not_found") {
            clearLocalUploadSession("上传会话已失效，已清理本地队列状态");
            return;
          }
          messages.show("error", "中止失败：" + formatError(err));
          updateUploadControls();
        });
    });

    renderQueue();
    renderDeleteQueue();
    refreshFiles();

    return {
      refresh: refreshFiles
    };
  }

  window.TesseraAdminFiles = { render: render };
})();
