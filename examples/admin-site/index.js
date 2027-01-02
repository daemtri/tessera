// Example Tessera admin site: an ordinary JS site with its own demo access
// control. Copy this directory to sites/<site_id>, rename site.toml.example to
// site.toml, change the settings below, and grant `sites` in config.toml:
//
// [capabilities.sites.<site_id>]
// allowed_sites = ["*"]
// allow_create = true
// allow_delete = false
//
// This access control is plain site JS, not host authentication. Replace the
// default credentials and session_secret, and serve it over HTTPS.

import sites from "sites";
import hash from "hash";
import crypto from "crypto";
import url from "url";

var adminUsername = app.settings.admin_username;
var adminPassword = app.settings.admin_password;
var sessionSecret = app.settings.session_secret;
if (
  typeof adminUsername !== "string" || adminUsername.length === 0 ||
  typeof adminPassword !== "string" || adminPassword.length === 0 ||
  typeof sessionSecret !== "string" || sessionSecret.length === 0
) {
  throw new Error("admin settings missing");
}

var SESSION_COOKIE = "tessera_admin_session";
var SESSION_TTL_SECONDS = 43200;
var MAX_LOGIN_BODY_BYTES = 8192;
var FORM_CONTENT_TYPE = "application/x-www-form-urlencoded";
var HEX_SHA256 = /^[0-9a-f]{64}$/;
var NONCE_HEX = /^[0-9a-f]{32}$/;
var EXP_DIGITS = /^[1-9][0-9]{0,15}$/;

function sha256Hex(text) {
  return hash.digest("sha256", text, { outputEncoding: "hex" });
}

function constantTimeEqualHex(a, b) {
  if (typeof a !== "string" || typeof b !== "string") {
    return false;
  }
  if (!HEX_SHA256.test(a) || !HEX_SHA256.test(b)) {
    return false;
  }
  return crypto.timingSafeEqual(a, b, { encoding: "hex" });
}

function sessionKey() {
  var data = "tessera-admin-session-v1\u0000" +
    adminUsername + "\u0000" + adminPassword;
  var options = { outputEncoding: "hex" };
  return hash.hmac("sha256", sessionSecret, data, options);
}

function signSession(exp, nonce) {
  var key = sessionKey();
  var data = "v1." + exp + "." + nonce;
  var options = { keyEncoding: "hex", outputEncoding: "hex" };
  return hash.hmac("sha256", key, data, options);
}

function createSession() {
  var now = Math.floor(Date.now() / 1000);
  var exp = now + SESSION_TTL_SECONDS;
  var randomOptions = { encoding: "hex" };
  var nonce = crypto.randomBytes(16, randomOptions);
  var mac = signSession(exp, nonce);
  return "v1." + exp + "." + nonce + "." + mac;
}

function verifySession(token) {
  if (typeof token !== "string" || token.length === 0 || token.length > 256) {
    return null;
  }
  var parts = token.split(".");
  if (parts.length !== 4 || parts[0] !== "v1") {
    return null;
  }
  var expText = parts[1];
  var nonce = parts[2];
  var mac = parts[3];
  if (!EXP_DIGITS.test(expText) || !NONCE_HEX.test(nonce) || !HEX_SHA256.test(mac)) {
    return null;
  }
  var exp = Number(expText);
  if (!isFinite(exp)) {
    return null;
  }
  var now = Math.floor(Date.now() / 1000);
  if (!(now < exp)) {
    return null;
  }
  if (exp - now > SESSION_TTL_SECONDS) {
    return null;
  }
  var expected = signSession(expText, nonce);
  var valid = constantTimeEqualHex(mac, expected);
  if (!valid) {
    return null;
  }
  return { exp: exp, nonce: nonce };
}

function parseCookies(header) {
  var cookies = Object.create(null);
  if (typeof header !== "string") {
    return cookies;
  }
  var parts = header.split(";");
  for (var i = 0; i < parts.length; i++) {
    var part = parts[i].trim();
    if (part.length === 0) {
      continue;
    }
    var eq = part.indexOf("=");
    if (eq <= 0) {
      continue;
    }
    var name = part.slice(0, eq).trim();
    var value = part.slice(eq + 1).trim();
    if (name.length === 0) {
      continue;
    }
    if (!Object.prototype.hasOwnProperty.call(cookies, name)) {
      cookies[name] = value;
    }
  }
  return cookies;
}

