(function () {
  "use strict";

  function api(path, options) {
    var opts = options || {};
    var method = opts.method || "GET";
    var init = {
      method: method,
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
        var unauthorized = new Error("unauthorized: 需要登录");
        unauthorized.code = "unauthorized";
        unauthorized.status = 401;
        throw unauthorized;
      }
      return response.text().then(function (text) {
        var payload = null;
        if (text) {
          try {
            payload = JSON.parse(text);
          } catch (ignored) {
            payload = null;
          }
        }
        if (!response.ok || !payload || payload.ok !== true) {
          var error = payload && payload.error && typeof payload.error === "object"
            ? payload.error
            : {};
          var code = typeof error.code === "string" ? error.code : "http_error";
          var message = typeof error.message === "string"
            ? error.message
            : ("HTTP " + response.status);
          var failure = new Error(code + ": " + message);
          failure.code = code;
          failure.status = response.status;
          throw failure;
        }
        return payload.data;
      });
    });
  }

  window.TesseraAdmin = { api: api };
})();
