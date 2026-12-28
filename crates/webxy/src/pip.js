(() => {
  const proto = HTMLVideoElement.prototype;
  if (proto.requestPictureInPicture) return;

  const LONG_SIDE = 480;
  const SHEET = `
    html, body { margin: 0; height: 100%; background: #000; overflow: hidden; }
    video {
      all: initial !important;
      display: block !important;
      position: fixed !important;
      inset: 0 !important;
      width: 100% !important;
      height: 100% !important;
      object-fit: contain !important;
    }`;

  let now = null;

  class PictureInPictureWindow extends EventTarget {
    #view;
    #asked;
    constructor(view, asked) {
      super();
      this.#view = view;
      this.#asked = asked;
      view.addEventListener("resize", () => this.dispatchEvent(new Event("resize")));
    }
    get width() {
      return this.#view.innerWidth || this.#asked[0];
    }
    get height() {
      return this.#view.innerHeight || this.#asked[1];
    }
  }

  const tell = (video, type, pane) => {
    const event = new Event(type, { bubbles: true });
    Object.defineProperty(event, "pictureInPictureWindow", { value: pane });
    video.dispatchEvent(event);
  };

  // The page's layout and its selectors still find a video where it was.
  const holeFor = (video) => {
    const hole = document.createElement("video");
    for (const { name, value } of video.attributes) {
      if (!["src", "autoplay", "poster", "controls", "preload"].includes(name)) {
        hole.setAttribute(name, value);
      }
    }
    // A video without a source has the size of its poster.
    const { videoWidth: w, videoHeight: h } = video;
    const size = `width="${w}" height="${h}"`;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" ${size}><rect ${size}/></svg>`;
    hole.poster = `data:image/svg+xml,${encodeURIComponent(svg)}`;
    hole.style.aspectRatio = `${w} / ${h}`;
    hole.style.background = "#000";
    return hole;
  };

  // In one task, or the engine pauses the video. In another document it starts
  // one that is muted and `autoplay`, and forgets that a click started this one,
  // so that it stops at the next change of sound track unless a click does again.
  const move = (video, there) => {
    const { paused } = video;
    there();
    if (!paused) return void video.play().catch(() => {});
    video.pause();
    // It has no picture there before a next frame comes. A seek brings one, but
    // not one to where it is, nor to a window that does not draw yet.
    const { defaultView: view } = video.ownerDocument;
    const nudge = () => {
      const { currentTime: at } = video;
      if (video.paused) video.currentTime = at > 0.001 ? at - 0.001 : 0.001;
    };
    view.requestAnimationFrame(() => view.requestAnimationFrame(nudge));
  };

  const leave = () => {
    if (!now) return;
    const { video, hole, view, pane } = now;
    now = null;
    if (video.ownerDocument !== view.document) {
      hole.remove();
    } else if (hole.isConnected) {
      move(video, () => hole.replaceWith(video));
    } else {
      video.pause();
      video.remove();
    }
    view.close();
    tell(video, "leavepictureinpicture", pane);
  };

  const enter = (video) => {
    if (now?.video === video) return now.pane;
    const { videoWidth: w, videoHeight: h } = video;
    if (video.disablePictureInPicture) {
      throw new DOMException("The video disallows picture-in-picture.", "InvalidStateError");
    }
    if (!w || !h) {
      throw new DOMException("The video has no picture yet.", "InvalidStateError");
    }
    leave();
    const k = LONG_SIDE / Math.max(w, h);
    const asked = [Math.round(w * k), Math.round(h * k)];
    const size = `width=${asked[0]},height=${asked[1]}`;
    const view = window.open("about:blank#webxy-pip", "_blank", `popup,${size}`);
    if (!view) {
      throw new DOMException("Picture-in-picture needs a click or a key.", "NotAllowedError");
    }
    if (document.fullscreenElement) document.exitFullscreen();
    // A page's content policy, which the window has too, refuses a <style>.
    const sheet = new view.CSSStyleSheet();
    sheet.replaceSync(SHEET);
    view.document.adoptedStyleSheets = [sheet];

    const hole = holeFor(video);
    const pane = new PictureInPictureWindow(view, asked);
    now = { video, hole, view, pane };
    move(video, () => {
      video.replaceWith(hole);
      view.document.body.append(video);
    });
    new MutationObserver(() => {
      if (now?.view === view && video.ownerDocument !== view.document) leave();
    }).observe(view.document.body, { childList: true });
    view.addEventListener("webxy-pip-close", () => now?.view === view && leave());
    tell(video, "enterpictureinpicture", pane);
    return pane;
  };

  function* videos(root) {
    for (const element of root.querySelectorAll("*")) {
      if (element instanceof HTMLVideoElement) yield element;
      if (element.shadowRoot) yield* videos(element.shadowRoot);
    }
  }

  // A playing one before a paused one, and a large one before a small one.
  const best = () => {
    const weight = (video) => {
      const { width, height } = video.getBoundingClientRect();
      return width * height * (video.paused ? 1 : 1e9);
    };
    return [...videos(document)]
      .filter((video) => video.videoWidth && !video.disablePictureInPicture && weight(video))
      .sort((a, b) => weight(b) - weight(a))[0];
  };

  window.addEventListener("pagehide", leave);
  window.addEventListener(
    "message",
    (event) => {
      if (event.data !== "webxy-pip") return;
      event.stopImmediatePropagation();
      const video = best();
      if (video) return void enter(video);
      for (let i = 0; i < frames.length; i++) frames[i].postMessage("webxy-pip", "*");
    },
    true,
  );

  proto.requestPictureInPicture = async function requestPictureInPicture() {
    return enter(this);
  };
  Object.defineProperty(proto, "disablePictureInPicture", {
    configurable: true,
    enumerable: true,
    get() {
      return this.hasAttribute("disablepictureinpicture");
    },
    set(on) {
      this.toggleAttribute("disablepictureinpicture", !!on);
    },
  });
  Object.defineProperties(Document.prototype, {
    pictureInPictureEnabled: { configurable: true, enumerable: true, get: () => true },
    pictureInPictureElement: { configurable: true, enumerable: true, get: () => now?.video ?? null },
    exitPictureInPicture: {
      configurable: true,
      enumerable: true,
      writable: true,
      value: async function exitPictureInPicture() {
        if (!now) throw new DOMException("Nothing is in picture-in-picture.", "InvalidStateError");
        leave();
      },
    },
  });
})();
