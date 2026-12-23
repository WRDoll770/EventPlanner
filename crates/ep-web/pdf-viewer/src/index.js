// Zeichnet die Seiten eines PDF als Bilder. Links, Formulare und Skripte aus der
// Datei bleiben wirkungslos.
import { GlobalWorkerOptions, getDocument } from "pdfjs-dist/legacy/build/pdf.min.mjs";

const HERE = new URL("./", import.meta.url).href;
GlobalWorkerOptions.workerSrc = `${HERE}worker.js`;

// Mehr Bildpunkte schaffen Handys nicht.
const MAX_PIXELS = 16_000_000;

/** Zeigt `data` in `host` und liefert eine Funktion, die alles wieder freigibt. */
async function show(host, data) {
  const task = getDocument({ data, wasmUrl: HERE, standardFontDataUrl: HERE });
  try {
    const pdf = await task.promise;
    const first = (await pdf.getPage(1)).getViewport({ scale: 1 });
    const sheets = Array.from({ length: pdf.numPages }, (_, index) => new Sheet(pdf, index + 1, first));
    host.replaceChildren(...sheets.map((sheet) => sheet.element));

    const sheetOf = new Map(sheets.map((sheet) => [sheet.element, sheet]));
    // Nur was zu sehen ist oder gleich kommt, belegt Speicher.
    const visible = new IntersectionObserver((entries) => {
      for (const { target, isIntersecting } of entries) sheetOf.get(target).setVisible(isIntersecting);
    }, { root: host.parentElement, rootMargin: "50% 0px" });
    let timer;
    const size = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(() => sheets.forEach((sheet) => sheet.draw()), 150);
    });
    size.observe(host);
    sheets.forEach((sheet) => visible.observe(sheet.element));
    return () => {
      clearTimeout(timer);
      visible.disconnect();
      size.disconnect();
      sheets.forEach((sheet) => sheet.setVisible(false));
      task.destroy();
    };
  } catch (error) {
    task.destroy();
    throw error;
  }
}

class Sheet {
  #pdf;
  #number;
  #isVisible = false;
  #width = 0;
  #rendering;

  constructor(pdf, number, viewport) {
    this.#pdf = pdf;
    this.#number = number;
    this.element = document.createElement("div");
    this.element.className = "sheet";
    this.element.setAttribute("role", "img");
    this.element.setAttribute("aria-label", `Seite ${number} von ${pdf.numPages}`);
    this.#setShape(viewport);
  }

  // Hält den Platz frei, bis die Seite gezeichnet ist.
  #setShape({ width, height }) {
    this.element.style.aspectRatio = `${width} / ${height}`;
  }

  setVisible(isVisible) {
    this.#isVisible = isVisible;
    if (isVisible) {
      this.draw();
    } else {
      this.#rendering?.cancel();
      this.#width = 0;
      this.element.replaceChildren();
    }
  }

  async draw() {
    const width = this.element.clientWidth * devicePixelRatio;
    if (!this.#isVisible || width === 0 || width === this.#width) return;
    this.#width = width;
    this.#rendering?.cancel();
    const isOutdated = () => this.#width !== width;
    try {
      const page = await this.#pdf.getPage(this.#number);
      if (isOutdated()) return;
      const full = page.getViewport({ scale: 1 });
      this.#setShape(full);
      const scale = Math.min(width / full.width, Math.sqrt(MAX_PIXELS / (full.width * full.height)));
      const viewport = page.getViewport({ scale });
      const canvas = document.createElement("canvas");
      canvas.width = Math.max(1, Math.floor(viewport.width));
      canvas.height = Math.max(1, Math.floor(viewport.height));
      this.#rendering = page.render({ canvas, viewport });
      await this.#rendering.promise;
      if (!isOutdated()) this.element.replaceChildren(canvas);
    } catch (error) {
      if (isOutdated() || error?.name === "RenderingCancelledException") return;
      console.error(error);
      this.element.textContent = `Seite ${this.#number} lässt sich nicht anzeigen.`;
    }
  }
}

window.pdfViewer = { show };
