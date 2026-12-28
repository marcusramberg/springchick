(() => {
  "use strict";
  if (!window.isSecureContext || window.origin !== location.origin) return;

  const waiting = new Map();
  const { parse, stringify } = JSON;
  let last = 0;

  const text = (source) => {
    const bytes = ArrayBuffer.isView(source)
      ? new Uint8Array(source.buffer, source.byteOffset, source.byteLength)
      : new Uint8Array(source);
    let all = "";
    for (const byte of bytes) all += String.fromCharCode(byte);
    return btoa(all).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  };
  const bytes = (source) =>
    Uint8Array.from(atob(source.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0)).buffer;
  const listed = (list) => Array.from(list || [], (one) => ({ type: one.type, id: text(one.id) }));

  window.addEventListener("webxy-passkey-answer", (event) => {
    const { id, ok, name, said } = parse(event.detail);
    const asked = waiting.get(id);
    if (!asked) return;
    waiting.delete(id);
    if (ok) asked.resolve(ok);
    else asked.reject(name === "TypeError" ? new TypeError(said) : new DOMException(said, name));
  });

  const ask = (kind, publicKey, signal) =>
    new Promise((resolve, reject) => {
      if (signal && signal.aborted) return reject(signal.reason);
      const id = ++last;
      waiting.set(id, { resolve, reject });
      if (signal) {
        signal.addEventListener("abort", () => {
          if (!waiting.delete(id)) return;
          window.dispatchEvent(new CustomEvent("webxy-passkey-cancel", { detail: String(id) }));
          reject(signal.reason);
        });
      }
      window.dispatchEvent(new CustomEvent("webxy-passkey-ask", { detail: stringify({ id, kind, publicKey }) }));
    });

  class AuthenticatorResponse {
    constructor(from) {
      this.clientDataJSON = bytes(from.clientDataJSON);
    }
  }
  class AuthenticatorAttestationResponse extends AuthenticatorResponse {
    #from;
    constructor(from) {
      super(from);
      this.#from = from;
      this.attestationObject = bytes(from.attestationObject);
    }
    getAuthenticatorData() {
      // The part of the attestation after "authData" and its length.
      const all = new Uint8Array(this.attestationObject);
      const name = [0x68, ...new TextEncoder().encode("authData")];
      const at = all.findIndex((_, i) => name.every((byte, j) => all[i + j] === byte)) + name.length;
      const [skip, length] = all[at] === 0x58 ? [2, all[at + 1]] : [3, all[at + 1] * 256 + all[at + 2]];
      return all.slice(at + skip, at + skip + length).buffer;
    }
    getPublicKey() {
      return bytes(this.#from.publicKey);
    }
    getPublicKeyAlgorithm() {
      return this.#from.publicKeyAlgorithm;
    }
    getTransports() {
      return ["internal"];
    }
  }
  class AuthenticatorAssertionResponse extends AuthenticatorResponse {
    constructor(from) {
      super(from);
      this.authenticatorData = bytes(from.authenticatorData);
      this.signature = bytes(from.signature);
      this.userHandle = from.userHandle ? bytes(from.userHandle) : null;
    }
  }
  class PublicKeyCredential {
    #from;
    constructor(from) {
      this.#from = from;
      this.id = from.id;
      this.rawId = bytes(from.id);
      this.type = "public-key";
      this.authenticatorAttachment = "platform";
      this.response = from.response.attestationObject
        ? new AuthenticatorAttestationResponse(from.response)
        : new AuthenticatorAssertionResponse(from.response);
    }
    getClientExtensionResults() {
      return this.#from.response.clientExtensionResults || {};
    }
    toJSON() {
      const { response } = this.#from;
      return {
        id: this.id,
        rawId: this.id,
        type: this.type,
        authenticatorAttachment: this.authenticatorAttachment,
        clientExtensionResults: this.getClientExtensionResults(),
        response: response.attestationObject
          ? { ...response, authenticatorData: text(this.response.getAuthenticatorData()), transports: ["internal"] }
          : response,
      };
    }
    static async isUserVerifyingPlatformAuthenticatorAvailable() {
      return true;
    }
    static async isConditionalMediationAvailable() {
      return false;
    }
  }

  const theirs = navigator.credentials;
  const other = (verb, options) => {
    if (theirs && theirs[verb]) return theirs[verb](options);
    return Promise.reject(new DOMException("Only passkeys are kept here.", "NotSupportedError"));
  };
  const credentials = {
    async create(options) {
      const asked = options && options.publicKey;
      if (!asked) return other("create", options);
      const publicKey = {
        ...asked,
        challenge: text(asked.challenge),
        user: { ...asked.user, id: text(asked.user.id) },
        excludeCredentials: listed(asked.excludeCredentials),
      };
      return new PublicKeyCredential(await ask("create", publicKey, options.signal));
    },
    async get(options) {
      const asked = options && options.publicKey;
      if (!asked) return other("get", options);
      if (options.mediation === "conditional") {
        throw new DOMException("Passkeys are not offered in fields here.", "NotSupportedError");
      }
      const publicKey = {
        ...asked,
        challenge: text(asked.challenge),
        userVerification: asked.userVerification || "preferred",
        allowCredentials: listed(asked.allowCredentials),
      };
      return new PublicKeyCredential(await ask("get", publicKey, options.signal));
    },
    store: (credential) => other("store", credential),
    preventSilentAccess: async () => {},
  };

  Object.defineProperty(Navigator.prototype, "credentials", { configurable: true, get: () => credentials });
  for (const kind of [
    PublicKeyCredential,
    AuthenticatorResponse,
    AuthenticatorAttestationResponse,
    AuthenticatorAssertionResponse,
  ]) {
    Object.defineProperty(window, kind.name, { configurable: true, writable: true, value: kind });
  }
})();
