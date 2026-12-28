// Runs in a world of its own: the page can send it events and can reach
// neither the message handler nor this `location`.
(() => {
  "use strict";
  const { passkeys } = window.webkit.messageHandlers;
  // Says which page this is: webxy hears those of a popup and of its opener alike.
  const marked = new Promise((then) => {
    globalThis.webxyMarked = then;
    if (globalThis.webxyMark !== undefined) then();
  });
  globalThis.webxyTell = async (handler, said) => {
    await marked;
    return handler.postMessage(JSON.stringify({ mark: globalThis.webxyMark, ...said }));
  };
  const answer = (said) =>
    window.dispatchEvent(new CustomEvent("webxy-passkey-answer", { detail: JSON.stringify(said) }));

  window.addEventListener("webxy-passkey-ask", async (event) => {
    const { id, kind, publicKey } = JSON.parse(event.detail);
    if (!window.isSecureContext || !document.hasFocus()) {
      answer({ id, name: "NotAllowedError", said: "The page does not have the focus." });
      return;
    }
    // A page in a sandbox of its own (CSP) has the site's `location` and is not the site.
    const asked = { id, ask: { kind, origin: window.origin, public_key: publicKey } };
    try {
      answer({ id, ...JSON.parse(await webxyTell(passkeys, asked)) });
    } catch (why) {
      answer({ id, name: "NotAllowedError", said: String(why) });
    }
  });
  window.addEventListener("webxy-passkey-cancel", (event) => {
    webxyTell(passkeys, { id: Number(event.detail) }).catch(() => {});
  });
})();
