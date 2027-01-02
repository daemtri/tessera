import { html } from "tessera";
import { brandMark } from "./icons.js";

export function LoginPage(props) {
  const showError = props.error === true || (props.query && props.query.error === "1");
  return html.main({ class: "login-stage" }, () => {
    html.section({ class: "login-card", "aria-label": "登录管理后台" }, () => {
      html.div({ class: "login-brand" }, () => {
        brandMark();
        html.span({ class: "brand-wordmark" }, () => {
          html.span({ class: "brand-name" }, "Tessera");
          html.span({ class: "brand-sub" }, "站点管理后台");
        });
      });
      html.div({ class: "login-heading" }, () => {
        html.h1({ class: "login-title" }, "登录");
        html.p({ class: "login-sub" }, "使用管理员账号继续访问控制台");
      });
      if (showError) {
        html.p({ class: "error", role: "alert" }, "用户名或密码错误，请重试。");
      }
      html.form({ class: "login-form", method: "post", action: "/login" }, () => {
        html.div({ class: "field" }, () => {
          html.label({ class: "field-label", for: "username" }, "用户名");
          html.input({
            id: "username",
            type: "text",
            name: "username",
            autocomplete: "username",
            placeholder: "请输入用户名",
            required: true
          });
        });
        html.div({ class: "field" }, () => {
          html.label({ class: "field-label", for: "password" }, "密码");
          html.input({
            id: "password",
            type: "password",
            name: "password",
            autocomplete: "current-password",
            placeholder: "请输入密码",
            required: true
          });
        });
        html.button({ class: "login-submit", type: "submit" }, "登录管理后台");
      });
      html.p({ class: "login-footnote" }, "Tessera · 多站点 Web 宿主");
    });
  });
}
