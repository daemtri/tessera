// Reverse proxy for InkOS Studio with Basic Auth.
app.proxy("/", {
  upstreams: ["http://127.0.0.1:4567"],
  preserveHost: true,
  timeouts: { responseMs: 300000, idleMs: 300000 },
  basicAuth: {
    realm: "InkOS Studio",
    users: { inkos: "change-me" },
  },
});
