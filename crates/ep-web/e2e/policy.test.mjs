// Klicktests dafür, dass fremder Code in der Website nicht läuft, auch wenn er
// hineingelangt. Ob dabei etwas Eigenes blockiert wird, prüfen alle anderen Tests mit.
import assert from "node:assert/strict";
import { heading, scenario, serveApp } from "./browser.mjs";

/** Schleust Code auf jedem üblichen Weg ein und liefert, was davon gelaufen ist. */
const attack = (page) =>
  page.evaluate(async () => {
    window.ran = [];
    const add = (name, attributes) => document.body.append(Object.assign(document.createElement(name), attributes));
    add("script", { textContent: 'window.ran.push("direkt")' });
    add("script", { src: "data:text/javascript,window.ran.push('data')" });
    add("script", { src: URL.createObjectURL(new Blob(['window.ran.push("blob")'], { type: "text/javascript" })) });
    add("div", { innerHTML: "<img src=x onerror=\"window.ran.push('Attribut')\">" });
    add("a", { href: "javascript:window.ran.push('Link')" });
    document.body.lastChild.click();
    // Direkt aus dem Test heraus wäre beides immer erlaubt.
    setTimeout(() => {
      try { setTimeout("window.ran.push('Text')"); } catch { /* blockiert */ }
      try { new Function("window.ran.push('Function')")(); } catch { /* blockiert */ }
    });
    await new Promise((done) => setTimeout(done, 1000));
    return window.ran;
  });

/** Welche Adressen die Seite erreicht. */
const reach = (page, addresses) =>
  page.evaluate(async (addresses) => {
    const blocked = [];
    document.addEventListener("securitypolicyviolation", (event) => blocked.push(event.effectiveDirective));
    for (const address of addresses) await fetch(address, { mode: "no-cors" }).catch(() => {});
    // Die Meldung kommt erst nach dem Fehler.
    await new Promise((done) => setTimeout(done, 500));
    return blocked;
  }, addresses);

const check = async ({ open, server }) => {
  const page = await open();
  assert.deepEqual(await attack(page), []);
  assert.deepEqual(await reach(page, ["http://example.com/"]), ["connect-src"]);
  assert.deepEqual(await reach(page, [`${server.url}sw.js`]), []);
};

scenario("Fremder Code läuft nicht, und unverschlüsselt erreicht die Seite nur ihren Server", check, { serve: serveApp, mayBlock: true });

// Ein Test, der nichts findet, weil der Angriff selbst nicht klappt, beweist nichts.
scenario("Ohne die Vorgabe liefe der fremde Code", async ({ open, context }) => {
  await context.route((url) => url.pathname === "/", async (route) => {
    const response = await route.fetch();
    const headers = { ...response.headers() };
    delete headers["content-security-policy"];
    await route.fulfill({ response, headers });
  });
  const page = await open();
  await heading(page, "Server einrichten").waitFor().catch(() => {});
  assert.deepEqual((await attack(page)).sort(), ["Attribut", "Function", "Link", "Text", "blob", "data", "direkt"]);
}, { serve: serveApp, serviceWorkers: "block" });
