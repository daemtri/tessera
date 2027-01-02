// Minimal DOM implementation for exercising the frontend runtime inside Boa.
// Test-only shim: enough for hydration, events, controlled inputs, and routing.
(function () {
  "use strict";

  var VOID = {
    area: true, base: true, br: true, col: true, embed: true, hr: true,
    img: true, input: true, link: true, meta: true, param: true, source: true,
    track: true, wbr: true
  };

  function decodeEntities(text) {
    return String(text)
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&quot;/g, '"')
      .replace(/&#x27;|&#39;/g, "'")
      .replace(/&amp;/g, "&");
  }

  function escapeText(text) {
    return String(text)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  function escapeAttr(text) {
    return escapeText(text).replace(/"/g, "&quot;");
  }

  function BaseNode() {
    this.parentNode = null;
    this._listeners = {};
  }

  BaseNode.prototype.addEventListener = function (type, fn) {
    if (!this._listeners[type]) {
      this._listeners[type] = [];
    }
    this._listeners[type].push(fn);
  };

  BaseNode.prototype.removeEventListener = function (type, fn) {
    var list = this._listeners[type];
    if (!list) {
      return;
    }
    var idx = list.indexOf(fn);
    if (idx !== -1) {
      list.splice(idx, 1);
    }
  };

  BaseNode.prototype.dispatchEvent = function (event) {
    return dispatchEventOn(this, event);
  };

  Object.defineProperties(BaseNode.prototype, {
    firstChild: {
      get: function () {
        return this.childNodes && this.childNodes.length > 0 ? this.childNodes[0] : null;
      }
    },
    lastChild: {
      get: function () {
        return this.childNodes && this.childNodes.length > 0 ? this.childNodes[this.childNodes.length - 1] : null;
      }
    },
    nextSibling: {
      get: function () {
        if (!this.parentNode || !this.parentNode.childNodes) {
          return null;
        }
        var list = this.parentNode.childNodes;
        var idx = list.indexOf(this);
        return idx >= 0 && idx + 1 < list.length ? list[idx + 1] : null;
      }
    },
    previousSibling: {
      get: function () {
        if (!this.parentNode || !this.parentNode.childNodes) {
          return null;
        }
        var list = this.parentNode.childNodes;
        var idx = list.indexOf(this);
        return idx > 0 ? list[idx - 1] : null;
      }
    }
  });

  BaseNode.prototype.appendChild = function (node) {
    return this.insertBefore(node, null);
  };

  BaseNode.prototype.insertBefore = function (node, reference) {
    if (!this.childNodes) {
      this.childNodes = [];
    }
    if (node.parentNode) {
      node.parentNode.removeChild(node);
    }
    if (reference === null || reference === undefined) {
      this.childNodes.push(node);
    } else {
      var idx = this.childNodes.indexOf(reference);
      if (idx === -1) {
        throw new Error("insertBefore reference node is not a child");
      }
      this.childNodes.splice(idx, 0, node);
    }
    node.parentNode = this;
    return node;
  };

  BaseNode.prototype.removeChild = function (node) {
    var idx = this.childNodes ? this.childNodes.indexOf(node) : -1;
    if (idx === -1) {
      throw new Error("removeChild node is not a child");
    }
    this.childNodes.splice(idx, 1);
    node.parentNode = null;
    return node;
  };

  function dispatchEventOn(node, event) {
    if (typeof event === "string") {
      event = { type: event };
    }
    if (!event.type) {
      event.type = "";
    }
    if (!event.preventDefault) {
      event.preventDefault = function () {
        this.defaultPrevented = true;
      };
    }
    if (!event.stopPropagation) {
      event.stopPropagation = function () {
        this._stopped = true;
      };
    }
    if (event.target === undefined || event.target === null) {
      event.target = node;
    }
    var current = node;
    while (current) {
      event.currentTarget = current;
      var list = current._listeners ? current._listeners[event.type] : null;
      if (list && list.length > 0) {
        var copy = list.slice();
        for (var i = 0; i < copy.length; i++) {
          copy[i].call(current, event);
        }
      }
      if (event._stopped || current === document) {
        break;
      }
      if (current.parentNode) {
        current = current.parentNode;
      } else if (current === document.documentElement) {
        current = document;
      } else {
        current = null;
      }
    }
    return !event.defaultPrevented;
  }

  function TextNode(data) {
    BaseNode.call(this);
    this.nodeType = 3;
    this._data = String(data === undefined ? "" : data);
  }
  TextNode.prototype = Object.create(BaseNode.prototype);
  TextNode.prototype.constructor = TextNode;
  Object.defineProperties(TextNode.prototype, {
    data: {
      get: function () { return this._data; },
      set: function (value) { this._data = String(value); }
    },
    nodeValue: {
      get: function () { return this._data; },
      set: function (value) { this._data = String(value); }
    },
    textContent: {
      get: function () { return this._data; },
      set: function (value) { this._data = String(value); }
    }
  });

  function CommentNode(data) {
    BaseNode.call(this);
    this.nodeType = 8;
    this._data = String(data === undefined ? "" : data);
  }
  CommentNode.prototype = Object.create(BaseNode.prototype);
  CommentNode.prototype.constructor = CommentNode;
  Object.defineProperties(CommentNode.prototype, {
    data: {
      get: function () { return this._data; },
      set: function (value) { this._data = String(value); }
    },
    nodeValue: {
      get: function () { return this._data; },
      set: function (value) { this._data = String(value); }
    },
    textContent: {
      get: function () { return ""; },
      set: function () {}
    }
  });

  function createStyle(owner) {
    var map = {};
    var style = {};
    function sync() {
      var out = "";
      for (var key in map) {
        if (Object.prototype.hasOwnProperty.call(map, key)) {
          out += key + ":" + map[key] + ";";
        }
      }
      if (owner && owner.attributes) {
        owner.attributes.style = out;
      }
    }
    style.setProperty = function (name, value) {
      name = String(name).toLowerCase();
      if (value === "" || value === null || value === undefined) {
        delete map[name];
      } else {
        map[name] = String(value);
      }
      sync();
    };
    style.getPropertyValue = function (name) {
      name = String(name).toLowerCase();
      return Object.prototype.hasOwnProperty.call(map, name) ? map[name] : "";
    };
    Object.defineProperty(style, "cssText", {
      get: function () {
        var out = "";
        for (var key in map) {
          if (Object.prototype.hasOwnProperty.call(map, key)) {
            out += key + ":" + map[key] + ";";
          }
        }
        return out;
      },
      set: function (value) {
        for (var old in map) {
          if (Object.prototype.hasOwnProperty.call(map, old)) {
            delete map[old];
          }
        }
        var parts = String(value || "").split(";");
        for (var i = 0; i < parts.length; i++) {
          var part = parts[i].trim();
          if (part === "") {
            continue;
          }
          var colon = part.indexOf(":");
          if (colon <= 0) {
            continue;
          }
          map[part.slice(0, colon).trim().toLowerCase()] = part.slice(colon + 1).trim();
        }
        sync();
      }
    });
    return style;
  }

  function Element(tag) {
    BaseNode.call(this);
    this.nodeType = 1;
    this.localName = String(tag).toLowerCase();
    this.tagName = this.localName.toUpperCase();
    this.attributes = {};
    this.childNodes = [];
    this.style = createStyle(this);
    this.value = "";
    this.checked = false;
    this.selected = false;
    this.disabled = false;
    this.hidden = false;
    this.readOnly = false;
    this.required = false;
    this.multiple = false;
    this.open = false;
  }
  Element.prototype = Object.create(BaseNode.prototype);
  Element.prototype.constructor = Element;

  Object.defineProperty(Element.prototype, "className", {
    get: function () {
      return this.attributes["class"] || "";
    },
    set: function (value) {
      this.attributes["class"] = String(value);
    }
  });

  Object.defineProperty(Element.prototype, "textContent", {
    get: function () {
      var out = "";
      for (var i = 0; i < this.childNodes.length; i++) {
        var child = this.childNodes[i];
        if (child.nodeType === 3) {
          out += child.data;
        } else if (child.nodeType === 1) {
          out += child.textContent;
        }
      }
      return out;
    },
    set: function (value) {
      while (this.childNodes.length > 0) {
        this.removeChild(this.childNodes[this.childNodes.length - 1]);
      }
      if (value !== "" && value !== null && value !== undefined) {
        this.appendChild(document.createTextNode(String(value)));
      }
    }
  });

  Object.defineProperty(Element.prototype, "innerHTML", {
    get: function () {
      return serializeChildren(this);
    },
    set: function (value) {
      while (this.childNodes.length > 0) {
        this.removeChild(this.childNodes[this.childNodes.length - 1]);
      }
      parseHtmlInto(this, String(value || ""));
    }
  });

  Element.prototype.setAttribute = function (name, value) {
    name = String(name).toLowerCase();
    var stringValue = String(value === null || value === undefined ? "" : value);
    this.attributes[name] = stringValue;
    if (name === "style") {
      this.style.cssText = stringValue;
    } else if (name === "checked" || name === "selected" || name === "disabled" ||
               name === "hidden" || name === "readonly" || name === "required" ||
               name === "multiple" || name === "open") {
      var propName = name === "readonly" ? "readOnly" : name;
      this[propName] = true;
    } else if (name === "value" && (this.localName === "input" || this.localName === "textarea" || this.localName === "select")) {
      this.value = stringValue;
    }
  };

  Element.prototype.getAttribute = function (name) {
    name = String(name).toLowerCase();
    return Object.prototype.hasOwnProperty.call(this.attributes, name) ? this.attributes[name] : null;
  };

  Element.prototype.hasAttribute = function (name) {
    name = String(name).toLowerCase();
    return Object.prototype.hasOwnProperty.call(this.attributes, name);
  };

  Element.prototype.removeAttribute = function (name) {
    name = String(name).toLowerCase();
    if (Object.prototype.hasOwnProperty.call(this.attributes, name)) {
      delete this.attributes[name];
    }
    if (name === "checked" || name === "selected" || name === "disabled" ||
        name === "hidden" || name === "readonly" || name === "required" ||
        name === "multiple" || name === "open") {
      var propName = name === "readonly" ? "readOnly" : name;
      this[propName] = false;
    }
  };

  Element.prototype.querySelector = function (selector) {
    return querySelectorIn(this, selector);
  };

  function matchesSelector(element, selector) {
    if (selector.charAt(0) === "#") {
      return element.getAttribute("id") === selector.slice(1);
    }
    if (selector.charAt(0) === ".") {
      var classes = (element.attributes["class"] || "").split(/\s+/);
      return classes.indexOf(selector.slice(1)) !== -1;
    }
    return element.localName === selector.toLowerCase();
  }

  function querySelectorIn(root, selector) {
    var stack = root.childNodes ? root.childNodes.slice() : [];
    while (stack.length > 0) {
      var node = stack.shift();
      if (node.nodeType === 1) {
        if (matchesSelector(node, selector)) {
          return node;
        }
        for (var i = 0; i < node.childNodes.length; i++) {
          stack.push(node.childNodes[i]);
        }
      }
    }
    return null;
  }

  function serializeChildren(node) {
    var out = "";
    for (var i = 0; i < node.childNodes.length; i++) {
      var child = node.childNodes[i];
      if (child.nodeType === 3) {
        if (node.localName === "script" || node.localName === "style") {
          out += child.data;
        } else {
          out += escapeText(child.data);
        }
      } else if (child.nodeType === 8) {
        out += "<!--" + child.data + "-->";
      } else if (child.nodeType === 1) {
        out += "<" + child.localName;
        var names = Object.keys(child.attributes);
        for (var j = 0; j < names.length; j++) {
          out += " " + names[j] + '="' + escapeAttr(child.attributes[names[j]]) + '"';
        }
        if (VOID[child.localName]) {
          out += ">";
        } else {
          out += ">" + serializeChildren(child) + "</" + child.localName + ">";
        }
      }
    }
    return out;
  }

  function parseHtmlInto(parent, html) {
    var stack = [parent];
    var i = 0;
    var length = html.length;
    while (i < length) {
      var lt = html.indexOf("<", i);
      if (lt === -1) {
        appendText(parent, stack, html.slice(i));
        break;
      }
      if (lt > i) {
        appendText(parent, stack, html.slice(i, lt));
      }
      if (html.slice(lt, lt + 4) === "<!--") {
        var commentEnd = html.indexOf("-->", lt + 4);
        if (commentEnd === -1) {
          commentEnd = length;
        }
        stack[stack.length - 1].appendChild(document.createComment(html.slice(lt + 4, commentEnd)));
        i = commentEnd + 3;
        continue;
      }
      if (html.slice(lt, lt + 2) === "<!") {
        var doctypeEnd = html.indexOf(">", lt);
        i = doctypeEnd === -1 ? length : doctypeEnd + 1;
        continue;
      }
      if (html.charAt(lt + 1) === "/") {
        var closeEnd = html.indexOf(">", lt);
        var closeTag = html.slice(lt + 2, closeEnd).trim().toLowerCase();
        for (var s = stack.length - 1; s >= 1; s--) {
          if (stack[s].localName === closeTag) {
            stack.length = s;
            break;
          }
        }
        i = closeEnd === -1 ? length : closeEnd + 1;
        continue;
      }
      var j = lt + 1;
      var quote = null;
      while (j < length) {
        var ch = html.charAt(j);
        if (quote !== null) {
          if (ch === quote) {
            quote = null;
          }
        } else if (ch === '"' || ch === "'") {
          quote = ch;
        } else if (ch === ">") {
          break;
        }
        j++;
      }
      var inside = html.slice(lt + 1, j);
      i = j + 1;
      var selfClosing = inside.length > 0 && inside.charAt(inside.length - 1) === "/";
      if (selfClosing) {
        inside = inside.slice(0, -1).trim();
      }
      var nameMatch = /^([a-zA-Z][a-zA-Z0-9:-]*)/.exec(inside);
      if (!nameMatch) {
        continue;
      }
      var tag = nameMatch[1].toLowerCase();
      var rest = inside.slice(nameMatch[0].length);
      var element = document.createElement(tag);
      var attrRe = /([^\s=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g;
      var attrMatch;
      while ((attrMatch = attrRe.exec(rest)) !== null) {
        var attrName = attrMatch[1];
        var attrValue = attrMatch[2] !== undefined ? attrMatch[2]
          : (attrMatch[3] !== undefined ? attrMatch[3]
          : (attrMatch[4] !== undefined ? attrMatch[4] : ""));
        element.setAttribute(attrName, decodeEntities(attrValue));
      }
      stack[stack.length - 1].appendChild(element);
      if (tag === "script" || tag === "style") {
        var close = "</" + tag + ">";
        var closeIdx = html.toLowerCase().indexOf(close, i);
        if (closeIdx === -1) {
          closeIdx = length;
        }
        var raw = html.slice(i, closeIdx);
        if (raw !== "") {
          element.appendChild(document.createTextNode(raw));
        }
        i = closeIdx === -1 ? length : closeIdx + close.length;
        continue;
      }
      if (tag === "textarea" || tag === "title") {
        var textClose = "</" + tag + ">";
        var textCloseIdx = html.toLowerCase().indexOf(textClose, i);
        if (textCloseIdx === -1) {
          textCloseIdx = length;
        }
        var rawText = html.slice(i, textCloseIdx);
        if (rawText !== "") {
          element.appendChild(document.createTextNode(decodeEntities(rawText)));
        }
        i = textCloseIdx === -1 ? length : textCloseIdx + textClose.length;
        continue;
      }
      if (!selfClosing && !VOID[tag]) {
        stack.push(element);
      }
    }
  }

  function appendText(parent, stack, text) {
    var decoded = decodeEntities(text);
    if (decoded !== "") {
      stack[stack.length - 1].appendChild(document.createTextNode(decoded));
    }
  }

  function Document() {
    this.nodeType = 9;
    this.parentNode = null;
    this._listeners = {};
    this.documentElement = new Element("html");
    this.documentElement.parentNode = this;
    this.body = new Element("body");
    this.documentElement.appendChild(this.body);
  }
  Document.prototype.addEventListener = BaseNode.prototype.addEventListener;
  Document.prototype.removeEventListener = BaseNode.prototype.removeEventListener;
  Document.prototype.dispatchEvent = function (event) {
    return dispatchEventOn(this, event);
  };
  Document.prototype.createElement = function (tag) {
    return new Element(tag);
  };
  Document.prototype.createTextNode = function (data) {
    return new TextNode(data);
  };
  Document.prototype.createComment = function (data) {
    return new CommentNode(data);
  };
  Document.prototype.getElementById = function (id) {
    return querySelectorIn(this.documentElement, "#" + id);
  };
  Document.prototype.querySelector = function (selector) {
    if (matchesSelector(this.documentElement, selector)) {
      return this.documentElement;
    }
    return querySelectorIn(this.documentElement, selector);
  };

  var document = new Document();

  var location = {
    origin: "https://demo.example.com",
    pathname: "/",
    search: "",
    hash: ""
  };
  Object.defineProperty(location, "href", {
    get: function () {
      return this.origin + this.pathname + this.search + this.hash;
    }
  });

  function setLocationUrl(url) {
    var resolved = new URL(url, location.href);
    location.pathname = resolved.pathname;
    location.search = resolved.search;
    location.hash = resolved.hash;
  }

  var history = {
    length: 1,
    pushState: function (state, title, url) {
      this.length += 1;
      setLocationUrl(url);
    },
    replaceState: function (state, title, url) {
      setLocationUrl(url);
    }
  };

  function URL(input, base) {
    var value = String(input);
    var baseValue = base === undefined || base === null ? location.href : String(base);
    var origin = "https://demo.example.com";
    var basePath = "/";
    var baseMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^\/?#]+)([^?#]*)/.exec(baseValue);
    if (baseMatch) {
      origin = baseMatch[1];
      basePath = baseMatch[2] || "/";
    }
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(value)) {
      // absolute URL, keep as-is
    } else {
      var rest = value;
      var hash = "";
      var search = "";
      var hashIdx = rest.indexOf("#");
      if (hashIdx !== -1) {
        hash = rest.slice(hashIdx);
        rest = rest.slice(0, hashIdx);
      }
      var queryIdx = rest.indexOf("?");
      if (queryIdx !== -1) {
        search = rest.slice(queryIdx);
        rest = rest.slice(0, queryIdx);
      }
      var path;
      if (rest === "") {
        path = basePath;
      } else if (rest.charAt(0) === "/") {
        path = rest;
      } else {
        var dir = basePath.slice(0, basePath.lastIndexOf("/") + 1);
        path = dir + rest;
      }
      var segments = path.split("/");
      var normalized = [];
      for (var si = 0; si < segments.length; si++) {
        var seg = segments[si];
        if (seg === ".") {
          continue;
        }
        if (seg === "..") {
          if (normalized.length > 1) {
            normalized.pop();
          }
          continue;
        }
        normalized.push(seg);
      }
      path = normalized.join("/");
      if (path.charAt(0) !== "/") {
        path = "/" + path;
      }
      value = origin + path + search + hash;
    }
    var match = /^([a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^\/?#]+)([^?#]*)(\?[^#]*)?(#.*)?$/.exec(value);
    this.href = value;
    this.origin = match ? match[1] : origin;
    this.pathname = match ? (match[2] || "/") : "/";
    this.search = match && match[3] ? match[3] : "";
    this.hash = match && match[4] ? match[4] : "";
  }

  var windowListeners = {};
  var windowObject = {
    location: location,
    history: history,
    addEventListener: function (type, fn) {
      if (!windowListeners[type]) {
        windowListeners[type] = [];
      }
      windowListeners[type].push(fn);
    },
    removeEventListener: function (type, fn) {
      var list = windowListeners[type];
      if (list) {
        var idx = list.indexOf(fn);
        if (idx !== -1) {
          list.splice(idx, 1);
        }
      }
    },
    dispatchEvent: function (event) {
      var list = windowListeners[event.type];
      if (list) {
        var copy = list.slice();
        for (var i = 0; i < copy.length; i++) {
          copy[i].call(windowObject, event);
        }
      }
      return true;
    }
  };

  // A small test harness surface so tests can reset the document between cases.
  document.__reset = function (pathname, search, hash) {
    while (this.body.childNodes.length > 0) {
      this.body.removeChild(this.body.childNodes[this.body.childNodes.length - 1]);
    }
    location.pathname = pathname || "/";
    location.search = search || "";
    location.hash = hash || "";
    history.length = 1;
  };
  document.__setLocation = function (pathname, search, hash) {
    location.pathname = pathname || "/";
    location.search = search || "";
    location.hash = hash || "";
  };

  globalThis.document = document;
  globalThis.window = windowObject;
  globalThis.location = location;
  globalThis.history = history;
  globalThis.URL = URL;
})();
