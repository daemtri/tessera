import { html, link } from "tessera";
import { brandMark, icon } from "./icons.js";

function logout() {
  fetch("/logout", {
    method: "POST",
    credentials: "same-origin",
    headers: { "X-Tessera-Admin": "1" }
  }).then(
    function () {
      window.location.href = "/login";
    },
    function () {
      window.location.href = "/login";
    }
  );
}

export function AdminShell(props) {
  const path = props.path || "/";
  const siteId = props.siteId || "";
  const encoded = siteId ? encodeURIComponent(siteId) : "";
  const onSites = path === "/" || path === "/sites";
  const onConfig = path.indexOf("/config") !== -1;
  const onFiles = path.indexOf("/files") !== -1;

  return html.div({ class: "shell" }, () => {
    html.aside({ class: "topbar" }, () => {
      link("/", { class: "brand" }, () => {
        brandMark();
        html.span({ class: "brand-wordmark" }, () => {
          html.span({ class: "brand-name" }, "Tessera");
          html.span({ class: "brand-sub" }, "站点管理后台");
        });
      });
      html.div({ class: "rail-group" }, () => {
        html.p({ class: "rail-label" }, "工作区");
        html.nav({ class: "nav" }, () => {
          link(
            "/",
            {
              class: "nav-link" + (onSites ? " active" : ""),
              "aria-current": onSites ? "page" : null
            },
            () => {
              icon("sites", "nav-icon");
              html.span({ class: "nav-label" }, "站点列表");
            }
          );
        });
      });
      if (siteId) {
        html.div({ class: "sidebar-context" }, () => {
          html.p({ class: "rail-label" }, "当前站点");
          html.div({ class: "sidebar-site-card" }, () => {
            html.span({ class: "sidebar-site-dot" });
            html.span({ class: "sidebar-site-id mono" }, siteId);
          });
          html.div({ class: "sidebar-site-links" }, () => {
            link(
              "/sites/" + encoded + "/config",
              { class: "sidebar-site-link" + (onConfig ? " active" : "") },
              "站点配置"
            );
            link(
              "/sites/" + encoded + "/files",
              { class: "sidebar-site-link" + (onFiles ? " active" : "") },
              "源码管理"
            );
          });
        });
      }
      html.div({ class: "rail-footer" }, () => {
        html.div({ class: "account-card" }, () => {
          html.span({ class: "account-avatar", "aria-hidden": "true" }, "A");
          html.span({ class: "account-text" }, "已登录 · 管理员");
          html.button(
            { class: "rail-logout", type: "button", title: "退出登录", onClick: logout },
            () => {
              icon("logout", "logout-icon");
              html.span("退出登录");
            }
          );
        });
      });
    });
    html.main({ class: "content" + (onFiles ? " view-files" : "") }, () => {
      html.text(props.children);
    });
  });
}
