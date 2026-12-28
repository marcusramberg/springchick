// Runs in the relay's world, where the page cannot reach these functions.
(() => {
  "use strict";
  const { logins } = window.webkit.messageHandlers;
  const tell = (said) => logins.postMessage(JSON.stringify(said));
  const { origin } = window;
  // In a sandbox of its own (CSP), it is not the site.
  if (origin !== location.origin) return;

  const wants = (el, word) => el.autocomplete.split(" ").includes(word);
  const usable = (el) =>
    !el.disabled && !el.readOnly && el.getClientRects().length > 0 && getComputedStyle(el).visibility !== "hidden";
  const inputs = (types) => [...document.querySelectorAll("input")].filter((el) => types.includes(el.type));
  const secrets = () => inputs(["password"]).filter(usable);
  const NAMED = /user|login|e-?mail|account/i;

  // The name's field: the one said to be it, else the last one before the
  // password, else on a page that asks for the name alone, one called so.
  const nameField = (secret, hidden) => {
    const texts = inputs(["text", "email", "tel"]).filter((el) => hidden || usable(el));
    const near = secret?.form ? texts.filter((el) => el.form === secret.form) : texts;
    const said = near.find((el) => wants(el, "username"));
    if (said) return said;
    if (secret) {
      const before = near.filter(
        (el) => usable(el) && secret.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING,
      );
      return before.at(-1);
    }
    return near.find((el) => el.type === "email" || wants(el, "email") || NAMED.test(`${el.name} ${el.id}`));
  };

  // What the person put into each field. The page can put a password there too.
  const theirs = new WeakMap();

  // A form that changes a password has the old one first and the new one twice.
  const typedSecret = () => {
    const full = secrets().filter((el) => el.value && theirs.get(el));
    return full.find((el) => wants(el, "new-password")) ?? (full.length > 1 ? full[1] : full[0]);
  };

  let settling = 0;
  const settle = () => {
    clearInterval(settling);
    const until = Date.now() + 20000;
    settling = setInterval(() => {
      const gone = secrets().length === 0;
      if (gone) tell({ settled: { asks: false } });
      if (gone || Date.now() > until) clearInterval(settling);
    }, 400);
  };
  const typed = () => {
    const secret = typedSecret();
    const name = nameField(secret, true)?.value.trim() ?? "";
    if (!secret && !name) return;
    tell({ typed: { origin, name, password: theirs.get(secret) ?? "" } });
    if (secret) settle();
  };
  // The page can make events of its own: only the person's count.
  const on = (what, then) => window.addEventListener(what, (event) => event.isTrusted && then(event), true);
  on("input", (event) => theirs.set(event.target, event.target.value));
  on("submit", typed);
  on("keydown", (event) => {
    if (event.key === "Enter" && event.target instanceof HTMLInputElement) typed();
  });
  on("click", (event) => {
    if (event.target.closest?.("button, input[type=submit], input[type=button], [role=button]")) typed();
  });

  let shown = null;
  let waiting = 0;
  const look = () => {
    waiting = 0;
    const fields = secrets().length > 0 || Boolean(nameField(undefined, false));
    if (fields !== shown) {
      shown = fields;
      tell({ fields });
    }
  };
  const soon = () => {
    waiting ||= setTimeout(look, 250);
  };
  document.addEventListener("DOMContentLoaded", () => {
    look();
    new MutationObserver(soon).observe(document, { childList: true, subtree: true });
    setTimeout(() => tell({ settled: { asks: secrets().length > 0 } }), 600);
  });
  window.addEventListener("focusin", soon, true);

  const put = (el, text) => {
    el.focus();
    el.value = text;
    for (const what of ["input", "change"]) el.dispatchEvent(new Event(what, { bubbles: true }));
  };
  globalThis.webxyFill = (site, name, password) => {
    if (origin !== site) return false;
    const all = secrets();
    const here = all.find((el) => el === document.activeElement);
    const secret = here ?? all.find((el) => !wants(el, "new-password")) ?? all[0];
    const field = nameField(secret, false);
    if (field && name) put(field, name);
    if (secret) put(secret, password);
    return Boolean(field || secret);
  };
})();
