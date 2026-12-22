import assert from "node:assert/strict";
import { setTimeout } from "node:timers/promises";
import { assertFitsPhone, scenario } from "./browser.mjs";

// Beim ersten Öffnen kommt die Schrift noch vom Server und nicht aus dem Speicher.
scenario("Handy-Ansicht: das Messen wartet auf eine langsame Schrift", async ({ open, context }) => {
  await context.route("**/*.woff2", async (route) => {
    await setTimeout(1500);
    await route.continue();
  });
  const page = await open();
  const states = () => page.evaluate(() => [...document.fonts].map((font) => font.status));
  assert.deepEqual(await states(), ["loading"]);
  await assertFitsPhone(page);
  assert.deepEqual(await states(), ["loaded"]);
}, { viewport: { width: 360, height: 740 } });
