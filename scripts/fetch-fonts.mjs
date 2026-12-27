#!/usr/bin/env node
/**
 * 生成站点中文字体子集：
 * 扫描模板 / 脚本 / Go 文案中的全部字符，按出现频率分组，
 * 通过 Google Fonts CSS2 的 text= 子集接口下载 woff2，并生成 sites/guizhouxinfu/static/css/fonts.css。
 * 需要网络（fonts.googleapis.com / fonts.gstatic.com）与 Node 18+。
 */
import fs from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const outFonts = path.join(root, 'sites', 'guizhouxinfu', 'static', 'fonts');
const outCss = path.join(root, 'sites', 'guizhouxinfu', 'static', 'css', 'fonts.css');
fs.mkdirSync(outFonts, { recursive: true });
fs.mkdirSync(path.dirname(outCss), { recursive: true });

const sourceFiles = [];
function walk(dir) {
  for (const name of fs.readdirSync(dir)) {
    const p = path.join(dir, name);
    const st = fs.statSync(p);
    if (st.isDirectory()) walk(p);
    else if (/\.(html|js|go)$/.test(name) && !p.includes('node_modules')) sourceFiles.push(p);
  }
}
for (const target of ['sites/guizhouxinfu/templates', 'sites/guizhouxinfu/static/js', 'sites/guizhouxinfu/site.toml']) {
  const p = path.join(root, target);
  if (fs.existsSync(p)) {
    if (fs.statSync(p).isDirectory()) walk(p);
    else sourceFiles.push(p);
  }
}

const counts = new Map();
for (const file of sourceFiles) {
  for (const ch of fs.readFileSync(file, 'utf8')) {
    const cp = ch.codePointAt(0);
    if (cp < 32 || cp === 127 || cp > 0xffff) continue;
    counts.set(ch, (counts.get(ch) || 0) + 1);
  }
}
const chars = [...counts.keys()].sort((a, b) => counts.get(b) - counts.get(a) || a.codePointAt(0) - b.codePointAt(0));
const CHUNK = 200;
const chunks = [];
for (let i = 0; i < chars.length; i += CHUNK) chunks.push(chars.slice(i, i + CHUNK).join(''));
fs.mkdirSync(path.join(root, '.cache'), { recursive: true });
fs.writeFileSync(path.join(root, '.cache', 'glyphs-by-freq.txt'), chars.join(''), 'utf8');
console.log('unique glyphs:', chars.length, 'chunks:', chunks.length);

const UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36';

async function fetchText(url, tries = 3) {
  let lastErr;
  for (let i = 0; i < tries; i++) {
    try {
      const res = await fetch(url, { headers: { 'User-Agent': UA } });
      if (res.ok) return res;
      lastErr = new Error('HTTP ' + res.status);
    } catch (err) {
      lastErr = err;
    }
    await new Promise((r) => setTimeout(r, 800 * (i + 1)));
  }
  throw lastErr;
}

function parseBlocks(css) {
  const blocks = [];
  const re = /@font-face\s*\{([^}]+)\}/g;
  let m;
  while ((m = re.exec(css))) {
    const body = m[1];
    const weight = (body.match(/font-weight:\s*(\d+)/) || [])[1] || '400';
    const style = (body.match(/font-style:\s*(\w+)/) || [])[1] || 'normal';
    const url = ((body.match(/url\(([^)]+)\)/) || [])[1] || '').replace(/['"]/g, '');
    const range = (body.match(/unicode-range:\s*([^;]+);/) || [])[1];
    blocks.push({ weight, style, url, range: range ? range.trim() : null });
  }
  return blocks;
}

function fallbackRange(text) {
  return [...text].map((c) => 'U+' + c.codePointAt(0).toString(16).toUpperCase().padStart(4, '0')).join(', ');
}

async function download(url, dest) {
  const res = await fetchText(url);
  const buf = Buffer.from(await res.arrayBuffer());
  fs.writeFileSync(dest, buf);
  return buf.length;
}

const configs = [
  { family: 'Noto+Serif+SC', spec: 'wght@700', key: 'noto-serif-sc', cssName: 'Noto Serif SC', weight: '700', style: 'normal' },
  { family: 'Noto+Serif+SC', spec: 'wght@900', key: 'noto-serif-sc', cssName: 'Noto Serif SC', weight: '900', style: 'normal' },
  { family: 'Noto+Sans+SC', spec: 'wght@400', key: 'noto-sans-sc', cssName: 'Noto Sans SC', weight: '400', style: 'normal' },
  { family: 'Noto+Sans+SC', spec: 'wght@500', key: 'noto-sans-sc', cssName: 'Noto Sans SC', weight: '500', style: 'normal' }
];

let css = '/* 由 scripts/fetch-fonts.mjs 自动生成：按站点实际用字频率分块的字体子集，请勿手动修改。 */\n';
let totalBytes = 0;
let fileCount = 0;

for (const cfg of configs) {
  let part = 0;
  for (const chunk of chunks) {
    part++;
    const url = 'https://fonts.googleapis.com/css2?family=' + cfg.family + ':' + cfg.spec + '&display=swap&text=' + encodeURIComponent(chunk);
    const res = await fetchText(url);
    const blocks = parseBlocks(await res.text());
    const block = blocks.find((b) => b.weight === cfg.weight && b.style === cfg.style) || blocks[0];
    if (!block || !block.url) throw new Error('No @font-face returned for ' + cfg.key + ' part ' + part);
    const filename = cfg.key + '-' + cfg.weight + '-' + part + '.woff2';
    const bytes = await download(block.url, path.join(outFonts, filename));
    totalBytes += bytes;
    fileCount++;
    const range = block.range || fallbackRange(chunk);
    css += '@font-face{font-family:"' + cfg.cssName + '";src:url("/static/fonts/' + filename + '") format("woff2");font-weight:' + cfg.weight + ';font-style:' + cfg.style + ';font-display:swap;unicode-range:' + range + ';}\n';
    console.log(filename, (bytes / 1024).toFixed(1) + ' KB', 'chars=' + [...chunk].length);
  }
}

// Instrument Serif（拉丁字母与数字展示字体）
const latin = [...Array(95)].map((_, i) => String.fromCharCode(32 + i)).join('') + '·—–°×';
const instUrl = 'https://fonts.googleapis.com/css2?family=Instrument+Serif:ital@0;1&display=swap&text=' + encodeURIComponent(latin);
const instBlocks = parseBlocks(await (await fetchText(instUrl)).text());
for (const style of ['normal', 'italic']) {
  const block = instBlocks.find((b) => b.style === style && b.weight === '400');
  if (!block || !block.url) throw new Error('No Instrument Serif block for ' + style);
  const filename = 'instrument-serif-400' + (style === 'italic' ? '-italic' : '') + '.woff2';
  const bytes = await download(block.url, path.join(outFonts, filename));
  totalBytes += bytes;
  fileCount++;
  css += '@font-face{font-family:"Instrument Serif";src:url("/static/fonts/' + filename + '") format("woff2");font-weight:400;font-style:' + style + ';font-display:swap;}\n';
  console.log(filename, (bytes / 1024).toFixed(1) + ' KB');
}

fs.writeFileSync(outCss, css, 'utf8');
console.log('done:', fileCount, 'files,', (totalBytes / 1024).toFixed(1), 'KB total');