function currentSession(ctx) {
  if (!ctx || !ctx.headers || typeof ctx.headers !== "object") {
    return null;
  }
  var cookies = parseCookies(ctx.headers["cookie"]);
  var token = cookies[SESSION_COOKIE];
  if (typeof token !== "string") {
    return null;
  }
  return verifySession(token);
}

function isHttpsRequest(ctx) {
  if (!ctx || !ctx.headers || typeof ctx.headers !== "object") {
    return false;
  }
  return ctx.headers["x-forwarded-proto"] === "https";
}

function cookieHeader(token, maxAge, ctx) {
  var parts = [
    SESSION_COOKIE + "=" + token,
    "Path=/",
    "HttpOnly",
    "SameSite=Strict",
    "Max-Age=" + String(maxAge)
  ];
  if (isHttpsRequest(ctx)) {
    parts.push("Secure");
  }
  return parts.join("; ");
}

function clearCookie(ctx) {
  return cookieHeader("", 0, ctx);
}

function redirect(ctx, location, headers) {
  var out = {};
  if (headers && typeof headers === "object") {
    var keys = Object.keys(headers);
    for (var i = 0; i < keys.length; i++) {
      out[keys[i]] = headers[keys[i]];
    }
  }
  out["Location"] = location;
  return ctx.text(303, "", out);
}

function utf8Length(text) {
  var length = 0;
  for (var i = 0; i < text.length; i++) {
    var code = text.charCodeAt(i);
    if (code < 0x80) {
      length += 1;
    } else if (code < 0x800) {
      length += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      var next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        length += 4;
        i += 1;
      } else {
        length += 3;
      }
    } else {
      length += 3;
    }
  }
  return length;
}

function apiJson(ctx, status, payload) {
  var headers = { "Cache-Control": "no-store" };
  return ctx.json(status, payload, headers);
}

function apiError(ctx, status, code, message) {
  var error = { code: code, message: message };
  var body = { ok: false, error: error };
  return apiJson(ctx, status, body);
}

function requirePageSession(ctx) {
  var session = currentSession(ctx);
  if (!session) {
    return redirect(ctx, "/login");
  }
  return null;
}

function requireApiSession(ctx) {
  var session = currentSession(ctx);
  if (!session) {
    return apiError(ctx, 401, "unauthorized", "需要登录");
  }
  var method = String(ctx.method || "").toUpperCase();
  if (method !== "GET" && method !== "HEAD") {
    var headers = ctx.headers;
    var csrf = undefined;
    if (headers && typeof headers === "object") {
      csrf = headers["x-tessera-admin"];
    }
    if (csrf !== "1") {
      return apiError(ctx, 403, "forbidden", "缺少管理请求头");
    }
  }
  return null;
}

function statusForErrorCode(code) {
  var clientErrors = [
    "invalid_argument",
    "invalid_path",
    "invalid_config",
    "upload_incomplete"
  ];
  if (clientErrors.indexOf(code) !== -1) {
    return 400;
  }
  if (code === "validation_failed") {
    return 422;
  }
  if (code === "not_found") {
    return 404;
  }
  if (code === "already_exists" || code === "conflict") {
    return 409;
  }
  if (code === "limit_exceeded") {
    return 413;
  }
  if (code === "forbidden") {
    return 403;
  }
  return 500;
}

function callSites(method, params) {
  try {
    var safeParams = params || {};
    var data = sites.call(method, safeParams);
    var successBody = { ok: true, data: data };
    return { status: 200, body: successBody };
  } catch (err) {
    var code = "io_error";
    if (err && typeof err.code === "string" && err.code.length > 0) {
      code = err.code;
    }
    var message = String(err);
    if (err && typeof err.message === "string") {
      message = err.message;
    }
    var prefix = code + ": ";
    if (message.indexOf(prefix) === 0) {
      message = message.slice(prefix.length);
    }
    var error = { code: code, message: message };
    var failureBody = { ok: false, error: error };
    return { status: statusForErrorCode(code), body: failureBody };
  }
}

function sendApiResult(ctx, result) {
  return apiJson(ctx, result.status, result.body);
}

function apiUnexpected(ctx) {
  return apiError(ctx, 500, "io_error", "内部错误");
}

function queryParam(ctx, name) {
  if (!ctx.query || typeof ctx.query !== "object") {
    return undefined;
  }
  return ctx.query[name];
}

