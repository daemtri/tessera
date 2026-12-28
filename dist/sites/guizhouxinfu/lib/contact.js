var MAX_CONTACT_BYTES = 16 * 1024;
var BAD_REQUEST = "请求格式有误，请刷新页面后重试。";
var VALIDATION_ERROR = "请检查表单中标出的内容。";
var INTERESTS = [
  "软件定制与系统集成",
  "数据服务与技术咨询",
  "数字营销与广告传播",
  "数字文创与内容服务",
  "企业咨询与教育培训",
  "会展活动与综合策划",
  "许可项目咨询",
  "其他合作"
];
var FIELD_TYPES = {
  name: "string",
  company: "string",
  phone: "string",
  email: "string",
  interest: "string",
  message: "string",
  consent: "boolean",
  website: "string"
};
var PHONE_RE = /^[0-9+() -]+$/;
var EMAIL_RE = /^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$/;
var CREATE_TABLE_SQL = "CREATE TABLE IF NOT EXISTS contact_messages (" +
  "reference VARCHAR(32) NOT NULL PRIMARY KEY, " +
  "name VARCHAR(100) NOT NULL, " +
  "company VARCHAR(100) NOT NULL DEFAULT '', " +
  "phone VARCHAR(24) NOT NULL DEFAULT '', " +
  "email VARCHAR(120) NOT NULL DEFAULT '', " +
  "interest VARCHAR(100) NOT NULL, " +
  "message TEXT NOT NULL, " +
  "consent INTEGER NOT NULL DEFAULT 1, " +
  "created_at VARCHAR(40) NOT NULL)";
var CREATE_INDEX_SQL = "CREATE INDEX IF NOT EXISTS idx_contact_messages_created_at ON contact_messages (created_at)";
var RETENTION_MS = 365 * 24 * 60 * 60 * 1000;
var SCHEMA_STALE_MS = 2100;
var schemaReady = null;
var schemaStartedAt = 0;

function ensureSchema() {
  var now = Date.now();
  if (schemaReady && schemaStartedAt > 0 && now - schemaStartedAt > SCHEMA_STALE_MS) {
    // A request timing out during schema initialization leaves its Promise pending
    // forever because the host suppresses stale DB settlement; drop stale attempts.
    schemaReady = null;
    schemaStartedAt = 0;
  }
  if (!schemaReady) {
    schemaStartedAt = now;
    var attempt;
    attempt = app.db.exec(CREATE_TABLE_SQL).then(function () {
      return app.db.exec(CREATE_INDEX_SQL);
    }).then(function () {
      if (schemaReady === attempt) {
        schemaStartedAt = 0;
      }
    }).catch(function (err) {
      if (schemaReady === attempt) {
        schemaReady = null;
        schemaStartedAt = 0;
      }
      throw err;
    });
    schemaReady = attempt;
  }
  return schemaReady;
}

function badRequest(ctx) {
  return ctx.json(400, { ok: false, error: BAD_REQUEST });
}

function singleLine(value) {
  var s = String(value === undefined || value === null ? "" : value);
  s = s.replace(/^\s+|\s+$/g, "");
  if (!s) return "";
  return s.replace(/\s+/g, " ");
}

function multiline(value) {
  var s = String(value === undefined || value === null ? "" : value);
  s = s.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  s = s.replace(/[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]/g, "");
  return s.replace(/^\s+|\s+$/g, "");
}

function runeLength(s) {
  var n = 0;
  for (var i = 0; i < s.length; i++) {
    var code = s.charCodeAt(i);
    if (code >= 0xD800 && code <= 0xDBFF && i + 1 < s.length) {
      var next = s.charCodeAt(i + 1);
      if (next >= 0xDC00 && next <= 0xDFFF) i++;
    }
    n++;
  }
  return n;
}

function pad2(n) {
  return (n < 10 ? "0" : "") + n;
}

function newLeadID() {
  var now = new Date();
  var date = now.getFullYear() + pad2(now.getMonth() + 1) + pad2(now.getDate());
  var hex = "";
  for (var i = 0; i < 6; i++) {
    hex += Math.floor(Math.random() * 16).toString(16);
  }
  return "XF-" + date + "-" + hex.toUpperCase();
}

function stringField(body, key) {
  var v = body[key];
  return v === undefined || v === null ? "" : v;
}

