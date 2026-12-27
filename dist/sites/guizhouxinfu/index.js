var contact = require("./lib/contact");
app.static("/", "public");
app.post("/api/contact", contact.post);