function readJsonBody(ctx) {
  if (typeof ctx.bodyError === "string" && ctx.bodyError.length > 0) {
    return null;
  }
  var body = ctx.body;
  if (!body || typeof body !== "object") {
    return null;
  }
  if (Array.isArray(body)) {
    return null;
  }
  var proto = Object.getPrototypeOf(body);
  if (proto !== Object.prototype && proto !== null) {
    return null;
  }
  return body;
}

function apiGet(handler) {
  return function (ctx) {
    var blocked = requireApiSession(ctx);
    if (blocked) {
      return blocked;
    }
    try {
      return handler(ctx);
    } catch (err) {
      return apiUnexpected(ctx);
    }
  };
}

function apiPost(handler) {
  return function (ctx) {
    var blocked = requireApiSession(ctx);
    if (blocked) {
      return blocked;
    }
    var body = readJsonBody(ctx);
    if (body === null) {
      return apiError(ctx, 400, "invalid_argument", "请求体必须是 JSON 对象");
    }
    try {
      return handler(ctx, body);
    } catch (err) {
      return apiUnexpected(ctx);
    }
  };
}

function handleLoginPage(ctx) {
  var session = currentSession(ctx);
  if (session) {
    return redirect(ctx, "/");
  }
  var error = queryParam(ctx, "error") === "1";
  return ctx.page(
    { error: error },
    { title: "登录 · Tessera 站点管理" }
  );
}

function handleLoginSubmit(ctx) {
  var headers = ctx.headers;
  var contentType = "";
  if (headers && typeof headers["content-type"] === "string") {
    contentType = headers["content-type"];
  }
  var lowered = contentType.toLowerCase();
  if (lowered.indexOf(FORM_CONTENT_TYPE) !== 0) {
    return apiError(ctx, 415, "invalid_argument", "需要表单提交");
  }
  var raw = "";
  if (typeof ctx.bodyText === "string") {
    raw = ctx.bodyText;
  }
  if (utf8Length(raw) > MAX_LOGIN_BODY_BYTES) {
    return apiError(ctx, 413, "limit_exceeded", "请求过大");
  }
  var form = null;
  try {
    form = url.decodeQuery(raw);
  } catch (err) {
    form = null;
  }
  if (!form || typeof form !== "object" || Array.isArray(form)) {
    return apiError(ctx, 400, "invalid_argument", "登录参数非法");
  }
  var username = form.username;
  var password = form.password;
  if (typeof username !== "string" || typeof password !== "string") {
    return apiError(ctx, 400, "invalid_argument", "登录参数非法");
  }
  var usernameDigest = sha256Hex(username);
  var expectedUsername = sha256Hex(adminUsername);
  var usernameOk = constantTimeEqualHex(usernameDigest, expectedUsername);
  var passwordDigest = sha256Hex(password);
  var expectedPassword = sha256Hex(adminPassword);
  var passwordOk = constantTimeEqualHex(passwordDigest, expectedPassword);
  if (!usernameOk || !passwordOk) {
    return redirect(ctx, "/login?error=1");
  }
  var token = createSession();
  var cookie = cookieHeader(token, SESSION_TTL_SECONDS, ctx);
  var responseHeaders = { "Set-Cookie": cookie };
  return redirect(ctx, "/", responseHeaders);
}

function handleLogout(ctx) {
  var blocked = requireApiSession(ctx);
  if (blocked) {
    return blocked;
  }
  var cookie = clearCookie(ctx);
  var headers = { "Set-Cookie": cookie, "Cache-Control": "no-store" };
  return ctx.text(204, "", headers);
}

function handleIndex(ctx) {
  var blocked = requirePageSession(ctx);
  if (blocked) {
    return blocked;
  }
  return ctx.page({ title: "Tessera 站点管理" });
}

function handlePageFallback(ctx) {
  var blocked = requirePageSession(ctx);
  if (blocked) {
    return blocked;
  }
  return ctx.page({ title: "Tessera 站点管理" });
}

function apiSitesList(ctx) {
  var params = {};
  var result = callSites("sites.list", params);
  return sendApiResult(ctx, result);
}

function apiSiteGet(ctx) {
  var params = { id: queryParam(ctx, "site_id") };
  var result = callSites("sites.get", params);
  return sendApiResult(ctx, result);
}

function apiFilesList(ctx) {
  var params = { id: queryParam(ctx, "site_id") };
  var result = callSites("files.list", params);
  return sendApiResult(ctx, result);
}