function validate(body) {
  var errors = {};

  var name = singleLine(stringField(body, "name"));
  var nameLen = runeLength(name);
  if (nameLen === 0) {
    errors.name = "请填写您的称呼。";
  } else if (nameLen > 40) {
    errors.name = "称呼请控制在 40 个字以内。";
  }

  var company = singleLine(stringField(body, "company"));
  if (runeLength(company) > 100) {
    errors.company = "公司或机构名称请控制在 100 个字以内。";
  }

  var phone = singleLine(stringField(body, "phone"));
  if (phone !== "") {
    var digits = 0;
    for (var i = 0; i < phone.length; i++) {
      var code = phone.charCodeAt(i);
      if (code >= 48 && code <= 57) digits++;
    }
    if (runeLength(phone) > 24 || !PHONE_RE.test(phone) || digits < 6 || digits > 20) {
      errors.phone = "请填写有效的手机号码或固定电话。";
    }
  }

  var email = singleLine(stringField(body, "email"));
  if (email !== "") {
    if (runeLength(email) > 120 || !EMAIL_RE.test(email)) {
      errors.email = "请填写有效的电子邮箱地址。";
    }
  }

  if (phone === "" && email === "") {
    errors.contact = "手机号与邮箱至少填写一项，方便我们与您联系。";
  }

  var interest = singleLine(stringField(body, "interest"));
  if (INTERESTS.indexOf(interest) === -1) {
    errors.interest = "请选择想咨询的方向。";
  }

  var message = multiline(stringField(body, "message"));
  var messageLen = runeLength(message);
  if (messageLen < 10) {
    errors.message = "请再详细描述一下您的需求（至少 10 个字）。";
  } else if (messageLen > 2000) {
    errors.message = "需求描述请控制在 2000 个字以内。";
  }

  if (body.consent !== true) {
    errors.consent = "请先阅读并同意《隐私说明》。";
  }

  return errors;
}

function cleanedData(body) {
  return {
    name: singleLine(stringField(body, "name")),
    company: singleLine(stringField(body, "company")),
    phone: singleLine(stringField(body, "phone")),
    email: singleLine(stringField(body, "email")),
    interest: singleLine(stringField(body, "interest")),
    message: multiline(stringField(body, "message"))
  };
}

function hasErrors(errors) {
  for (var key in errors) {
    if (Object.prototype.hasOwnProperty.call(errors, key)) return true;
  }
  return false;
}

function utf8Length(s) {
  var bytes = 0;
  for (var i = 0; i < s.length; i++) {
    var code = s.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xD800 && code <= 0xDBFF && i + 1 < s.length) {
      var next = s.charCodeAt(i + 1);
      if (next >= 0xDC00 && next <= 0xDFFF) {
        bytes += 4;
        i++;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function errorSummary(err) {
  if (err && err.message) return String(err.message);
  return String(err);
}

async function post(ctx) {
  if (typeof ctx.bodyText === "string" && utf8Length(ctx.bodyText) > MAX_CONTACT_BYTES) {
    return ctx.json(413, { ok: false, error: "提交内容过长，请精简后重试。" });
  }
  if (ctx.bodyError) {
    return badRequest(ctx);
  }
  var body = ctx.body;
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return badRequest(ctx);
  }

  var keys = Object.keys(body);
  var i;
  for (i = 0; i < keys.length; i++) {
    if (!Object.prototype.hasOwnProperty.call(FIELD_TYPES, keys[i])) {
      return badRequest(ctx);
    }
  }
  for (i = 0; i < keys.length; i++) {
    var key = keys[i];
    var value = body[key];
    if (value === undefined || value === null) continue;
    if (typeof value !== FIELD_TYPES[key]) {
      return badRequest(ctx);
    }
  }

  // Honeypot field: bots get a plausible success response without validation or persistence.
  var website = stringField(body, "website");
  if (singleLine(website) !== "") {
    return ctx.json(200, { ok: true, id: newLeadID() });
  }

  var errors = validate(body);
  if (hasErrors(errors)) {
    return ctx.json(422, {
      ok: false,
      error: VALIDATION_ERROR,
      fields: errors
    });
  }

  var id = newLeadID();
  try {
    await ensureSchema();
    var row = cleanedData(body);
    row.reference = id;
    row.consent = 1;
    row.created_at = new Date().toISOString();
    await app.db.table("contact_messages").create(row);
  } catch (err) {
    console.error("保存联系表单失败", errorSummary(err));
    return ctx.json(500, { ok: false, error: "提交失败，请稍后重试。" });
  }
  return ctx.json(200, { ok: true, id: id });
}

async function cleanup() {
  var cutoff = new Date(Date.now() - RETENTION_MS).toISOString();
  try {
    await app.db.table("contact_messages").where("created_at < ?", cutoff).delete();
  } catch (err) {
    console.error("清理联系表单失败", errorSummary(err));
  }
}

module.exports = {
  post: post,
  cleanup: cleanup
};
