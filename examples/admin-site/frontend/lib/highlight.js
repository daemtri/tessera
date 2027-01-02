import { html } from "tessera";

function token(cls, text) {
  return { cls: cls, text: text };
}

function highlightJs(code, jsonMode) {
  const out = [];
  let i = 0;
  const n = code.length;
  const keywords = jsonMode
    ? { true: true, false: true, null: true }
    : {
        async: true, await: true, break: true, case: true,
        catch: true, class: true, const: true, continue: true,
        default: true, delete: true, do: true, else: true,
        export: true, extends: true, finally: true, for: true,
        from: true, function: true, get: true, if: true,
        import: true, in: true, instanceof: true, let: true,
        new: true, of: true, return: true, set: true,
        static: true, super: true, switch: true, this: true,
        throw: true, try: true, typeof: true, var: true,
        void: true, while: true, with: true, yield: true,
        true: true, false: true, null: true, undefined: true
      };
  const builtins = {
    Array: true, Boolean: true, Date: true, Error: true,
    JSON: true, Map: true, Math: true, Number: true,
    Object: true, Promise: true, RegExp: true, Set: true,
    String: true, Symbol: true, app: true, console: true,
    globalThis: true, module: true, exports: true,
    process: true, require: true, window: true, document: true
  };
  while (i < n) {
    const ch = code.charAt(i);
    if (/\s/.test(ch)) {
      out.push(ch);
      i += 1;
      continue;
    }
    if (!jsonMode && ch === "/" && code.charAt(i + 1) === "/") {
      let lineEnd = code.indexOf("\n", i);
      if (lineEnd < 0) lineEnd = n;
      out.push(token("tok-com", code.slice(i, lineEnd)));
      i = lineEnd;
      continue;
    }
    if (!jsonMode && ch === "/" && code.charAt(i + 1) === "*") {
      let blockEnd = code.indexOf("*/", i + 2);
      blockEnd = blockEnd < 0 ? n : blockEnd + 2;
      out.push(token("tok-com", code.slice(i, blockEnd)));
      i = blockEnd;
      continue;
    }
    if (ch === '"' || ch === "'" || (!jsonMode && ch === "`")) {
      const quote = ch;
      let j = i + 1;
      while (j < n) {
        const current = code.charAt(j);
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
      let cls = "tok-str";
      if (jsonMode && quote === '"') {
        let look = j;
        while (look < n && (code.charAt(look) === " " || code.charAt(look) === "\t")) {
          look += 1;
        }
        if (code.charAt(look) === ":") {
          cls = "tok-key";
        }
      }
      out.push(token(cls, code.slice(i, j)));
      i = j;
      continue;
    }
    if (
      /[0-9]/.test(ch) ||
      (ch === "-" &&
        /[0-9]/.test(code.charAt(i + 1)) &&
        (i === 0 || !/[A-Za-z0-9_$]/.test(code.charAt(i - 1))))
    ) {
      const numMatch = /^-?(?:0[xX][0-9a-fA-F]+|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/.exec(
        code.slice(i)
      );
      if (numMatch) {
        out.push(token("tok-num", numMatch[0]));
        i += numMatch[0].length;
        continue;
      }
    }
    if (/[A-Za-z_$]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < n && /[A-Za-z0-9_$]/.test(code.charAt(i))) {
        i += 1;
      }
      const word = code.slice(start, i);
      let wordClass = "";
      if (keywords[word]) {
        wordClass = "tok-kw";
      } else if (builtins[word]) {
        wordClass = "tok-builtin";
      } else {
        let next = i;
        while (next < n && (code.charAt(next) === " " || code.charAt(next) === "\t")) {
          next += 1;
        }
        if (code.charAt(next) === "(") {
          wordClass = "tok-fn";
        } else if (/^[A-Z]/.test(word)) {
          wordClass = "tok-type";
        }
      }
      out.push(wordClass ? token(wordClass, word) : word);
      continue;
    }
    if ("{}[]().,:;=+-*/%<>!&|?~".indexOf(ch) >= 0) {
      out.push(token("tok-punct", ch));
    } else {
      out.push(ch);
    }
    i += 1;
  }
  return out;
}

function highlightToml(code) {
  const out = [];
  let i = 0;
  const n = code.length;
  let lineHasContent = false;
  while (i < n) {
    const ch = code.charAt(i);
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
      let end = code.indexOf("\n", i);
      if (end < 0) end = n;
      out.push(token("tok-com", code.slice(i, end)));
      i = end;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const quote = ch;
      let j = i + 1;
      while (j < n) {
        const current = code.charAt(j);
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
      out.push(token("tok-str", code.slice(i, j)));
      lineHasContent = true;
      i = j;
      continue;
    }
    if (ch === "[") {
      const close = code.indexOf("]", i + 1);
      const nextLine = code.indexOf("\n", i + 1);
      if (close >= 0 && (nextLine < 0 || close < nextLine)) {
        out.push(token("tok-type", code.slice(i, close + 1)));
        lineHasContent = true;
        i = close + 1;
        continue;
      }
    }
    if (/[A-Za-z0-9_-]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < n && /[A-Za-z0-9_-]/.test(code.charAt(i))) {
        i += 1;
      }
      const word = code.slice(start, i);
      let look = i;
      while (look < n && (code.charAt(look) === " " || code.charAt(look) === "\t")) {
        look += 1;
      }
      if (code.charAt(look) === "=") {
        out.push(token("tok-key", word));
      } else if (word === "true" || word === "false") {
        out.push(token("tok-kw", word));
      } else if (/^[+-]?\d/.test(word)) {
        out.push(token("tok-num", word));
      } else {
        out.push(word);
      }
      lineHasContent = true;
      continue;
    }
    if (ch === "=") {
      out.push(token("tok-punct", ch));
    } else if ("{}[],.".indexOf(ch) >= 0) {
      out.push(token("tok-punct", ch));
    } else {
      out.push(ch);
    }
    lineHasContent = true;
    i += 1;
  }
  return out;
}

