var ORG_JSONLD = '{"@context":"https://schema.org","@type":"Organization","address":{"@type":"PostalAddress","addressCountry":"CN","addressLocality":"贵阳市","addressRegion":"贵州省","streetAddress":"太慈桥街道太慈桥车水路11号中国铁建国际城A2组团地下室负1层24号"},"alternateName":"馨抚科技","description":"立足贵阳南明的企业数字化与品牌服务商，提供软件开发、系统集成、数据服务、信息技术咨询、数字营销、数字文创、企业咨询培训与会展策划服务。","foundingDate":"2026-11-09","identifier":"91520102MAKRN3DA6F","image":"https://guizhouxinfu.com/static/img/og-cover.png","logo":"https://guizhouxinfu.com/static/img/apple-touch-icon.png","name":"贵州馨抚网络科技有限公司贵阳第二分公司","parentOrganization":{"@type":"Organization","name":"贵州馨抚网络科技有限公司"},"url":"https://guizhouxinfu.com/"}';

var siteData = require("./site-data");

function withSiteData(data) {
  var out = {};
  var key;
  for (key in siteData) {
    if (Object.prototype.hasOwnProperty.call(siteData, key)) out[key] = siteData[key];
  }
  for (key in data) {
    if (Object.prototype.hasOwnProperty.call(data, key)) out[key] = data[key];
  }
  return out;
}

function page(template, data) {
  var merged = withSiteData(data);
  return function (ctx) {
    return ctx.render(template, merged);
  };
}

function baseURL() {
  return String(app.baseURL || "").replace(/\/+$/, "");
}

exports.home = page("home.html", {
  Title: "馨抚科技 · 让技术有温度，让增长有回响 | 贵阳企业数字化服务",
  Desc: "贵州馨抚网络科技有限公司贵阳第二分公司（馨抚科技）立足贵阳南明，提供软件开发、系统集成、数据服务、信息技术咨询、数字营销、数字文创、企业咨询培训与会展策划服务。",
  BodyClass: "page-home",
  JSONLD: ORG_JSONLD
});

exports.services = page("services.html", {
  Title: "服务矩阵 · 馨抚科技",
  Desc: "馨抚科技六大服务方向：软件定制与系统集成、数据服务与技术咨询、数字营销与广告传播、数字文创与内容服务、企业咨询与教育培训、会展活动与综合策划。",
  BodyClass: "page-services",
  JSONLD: ORG_JSONLD
});

exports.about = page("about.html", {
  Title: "关于我们 · 馨抚科技",
  Desc: "了解贵州馨抚网络科技有限公司贵阳第二分公司：公司简介、品牌理念、价值观与营业执照登记信息。",
  BodyClass: "page-about",
  JSONLD: ORG_JSONLD
});

exports.scope = page("scope.html", {
  Title: "经营范围 · 馨抚科技",
  Desc: "贵州馨抚网络科技有限公司贵阳第二分公司完整经营范围：24 项一般项目与 6 项许可项目登记原文及分类说明。",
  BodyClass: "page-scope",
  JSONLD: ORG_JSONLD
});

exports.contact = page("contact.html", {
  Title: "联系我们 · 馨抚科技",
  Desc: "联系馨抚科技：办公地址位于贵阳市南明区太慈桥街道中国铁建国际城，在线表单提交后保存咨询内容用于业务沟通，保存期限为 1 年。",
  BodyClass: "page-contact",
  JSONLD: ORG_JSONLD
});

exports.privacy = page("privacy.html", {
  Title: "隐私说明 · 馨抚科技",
  Desc: "馨抚科技官网隐私说明：说明联系表单信息的收集范围、使用目的、保存期限（1 年，到期自动删除）及您的查阅、更正、删除权利。",
  BodyClass: "page-privacy",
  JSONLD: ORG_JSONLD
});

exports.notFound = function (ctx) {
  return ctx.render("404.html", withSiteData({
    Title: "页面未找到 · 馨抚科技",
    Desc: "您访问的页面不存在或已被移动。",
    BodyClass: "page-404",
    current_path: "/404",
    canonical: ""
  }), 404);
};

exports.sitemap = function (ctx) {
  var base = baseURL();
  var paths = ["/", "/services", "/about", "/scope", "/contact", "/privacy"];
  var lastmod = new Date().toISOString().slice(0, 10);
  var xml = '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n';
  for (var i = 0; i < paths.length; i++) {
    xml += "  <url><loc>" + base + paths[i] + "</loc><lastmod>" + lastmod + "</lastmod></url>\n";
  }
  xml += "</urlset>\n";
  return ctx.text(200, xml, { "Content-Type": "application/xml; charset=utf-8" });
};

exports.robots = function (ctx) {
  var text = "User-agent: *\nAllow: /\nDisallow: /api/\n\nSitemap: " + baseURL() + "/sitemap.xml\n";
  return ctx.text(200, text);
};
