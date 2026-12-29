import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "tests",
  outputDir: "test-results",
  timeout: 10_000,
  use: {
    baseURL: "http://127.0.0.1:1431",
    viewport: { width: 1080, height: 760 },
    channel: "chrome",
  },
  webServer: {
    command: "npm run build && npx vite preview --host 127.0.0.1 --port 1431 --strictPort",
    url: "http://127.0.0.1:1431",
  },
  projects: [
    { name: "light", use: { colorScheme: "light" } },
    { name: "dark", use: { colorScheme: "dark" } },
  ],
});
