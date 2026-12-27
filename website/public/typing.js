// One name, typed over at every caret at once, as in the editor.
const names = [...document.querySelectorAll(".typing .name")];
const words = ["windows", "openings", "departures"];
const wait = (ms) => new Promise((done) => setTimeout(done, ms));
const show = (text) => names.forEach((name) => { name.textContent = text; });

async function type() {
  for (let at = 1; ; at = (at + 1) % words.length) {
    await wait(2600);
    for (let text = names[0].textContent; text; text = text.slice(0, -1)) {
      show(text.slice(0, -1));
      await wait(45);
    }
    for (let end = 1; end <= words[at].length; end++) {
      await wait(110);
      show(words[at].slice(0, end));
    }
  }
}

if (!matchMedia("(prefers-reduced-motion: reduce)").matches) type();
