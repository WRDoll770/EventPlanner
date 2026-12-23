const until = async (what, find, millis = 15000) => {
  const end = Date.now() + millis;
  for (;;) {
    const found = await find();
    if (found) return found;
    if (Date.now() > end) throw new Error(`„${what}“ kam nicht. Seite: ${document.body.innerText}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
};
const shows = (text) => until(text, () => document.body.innerText.includes(text));
/** Auf einem gesperrten Knopf bewirkt `click()` nichts, darum wartet der Test wie ein Mensch. */
const click = async (name) =>
  (await until(name, () => [...document.querySelectorAll("button, a")].find((e) => !e.disabled && [e.textContent.trim(), e.title].includes(name)))).click();
const fill = (label, value) => {
  const input = [...document.querySelectorAll("label")].find((e) => e.textContent.trim().startsWith(label)).control;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
};
const check = (what, isTrue) => {
  if (!isTrue) throw new Error(what);
};
