(function () {
  "use strict";

  // Minimal shell startup; the full admin UI is implemented in later tasks.
  var root = document.getElementById("app");
  if (root && !root.firstChild) {
    var heading = document.createElement("h1");
    heading.textContent = "Tessera 站点管理";
    root.appendChild(heading);
  }
})();
