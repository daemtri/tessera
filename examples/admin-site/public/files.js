(function () {
  "use strict";

  var CHUNK = 512 * 1024;
  var INDENT = "  ";
  var ICONS = {
    chevron: '<path d="M9 6l6 6-6 6"/>',
    folder: '<path d="M3.5 7.5A2.5 2.5 0 0 1 6 5h3.2l2 2H18a2.5 2.5 0 0 1 2.5 2.5v7A2.5 2.5 0 0 1 18 19H6a2.5 2.5 0 0 1-2.5-2.5z"/>',
    folderOpen: '<path d="M3.5 8A2.5 2.5 0 0 1 6 5.5h3.2l2 2H18a2.5 2.5 0 0 1 2.5 2.5v.5"/><path d="M4.2 10h17l-1.8 7.2A2 2 0 0 1 17.5 19h-11a2 2 0 0 1-2-1.6z"/>',
    search: '<circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    refresh: '<path d="M20 11a8 8 0 1 0 1.8 6"/><path d="M20 4v7h-7"/>',
    upload: '<path d="M12 16V4"/><path d="M7 9l5-5 5 5"/><path d="M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3"/>',
    save: '<path d="M5 3h11l3 3v15H5z"/><path d="M8 3v6h8V3"/><path d="M8 21v-7h8v7"/>',
    trash: '<path d="M4 7h16"/><path d="M9 7V4h6v3"/><path d="M7 7l1 13h8l1-13"/><path d="M10 11v5M14 11v5"/>',
    find: '<circle cx="10.5" cy="10.5" r="5.5"/><path d="M15 15l5 5"/>',
    reset: '<path d="M4 12a8 8 0 1 1 2.3 5.6"/><path d="M4 5v7h7"/>',
    close: '<path d="M6 6l12 12M18 6L6 18"/>',
    collapse: '<path d="M7 9l5-5 5 5"/><path d="M7 15l5 5 5-5"/>',
    fileRoot: '<path d="M4 7.5A2.5 2.5 0 0 1 6.5 5h4l2 2h5A2.5 2.5 0 0 1 20 9.5v7a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5z"/><path d="M8 12h8M8 15h5"/>',
    keyboard: '<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01M10.5 10h.01M14 10h.01M17.5 10h.01M7 14h10"/>'
  };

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

  function createIcon(name, className) {
    var icon = el("span", "icon" + (className ? " " + className : ""));
    icon.setAttribute("aria-hidden", "true");
    icon.innerHTML =
      '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' +
      (ICONS[name] || "") +
      "</svg>";
    return icon;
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

  function baseName(path) {
    var slash = path.lastIndexOf("/");
    return slash >= 0 ? path.slice(slash + 1) : path;
  }

  function dirName(path) {
    var slash = path.lastIndexOf("/");
    return slash >= 0 ? path.slice(0, slash) : "";
  }

  function escapeHtml(value) {
    return String(value)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function tokenSpan(className, text) {
    return '<span class="' + className + '">' + escapeHtml(text) + "</span>";
  }

  function languageFor(path) {
    var name = baseName(path).toLowerCase();
    var dot = name.lastIndexOf(".");
    var ext = dot >= 0 ? name.slice(dot + 1) : "";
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

  function fileBadge(path, binary) {
    var name = baseName(path).toLowerCase();
    var dot = name.lastIndexOf(".");
    var ext = dot >= 0 ? name.slice(dot + 1) : "";
    var label = "TXT";
    var kind = "text";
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
    } else if (ext === "png" || ext === "jpg" || ext === "jpeg" || ext === "gif" || ext === "webp" || ext === "svg" || ext === "ico") {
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
    var badge = el("span", "file-badge file-badge-" + kind, label);
    badge.setAttribute("aria-hidden", "true");
    return badge;
  }

  function highlightJs(code, jsonMode) {
    var out = [];
    var i = 0;
    var n = code.length;
    var keywords = jsonMode
      ? { "true": true, "false": true, "null": true }
      : {
          "async": true, "await": true, "break": true, "case": true,
          "catch": true, "class": true, "const": true, "continue": true,
          "default": true, "delete": true, "do": true, "else": true,
          "export": true, "extends": true, "finally": true, "for": true,
          "from": true, "function": true, "get": true, "if": true,
          "import": true, "in": true, "instanceof": true, "let": true,
          "new": true, "of": true, "return": true, "set": true,
          "static": true, "super": true, "switch": true, "this": true,
          "throw": true, "try": true, "typeof": true, "var": true,
          "void": true, "while": true, "with": true, "yield": true,
          "true": true, "false": true, "null": true, "undefined": true
        };
    var builtins = {
      "Array": true, "Boolean": true, "Date": true, "Error": true,
      "JSON": true, "Map": true, "Math": true, "Number": true,
      "Object": true, "Promise": true, "RegExp": true, "Set": true,
      "String": true, "Symbol": true, "app": true, "console": true,
      "globalThis": true, "module": true, "exports": true,
      "process": true, "require": true, "window": true, "document": true
    };
    while (i < n) {
      var ch = code.charAt(i);
      if (/\s/.test(ch)) {
        out.push(ch);
        i += 1;
        continue;
      }
      if (!jsonMode && ch === "/" && code.charAt(i + 1) === "/") {
        var lineEnd = code.indexOf("\n", i);
        if (lineEnd < 0) lineEnd = n;
        out.push(tokenSpan("tok-com", code.slice(i, lineEnd)));
        i = lineEnd;
        continue;
      }
      if (!jsonMode && ch === "/" && code.charAt(i + 1) === "*") {
        var blockEnd = code.indexOf("*/", i + 2);
        blockEnd = blockEnd < 0 ? n : blockEnd + 2;
        out.push(tokenSpan("tok-com", code.slice(i, blockEnd)));
        i = blockEnd;
        continue;
      }
      if (ch === '"' || ch === "'" || (!jsonMode && ch === "`")) {
        var quote = ch;
        var j = i + 1;
        while (j < n) {
          var current = code.charAt(j);
          if (current === "\\" && j + 1 < n) {
            j += 2;
            continue;
          }
          if (current === quote) {
            j += 1;
            break;
          }
          if (quote !== "`" && current === "\n") {
            break;
          }
          j += 1;
        }
        var cls = "tok-str";
        if (jsonMode && quote === '"') {
          var look = j;
          while (look < n && (code.charAt(look) === " " || code.charAt(look) === "\t")) {
            look += 1;
          }
          if (code.charAt(look) === ":") {
            cls = "tok-key";
          }
        }
        out.push(tokenSpan(cls, code.slice(i, j)));
        i = j;
        continue;
      }
      if (/[0-9]/.test(ch) || (ch === "-" && /[0-9]/.test(code.charAt(i + 1)) && (i === 0 || !/[A-Za-z0-9_$]/.test(code.charAt(i - 1))))) {
        var numMatch = /^-?(?:0[xX][0-9a-fA-F]+|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/.exec(code.slice(i));
        if (numMatch) {
          out.push(tokenSpan("tok-num", numMatch[0]));
          i += numMatch[0].length;
          continue;
        }
      }
      if (/[A-Za-z_$]/.test(ch)) {
        var start = i;
        i += 1;
        while (i < n && /[A-Za-z0-9_$]/.test(code.charAt(i))) {
          i += 1;
        }
        var word = code.slice(start, i);
        var wordClass = "";
        if (keywords[word]) {
          wordClass = "tok-kw";
        } else if (builtins[word]) {
          wordClass = "tok-builtin";
        } else {
          var next = i;
          while (next < n && (code.charAt(next) === " " || code.charAt(next) === "\t")) {
            next += 1;
          }
          if (code.charAt(next) === "(") {
            wordClass = "tok-fn";
          } else if (/^[A-Z]/.test(word)) {
            wordClass = "tok-type";
          }
        }
        out.push(wordClass ? tokenSpan(wordClass, word) : escapeHtml(word));
        continue;
      }
      if ("{}[]().,:;=+-*/%<>!&|?~".indexOf(ch) >= 0) {
        out.push(tokenSpan("tok-punct", ch));
      } else {
        out.push(escapeHtml(ch));
      }
      i += 1;
    }
    return out.join("");
  }

  function highlightToml(code) {
    var out = [];
    var i = 0;
    var n = code.length;
    var lineHasContent = false;
    while (i < n) {
      var ch = code.charAt(i);
      if (ch === "\n") {
        out.push("\n");
        lineHasContent = false;
        i += 1;
        continue;
      }
      if (!lineHasContent && (ch === " " || ch === "\t")) {
        out.push(ch);
        i += 1;
        continue;
      }
      if (ch === "#") {
        var end = code.indexOf("\n", i);
        if (end < 0) end = n;
        out.push(tokenSpan("tok-com", code.slice(i, end)));
        i = end;
        continue;
      }
      if (ch === '"' || ch === "'") {
        var quote = ch;
        var j = i + 1;
        while (j < n) {
          var current = code.charAt(j);
          if (current === "\\" && quote === '"' && j + 1 < n) {
            j += 2;
            continue;
          }
          if (current === quote) {
            j += 1;
            break;
          }
          if (current === "\n") break;
          j += 1;
        }
        out.push(tokenSpan("tok-str", code.slice(i, j)));
        lineHasContent = true;
        i = j;
        continue;
      }
      if (ch === "[") {
        var close = code.indexOf("]", i + 1);
        var nextLine = code.indexOf("\n", i + 1);
        if (close >= 0 && (nextLine < 0 || close < nextLine)) {
          out.push(tokenSpan("tok-type", code.slice(i, close + 1)));
          lineHasContent = true;
          i = close + 1;
          continue;
        }
      }
      if (/[A-Za-z0-9_-]/.test(ch)) {
        var start = i;
        i += 1;
        while (i < n && /[A-Za-z0-9_-]/.test(code.charAt(i))) {
          i += 1;
        }
        var word = code.slice(start, i);
        var look = i;
        while (look < n && (code.charAt(look) === " " || code.charAt(look) === "\t")) {
          look += 1;
        }
        if (code.charAt(look) === "=") {
          out.push(tokenSpan("tok-key", word));
        } else if (word === "true" || word === "false") {
          out.push(tokenSpan("tok-kw", word));
        } else if (/^[+-]?\d/.test(word)) {
          out.push(tokenSpan("tok-num", word));
        } else {
          out.push(escapeHtml(word));
        }
        lineHasContent = true;
        continue;
      }
      if (ch === "=") {
        out.push(tokenSpan("tok-punct", ch));
      } else if ("{}[],.".indexOf(ch) >= 0) {
        out.push(tokenSpan("tok-punct", ch));
      } else {
        out.push(escapeHtml(ch));
      }
      lineHasContent = true;
      i += 1;
    }
    return out.join("");
  }

  function highlightHtml(code) {
    var out = [];
    var i = 0;
    var n = code.length;
    while (i < n) {
      if (code.indexOf("<!--", i) === i) {
        var commentEnd = code.indexOf("-->", i + 4);
        commentEnd = commentEnd < 0 ? n : commentEnd + 3;
        out.push(tokenSpan("tok-com", code.slice(i, commentEnd)));
        i = commentEnd;
        continue;
      }
      var ch = code.charAt(i);
      if (ch !== "<") {
        var nextTag = code.indexOf("<", i);
        if (nextTag < 0) nextTag = n;
        var text = code.slice(i, nextTag);
        var pieces = text.split(/(&[A-Za-z0-9#]+;)/);
        for (var p = 0; p < pieces.length; p += 1) {
          if (!pieces[p]) continue;
          if (p % 2 === 1) {
            out.push(tokenSpan("tok-num", pieces[p]));
          } else {
            out.push(escapeHtml(pieces[p]));
          }
        }
        i = nextTag;
        continue;
      }
      var j = i + 1;
      var quote = "";
      while (j < n) {
        var c = code.charAt(j);
        if (quote) {
          if (c === "\\" && j + 1 < n) {
            j += 2;
            continue;
          }
          if (c === quote) quote = "";
          j += 1;
          continue;
        }
        if (c === '"' || c === "'") {
          quote = c;
          j += 1;
          continue;
        }
        if (c === ">") {
          j += 1;
          break;
        }
        j += 1;
      }
      var tag = code.slice(i, j);
      var match = /^<\s*(\/?)\s*([A-Za-z0-9:-]+)?/.exec(tag);
      if (!match) {
        out.push(tokenSpan("tok-meta", tag));
        i = j;
        continue;
      }
      out.push(tokenSpan("tok-punct", "<"));
      if (match[1]) {
        out.push(tokenSpan("tok-punct", "/"));
      }
      if (match[2]) {
        out.push(tokenSpan("tok-tag", match[2]));
      }
      var rest = tag.slice(match[0].length);
      var attrRe = /(\s+)([A-Za-z_:][A-Za-z0-9_.:-]*)(\s*=\s*)("[^"]*"|'[^']*')?/g;
      var lastIndex = 0;
      var attrMatch;
      while ((attrMatch = attrRe.exec(rest)) !== null) {
        if (attrMatch.index > lastIndex) {
          out.push(tokenSpan("tok-punct", rest.slice(lastIndex, attrMatch.index)));
        }
        out.push(escapeHtml(attrMatch[1]));
        out.push(tokenSpan("tok-attr", attrMatch[2]));
        out.push(tokenSpan("tok-punct", attrMatch[3]));
        if (attrMatch[4]) {
          out.push(tokenSpan("tok-str", attrMatch[4]));
        }
        lastIndex = attrRe.lastIndex;
      }
      if (lastIndex < rest.length) {
        out.push(tokenSpan("tok-punct", rest.slice(lastIndex)));
      }
      i = j;
    }
    return out.join("");
  }

  function highlightCss(code) {
    var out = [];
    var i = 0;
    var n = code.length;
    var depth = 0;
    while (i < n) {
      var ch = code.charAt(i);
      if (/\s/.test(ch)) {
        out.push(ch);
        i += 1;
        continue;
      }
      if (ch === "/" && code.charAt(i + 1) === "*") {
        var end = code.indexOf("*/", i + 2);
        end = end < 0 ? n : end + 2;
        out.push(tokenSpan("tok-com", code.slice(i, end)));
        i = end;
        continue;
      }
      if (ch === '"' || ch === "'") {
        var quote = ch;
        var j = i + 1;
        while (j < n) {
          if (code.charAt(j) === "\\" && j + 1 < n) {
            j += 2;
            continue;
          }
          if (code.charAt(j) === quote) {
            j += 1;
            break;
          }
          j += 1;
        }
        out.push(tokenSpan("tok-str", code.slice(i, j)));
        i = j;
        continue;
      }
      if (ch === "@") {
        var atMatch = /^@[A-Za-z-]+/.exec(code.slice(i));
        if (atMatch) {
          out.push(tokenSpan("tok-kw", atMatch[0]));
          i += atMatch[0].length;
          continue;
        }
      }
      if (ch === "#") {
        var colorMatch = /^#[0-9a-fA-F]{3,8}\b/.exec(code.slice(i));
        if (colorMatch) {
          out.push(tokenSpan("tok-num", colorMatch[0]));
          i += colorMatch[0].length;
          continue;
        }
      }
      if (/[0-9]/.test(ch) || (ch === "-" && /[0-9.]/.test(code.charAt(i + 1)))) {
        var numMatch = /^-?(?:\d+\.?\d*|\.\d+)(?:[A-Za-z%]+)?/.exec(code.slice(i));
        if (numMatch) {
          out.push(tokenSpan("tok-num", numMatch[0]));
          i += numMatch[0].length;
          continue;
        }
      }
      if (/[A-Za-z_-]/.test(ch)) {
        var start = i;
        i += 1;
        while (i < n && /[A-Za-z0-9_-]/.test(code.charAt(i))) {
          i += 1;
        }
        var word = code.slice(start, i);
        var look = i;
        while (look < n && (code.charAt(look) === " " || code.charAt(look) === "\t")) {
          look += 1;
        }
        if (depth > 0 && code.charAt(look) === ":") {
          out.push(tokenSpan("tok-key", word));
        } else if (code.charAt(look) === "(") {
          out.push(tokenSpan("tok-fn", word));
        } else {
          out.push(tokenSpan("tok-tag", word));
        }
        continue;
      }
      if (ch === "{") {
        depth += 1;
        out.push(tokenSpan("tok-punct", ch));
      } else if (ch === "}") {
        depth = Math.max(0, depth - 1);
        out.push(tokenSpan("tok-punct", ch));
      } else if ("()[]:;,>+~".indexOf(ch) >= 0) {
        out.push(tokenSpan("tok-punct", ch));
      } else {
        out.push(escapeHtml(ch));
      }
      i += 1;
    }
    return out.join("");
  }

  function markdownInline(text) {
    var parts = String(text).split(/(`[^`]+`|\*\*[^*]+\*\*)/);
    var out = [];
    for (var i = 0; i < parts.length; i += 1) {
      var part = parts[i];
      if (!part) continue;
      if (part.charAt(0) === "`" && part.charAt(part.length - 1) === "`") {
        out.push(tokenSpan("tok-str", part));
      } else if (part.indexOf("**") === 0) {
        out.push(tokenSpan("tok-key", part));
      } else {
        out.push(escapeHtml(part));
      }
    }
    return out.join("");
  }

  function highlightMarkdown(code) {
    var lines = code.split("\n");
    var out = [];
    var inFence = false;
    for (var i = 0; i < lines.length; i += 1) {
      var line = lines[i];
      if (/^\s*```/.test(line)) {
        inFence = !inFence;
        out.push(tokenSpan("tok-str", line));
      } else if (inFence) {
        out.push(tokenSpan("tok-str", line));
      } else if (/^\s{0,3}#{1,6}\s/.test(line)) {
        out.push(tokenSpan("tok-type", line));
      } else if (/^\s*>/.test(line)) {
        out.push(tokenSpan("tok-com", line));
      } else if (/^\s*[-*+]\s/.test(line) || /^\s*\d+\.\s/.test(line)) {
        var marker = /^\s*(?:[-*+]|\d+\.)\s/.exec(line)[0];
        out.push(tokenSpan("tok-punct", marker));
        out.push(markdownInline(line.slice(marker.length)));
      } else {
        out.push(markdownInline(line));
      }
      if (i < lines.length - 1) {
        out.push("\n");
      }
    }
    return out.join("");
  }

  function highlightCode(code, language) {
    if (language === "javascript") return highlightJs(code, false);
    if (language === "json") return highlightJs(code, true);
    if (language === "toml") return highlightToml(code);
    if (language === "html") return highlightHtml(code);
    if (language === "css") return highlightCss(code);
    if (language === "markdown") return highlightMarkdown(code);
    return escapeHtml(code);
  }

  function countLines(content) {
    return String(content).split("\n").length;
  }

  function normalizeText(content) {
    return String(content).replace(/\r\n?/g, "\n");
  }

  function buildFileTree(files, rootName) {
    var root = { type: "dir", name: rootName, path: "", children: [] };
    var dirs = { "": root };
    function ensureDir(dirPath) {
      if (dirs[dirPath]) {
        return dirs[dirPath];
      }
      var slash = dirPath.lastIndexOf("/");
      var parentPath = slash >= 0 ? dirPath.slice(0, slash) : "";
      var parent = ensureDir(parentPath);
      var node = {
        type: "dir",
        name: slash >= 0 ? dirPath.slice(slash + 1) : dirPath,
        path: dirPath,
        children: []
      };
      dirs[dirPath] = node;
      parent.children.push(node);
      return node;
    }
    for (var i = 0; i < files.length; i += 1) {
      var file = files[i];
      if (!file || typeof file.path !== "string") continue;
      var dirPath = dirName(file.path);
      var parent = ensureDir(dirPath);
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
        var an = a.name.toLowerCase();
        var bn = b.name.toLowerCase();
        if (an < bn) return -1;
        if (an > bn) return 1;
        return a.name < b.name ? -1 : 1;
      });
      for (var c = 0; c < node.children.length; c += 1) {
        sortNode(node.children[c]);
      }
    }
    sortNode(root);
    return root;
  }

  function filterTree(node, query) {
    if (node.type === "file") {
      return node.path.toLowerCase().indexOf(query) !== -1 ? node : null;
    }
    var children = [];
    for (var i = 0; i < node.children.length; i += 1) {
      var filtered = filterTree(node.children[i], query);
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

  function appendHighlightedName(container, name, query) {
    if (!query) {
      container.textContent = name;
      return;
    }
    var lower = name.toLowerCase();
    var index = lower.indexOf(query.toLowerCase());
    if (index < 0) {
      container.textContent = name;
      return;
    }
    container.appendChild(document.createTextNode(name.slice(0, index)));
    var mark = el("mark", "tree-match", name.slice(index, index + query.length));
    container.appendChild(mark);
    container.appendChild(document.createTextNode(name.slice(index + query.length)));
  }

  function findMatches(content, query, caseSensitive) {
    var matches = [];
    if (!query) return matches;
    var haystack = caseSensitive ? content : content.toLowerCase();
    var needle = caseSensitive ? query : query.toLowerCase();
    if (!needle) return matches;
    var from = 0;
    while (from <= haystack.length) {
      var found = haystack.indexOf(needle, from);
      if (found < 0) break;
      matches.push({ start: found, end: found + needle.length });
      from = found + Math.max(1, needle.length);
    }
    return matches;
  }

  function render(root, siteId) {
    if (!root) {
      return;
    }
    clear(root);
    var encodedSite = encodeURIComponent(siteId);
    var messages = createMessages();

    var state = {
      files: [],
      treeReady: false,
      expanded: Object.create(null),
      filter: "",
      openTabs: [],
      docs: Object.create(null),
      activePath: null,
      deleteEnabled: false,
      find: { matches: [], index: -1 },
      activeToken: 0
    };

    var head = el("div", "source-page-head");
    var headCopy = el("div", "source-head-main");
    var titleLine = el("div", "source-title-line");
    titleLine.appendChild(el("h1", null, "源码管理"));
    titleLine.appendChild(el("span", "site-pill", siteId));
    headCopy.appendChild(titleLine);
    headCopy.appendChild(
      el("p", "page-sub", "浏览资源树，编辑并保存站点源码")
    );
    var headActions = el("div", "source-head-actions");
    var back = el("a", "source-link", "返回站点列表");
    back.href = "#/sites";
    var configLink = el("a", "source-link", "站点配置");
    configLink.href = "#/sites/" + encodedSite + "/config";
    var uploadButton = el("button", "wb-button secondary", "上传文件");
    uploadButton.type = "button";
    uploadButton.insertBefore(createIcon("upload"), uploadButton.firstChild);
    headActions.appendChild(back);
    headActions.appendChild(configLink);
    headActions.appendChild(uploadButton);
    head.appendChild(headCopy);
    head.appendChild(headActions);
    root.appendChild(head);
    root.appendChild(messages.element);

    // Workbench shell
    var workbench = el("div", "code-workbench");
    var wbMain = el("div", "wb-main");

    // Explorer
    var explorer = el("aside", "explorer");
    var explorerHead = el("div", "explorer-head");
    var explorerTitle = el("div", "explorer-title");
    explorerTitle.appendChild(el("span", null, "文件"));
    var explorerCount = el("span", "explorer-count", "0");
    explorerTitle.appendChild(explorerCount);
    var explorerTools = el("div", "explorer-tools");
    var refreshButton = el("button", "wb-icon-button", "");
    refreshButton.type = "button";
    refreshButton.title = "刷新文件列表";
    refreshButton.setAttribute("aria-label", "刷新文件列表");
    refreshButton.appendChild(createIcon("refresh"));
    var collapseButton = el("button", "wb-icon-button", "");
    collapseButton.type = "button";
    collapseButton.title = "折叠全部目录";
    collapseButton.setAttribute("aria-label", "折叠全部目录");
    collapseButton.appendChild(createIcon("collapse"));
    explorerTools.appendChild(refreshButton);
    explorerTools.appendChild(collapseButton);
    explorerHead.appendChild(explorerTitle);
    explorerHead.appendChild(explorerTools);
    explorer.appendChild(explorerHead);

    var searchBox = el("div", "explorer-search");
    searchBox.appendChild(createIcon("search", "search-icon"));
    var filterInput = createInput("text", "filter-input", "筛选文件…");
    filterInput.setAttribute("aria-label", "筛选文件");
    var clearFilterButton = el("button", "wb-icon-button filter-clear", "");
    clearFilterButton.type = "button";
    clearFilterButton.title = "清空筛选";
    clearFilterButton.setAttribute("aria-label", "清空筛选");
    clearFilterButton.appendChild(createIcon("close"));
    clearFilterButton.hidden = true;
    searchBox.appendChild(filterInput);
    searchBox.appendChild(clearFilterButton);
    explorer.appendChild(searchBox);

    var tree = el("div", "file-tree");
    tree.setAttribute("role", "tree");
    tree.setAttribute("aria-label", "站点文件树");
    var treeEmpty = el("p", "tree-empty muted", "正在读取站点文件…");
    tree.appendChild(treeEmpty);
    explorer.appendChild(tree);

    var newFileRow = el("div", "new-file-row");
    var newPathInput = createInput("text", "new-file-path", "新建文件，如 lib/new.js");
    newPathInput.setAttribute("aria-label", "新建文本文件路径");
    var newFileButton = el("button", "wb-button secondary small", "新建");
    newFileButton.type = "button";
    newFileButton.insertBefore(createIcon("plus"), newFileButton.firstChild);
    newFileRow.appendChild(newPathInput);
    newFileRow.appendChild(newFileButton);
    explorer.appendChild(newFileRow);

    // Editor panel
    var editorPanel = el("section", "editor-panel");
    var tabsBar = el("div", "editor-tabs");
    tabsBar.setAttribute("role", "tablist");
    tabsBar.setAttribute("aria-label", "已打开文件");
    editorPanel.appendChild(tabsBar);

    var toolbar = el("div", "editor-toolbar");
    var breadcrumb = el("div", "editor-breadcrumb");
    var fileMeta = el("span", "editor-file-meta", "");
    var editorActions = el("div", "editor-actions");
    var findButton = el("button", "wb-icon-button editor-tool-icon", "");
    findButton.type = "button";
    findButton.title = "查找 / 替换 (Ctrl+F)";
    findButton.setAttribute("aria-label", "查找 / 替换");
    findButton.appendChild(createIcon("find"));
    var revertButton = el("button", "wb-button secondary small", "刷新");
    revertButton.type = "button";
    revertButton.title = "重新从服务器读取当前文件";
    revertButton.insertBefore(createIcon("reset"), revertButton.firstChild);
    var saveButton = el("button", "wb-button primary small", "保存");
    saveButton.type = "button";
    saveButton.title = "保存 (Ctrl+S)";
    saveButton.insertBefore(createIcon("save"), saveButton.firstChild);
    var deleteButton = el("button", "wb-icon-button editor-delete-icon", "");
    deleteButton.type = "button";
    deleteButton.title = "删除当前文件";
    deleteButton.setAttribute("aria-label", "删除当前文件");
    deleteButton.appendChild(createIcon("trash"));
    editorActions.appendChild(findButton);
    editorActions.appendChild(revertButton);
    editorActions.appendChild(saveButton);
    editorActions.appendChild(deleteButton);
    toolbar.appendChild(breadcrumb);
    toolbar.appendChild(fileMeta);
    toolbar.appendChild(editorActions);
    editorPanel.appendChild(toolbar);

    var findBar = el("div", "find-bar");
    findBar.hidden = true;
    var findInput = createInput("text", "find-input", "查找…");
    findInput.setAttribute("aria-label", "查找内容");
    var matchCount = el("span", "find-count", "");
    var prevMatchButton = el("button", "wb-icon-button", "↑");
    prevMatchButton.type = "button";
    prevMatchButton.title = "上一个匹配";
    var nextMatchButton = el("button", "wb-icon-button", "↓");
    nextMatchButton.type = "button";
    nextMatchButton.title = "下一个匹配";
    var caseLabel = el("label", "find-case");
    var caseInput = document.createElement("input");
    caseInput.type = "checkbox";
    caseLabel.appendChild(caseInput);
    caseLabel.appendChild(document.createTextNode("区分大小写"));
    var replaceInput = createInput("text", "replace-input", "替换为…");
    replaceInput.setAttribute("aria-label", "替换内容");
    var replaceButton = el("button", "wb-button secondary small", "替换");
    replaceButton.type = "button";
    var replaceAllButton = el("button", "wb-button secondary small", "全部替换");
    replaceAllButton.type = "button";
    var closeFindButton = el("button", "wb-icon-button", "");
    closeFindButton.type = "button";
    closeFindButton.title = "关闭查找 (Esc)";
    closeFindButton.setAttribute("aria-label", "关闭查找");
    closeFindButton.appendChild(createIcon("close"));
    findBar.appendChild(findInput);
    findBar.appendChild(matchCount);
    findBar.appendChild(prevMatchButton);
    findBar.appendChild(nextMatchButton);
    findBar.appendChild(caseLabel);
    findBar.appendChild(replaceInput);
    findBar.appendChild(replaceButton);
    findBar.appendChild(replaceAllButton);
    findBar.appendChild(closeFindButton);
    editorPanel.appendChild(findBar);

    var editorStage = el("div", "editor-stage");
    var editorNotice = el("p", "notice notice-error editor-notice");
    editorNotice.hidden = true;
    editorStage.appendChild(editorNotice);

    var emptyState = el("div", "editor-empty");
    editorStage.appendChild(emptyState);

    var binaryPanel = el("div", "binary-panel");
    binaryPanel.hidden = true;
    editorStage.appendChild(binaryPanel);

    var codeEditor = el("div", "code-editor");
    codeEditor.hidden = true;
    var gutter = el("div", "code-gutter");
    gutter.setAttribute("aria-hidden", "true");
    var gutterInner = el("div", "code-gutter-inner");
    gutter.appendChild(gutterInner);
    var codeArea = el("div", "code-area");
    var activeLine = el("div", "code-active-line");
    activeLine.setAttribute("aria-hidden", "true");
    var codePre = el("pre", "code-highlight");
    codePre.setAttribute("aria-hidden", "true");
    var codeEl = el("code");
    codePre.appendChild(codeEl);
    var textarea = document.createElement("textarea");
    textarea.className = "code-textarea";
    textarea.spellcheck = false;
    textarea.setAttribute("wrap", "off");
    textarea.setAttribute("autocapitalize", "off");
    textarea.setAttribute("autocomplete", "off");
    textarea.setAttribute("autocorrect", "off");
    textarea.setAttribute("aria-label", "文件内容编辑器");
    textarea.disabled = true;
    codeArea.appendChild(activeLine);
    codeArea.appendChild(codePre);
    codeArea.appendChild(textarea);
    codeEditor.appendChild(gutter);
    codeEditor.appendChild(codeArea);
    editorStage.appendChild(codeEditor);
    editorPanel.appendChild(editorStage);

    var statusBar = el("div", "editor-statusbar");
    var statusLeft = el("div", "status-group");
    var statusLanguage = el("span", "status-item status-language", "—");
    var statusPos = el("span", "status-item", "行 1，列 1");
    var statusSelection = el("span", "status-item status-selection", "");
    var statusEncoding = el("span", "status-item", "UTF-8");
    var statusIndent = el("span", "status-item", "空格: 2");
    var statusRight = el("div", "status-group status-group-right");
    var statusSize = el("span", "status-item", "");
    var statusSha = el("span", "status-item status-sha", "");
    var statusSave = el("span", "status-item status-save", "");
    statusLeft.appendChild(statusLanguage);
    statusLeft.appendChild(statusPos);
    statusLeft.appendChild(statusSelection);
    statusLeft.appendChild(statusEncoding);
    statusLeft.appendChild(statusIndent);
    statusRight.appendChild(statusSize);
    statusRight.appendChild(statusSha);
    statusRight.appendChild(statusSave);
    statusBar.appendChild(statusLeft);
    statusBar.appendChild(statusRight);
    editorPanel.appendChild(statusBar);

    wbMain.appendChild(explorer);
    wbMain.appendChild(editorPanel);
    workbench.appendChild(wbMain);
    root.appendChild(workbench);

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

    var deleteTitle = el("h3", null, "随本次上传删除已有文件（可选）");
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

    var uploadOverlay = el("div", "drawer-backdrop");
    uploadOverlay.hidden = true;
    var uploadDrawer = el("aside", "drawer");
    uploadDrawer.setAttribute("role", "dialog");
    uploadDrawer.setAttribute("aria-modal", "true");
    uploadDrawer.setAttribute("aria-labelledby", "upload-drawer-title");
    var drawerHead = el("div", "drawer-head");
    var drawerTitle = el("h2", null, "上传文件");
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

    // Upload state (kept compatible with the existing upload contract)
    var uploadItems = [];
    var deleteItems = [];
    var uploadId = null;
    var uploading = false;

    function getActiveDoc() {
      return state.activePath !== null ? state.docs[state.activePath] || null : null;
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

    function hasUnsavedChanges() {
      for (var i = 0; i < state.openTabs.length; i += 1) {
        if (isDirty(state.docs[state.openTabs[i]])) return true;
      }
      return false;
    }

    function updateWindowGuard() {
      window.TesseraAdminFiles.hasUnsavedChanges = function () {
        if (String(window.location.hash || "").indexOf("/files") === -1) {
          return false;
        }
        return hasUnsavedChanges();
      };
    }

    if (!window.__tesseraFilesBeforeUnload) {
      window.__tesseraFilesBeforeUnload = function (event) {
        var dirty =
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
    updateWindowGuard();

    function ensureExpandedDefaults(rootNode) {
      function walk(node, depth) {
        if (node.type !== "dir") return;
        if (state.expanded[node.path] === undefined) {
          state.expanded[node.path] = depth <= 1;
        }
        for (var i = 0; i < node.children.length; i += 1) {
          walk(node.children[i], depth + 1);
        }
      }
      walk(rootNode, 0);
      state.expanded[""] = state.expanded[""] !== false;
    }

    function renderTree() {
      clear(tree);
      updateExplorerStats();
      if (!state.treeReady) {
        tree.appendChild(el("p", "tree-empty muted", "正在读取站点文件…"));
        return;
      }
      var fullTree = buildFileTree(state.files, siteId);
      ensureExpandedDefaults(fullTree);
      var query = state.filter.trim();
      var rootNode = query ? filterTree(fullTree, query) : fullTree;
      explorerCount.textContent = String(state.files.length);
      explorerCount.title = "共 " + state.files.length + " 个文件";
      if (!rootNode || (query && rootNode.children.length === 0)) {
        tree.appendChild(
          el(
            "p",
            "tree-empty muted",
            query ? "没有匹配 “" + query + "” 的文件" : "站点暂无可列出的文件"
          )
        );
        return;
      }
      var activeRow = null;
      function renderNode(node) {
        if (node.type === "dir") {
          var expanded = query ? true : !!state.expanded[node.path];
          var branch = el("div", "tree-branch");
          var row = el("button", "tree-row tree-dir-row" + (node.path === "" ? " tree-root-row" : ""));
          row.type = "button";
          row.setAttribute("role", "treeitem");
          row.setAttribute("aria-expanded", expanded ? "true" : "false");
          row.title = node.path === "" ? siteId : node.path;
          row.appendChild(createIcon("chevron", "tree-chevron" + (expanded ? " open" : "")));
          row.appendChild(createIcon(expanded ? "folderOpen" : "folder", "tree-folder-icon"));
          var name = el("span", "tree-name");
          appendHighlightedName(name, node.name, query);
          row.appendChild(name);
          var childCount = node.children.length;
          row.appendChild(el("span", "tree-meta", childCount > 0 ? String(childCount) : ""));
          row.addEventListener("click", function () {
            if (query) {
              state.filter = "";
              filterInput.value = "";
              clearFilterButton.hidden = true;
            }
            state.expanded[node.path] = !expanded;
            renderTree();
          });
          branch.appendChild(row);
          if (expanded && childCount > 0) {
            var children = el("div", "tree-children");
            for (var c = 0; c < node.children.length; c += 1) {
              children.appendChild(renderNode(node.children[c]));
            }
            branch.appendChild(children);
          }
          return branch;
        }
        var file = node.file || {};
        var active = state.activePath === node.path;
        var fileRow = el(
          "button",
          "tree-row tree-file-row" + (active ? " active" : "") + (file.editable === false ? " binary" : "")
        );
        fileRow.type = "button";
        fileRow.setAttribute("role", "treeitem");
        fileRow.title = node.path;
        fileRow.appendChild(fileBadge(node.path, file.editable === false));
        var fileName = el("span", "tree-name");
        appendHighlightedName(fileName, node.name, query);
        fileRow.appendChild(fileName);
        fileRow.appendChild(
          el("span", "tree-meta", file.editable === false ? "二进制" : formatBytes(file.size))
        );
        fileRow.addEventListener("click", function () {
          openFile(file);
        });
        if (active) activeRow = fileRow;
        return fileRow;
      }
      tree.appendChild(renderNode(rootNode));
      if (activeRow && activeRow.scrollIntoView) {
        try {
          activeRow.scrollIntoView({ block: "nearest" });
        } catch (ignored) {}
      }
    }

    function updateExplorerStats() {
      var total = 0;
      for (var i = 0; i < state.files.length; i += 1) {
        total += Number(state.files[i].size) || 0;
      }
      explorerCount.textContent = String(state.files.length);
      explorerCount.title = "共 " + state.files.length + " 个文件 · " + formatBytes(total);
    }

    function setEmptyState(title, description, hint) {
      clear(emptyState);
      emptyState.hidden = false;
      var visual = el("div", "empty-visual");
      visual.appendChild(createIcon("keyboard", "empty-icon"));
      emptyState.appendChild(visual);
      emptyState.appendChild(el("h2", null, title));
      emptyState.appendChild(el("p", null, description));
      if (hint) {
        var chips = el("div", "empty-hints");
        var parts = hint.split("|");
        for (var i = 0; i < parts.length; i += 1) {
          var chip = el("span", "key-hint");
          var pieces = parts[i].split("=");
          chip.appendChild(el("kbd", null, pieces[0]));
          chip.appendChild(document.createTextNode(pieces[1] || ""));
          chips.appendChild(chip);
        }
        emptyState.appendChild(chips);
      }
    }

    function setEditorNotice(text) {
      if (!text) {
        editorNotice.hidden = true;
        editorNotice.textContent = "";
      } else {
        editorNotice.hidden = false;
        editorNotice.textContent = text;
      }
    }

    function updateBreadcrumb() {
      clear(breadcrumb);
      var doc = getActiveDoc();
      if (!doc) {
        breadcrumb.appendChild(el("span", "crumb-empty", "未打开文件"));
        return;
      }
      var parts = doc.path.split("/");
      for (var i = 0; i < parts.length; i += 1) {
        if (i > 0) {
          breadcrumb.appendChild(el("span", "crumb-sep", "/"));
        }
        var isLast = i === parts.length - 1;
        breadcrumb.appendChild(
          el("span", "crumb" + (isLast ? " current" : ""), parts[i])
        );
      }
      if (doc.isNew) {
        breadcrumb.appendChild(el("span", "crumb-badge", "新文件"));
      } else if (doc.binary) {
        breadcrumb.appendChild(el("span", "crumb-badge", "二进制"));
      }
    }

    function updateStatus(doc) {
      if (!doc) {
        statusLanguage.textContent = "—";
        statusPos.textContent = "行 1，列 1";
        statusSelection.textContent = "";
        statusEncoding.textContent = "—";
        statusSize.textContent = "";
        statusSha.textContent = "";
        statusSha.title = "";
        statusSave.textContent = "";
        statusSave.className = "status-item status-save";
        fileMeta.textContent = "";
        return;
      }
      statusLanguage.textContent = languageLabel(doc.language);
      if (doc.loading) {
        statusPos.textContent = "—";
        statusSelection.textContent = "";
        statusEncoding.textContent = "—";
        statusSize.textContent = "";
        statusSha.textContent = "";
        statusSha.title = "";
        statusSave.textContent = "读取中";
        statusSave.className = "status-item status-save";
        fileMeta.textContent = languageLabel(doc.language) + " · 加载中…";
        return;
      }
      if (doc.binary) {
        statusPos.textContent = "—";
        statusSelection.textContent = "";
        statusEncoding.textContent = "—";
        statusSize.textContent = formatBytes(doc.file.size);
        statusSha.textContent = "";
        statusSha.title = "";
        statusSave.textContent = "二进制";
        statusSave.className = "status-item status-save";
        fileMeta.textContent = languageLabel(doc.language) + " · " + formatBytes(doc.file.size);
        return;
      }
      statusEncoding.textContent = "UTF-8";
      var value = doc.content;
      var lineCount = countLines(value);
      var pos = typeof textarea.selectionStart === "number" ? textarea.selectionStart : 0;
      var end = typeof textarea.selectionEnd === "number" ? textarea.selectionEnd : pos;
      var before = value.slice(0, pos);
      var lineParts = before.split("\n");
      var line = lineParts.length;
      var col = lineParts[lineParts.length - 1].length + 1;
      var selected = Math.abs(end - pos);
      statusPos.textContent = "行 " + line + "，列 " + col;
      statusSelection.textContent = selected > 0 ? "已选 " + selected + " 字符" : "";
      var byteLength = 0;
      try {
        byteLength = new TextEncoder().encode(value).length;
      } catch (ignored) {
        byteLength = value.length;
      }
      statusSize.textContent = formatBytes(byteLength) + " · " + lineCount + " 行";
      fileMeta.textContent = languageLabel(doc.language) + " · " + formatBytes(byteLength) + " · " + lineCount + " 行";
      statusSha.textContent = doc.sha256 ? "sha " + doc.sha256.slice(0, 10) : "未保存";
      statusSha.title = doc.sha256 ? "SHA-256: " + doc.sha256 : "尚未保存到服务器";
      if (doc.loading) {
        statusSave.textContent = "读取中";
      } else if (doc.saving) {
        statusSave.textContent = "保存中…";
      } else if (doc.isNew) {
        statusSave.textContent = "新文件";
      } else if (isDirty(doc)) {
        statusSave.textContent = "● 未保存";
      } else {
        statusSave.textContent = "已保存";
      }
      statusSave.className =
        "status-item status-save" +
        (doc.saving
          ? " saving"
          : isDirty(doc)
          ? " dirty"
          : doc.isNew
          ? " new"
          : " saved");
    }

    function updateToolbar() {
      var doc = getActiveDoc();
      var hasDoc = !!doc;
      findButton.disabled = !hasDoc || doc.binary || doc.loading || !!doc.loadError;
      revertButton.disabled =
        !hasDoc || doc.binary || doc.loading || !!doc.loadError || doc.saving;
      saveButton.disabled = !canSave(doc);
      var saveLabel = doc && doc.saving ? "保存中…" : "保存";
      if (saveButton.getAttribute("data-label") !== saveLabel) {
        saveButton.textContent = "";
        saveButton.appendChild(createIcon("save"));
        saveButton.appendChild(document.createTextNode(saveLabel));
        saveButton.setAttribute("data-label", saveLabel);
      }
      deleteButton.disabled =
        !hasDoc || !state.deleteEnabled || doc.loading || !!doc.loadError || doc.saving;
      breadcrumb.title = hasDoc ? doc.path : "";
    }

    function renderTabs() {
      clear(tabsBar);
      if (state.openTabs.length === 0) {
        tabsBar.appendChild(el("span", "editor-tabs-empty", "尚未打开文件"));
      }
      for (var i = 0; i < state.openTabs.length; i += 1) {
        (function (path) {
          var doc = state.docs[path];
          if (!doc) return;
          var active = state.activePath === path;
          var tab = el("div", "editor-tab" + (active ? " active" : "") + (isDirty(doc) ? " dirty" : ""));
          tab.setAttribute("role", "tab");
          tab.setAttribute("aria-selected", active ? "true" : "false");
          tab.tabIndex = 0;
          tab.title = path;
          tab.appendChild(fileBadge(path, doc.binary));
          var label = el("span", "editor-tab-label", baseName(path));
          tab.appendChild(label);
          if (isDirty(doc)) {
            var dot = el("span", "dirty-dot", "●");
            dot.setAttribute("aria-label", "有未保存更改");
            tab.appendChild(dot);
          }
          var close = el("button", "editor-tab-close", "×");
          close.type = "button";
          close.title = "关闭标签页";
          close.setAttribute("aria-label", "关闭 " + baseName(path));
          close.addEventListener("click", function (event) {
            event.stopPropagation();
            closeTab(path);
          });
          tab.appendChild(close);
          tab.addEventListener("click", function () {
            activateDoc(path);
          });
          tab.addEventListener("keydown", function (event) {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              activateDoc(path);
            }
          });
          tabsBar.appendChild(tab);
        })(state.openTabs[i]);
      }
    }

    function updateActiveLine() {
      var doc = getActiveDoc();
      if (!doc || doc.binary || doc.loading) return;
      var value = doc.content;
      var pos = typeof textarea.selectionStart === "number" ? textarea.selectionStart : 0;
      var before = value.slice(0, pos);
      var lineIndex = before.split("\n").length - 1;
      var style = window.getComputedStyle(textarea);
      var lineHeight = parseFloat(style.lineHeight);
      if (!isFinite(lineHeight) || lineHeight <= 0) lineHeight = 21;
      var paddingTop = parseFloat(style.paddingTop);
      if (!isFinite(paddingTop)) paddingTop = 16;
      activeLine.style.top = paddingTop + lineIndex * lineHeight - textarea.scrollTop + "px";
      activeLine.style.height = lineHeight + "px";
      var previous = gutterInner.querySelector(".gutter-line.active");
      if (previous) previous.classList.remove("active");
      var activeGutter = gutterInner.children[lineIndex];
      if (activeGutter) activeGutter.classList.add("active");
      gutterInner.style.transform = "translateY(" + -textarea.scrollTop + "px)";
    }

    function renderHighlight(doc) {
      if (!doc || doc.binary) return;
      codeEl.innerHTML = highlightCode(doc.content, doc.language) + "&#8203;";
      var lines = countLines(doc.content);
      if (gutterInner.childElementCount !== lines) {
        var html = [];
        for (var i = 0; i < lines; i += 1) {
          html.push('<div class="gutter-line">' + (i + 1) + "</div>");
        }
        gutterInner.innerHTML = html.join("");
      }
      codePre.scrollTop = textarea.scrollTop;
      codePre.scrollLeft = textarea.scrollLeft;
      updateActiveLine();
    }

    function showEmptyForActive(doc) {
      if (!doc) {
        codeEditor.hidden = true;
        binaryPanel.hidden = true;
        setEditorNotice("");
        setEmptyState(
          "选择一个文件开始编辑",
          "从左侧文件树打开文件，会在标签页中保持多个文件与未保存内容。",
          "Ctrl+S=保存|Ctrl+F=查找替换|Tab=缩进|Ctrl+P=筛选文件"
        );
        return;
      }
      if (doc.loading) {
        codeEditor.hidden = true;
        binaryPanel.hidden = true;
        setEmptyState("正在读取 " + doc.path + " …", "从站点读取文件内容。", "");
        return;
      }
      if (doc.loadError) {
        codeEditor.hidden = true;
        binaryPanel.hidden = true;
        setEditorNotice(doc.loadError);
        setEmptyState("无法打开文件", "读取失败，请检查文件状态或刷新后重试。", "");
        return;
      }
      if (doc.binary) {
        codeEditor.hidden = true;
        emptyState.hidden = true;
        setEditorNotice("");
        clear(binaryPanel);
        binaryPanel.hidden = false;
        var titleRow = el("div", "binary-title");
        titleRow.appendChild(fileBadge(doc.path, true));
        var titleText = el("div", null, "");
        titleText.appendChild(el("h2", null, baseName(doc.path)));
        titleText.appendChild(el("p", "muted", doc.path));
        titleRow.appendChild(titleText);
        binaryPanel.appendChild(titleRow);
        var info = el("div", "binary-info");
        info.appendChild(el("span", null, "大小：" + formatBytes(doc.file.size)));
        info.appendChild(el("span", null, "类型：" + (doc.file.kind || "binary")));
        binaryPanel.appendChild(info);
        binaryPanel.appendChild(
          el(
            "p",
            "binary-hint",
            "二进制文件不支持在线文本编辑。可以通过“上传文件”替换，或使用工具栏中的删除按钮移除当前文件。"
          )
        );
        var binaryUpload = el("button", "wb-button secondary", "上传替换文件");
        binaryUpload.type = "button";
        binaryUpload.addEventListener("click", openUploadDrawer);
        binaryPanel.appendChild(binaryUpload);
        return;
      }
      binaryPanel.hidden = true;
      emptyState.hidden = true;
      setEditorNotice("");
      codeEditor.hidden = false;
    }

    function captureEditorState(doc) {
      if (!doc || doc.binary) return;
      doc.cursorStart = textarea.selectionStart || 0;
      doc.cursorEnd = textarea.selectionEnd || 0;
      doc.scrollTop = textarea.scrollTop || 0;
      doc.scrollLeft = textarea.scrollLeft || 0;
    }

    function showActiveDoc(focusEditor) {
      var doc = getActiveDoc();
      updateBreadcrumb();
      updateToolbar();
      if (!doc) {
        textarea.disabled = true;
        textarea.value = "";
        showEmptyForActive(null);
        updateStatus(null);
        renderTabs();
        if (!findBar.hidden) refreshFindMatches(true);
        return;
      }
      showEmptyForActive(doc);
      if (doc.binary || doc.loading || doc.loadError) {
        textarea.disabled = true;
        renderTabs();
        updateStatus(doc);
        return;
      }
      textarea.disabled = false;
      textarea.value = doc.content;
      var length = doc.content.length;
      var start = Math.min(typeof doc.cursorStart === "number" ? doc.cursorStart : 0, length);
      var end = Math.min(typeof doc.cursorEnd === "number" ? doc.cursorEnd : start, length);
      try {
        textarea.setSelectionRange(start, end);
      } catch (ignored) {}
      textarea.scrollTop = doc.scrollTop || 0;
      textarea.scrollLeft = doc.scrollLeft || 0;
      renderHighlight(doc);
      updateStatus(doc);
      renderTabs();
      if (!findBar.hidden) refreshFindMatches(true);
      if (focusEditor) {
        try {
          textarea.focus();
        } catch (ignored) {}
      }
    }

    function refreshFiles() {
      return apiGet("/api/files?site_id=" + encodedSite)
        .then(function (data) {
          state.files = data && Array.isArray(data.files) ? data.files : [];
          state.treeReady = true;
          for (var i = 0; i < state.openTabs.length; i += 1) {
            var doc = state.docs[state.openTabs[i]];
            if (!doc) continue;
            for (var f = 0; f < state.files.length; f += 1) {
              if (state.files[f].path === doc.path) {
                doc.file = state.files[f];
                break;
              }
            }
          }
          renderTree();
          if (state.activePath && state.docs[state.activePath]) {
            updateStatus(state.docs[state.activePath]);
          }
        })
        .catch(function (err) {
          state.treeReady = true;
          state.files = [];
          renderTree();
          messages.show("error", "无法加载文件列表：" + formatError(err));
        });
    }

    function activateDoc(path) {
      var doc = state.docs[path];
      if (!doc) return;
      var previous = getActiveDoc();
      if (previous && previous.path !== path) {
        captureEditorState(previous);
      }
      state.activePath = path;
      state.deleteEnabled = !doc.isNew && !doc.loading && !doc.loadError;
      if (!findBar.hidden) {
        refreshFindMatches(true);
      }
      renderTree();
      renderTabs();
      showActiveDoc(true);
    }

    function openFile(file) {
      if (!file || typeof file.path !== "string") return;
      var existing = state.docs[file.path];
      if (existing) {
        activateDoc(file.path);
        return;
      }
      var doc = {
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
        scrollLeft: 0
      };
      state.docs[file.path] = doc;
      state.openTabs.push(file.path);
      state.activePath = file.path;
      state.deleteEnabled = false;
      renderTree();
      renderTabs();
      updateToolbar();
      showActiveDoc(false);
      if (doc.binary) {
        state.deleteEnabled = true;
        updateToolbar();
        return;
      }
      apiGet(
        "/api/file?site_id=" + encodedSite + "&path=" + encodeURIComponent(file.path)
      )
        .then(function (data) {
          if (state.docs[doc.path] !== doc) return;
          doc.content = typeof data.content === "string" ? normalizeText(data.content) : "";
          doc.savedContent = doc.content;
          doc.sha256 = typeof data.sha256 === "string" ? data.sha256 : null;
          doc.loading = false;
          if (state.activePath === doc.path) {
            state.deleteEnabled = true;
            showActiveDoc(true);
            renderTree();
            updateToolbar();
          } else {
            renderTabs();
          }
        })
        .catch(function (err) {
          if (state.docs[doc.path] !== doc) return;
          doc.loading = false;
          doc.loadError = formatError(err);
          if (state.activePath === doc.path) {
            showActiveDoc(false);
            renderTree();
            updateToolbar();
          }
          messages.show("error", "读取文件失败：" + formatError(err));
        });
    }

    function closeTab(path, force) {
      var doc = state.docs[path];
      if (!doc) return;
      if (!force && isDirty(doc)) {
        if (!window.confirm("文件 " + path + " 有未保存更改，仍要关闭吗？")) {
          return;
        }
      }
      var index = state.openTabs.indexOf(path);
      if (index >= 0) {
        state.openTabs.splice(index, 1);
      }
      delete state.docs[path];
      if (state.activePath === path) {
        var next = state.openTabs.length
          ? state.openTabs[Math.min(index, state.openTabs.length - 1)]
          : null;
        state.activePath = next;
        var nextDoc = next ? state.docs[next] : null;
        state.deleteEnabled = !!nextDoc && !nextDoc.isNew && !nextDoc.loading && !nextDoc.loadError;
      }
      renderTree();
      renderTabs();
      showActiveDoc(false);
    }

    function markContentChanged(doc) {
      if (!doc) return;
      doc.content = textarea.value;
      if (doc.isNew) {
        doc.isNew = doc.content.length > 0 ? true : doc.isNew;
      }
      renderHighlight(doc);
      renderTabs();
      updateToolbar();
      updateStatus(doc);
      if (!findBar.hidden) refreshFindMatches(true);
    }

    // Editor input & selection
    textarea.addEventListener("input", function () {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      markContentChanged(doc);
    });

    textarea.addEventListener("scroll", function () {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      doc.scrollTop = textarea.scrollTop;
      doc.scrollLeft = textarea.scrollLeft;
      codePre.scrollTop = textarea.scrollTop;
      codePre.scrollLeft = textarea.scrollLeft;
      updateActiveLine();
    });

    textarea.addEventListener("keyup", function () {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      doc.cursorStart = textarea.selectionStart || 0;
      doc.cursorEnd = textarea.selectionEnd || 0;
      updateActiveLine();
      updateStatus(doc);
    });

    textarea.addEventListener("click", function () {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      updateActiveLine();
      updateStatus(doc);
    });

    textarea.addEventListener("keydown", function (event) {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      var key = event.key;
      var meta = event.ctrlKey || event.metaKey;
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
          indentSelection(!event.shiftKey);
        } else if (event.shiftKey) {
          outdentCurrentLine();
        } else {
          insertTextAtCursor(INDENT);
        }
        return;
      }
      if (key === "Enter" && !event.ctrlKey && !event.metaKey && !event.altKey) {
        event.preventDefault();
        insertNewlineWithIndent();
        return;
      }
      if (!meta && !event.altKey && (key === "{" || key === "[" || key === "(" || key === '"' || key === "'" || key === "`")) {
        if (textarea.selectionStart === textarea.selectionEnd) {
          var pairs = { "{": "}", "[": "]", "(": ")", '"': '"', "'": "'", "`": "`" };
          var closing = pairs[key];
          var value = textarea.value;
          var start = textarea.selectionStart;
          var next = value.charAt(start);
          if (next === closing) {
            event.preventDefault();
            textarea.setSelectionRange(start + 1, start + 1);
            return;
          }
          event.preventDefault();
          var before = value.slice(0, start);
          var after = value.slice(textarea.selectionEnd);
          textarea.value = before + key + closing + after;
          textarea.setSelectionRange(start + 1, start + 1);
          markContentChanged(doc);
          return;
        }
      }
      if (!meta && !event.altKey && (key === "}" || key === "]" || key === ")" || key === '"' || key === "'" || key === "`")) {
        var value2 = textarea.value;
        var start2 = textarea.selectionStart;
        if (start2 === textarea.selectionEnd && value2.charAt(start2) === key) {
          event.preventDefault();
          textarea.setSelectionRange(start2 + 1, start2 + 1);
          updateActiveLine();
          updateStatus(doc);
          return;
        }
      }
    });

    function insertTextAtCursor(text) {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      var start = textarea.selectionStart;
      var end = textarea.selectionEnd;
      textarea.setRangeText(text, start, end, "end");
      markContentChanged(doc);
    }

    function indentSelection(indent) {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      var value = textarea.value;
      var start = textarea.selectionStart;
      var end = textarea.selectionEnd;
      var lineStart = value.lastIndexOf("\n", start - 1) + 1;
      var lineEnd = value.indexOf("\n", end);
      if (lineEnd < 0) lineEnd = value.length;
      var block = value.slice(lineStart, lineEnd);
      var lines = block.split("\n");
      var changed;
      if (indent) {
        changed = lines.map(function (line) { return INDENT + line; }).join("\n");
      } else {
        changed = lines.map(function (line) {
          if (line.indexOf(INDENT) === 0) return line.slice(INDENT.length);
          if (line.indexOf(" ") === 0) return line.slice(1);
          return line;
        }).join("\n");
      }
      textarea.value = value.slice(0, lineStart) + changed + value.slice(lineEnd);
      var newStart = lineStart;
      var newEnd = lineStart + changed.length;
      textarea.setSelectionRange(newStart, newEnd);
      markContentChanged(doc);
    }

    function outdentCurrentLine() {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      var value = textarea.value;
      var pos = textarea.selectionStart;
      var lineStart = value.lastIndexOf("\n", pos - 1) + 1;
      if (value.slice(lineStart, lineStart + INDENT.length) === INDENT) {
        textarea.value = value.slice(0, lineStart) + value.slice(lineStart + INDENT.length);
        textarea.setSelectionRange(pos - INDENT.length, pos - INDENT.length);
        markContentChanged(doc);
      } else if (value.charAt(lineStart) === " ") {
        textarea.value = value.slice(0, lineStart) + value.slice(lineStart + 1);
        textarea.setSelectionRange(pos - 1, pos - 1);
        markContentChanged(doc);
      }
    }

    function insertNewlineWithIndent() {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      var value = textarea.value;
      var start = textarea.selectionStart;
      var end = textarea.selectionEnd;
      var lineStart = value.lastIndexOf("\n", start - 1) + 1;
      var currentLine = value.slice(lineStart, start);
      var indentMatch = /^[ \t]*/.exec(currentLine);
      var indent = indentMatch ? indentMatch[0] : "";
      var beforeChar = value.charAt(start - 1);
      var afterChar = value.charAt(end);
      var closing = { "{": "}", "[": "]", "(": ")" };
      var extra = beforeChar === "{" || beforeChar === "[" || beforeChar === "(" || beforeChar === ":" ? INDENT : "";
      if (closing[beforeChar] && afterChar === closing[beforeChar]) {
        var insertion = "\n" + indent + INDENT + "\n" + indent;
        textarea.value = value.slice(0, start) + insertion + value.slice(end);
        var caret = start + 1 + indent.length + INDENT.length;
        textarea.setSelectionRange(caret, caret);
      } else {
        var insert = "\n" + indent + extra;
        textarea.value = value.slice(0, start) + insert + value.slice(end);
        var newCaret = start + insert.length;
        textarea.setSelectionRange(newCaret, newCaret);
      }
      markContentChanged(doc);
    }

    // Find / replace
    function refreshFindMatches(resetIndex) {
      var doc = getActiveDoc();
      if (!doc || doc.binary) {
        findBar.hidden = true;
        return;
      }
      var query = findInput.value;
      var matches = findMatches(doc.content, query, caseInput.checked);
      state.find.matches = matches;
      if (matches.length === 0) {
        state.find.index = -1;
      } else if (resetIndex || state.find.index >= matches.length) {
        state.find.index = 0;
      }
      matchCount.textContent = !query
        ? ""
        : matches.length === 0
        ? "0 匹配"
        : state.find.index >= 0
        ? state.find.index + 1 + " / " + matches.length
        : matches.length + " 匹配";
    }

    function selectMatch(index) {
      var matches = state.find.matches;
      if (!matches.length) return;
      state.find.index = ((index % matches.length) + matches.length) % matches.length;
      var match = matches[state.find.index];
      textarea.setSelectionRange(match.start, match.end);
      var value = textarea.value;
      var line = value.slice(0, match.start).split("\n").length;
      var style = window.getComputedStyle(textarea);
      var lineHeight = parseFloat(style.lineHeight) || 21;
      var paddingTop = parseFloat(style.paddingTop) || 16;
      var targetTop = (line - 1) * lineHeight - (textarea.clientHeight - lineHeight * 2) / 2;
      textarea.scrollTop = Math.max(0, targetTop + paddingTop);
      codePre.scrollTop = textarea.scrollTop;
      gutterInner.style.transform = "translateY(" + -textarea.scrollTop + "px)";
      refreshFindMatches(false);
      updateActiveLine();
      updateStatus(getActiveDoc());
    }

    function openFind() {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      findBar.hidden = false;
      var selected = textarea.value.slice(textarea.selectionStart, textarea.selectionEnd);
      if (selected && selected.indexOf("\n") === -1) {
        findInput.value = selected;
      }
      refreshFindMatches(true);
      findInput.focus();
      findInput.select();
    }

    function closeFind() {
      findBar.hidden = true;
      textarea.focus();
    }

    function replaceCurrent() {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      refreshFindMatches(false);
      if (!state.find.matches.length) return;
      if (state.find.index < 0) state.find.index = 0;
      var match = state.find.matches[state.find.index];
      var replacement = replaceInput.value;
      var value = textarea.value;
      textarea.value = value.slice(0, match.start) + replacement + value.slice(match.end);
      var caret = match.start + replacement.length;
      textarea.setSelectionRange(caret, caret);
      markContentChanged(doc);
      refreshFindMatches(false);
    }

    function replaceAll() {
      var doc = getActiveDoc();
      if (!doc || doc.binary) return;
      var query = findInput.value;
      if (!query) return;
      var matches = findMatches(doc.content, query, caseInput.checked);
      if (!matches.length) return;
      var value = doc.content;
      for (var i = matches.length - 1; i >= 0; i -= 1) {
        value = value.slice(0, matches[i].start) + replaceInput.value + value.slice(matches[i].end);
      }
      textarea.value = value;
      markContentChanged(doc);
      refreshFindMatches(true);
    }

    findButton.addEventListener("click", openFind);
    closeFindButton.addEventListener("click", closeFind);
    findInput.addEventListener("input", function () {
      refreshFindMatches(true);
    });
    findInput.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        if (state.find.matches.length === 0) refreshFindMatches(true);
        if (state.find.matches.length > 0) {
          selectMatch(state.find.index + (event.shiftKey ? -1 : 1));
        }
      } else if (event.key === "Escape") {
        event.preventDefault();
        closeFind();
      }
    });
    replaceInput.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        replaceCurrent();
      } else if (event.key === "Escape") {
        event.preventDefault();
        closeFind();
      }
    });
    caseInput.addEventListener("change", function () {
      refreshFindMatches(true);
    });
    prevMatchButton.addEventListener("click", function () {
      if (!state.find.matches.length) refreshFindMatches(true);
      if (state.find.matches.length) selectMatch(state.find.index - 1);
    });
    nextMatchButton.addEventListener("click", function () {
      if (!state.find.matches.length) refreshFindMatches(true);
      if (state.find.matches.length) selectMatch(state.find.index + 1);
    });
    replaceButton.addEventListener("click", replaceCurrent);
    replaceAllButton.addEventListener("click", replaceAll);
    editorPanel.addEventListener("keydown", function (event) {
      if (event.key === "Escape" && !findBar.hidden && event.target !== findInput && event.target !== replaceInput) {
        event.preventDefault();
        closeFind();
      }
    });

    function saveActive() {
      var doc = getActiveDoc();
      if (!doc || !canSave(doc)) return;
      doc.content = textarea.value;
      var path = doc.path;
      var content = doc.content;
      var body = {
        site_id: siteId,
        path: path,
        content: content
      };
      if (!doc.isNew && doc.sha256 !== null) {
        body.expected_sha256 = doc.sha256;
      }
      doc.saving = true;
      saveButton.disabled = true;
      updateStatus(doc);
      updateToolbar();
      renderTabs();
      apiPost("/api/file/save", body)
        .then(function (data) {
          if (state.docs[path] !== doc) return;
          if (data && typeof data.sha256 === "string") {
            doc.sha256 = data.sha256;
          }
          doc.savedContent = doc.content;
          doc.isNew = false;
          doc.saving = false;
          state.deleteEnabled = true;
          messages.show("success", "保存成功：" + path);
          if (state.activePath === path) {
            renderTabs();
            updateBreadcrumb();
            updateStatus(doc);
            updateToolbar();
          }
          if (!findBar.hidden) refreshFindMatches(true);
          return refreshFiles();
        })
        .catch(function (err) {
          doc.saving = false;
          messages.show("error", "保存失败：" + formatError(err));
          if (err && err.code === "conflict") {
            setEditorNotice("保存冲突：文件已被修改，请先刷新或重新打开后再保存。");
          }
          if (state.activePath === path) {
            updateStatus(doc);
          }
        })
        .then(function () {
          if (state.docs[path] === doc && state.activePath === path) {
            updateStatus(doc);
          }
          updateToolbar();
          renderTabs();
        });
    }

    function revertActive() {
      var doc = getActiveDoc();
      if (!doc || doc.binary || doc.loading || doc.loadError) return;
      if (doc.isNew) {
        if (doc.content.length > 0 && !window.confirm("放弃未保存的新文件内容？")) return;
        textarea.value = "";
        doc.content = "";
        doc.isNew = true;
        doc.cursorStart = 0;
        doc.cursorEnd = 0;
        doc.sha256 = null;
        renderHighlight(doc);
        renderTabs();
        updateToolbar();
        updateStatus(doc);
        return;
      }
      if (isDirty(doc) && !window.confirm("放弃对 " + doc.path + " 的未保存更改并重新读取？")) {
        return;
      }
      var path = doc.path;
      revertButton.disabled = true;
      apiGet("/api/file?site_id=" + encodedSite + "&path=" + encodeURIComponent(path))
        .then(function (data) {
          if (state.docs[path] !== doc) return;
          doc.content = typeof data.content === "string" ? normalizeText(data.content) : "";
          doc.savedContent = doc.content;
          doc.sha256 = typeof data.sha256 === "string" ? data.sha256 : doc.sha256;
          doc.loadError = "";
          doc.loading = false;
          doc.cursorStart = 0;
          doc.cursorEnd = 0;
          doc.scrollTop = 0;
          doc.scrollLeft = 0;
          if (state.activePath === path) {
            textarea.value = doc.content;
            textarea.setSelectionRange(0, 0);
            textarea.scrollTop = 0;
            textarea.scrollLeft = 0;
            renderHighlight(doc);
            updateStatus(doc);
            renderTabs();
            updateToolbar();
          }
          messages.show("success", "已还原：" + path);
          if (!findBar.hidden) refreshFindMatches(true);
        })
        .catch(function (err) {
          messages.show("error", "还原失败：" + formatError(err));
        })
        .then(function () {
          updateToolbar();
        });
    }

    function deleteActive() {
      var doc = getActiveDoc();
      if (!doc) return;
      if (!state.deleteEnabled) return;
      if (doc.isNew) {
        closeTab(doc.path);
        return;
      }
      var path = doc.path;
      if (!window.confirm("确认删除文件 " + path + " ？此操作会立即生效。")) {
        return;
      }
      var body = {
        site_id: siteId,
        path: path
      };
      if (doc.sha256 !== null) {
        body.expected_sha256 = doc.sha256;
      }
      deleteButton.disabled = true;
      apiPost("/api/file/delete", body)
        .then(function () {
          messages.show("success", "已删除：" + path);
          closeTab(path, true);
          return refreshFiles();
        })
        .catch(function (err) {
          messages.show("error", "删除失败：" + formatError(err));
          updateToolbar();
        });
    }

    saveButton.addEventListener("click", saveActive);
    revertButton.addEventListener("click", revertActive);
    deleteButton.addEventListener("click", deleteActive);

    refreshButton.addEventListener("click", function () {
      messages.clear();
      refreshButton.disabled = true;
      var activePath = state.activePath;
      refreshFiles()
        .then(function () {
          refreshButton.disabled = false;
          if (!activePath) {
            messages.show("success", "文件列表已更新");
            return;
          }
          var doc = state.docs[activePath];
          if (!doc || doc.isNew) {
            messages.show("success", "文件列表已更新");
            return;
          }
          var exists = false;
          for (var i = 0; i < state.files.length; i += 1) {
            if (state.files[i].path === activePath) {
              exists = true;
              break;
            }
          }
          if (!exists) {
            closeTab(activePath, true);
            messages.show("error", "文件已不存在：" + activePath);
            return;
          }
          if (!isDirty(doc)) {
            revertActive();
          } else {
            messages.show("success", "文件列表已更新，未保存内容已保留");
          }
        })
        .catch(function () {
          refreshButton.disabled = false;
        });
    });

    newFileButton.addEventListener("click", function () {
      var path = newPathInput.value.trim();
      if (!path) {
        messages.show("error", "请输入新建文本文件路径");
        return;
      }
      if (state.docs[path]) {
        newPathInput.value = "";
        activateDoc(path);
        return;
      }
      var doc = {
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
        scrollLeft: 0
      };
      state.docs[path] = doc;
      state.openTabs.push(path);
      state.activePath = path;
      state.deleteEnabled = false;
      newPathInput.value = "";
      renderTree();
      renderTabs();
      showActiveDoc(true);
      updateToolbar();
    });

    filterInput.addEventListener("input", function () {
      state.filter = filterInput.value;
      clearFilterButton.hidden = state.filter.length === 0;
      renderTree();
    });
    clearFilterButton.addEventListener("click", function () {
      state.filter = "";
      filterInput.value = "";
      clearFilterButton.hidden = true;
      renderTree();
      filterInput.focus();
    });
    collapseButton.addEventListener("click", function () {
      state.filter = "";
      filterInput.value = "";
      clearFilterButton.hidden = true;
      for (var key in state.expanded) {
        if (Object.prototype.hasOwnProperty.call(state.expanded, key)) {
          state.expanded[key] = key === "";
        }
      }
      renderTree();
    });

    workbench.addEventListener("keydown", function (event) {
      var meta = event.ctrlKey || event.metaKey;
      if (meta && (event.key === "p" || event.key === "P")) {
        var tag = event.target && event.target.tagName ? event.target.tagName.toLowerCase() : "";
        if (tag === "textarea" || !event.shiftKey) {
          event.preventDefault();
          filterInput.focus();
          filterInput.select();
        }
      }
      if (meta && (event.key === "s" || event.key === "S")) {
        if (event.target !== textarea) {
          event.preventDefault();
          saveActive();
        }
      }
    });

    // Upload queue state & controls
    function updateUploadControls() {
      var pendingCount = 0;
      for (var i = 0; i < uploadItems.length; i += 1) {
        if (uploadItems[i].status !== "done") pendingCount += 1;
      }
      var deletePending = 0;
      for (var d = 0; d < deleteItems.length; d += 1) {
        if (deleteItems[d].status !== "submitted") deletePending += 1;
      }
      startButton.disabled =
        uploading || uploadId !== null || (pendingCount === 0 && deletePending === 0);
      abortButton.disabled = uploading || uploadId === null;
      clearQueueButton.disabled = uploading || uploadId !== null;
      filesInput.disabled = uploading;
      dirInput.disabled = uploading;
      addDeleteButton.disabled = uploading || uploadId !== null;
    }

    function renderQueue() {
      clear(queueBox);
      if (uploadItems.length === 0) {
        queueBox.appendChild(el("p", "muted", "队列为空"));
      }
      for (var i = 0; i < uploadItems.length; i += 1) {
        (function (item) {
          var row = el("div", "upload-row");
          var info = el("div", "upload-row-info");
          info.appendChild(el("span", "upload-file-name mono", item.file.name));
          info.appendChild(el("span", "upload-file-size muted", formatBytes(item.file.size)));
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

          var percent =
            item.file.size > 0
              ? Math.floor((Math.min(item.progress, item.file.size) / item.file.size) * 100)
              : item.status === "done"
              ? 100
              : 0;
          var statusClass = "upload-status muted";
          if (item.status === "done") statusClass = "upload-status ok";
          else if (item.status === "failed") statusClass = "upload-status error";
          var statusText = item.statusText || "";
          if (item.status === "pending") statusText = "等待上传";
          else if (item.status === "uploading") statusText = "上传中 " + percent + "%";
          else if (item.status === "done") statusText = "完成 100%";
          else if (item.status === "failed") statusText = "失败：" + (item.message || "上传失败");
          row.appendChild(el("span", statusClass, statusText));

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
      for (var i = 0; i < deleteItems.length; i += 1) {
        (function (item) {
          var row = el("div", "upload-row delete-row");
          row.appendChild(el("span", "upload-file-name mono", item.path));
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
      if (!fileList || fileList.length === 0) return;
      var targetDir = targetDirInput.value.trim().replace(/^\/+|\/+$/g, "");
      for (var i = 0; i < fileList.length; i += 1) {
        var file = fileList[i];
        var relative =
          file.webkitRelativePath && file.webkitRelativePath.length > 0
            ? file.webkitRelativePath
            : file.name;
        var path = targetDir ? targetDir + "/" + relative : relative;
        var inDeleteQueue = false;
        for (var d = 0; d < deleteItems.length; d += 1) {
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
      if (uploading || uploadId !== null) return;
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
      for (var i = 0; i < deleteItems.length; i += 1) {
        if (deleteItems[i].path === path) {
          messages.show("error", "该路径已在删除队列中");
          return;
        }
      }
      for (var u = 0; u < uploadItems.length; u += 1) {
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
      if (start >= item.file.size) return Promise.resolve();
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
      if (uploading || uploadId !== null) return;
      if (uploadItems.length === 0 && deleteItems.length === 0) {
        messages.show("error", "上传队列为空");
        return;
      }
      for (var i = 0; i < uploadItems.length; i += 1) {
        uploadItems[i].path = String(uploadItems[i].path || "").trim();
        if (!uploadItems[i].path) {
          messages.show("error", "请为每个文件填写目标站点路径");
          return;
        }
        for (var d = 0; d < deleteItems.length; d += 1) {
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
          for (var d = 0; d < deleteItems.length; d += 1) {
            (function (item) {
              chain = chain.then(function () {
                return processDelete(item);
              });
            })(deleteItems[d]);
          }
          for (var f = 0; f < uploadItems.length; f += 1) {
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
      for (var i = 0; i < uploadItems.length; i += 1) {
        uploadItems[i].status = "pending";
        uploadItems[i].statusText = "";
        uploadItems[i].message = "";
        uploadItems[i].progress = 0;
      }
      for (var d = 0; d < deleteItems.length; d += 1) {
        deleteItems[d].status = "pending";
        deleteItems[d].message = "";
      }
      renderQueue();
      renderDeleteQueue();
    }

    abortButton.addEventListener("click", function () {
      if (uploadId === null || uploading) return;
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

    // Initial paint
    renderTabs();
    updateBreadcrumb();
    updateStatus(null);
    showEmptyForActive(null);
    updateToolbar();
    renderTree();
    renderQueue();
    renderDeleteQueue();
    refreshFiles();

    return {
      refresh: refreshFiles
    };
  }

  window.TesseraAdminFiles = { render: render };
})();
