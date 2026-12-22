// Baut den Viewer nach ../assets und trägt seinen Namen in ../index.html ein.
// Die Prüfsumme im Namen sorgt dafür, dass Browser nie eine alte Fassung behalten.
import { readFile, readdir, rm, writeFile } from "node:fs/promises";
import { basename } from "node:path";
import { build } from "esbuild";

const at = (path) => new URL(path, import.meta.url);
const NAME = /model-viewer-\w+\.js/g;

for (const file of await readdir(at("../assets/"))) {
  if (file.match(NAME)) await rm(at(`../assets/${file}`));
}
const { metafile } = await build({
  absWorkingDir: at(".").pathname,
  entryPoints: { "model-viewer": "src/viewer.js" },
  entryNames: "[name]-[hash]",
  outdir: "../assets",
  bundle: true,
  minify: true,
  format: "iife",
  globalName: "modelViewer",
  target: ["es2022", "safari16.4"],
  legalComments: "eof",
  metafile: true,
});
const name = basename(Object.keys(metafile.outputs)[0]);
const page = await readFile(at("../index.html"), "utf8");
await writeFile(at("../index.html"), page.replaceAll(NAME, name));

const licenses = ["three", "three-mesh-bvh"].map(async (library) => {
  const text = await readFile(at(`node_modules/${library}/LICENSE`), "utf8");
  return `${library}\n\n${text.trim()}\n`;
});
await writeFile(at("../assets/model-viewer-LICENSE.txt"), (await Promise.all(licenses)).join("\n\n"));
console.log(name);
