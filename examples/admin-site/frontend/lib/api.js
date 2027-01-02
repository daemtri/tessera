// Small fetch wrapper shared by the declarative admin UI.
export function api(path, options) {
  const opts = options || {};
  const init = {
    method: opts.method || "GET",
    headers: {
      "Accept": "application/json",
      "Content-Type": "application/json",
      "X-Tessera-Admin": "1"
    },
    credentials: "same-origin"
  };
  if (opts.body !== undefined && opts.body !== null) {
    init.body = typeof opts.body === "string" ? opts.body : JSON.stringify(opts.body);
  }
  return fetch(path, init).then(function (response) {
    if (response.status === 401) {
      try {
        window.location.href = "/login";
      } catch (ignored) {}
      const unauthorized = new Error("需要登录");
      unauthorized.code = "unauthorized";
      unauthorized.status = 401;
      throw unauthorized;
    }
    return response.text().then(function (text) {
      let payload = null;
      if (text) {
        try {
          payload = JSON.parse(text);
        } catch (ignored) {
          payload = null;
        }
      }
      if (!response.ok || !payload || payload.ok !== true) {
        const error = payload && payload.error && typeof payload.error === "object"
          ? payload.error
          : {};
        const code = typeof error.code === "string" ? error.code : "http_error";
        const message = typeof error.message === "string"
          ? error.message
          : ("HTTP " + response.status);
        const failure = new Error(message);
        failure.code = code;
        failure.status = response.status;
        throw failure;
      }
      return payload.data;
    });
  });
}

export function apiGet(path) {
  return api(path, { method: "GET" });
}

export function apiPost(path, body) {
  return api(path, { method: "POST", body: body });
}

export function formatError(err) {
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
