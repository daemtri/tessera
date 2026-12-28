var contact = require("./lib/contact");
var pages = require("./lib/pages");

app.static("/static", "public/static");
app.get("/", pages.home);
app.get("/services", pages.services);
app.get("/about", pages.about);
app.get("/scope", pages.scope);
app.get("/contact", pages.contact);
app.get("/privacy", pages.privacy);
app.get("/sitemap.xml", pages.sitemap);
app.get("/robots.txt", pages.robots);
app.post("/api/contact", contact.post);
app.cron("17 3 * * *", contact.cleanup);
app.notFound(pages.notFound);
