// Narrow share bridge for the configured HTTPS app-link scope.
// This template deliberately contains no Tauri IPC and only exposes share().
;(function () {
  if (window.top !== window) return;

  const expectedOrigin = __GOSSLAN_APP_LINK_ORIGIN__;
  const basePath = __GOSSLAN_APP_LINK_BASE_PATH__;
  const bridgeToken = __GOSSLAN_APP_LINK_TOKEN__;
  const limits = Object.freeze({
    url: __GOSSLAN_SHARE_URL_LIMIT__,
    title: __GOSSLAN_SHARE_TITLE_LIMIT__,
    text: __GOSSLAN_SHARE_TEXT_LIMIT__,
  });
  const maxEncodedBytes = __GOSSLAN_SHARE_BRIDGE_MAX_BYTES__;

  function trustedScope() {
    if (window.location.origin !== expectedOrigin) return false;
    const path = window.location.pathname;
    return basePath === "/" || path === basePath || path.indexOf(basePath + "/") === 0;
  }

  function removeBridge() {
    try {
      delete window.gosslanShare;
    } catch (_) {
      // A page may have redefined the property as non-configurable. share() still
      // checks trustedScope() on every call, so a stale reference cannot bypass it.
    }
  }

  function reconcile() {
    if (!trustedScope()) {
      removeBridge();
      return;
    }
    if (window.gosslanShare) return;

    function share(input) {
      if (!trustedScope()) {
        throw new Error("Gosslan share bridge is not available on this origin/path");
      }
      if (!navigator.userActivation || !navigator.userActivation.isActive) {
        throw new Error("Gosslan share requires a user gesture");
      }
      if (!input || typeof input !== "object" || Array.isArray(input)) {
        throw new Error("share() expects an object");
      }

      const params = new URLSearchParams();
      let hasContent = false;
      for (const key of Object.keys(input)) {
        if (!Object.prototype.hasOwnProperty.call(limits, key)) {
          throw new Error("Unknown share field: " + key);
        }
        const value = input[key];
        if (value === undefined) continue;
        if (typeof value !== "string") {
          throw new Error("Share field must be a string: " + key);
        }
        if (Array.from(value).length > limits[key]) {
          throw new Error("Share field is too long: " + key);
        }
        params.set(key, value);
        if (value.trim().length > 0) hasContent = true;
      }
      if (!hasContent) throw new Error("Share payload is empty");

      params.set("origin", expectedOrigin);
      params.set("gosslan_bridge", bridgeToken);
      params.set("gosslan_nonce", crypto.randomUUID());
      const target = "gosslan://share?" + params.toString();
      if (new TextEncoder().encode(target).length > maxEncodedBytes) {
        throw new Error("Encoded share payload is too large");
      }
      window.location.href = target;
    }

    Object.defineProperty(window, "gosslanShare", {
      value: Object.freeze({ share: share }),
      configurable: true,
      enumerable: false,
      writable: false,
    });
  }

  Object.defineProperty(window, "__gosslanShareReconcile", {
    value: reconcile,
    configurable: true,
    enumerable: false,
    writable: false,
  });
  reconcile();

  // pushState/replaceState do not fire on_navigation. Re-check immediately after
  // every SPA history mutation; popstate/pageshow cover the other lifecycle paths.
  try {
    for (const method of ["pushState", "replaceState"]) {
      const original = history[method];
      history[method] = function () {
        const result = original.apply(this, arguments);
        reconcile();
        return result;
      };
    }
  } catch (_) {
    // The callable bridge still performs its own origin/path check.
  }
  window.addEventListener("popstate", reconcile);
  window.addEventListener("pageshow", reconcile);
})();
