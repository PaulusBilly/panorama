import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc" },
      miniflare: { bindings: { TMDB_KEY: "0123456789abcdef0123456789abcdef", MDBLIST_KEY: "test-mdblist-key" } },
    }),
  ],
});
