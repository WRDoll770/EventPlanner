// Die App fragt erst.
const question = await until("Frage", () => document.querySelector("dialog[open]"));
check("Frage", question.textContent.includes("Weiter teilen?"));
await click("Im Hintergrund teilen");
await until("Frage beantwortet", () => !document.querySelector("dialog[open]"));
