import { html, router } from "tessera";
import { LoginPage } from "./lib/login.js";
import { AdminShell } from "./lib/shell.js";
import { SitesPage } from "./lib/sites.js";
import { ConfigPage } from "./lib/config.js";
import { FilesPage } from "./lib/files.js";

function NotFoundPage() {
  return html.div(() => {
    html.div({ class: "page-head" }, () => {
      html.div({ class: "page-head-main" }, () => {
        html.p({ class: "eyebrow" }, "404");
        html.h1("页面不存在");
        html.p({ class: "page-sub" }, "请从左侧导航选择站点列表，或返回站点管理首页。");
      });
    });
    html.p(() => {
      html.a({ class: "button-link", href: "/" }, "返回站点列表");
    });
  });
}

function withShell(Component) {
  return function ShellRoute(props) {
    return html(
      AdminShell,
      {
        path: props.path,
        siteId: props.params && props.params.id ? props.params.id : ""
      },
      () => {
        html(Component, props);
      }
    );
  };
}

const routes = {
  "/login": LoginPage,
  "/": withShell(SitesPage),
  "/sites/:id/config": withShell(ConfigPage),
  "/sites/:id/files": withShell(FilesPage),
  "*": withShell(NotFoundPage)
};

export default function App(pageProps) {
  return router(routes, pageProps);
}
