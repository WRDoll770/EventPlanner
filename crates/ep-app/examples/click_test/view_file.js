// Ein PDF bei den Dateien des Projekts ansehen. Der Inhalt kommt durch die App.
const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
location.hash = `${project.hash}/dateien`;
const input = await until("Dateiauswahl", () => document.querySelector("input[type=file][multiple]"));
const drawing = "1 0 0 rg 0 0 400 200 re f";
const plan = `%PDF-1.4
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Count 1 /Kids [3 0 R] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Contents 4 0 R >> endobj
4 0 obj << /Length ${drawing.length} >>
stream
${drawing}
endstream
endobj
trailer << /Root 1 0 R >>
`;
const chosen = new DataTransfer();
chosen.items.add(new File([plan], "Bühnenplan.pdf"));
input.files = chosen.files;
input.dispatchEvent(new Event("change", { bubbles: true }));
await click("Ansehen");
const canvas = await until("Seite", () => document.querySelector(".sheet canvas"));
const color = canvas.getContext("2d").getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data;
check(`Farbe: ${color}`, color[0] > 200 && color[1] < 60 && color[2] < 60);
await click("Schließen");
await until("Fenster zu", () => !document.querySelector("dialog[open]"));
location.hash = "#/";
await shows("Alles ist auf dem Server");
