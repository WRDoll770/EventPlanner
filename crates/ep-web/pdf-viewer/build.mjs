// Baut die Anzeige für PDF nach ../assets/pdf-viewer. Von dort lädt sie die Seite
// erst, wenn jemand ein PDF öffnet.
import { copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { build } from "esbuild";

const at = (path) => new URL(path, import.meta.url);
const library = (path) => at(`node_modules/pdfjs-dist/${path}`);
const target = (path) => at(`../assets/pdf-viewer/${path}`);

await rm(target(""), { recursive: true, force: true });
await mkdir(target(""), { recursive: true });
await build({
  absWorkingDir: at(".").pathname,
  entryPoints: { "pdf-viewer": "src/index.js" },
  outdir: "../assets/pdf-viewer",
  bundle: true,
  minify: true,
  format: "esm",
  target: ["es2022", "safari16.4"],
  legalComments: "eof",
});
await copyFile(library("legacy/build/pdf.worker.min.mjs"), target("worker.js"));
// Für eingescannte Pläne und für Zeichen, die in PDF oft ohne Schrift stehen.
for (const file of ["wasm/jbig2.wasm", "wasm/openjpeg.wasm", "wasm/qcms_bg.wasm", "standard_fonts/FoxitDingbats.pfb", "standard_fonts/FoxitSymbol.pfb"]) {
  await copyFile(library(file), target(file.split("/")[1]));
}
const licenses = ["LICENSE", "standard_fonts/LICENSE_FOXIT"];
for (const name of ["PDFJS_JBIG2", "JBIG2", "PDFJS_OPENJPEG", "OPENJPEG", "PDFJS_QCMS", "QCMS"]) {
  licenses.push(`wasm/LICENSE_${name}`);
}
const texts = licenses.map(async (path) => `${path}\n\n${(await readFile(library(path), "utf8")).trim()}\n`);
await writeFile(target("LICENSE.txt"), (await Promise.all(texts)).join("\n\n"));
