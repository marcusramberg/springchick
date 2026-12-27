// Runs in a world of its own: the page can send it events and can reach
// neither the message handler nor this `location`.
(() => {
  "use strict";
  const { passkeys } = window.webkit.messageHandlers;
  const answer = (said) =>
    window.dispatchEvent(new CustomEvent("webxy-passkey-answer", { detail: JSON.stringify(said) }));

  window.addEventListener("webxy-passkey-ask", async (event) => {
    const { id, kind, publicKey } = JSON.parse(event.detail);
    if (!window.isSecureContext || !document.hasFocus()) {
      answer({ id, name: "NotAllowedError", said: "The page does not have the focus." });
      return;
    }
    const asked = { id, ask: { kind, origin: location.origin, public_key: publicKey } };
    try {
      answer({ id, ...JSON.parse(await passkeys.postMessage(JSON.stringify(asked))) });
    } catch (why) {
      answer({ id, name: "NotAllowedError", said: String(why) });
    }
  });
  window.addEventListener("webxy-passkey-cancel", (event) => {
    passkeys.postMessage(JSON.stringify({ id: Number(event.detail) })).catch(() => {});
  });
})();