function highlightHtml(code) {
  const out = [];
  let i = 0;
  const n = code.length;
  while (i < n) {
    if (code.indexOf("<!--", i) === i) {
      let commentEnd = code.indexOf("-->", i + 4);
      commentEnd = commentEnd < 0 ? n : commentEnd + 3;
      out.push(token("tok-com", code.slice(i, commentEnd)));
      i = commentEnd;
      continue;
    }
    const ch = code.charAt(i);
    if (ch !== "<") {
      let nextTag = code.indexOf("<", i);
      if (nextTag < 0) nextTag = n;
      const text = code.slice(i, nextTag);
      const pieces = text.split(/(&[A-Za-z0-9#]+;)/);
      for (let p = 0; p < pieces.length; p += 1) {
        if (!pieces[p]) continue;
        if (p % 2 === 1) {
          out.push(token("tok-num", pieces[p]));
        } else {
          out.push(pieces[p]);
        }
      }
      i = nextTag;
      continue;
    }
    let j = i + 1;
    let quote = "";
    while (j < n) {
      const c = code.charAt(j);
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
    const tag = code.slice(i, j);
    const match = /^<\s*(\/?)\s*([A-Za-z0-9:-]+)?/.exec(tag);
    if (!match) {
      out.push(token("tok-meta", tag));
      i = j;
      continue;
    }
    out.push(token("tok-punct", "<"));
    if (match[1]) {
      out.push(token("tok-punct", "/"));
    }
    if (match[2]) {
      out.push(token("tok-tag", match[2]));
    }
    const rest = tag.slice(match[0].length);
    const attrRe = /(\s+)([A-Za-z_:][A-Za-z0-9_.:-]*)(\s*=\s*)("[^"]*"|'[^']*')?/g;
    let lastIndex = 0;
    let attrMatch;
    while ((attrMatch = attrRe.exec(rest)) !== null) {
      if (attrMatch.index > lastIndex) {
        out.push(token("tok-punct", rest.slice(lastIndex, attrMatch.index)));
      }
      out.push(attrMatch[1]);
      out.push(token("tok-attr", attrMatch[2]));
      out.push(token("tok-punct", attrMatch[3]));
      if (attrMatch[4]) {
        out.push(token("tok-str", attrMatch[4]));
      }
      lastIndex = attrRe.lastIndex;
    }
    if (lastIndex < rest.length) {
      out.push(token("tok-punct", rest.slice(lastIndex)));
    }
    i = j;
  }
  return out;
}

function highlightCss(code) {
  const out = [];
  let i = 0;
  const n = code.length;
  let depth = 0;
  while (i < n) {
    const ch = code.charAt(i);
    if (/\s/.test(ch)) {
      out.push(ch);
      i += 1;
      continue;
    }
    if (ch === "/" && code.charAt(i + 1) === "*") {
      let end = code.indexOf("*/", i + 2);
      end = end < 0 ? n : end + 2;
      out.push(token("tok-com", code.slice(i, end)));
      i = end;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const quote = ch;
      let j = i + 1;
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
      out.push(token("tok-str", code.slice(i, j)));
      i = j;
      continue;
    }
    if (ch === "@") {
      const atMatch = /^@[A-Za-z-]+/.exec(code.slice(i));
      if (atMatch) {
        out.push(token("tok-kw", atMatch[0]));
        i += atMatch[0].length;
        continue;
      }
    }
    if (ch === "#") {
      const colorMatch = /^#[0-9a-fA-F]{3,8}\b/.exec(code.slice(i));
      if (colorMatch) {
        out.push(token("tok-num", colorMatch[0]));
        i += colorMatch[0].length;
        continue;
      }
    }
    if (/[0-9]/.test(ch) || (ch === "-" && /[0-9.]/.test(code.charAt(i + 1)))) {
      const numMatch = /^-?(?:\d+\.?\d*|\.\d+)(?:[A-Za-z%]+)?/.exec(code.slice(i));
      if (numMatch) {
        out.push(token("tok-num", numMatch[0]));
        i += numMatch[0].length;
        continue;
      }
    }
    if (/[A-Za-z_-]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < n && /[A-Za-z0-9_-]/.test(code.charAt(i))) {
        i += 1;
      }
      const word = code.slice(start, i);
      let look = i;
      while (look < n && (code.charAt(look) === " " || code.charAt(look) === "\t")) {
        look += 1;
      }
      if (depth > 0 && code.charAt(look) === ":") {
        out.push(token("tok-key", word));
      } else if (code.charAt(look) === "(") {
        out.push(token("tok-fn", word));
      } else {
        out.push(token("tok-tag", word));
      }
      continue;
    }
    if (ch === "{") {
      depth += 1;
      out.push(token("tok-punct", ch));
    } else if (ch === "}") {
      depth = Math.max(0, depth - 1);
      out.push(token("tok-punct", ch));
    } else if ("()[]:;,>+~".indexOf(ch) >= 0) {
      out.push(token("tok-punct", ch));
    } else {
      out.push(ch);
    }
    i += 1;
  }
  return out;
}

function markdownInline(text) {
  const parts = String(text).split(/(`[^`]+`|\*\*[^*]+\*\*)/);
  const out = [];
  for (let i = 0; i < parts.length; i += 1) {
    const part = parts[i];
    if (!part) continue;
    if (part.charAt(0) === "`" && part.charAt(part.length - 1) === "`") {
      out.push(token("tok-str", part));
    } else if (part.indexOf("**") === 0) {
      out.push(token("tok-key", part));
    } else {
      out.push(part);
    }
  }
  return out;
}

function highlightMarkdown(code) {
  const lines = code.split("\n");
  const out = [];
  let inFence = false;
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (/^\s*```/.test(line)) {
      inFence = !inFence;
      out.push(token("tok-str", line));
    } else if (inFence) {
      out.push(token("tok-str", line));
    } else if (/^\s{0,3}#{1,6}\s/.test(line)) {
      out.push(token("tok-type", line));
    } else if (/^\s*>/.test(line)) {
      out.push(token("tok-com", line));
    } else if (/^\s*[-*+]\s/.test(line) || /^\s*\d+\.\s/.test(line)) {
      const marker = /^\s*(?:[-*+]|\d+\.)\s/.exec(line)[0];
      out.push(token("tok-punct", marker));
      const inline = markdownInline(line.slice(marker.length));
      for (let m = 0; m < inline.length; m += 1) out.push(inline[m]);
    } else {
      const inline = markdownInline(line);
      for (let m = 0; m < inline.length; m += 1) out.push(inline[m]);
    }
    if (i < lines.length - 1) {
      out.push("\n");
    }
  }
  return out;
}

function tokenize(code, language) {
  if (language === "javascript") return highlightJs(String(code), false);
  if (language === "json") return highlightJs(String(code), true);
  if (language === "toml") return highlightToml(String(code));
  if (language === "html") return highlightHtml(String(code));
  if (language === "css") return highlightCss(String(code));
  if (language === "markdown") return highlightMarkdown(String(code));
  return [String(code)];
}

export function highlightCode(code, language) {
  const tokens = tokenize(code, language);
  const out = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const item = tokens[i];
    if (typeof item === "string") {
      out.push(item);
    } else {
      out.push(html.span({ class: item.cls, key: "tok-" + i }, item.text));
    }
  }
  return out;
}