function apiFileRead(ctx) {
  var params = {
    id: queryParam(ctx, "site_id"),
    path: queryParam(ctx, "path")
  };
  var result = callSites("files.read", params);
  return sendApiResult(ctx, result);
}

function apiSitesCreate(ctx, body) {
  var params = { id: body.id, draft: body.draft };
  var result = callSites("sites.create", params);
  return sendApiResult(ctx, result);
}

function apiSiteConfig(ctx, body) {
  var params = {
    id: body.site_id,
    draft: body.draft,
    expected_revision: body.expected_revision
  };
  var result = callSites("sites.update_config", params);
  return sendApiResult(ctx, result);
}

function apiSiteConfigRaw(ctx, body) {
  var params = {
    id: body.site_id,
    config_toml: body.config_toml,
    expected_revision: body.expected_revision
  };
  var result = callSites("sites.save_raw_config", params);
  return sendApiResult(ctx, result);
}

function apiSiteDelete(ctx, body) {
  var params = { id: body.id, confirm_id: body.confirm_id };
  var result = callSites("sites.delete", params);
  return sendApiResult(ctx, result);
}

function apiFileSave(ctx, body) {
  var params = {
    id: body.site_id,
    path: body.path,
    content: body.content,
    expected_sha256: body.expected_sha256
  };
  var result = callSites("files.write", params);
  return sendApiResult(ctx, result);
}

function apiFileDelete(ctx, body) {
  var params = {
    id: body.site_id,
    path: body.path,
    expected_sha256: body.expected_sha256
  };
  var result = callSites("files.delete", params);
  return sendApiResult(ctx, result);
}

function apiUploadBegin(ctx, body) {
  var params = { site_id: body.site_id };
  var result = callSites("uploads.begin", params);
  return sendApiResult(ctx, result);
}

function apiUploadAddFile(ctx, body) {
  var params = {
    upload_id: body.upload_id,
    path: body.path,
    size: body.size
  };
  var result = callSites("uploads.add_file", params);
  return sendApiResult(ctx, result);
}

function apiUploadChunk(ctx, body) {
  var params = {
    upload_id: body.upload_id,
    path: body.path,
    offset: body.offset,
    data_base64: body.data_base64
  };
  var result = callSites("uploads.chunk", params);
  return sendApiResult(ctx, result);
}

function apiUploadFinishFile(ctx, body) {
  var params = {
    upload_id: body.upload_id,
    path: body.path
  };
  var result = callSites("uploads.finish_file", params);
  return sendApiResult(ctx, result);
}

function apiUploadDeletePath(ctx, body) {
  var params = {
    upload_id: body.upload_id,
    path: body.path
  };
  var result = callSites("uploads.delete_path", params);
  return sendApiResult(ctx, result);
}

function apiUploadCommit(ctx, body) {
  var params = { upload_id: body.upload_id };
  var result = callSites("uploads.commit", params);
  return sendApiResult(ctx, result);
}

function apiUploadAbort(ctx, body) {
  var params = { upload_id: body.upload_id };
  var result = callSites("uploads.abort", params);
  return sendApiResult(ctx, result);
}

app.get("/login", handleLoginPage);
app.post("/login", handleLoginSubmit);
app.post("/logout", handleLogout);
app.get("/", handleIndex);
app.notFound(handlePageFallback);

app.get("/api/sites", apiGet(apiSitesList));
app.get("/api/site", apiGet(apiSiteGet));
app.get("/api/files", apiGet(apiFilesList));
app.get("/api/file", apiGet(apiFileRead));

app.post("/api/sites/create", apiPost(apiSitesCreate));
app.post("/api/site/config", apiPost(apiSiteConfig));
app.post("/api/site/config/raw", apiPost(apiSiteConfigRaw));
app.post("/api/site/delete", apiPost(apiSiteDelete));
app.post("/api/file/save", apiPost(apiFileSave));
app.post("/api/file/delete", apiPost(apiFileDelete));

app.post("/api/upload/begin", apiPost(apiUploadBegin));
app.post("/api/upload/add-file", apiPost(apiUploadAddFile));
app.post("/api/upload/chunk", apiPost(apiUploadChunk));
app.post("/api/upload/finish-file", apiPost(apiUploadFinishFile));
app.post("/api/upload/delete-path", apiPost(apiUploadDeletePath));
app.post("/api/upload/commit", apiPost(apiUploadCommit));
app.post("/api/upload/abort", apiPost(apiUploadAbort));
