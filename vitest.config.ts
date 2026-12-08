import { fileURLToPath } from "node:url";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import tailwindcss from "@tailwindcss/vite";
import { playwright } from "@vitest/browser-playwright";
import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    projects: [
      {
        test: {
          name: "navigation",
          environment: "node",
          include: ["test/navigation/**/*.test.ts"],
          hookTimeout: 30000,
          testTimeout: 30000,
        },
      },
      {
        resolve: {
          alias: {
            "#lib": fileURLToPath(new URL("./src/lib", import.meta.url)),
            "$app/navigation": fileURLToPath(
              new URL("./test/stubs/app-navigation.ts", import.meta.url),
            ),
            "$app/paths": fileURLToPath(new URL("./test/stubs/app-paths.ts", import.meta.url)),
          },
        },
        test: {
          name: "unit",
          environment: "node",
          include: ["src/**/*.test.ts"],
          exclude: ["src/**/*.svelte.test.ts"],
        },
      },
      {
        // tailwind: the app stylesheet for the screenshot tests that import it
        plugins: [svelte({ configFile: false }), tailwindcss()],
        optimizeDeps: {
          include: ["@tauri-apps/api/core", "@tauri-apps/api/mocks", "valibot"],
        },
        resolve: {
          alias: {
            "#lib": fileURLToPath(new URL("./src/lib", import.meta.url)),
            "$app/navigation": fileURLToPath(
              new URL("./test/stubs/app-navigation.ts", import.meta.url),
            ),
            "$app/paths": fileURLToPath(new URL("./test/stubs/app-paths.ts", import.meta.url)),
          },
        },
        test: {
          name: "component",
          include: ["src/**/*.svelte.test.ts"],
          setupFiles: ["vitest-browser-svelte"],
          browser: {
            enabled: true,
            provider: playwright(),
            headless: true,
            instances: [{ browser: "chromium" }],
          },
        },
      },
    ],
  },
});
