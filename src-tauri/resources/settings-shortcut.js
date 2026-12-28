(function () {
  if (window !== window.top) return;
  window.addEventListener(
    "keydown",
    (event) => {
      if (
        event.key !== "," ||
        !event.ctrlKey ||
        event.altKey ||
        event.metaKey ||
        event.shiftKey ||
        event.isComposing
      ) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) {
        window.__TAURI__.core.invoke("open_companion_settings").catch((error) => {
          console.error("Could not open Companion settings", error);
        });
      }
    },
    true
  );
})();
