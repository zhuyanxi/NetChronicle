/* NetChronicle Console — progressive enhancement.
 *
 * Everything here is event-delegated on `document`, so a page swap (Topcoat
 * client navigation or a normal reload) never needs re-initialisation. All
 * behaviour has a no-JS fallback: forms submit normally, graph nodes and edges
 * are links, charts are backed by a data table, and the theme is server
 * rendered from a cookie.
 */
(() => {
  "use strict";

  const $ = (selector, root = document) => root.querySelector(selector);
  const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

  /** Central polite live region; screen-reader users hear one thing at a time. */
  function announce(message) {
    const region = $("#status-announcer");
    if (!region) return;
    region.textContent = "";
    // A microtask lets repeated identical messages be announced again.
    window.setTimeout(() => {
      region.textContent = message;
    }, 30);
  }

  /* --------------------------------------------------------------------- */
  /* Theme menu (<details>): close on outside click and Escape.            */
  /* --------------------------------------------------------------------- */
  document.addEventListener("click", (event) => {
    for (const menu of $$("details[data-theme-menu]")) {
      if (menu.open && !menu.contains(event.target)) {
        menu.open = false;
      }
    }
  });

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    for (const menu of $$("details[data-theme-menu]")) {
      if (menu.open) {
        menu.open = false;
        const summary = $("summary", menu);
        if (summary) summary.focus();
      }
    }
  });

  /* --------------------------------------------------------------------- */
  /* Native <dialog> helpers: showModal() for modals, backdrop click, close. */
  /* --------------------------------------------------------------------- */
  function openDialog(id) {
    const dialog = document.getElementById(id);
    if (!(dialog instanceof HTMLDialogElement)) return;
    if (dialog.open) return;
    // Native modal: focus trap, Esc, inert background and top layer.
    dialog.showModal();
  }

  function closeDialog(dialog) {
    if (dialog instanceof HTMLDialogElement && dialog.open) {
      dialog.close();
    }
  }

  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;

    const opener = target.closest("[data-dialog-open]");
    if (opener) {
      event.preventDefault();
      openDialog(opener.getAttribute("data-dialog-open"));
      return;
    }

    const closer = target.closest("[data-dialog-close]");
    if (closer) {
      event.preventDefault();
      const dialog = closer.closest("dialog");
      if (dialog) closeDialog(dialog);
      return;
    }

    // Outside-click fallback for `closedby="any"` (not supported in Safari).
    if (target instanceof HTMLDialogElement && target.open) {
      const rect = target.getBoundingClientRect();
      const inside =
        event.clientX >= rect.left &&
        event.clientX <= rect.right &&
        event.clientY >= rect.top &&
        event.clientY <= rect.bottom;
      if (!inside) closeDialog(target);
    }

    // Following a link inside the mobile nav dialog closes it first.
    const navLink = target.closest("[data-nav-link]");
    if (navLink) {
      const dialog = navLink.closest("dialog");
      if (dialog && dialog.open) closeDialog(dialog);
    }
  });

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    // Native dialogs close themselves on Escape; this is a fallback for any
    // open dialog in browsers with incomplete dialog support.
    for (const dialog of $$("dialog[open]")) {
      if (dialog instanceof HTMLDialogElement) closeDialog(dialog);
    }
  });

  /* --------------------------------------------------------------------- */
  /* Forms: defer native validation feedback, bridge ARIA, prevent double  */
  /* submit, and show a busy state after a valid submit.                   */
  /* --------------------------------------------------------------------- */
  function setFieldInvalid(field, invalid) {
    if (!(field instanceof HTMLElement)) return;
    if (!("willValidate" in field) || !field.willValidate) return;
    if (invalid) {
      field.setAttribute("aria-invalid", "true");
      field.dataset.jsInvalid = "true";
    } else {
      field.setAttribute("aria-invalid", "false");
      delete field.dataset.jsInvalid;
    }
  }

  // The guide's bridge: :user-invalid decides after interaction; an empty
  // required field the user merely tabbed through must not be marked invalid
  // just because `validity.valid` is already false.
  function isUserInvalid(field) {
    try {
      return field.matches(":user-invalid");
    } catch (_) {
      return !field.validity.valid;
    }
  }

  function initValidation() {
    for (const form of $$("form[data-validate]")) {
      for (const field of $$("input, select, textarea", form)) {
        if (!(field instanceof HTMLElement)) continue;
        if (!("willValidate" in field) || !field.willValidate) continue;
        // Preserve a server-rendered aria-invalid="true" (write draft errors).
        if (!field.hasAttribute("aria-invalid")) {
          field.setAttribute("aria-invalid", "false");
        }
      }
    }
  }

  document.addEventListener(
    "focusout",
    (event) => {
      const field = event.target;
      if (!(field instanceof HTMLElement)) return;
      if (!field.closest("form[data-validate]")) return;
      if (!("willValidate" in field) || !field.willValidate) return;
      if (isUserInvalid(field)) {
        setFieldInvalid(field, true);
      } else if (field.validity.valid) {
        setFieldInvalid(field, false);
      }
    },
    true,
  );

  document.addEventListener("input", (event) => {
    const field = event.target;
    if (!(field instanceof HTMLElement)) return;
    if (!("willValidate" in field) || !field.willValidate) return;
    if (field.validity.valid) setFieldInvalid(field, false);
  });

  let invalidAnnounceTimer = 0;
  document.addEventListener("invalid", (event) => {
    const field = event.target;
    if (!(field instanceof HTMLElement)) return;
    if (!field.closest("form[data-validate]")) return;
    setFieldInvalid(field, true);
    // Native constraint validation blocks the submit event, so announce from
    // here; coalesce the burst of `invalid` events into one message.
    window.clearTimeout(invalidAnnounceTimer);
    invalidAnnounceTimer = window.setTimeout(() => {
      announce("The form has invalid fields. Check the highlighted inputs.");
    }, 60);
  }, true);

  document.addEventListener(
    "submit",
    (event) => {
      const form = event.target;
      if (!(form instanceof HTMLFormElement)) return;
      if (form.matches("[data-validate]") && !form.checkValidity()) {
        // Native validation blocks submission; announce once, politely.
        const invalid = $$(":invalid", form);
        for (const field of invalid) setFieldInvalid(field, true);
        announce("The form has invalid fields. Check the highlighted inputs.");
        return;
      }
      if (form.matches("[data-busy]")) {
        const buttons = $$('button[type="submit"], input[type="submit"]', form);
        for (const button of buttons) {
          button.classList.add("btn-busy");
          button.setAttribute("aria-disabled", "true");
          // Disabling after submit has started prevents double posting while
          // still letting the browser send the form (no submitter name is used).
          window.setTimeout(() => {
            button.disabled = true;
          }, 0);
        }
        form.setAttribute("aria-busy", "true");
      }
    },
    false,
  );

  initValidation();

  // Returning via bfcache must not leave a form stuck in its busy state.
  window.addEventListener("pageshow", () => {
    for (const form of $$("form[data-busy]")) {
      form.removeAttribute("aria-busy");
      for (const button of $$("button, input[type=submit]", form)) {
        button.disabled = false;
        button.classList.remove("btn-busy");
        button.removeAttribute("aria-disabled");
      }
    }
  });

  /* --------------------------------------------------------------------- */
  /* Graph pan / zoom (buttons + drag + Ctrl/⌘-scroll).                    */
  /* --------------------------------------------------------------------- */
  const graphState = new WeakMap();

  function graphCanvasFor(element) {
    const panel = element.closest(".graph-panel");
    return panel ? $(".graph-canvas", panel) : element.closest(".graph-canvas");
  }

  function stateFor(canvas) {
    let state = graphState.get(canvas);
    if (!state) {
      state = { scale: 1, x: 0, y: 0, dragging: false, pointerId: null, startX: 0, startY: 0, originX: 0, originY: 0, moved: false };
      graphState.set(canvas, state);
    }
    return state;
  }

  function applyGraphTransform(canvas) {
    const state = stateFor(canvas);
    const svg = $(".graph-svg", canvas);
    if (!svg) return;
    if (state.scale === 1 && state.x === 0 && state.y === 0) {
      svg.style.transform = "";
      canvas.removeAttribute("data-zoomed");
    } else {
      svg.style.transform = `translate(${state.x}px, ${state.y}px) scale(${state.scale})`;
      canvas.setAttribute("data-zoomed", "true");
    }
  }

  function zoomGraph(canvas, factor) {
    const state = stateFor(canvas);
    state.scale = Math.min(3.4, Math.max(0.45, state.scale * factor));
    applyGraphTransform(canvas);
  }

  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest("[data-graph-zoom]") : null;
    if (!button) return;
    const canvas = graphCanvasFor(button);
    if (!canvas) return;
    const action = button.getAttribute("data-graph-zoom");
    const state = stateFor(canvas);
    if (action === "in") zoomGraph(canvas, 1.25);
    else if (action === "out") zoomGraph(canvas, 0.8);
    else {
      state.scale = 1;
      state.x = 0;
      state.y = 0;
      applyGraphTransform(canvas);
    }
  });

  document.addEventListener("pointerdown", (event) => {
    if (event.button !== undefined && event.button !== 0) return;
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    // Links and controls keep their normal click behaviour.
    if (target.closest("a, button")) return;
    const canvas = target.closest(".graph-canvas");
    if (!canvas) return;
    const state = stateFor(canvas);
    state.dragging = true;
    state.pointerId = event.pointerId;
    state.startX = event.clientX;
    state.startY = event.clientY;
    state.originX = state.x;
    state.originY = state.y;
    state.moved = false;
    canvas.classList.add("is-panning");
    if (canvas.setPointerCapture) {
      try {
        canvas.setPointerCapture(event.pointerId);
      } catch (_) {
        /* pointer capture is best-effort */
      }
    }
  });

  document.addEventListener("pointermove", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    const canvas = target.closest(".graph-canvas");
    if (!canvas) return;
    const state = stateFor(canvas);
    if (!state.dragging || state.pointerId !== event.pointerId) return;
    const dx = event.clientX - state.startX;
    const dy = event.clientY - state.startY;
    if (Math.abs(dx) + Math.abs(dy) > 4) state.moved = true;
    state.x = state.originX + dx;
    state.y = state.originY + dy;
    applyGraphTransform(canvas);
  });

  function endDrag(event) {
    const target = event.target instanceof Element ? event.target : null;
    const canvas = target ? target.closest(".graph-canvas") : null;
    if (!canvas) return;
    const state = stateFor(canvas);
    if (!state.dragging || (state.pointerId !== undefined && event.pointerId !== undefined && state.pointerId !== event.pointerId)) return;
    state.dragging = false;
    canvas.classList.remove("is-panning");
    if (canvas.releasePointerCapture && state.pointerId !== null) {
      try {
        canvas.releasePointerCapture(state.pointerId);
      } catch (_) {
        /* already released */
      }
    }
    state.pointerId = null;
  }

  document.addEventListener("pointerup", endDrag);
  document.addEventListener("pointercancel", endDrag);

  // Suppress the click that follows a drag so panning never navigates.
  document.addEventListener(
    "click",
    (event) => {
      const target = event.target instanceof Element ? event.target : null;
      if (!target) return;
      const canvas = target.closest(".graph-canvas");
      if (!canvas) return;
      const state = stateFor(canvas);
      if (state.moved) {
        event.preventDefault();
        event.stopPropagation();
        state.moved = false;
      }
    },
    true,
  );

  document.addEventListener(
    "wheel",
    (event) => {
      if (!(event.ctrlKey || event.metaKey)) return;
      const target = event.target instanceof Element ? event.target : null;
      const canvas = target ? target.closest(".graph-canvas") : null;
      if (!canvas) return;
      event.preventDefault();
      zoomGraph(canvas, event.deltaY < 0 ? 1.12 : 0.89);
    },
    { passive: false },
  );

  /* --------------------------------------------------------------------- */
  /* Chart hover / tap readout.                                            */
  /* --------------------------------------------------------------------- */
  function activateChartPoint(frame, hit) {
    if (!(hit instanceof Element)) return;
    const readout = $("[data-chart-readout-text]", frame);
    if (!(readout instanceof HTMLElement)) return;
    if (!frame.dataset.defaultReadout) {
      frame.dataset.defaultReadout = readout.textContent || "";
    }
    const index = hit.getAttribute("data-index");
    const time = hit.getAttribute("data-time") || "";
    const value = hit.getAttribute("data-value") || "";
    const min = hit.getAttribute("data-min") || "";
    const max = hit.getAttribute("data-max") || "";
    const count = Number(hit.getAttribute("data-count") || "1");
    const metric = frame.getAttribute("data-metric") || "value";
    let text = `${time} · ${metric} = ${value}`;
    if (count > 1 && min !== max) {
      text += ` (min ${min}, max ${max}, n=${count})`;
    } else if (count > 1) {
      text += ` (n=${count})`;
    }
    readout.textContent = text;
    for (const dot of $$("[data-chart-dot]", frame)) {
      dot.classList.toggle("is-active", dot.getAttribute("data-chart-dot") === index);
    }
  }

  document.addEventListener("pointermove", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    const hit = target.closest("[data-chart-hit]");
    if (!hit) return;
    const frame = hit.closest(".chart-frame");
    if (frame) activateChartPoint(frame, hit);
  });

  document.addEventListener("pointerleave", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    const frame = target.closest(".chart-frame");
    if (!frame) return;
    const readout = $("[data-chart-readout-text]", frame);
    if (readout instanceof HTMLElement && frame.dataset.defaultReadout) {
      readout.textContent = frame.dataset.defaultReadout;
    }
    for (const dot of $$("[data-chart-dot]", frame)) dot.classList.remove("is-active");
  }, true);

  /* --------------------------------------------------------------------- */
  /* Copy buttons.                                                         */
  /* --------------------------------------------------------------------- */
  document.addEventListener("click", async (event) => {
    const button = event.target instanceof Element ? event.target.closest("[data-copy]") : null;
    if (!button) return;
    event.preventDefault();
    let text = "";
    const selector = button.getAttribute("data-copy-target");
    const target = selector ? document.querySelector(selector) : $("pre", button.closest(".code-block") || document);
    if (target) text = target.textContent || "";
    if (!text) return;
    const original = button.textContent;
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
      announce("Copied to clipboard.");
    } catch (_) {
      // Clipboard can be unavailable on insecure origins; select the text so
      // the user can copy it manually.
      const range = document.createRange();
      if (target) {
        range.selectNodeContents(target);
        const selection = window.getSelection();
        if (selection) {
          selection.removeAllRanges();
          selection.addRange(range);
        }
      }
      button.textContent = "Selected";
      announce("Clipboard unavailable; the text is selected for copying.");
    }
    window.setTimeout(() => {
      button.textContent = original || "Copy";
    }, 1600);
  });
})();
