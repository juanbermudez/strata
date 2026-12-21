export default {
  timeout: 30_000,
  use: {
    baseURL: process.env.STRATA_WEB_URL || "http://127.0.0.1:8080/",
    serviceWorkers: "block",
  },
  projects: [
    { name: "chrome", use: { browserName: "chromium", channel: "chrome" } },
    { name: "firefox", use: { browserName: "firefox" } },
  ],
};
