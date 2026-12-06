// ui.js — the only client script of the redesigned portals (besides htmx).
// Everything is wired through data-* attributes so no inline script or
// handler is needed (strict CSP: script-src 'self', no eval).
(function () {
  "use strict";

  // Spec 108 FR-13: guest pages carry the strings this script shows in
  // <script type="application/json" id="op-i18n">. Without the block (the
  // admin portal) every string keeps its English fallback.
  var I18N = (function () {
    var block = document.getElementById("op-i18n");
    if (!block) return {};
    try {
      var parsed = JSON.parse(block.textContent || "{}");
      return parsed && typeof parsed === "object" ? parsed : {};
    } catch (e) {
      return {};
    }
  })();

  // The translation for `key`, or `fallback`; "{name}" is replaced by
  // vars.name.
  function msg(key, fallback, vars) {
    var text = typeof I18N[key] === "string" ? I18N[key] : fallback;
    if (vars) {
      Object.keys(vars).forEach(function (name) {
        text = text.split("{" + name + "}").join(String(vars[name]));
      });
    }
    return text;
  }

  // A list of `size` strings from the block, or `fallback`.
  function msgList(key, fallback, size) {
    var list = I18N[key];
    if (!Array.isArray(list) || list.length !== size) return fallback;
    for (var i = 0; i < size; i++) {
      if (typeof list[i] !== "string") return fallback;
    }
    return list;
  }

  var THEMES = ["light", "dim", "dark"];
  var THEME_LABELS = {
    light: msg("theme_light", "Switch to light theme"),
    dim: msg("theme_dim", "Switch to dim theme"),
    dark: msg("theme_dark", "Switch to dark theme"),
  };
  var YEAR_SECONDS = 31536000;

  // Cookie access throws where cookies are blocked; that must never stop the
  // rest of ui.js (the theme still switches for this page view).
  function setCookie(name, value) {
    var secure = window.location.protocol === "https:" ? "; Secure" : "";
    try {
      document.cookie =
        name +
        "=" +
        encodeURIComponent(value) +
        "; Path=/; Max-Age=" +
        YEAR_SECONDS +
        "; SameSite=Lax" +
        secure;
    } catch (e) {
      /* cookies unavailable */
    }
  }

  function getCookie(name) {
    var raw = "";
    try {
      raw = document.cookie;
    } catch (e) {
      return null;
    }
    var parts = raw ? raw.split("; ") : [];
    for (var i = 0; i < parts.length; i++) {
      var eq = parts[i].indexOf("=");
      if (parts[i].slice(0, eq) === name) {
        return decodeURIComponent(parts[i].slice(eq + 1));
      }
    }
    return null;
  }

  // --- Theme: light -> dim -> dark, remembered in the op_theme cookie. ----
  function currentTheme() {
    var cls = document.documentElement.classList;
    if (cls.contains("dark")) return "dark";
    if (cls.contains("dim")) return "dim";
    return "light";
  }

  function applyTheme(theme) {
    var cls = document.documentElement.classList;
    cls.remove("dim", "dark");
    if (theme !== "light") cls.add(theme);
    var next = THEMES[(THEMES.indexOf(theme) + 1) % THEMES.length];
    var toggles = document.querySelectorAll("[data-theme-cycle]");
    for (var i = 0; i < toggles.length; i++) {
      toggles[i].setAttribute("aria-label", THEME_LABELS[next]);
      toggles[i].setAttribute("data-theme-current", theme);
    }
  }

  function cycleTheme() {
    var next = THEMES[(THEMES.indexOf(currentTheme()) + 1) % THEMES.length];
    applyTheme(next);
    setCookie("op_theme", next);
  }

  // --- Visitor time zone, so the server can default to dark after 18:00. --
  function storeTimezoneOffset() {
    var offset = String(-new Date().getTimezoneOffset());
    if (getCookie("op_tz_offset") !== offset) setCookie("op_tz_offset", offset);
  }

  // --- Dialogs (native <dialog>: Escape and focus trapping are built in). --
  function openDialog(id) {
    var dialog = document.getElementById(id);
    if (dialog && typeof dialog.showModal === "function" && !dialog.open)
      dialog.showModal();
  }

  // --- Toasts, from an HX-Trigger: {"toast": {"message": ..., "variant": ...}}
  function showToast(detail) {
    var region = document.getElementById("toast-region");
    if (!region || !detail) return;
    var message =
      typeof detail === "string" ? detail : detail.message || detail.value;
    if (!message) return;
    var toast = document.createElement("div");
    toast.className = "toast";
    toast.setAttribute("role", "status");
    toast.setAttribute("data-variant", detail.variant || "info");
    toast.textContent = String(message);
    region.appendChild(toast);
    window.setTimeout(function () {
      toast.remove();
    }, 5000);
  }

  // Server-rendered toasts marked [data-toast-auto] (e.g. swapped into
  // #toast-region out of band) go away like the ones above.
  function autoDismissToasts(scope) {
    var toasts = scope.matches("[data-toast-auto]")
      ? [scope]
      : scope.querySelectorAll("[data-toast-auto]");
    Array.prototype.forEach.call(toasts, function (toast) {
      if (toast.hasAttribute("data-toast-timer")) return;
      toast.setAttribute("data-toast-timer", "");
      window.setTimeout(function () {
        toast.remove();
      }, 5000);
    });
  }

  // --- Photo viewer: a [data-lightbox-index] inside a [data-lightbox-group]
  // opens the group's viewer <dialog data-lightbox> (its id is the group's
  // attribute value) on that photo. [data-lightbox-step] buttons and the
  // left/right arrow keys move through the clicked group, wrapping at the ends.
  var activeLightboxGroup = null;

  function viewerItems(viewer) {
    if (
      activeLightboxGroup &&
      activeLightboxGroup.isConnected &&
      activeLightboxGroup.getAttribute("data-lightbox-group") === viewer.id
    ) {
      return activeLightboxGroup.querySelectorAll("[data-lightbox-index]");
    }
    var groups = document.querySelectorAll("[data-lightbox-group]");
    for (var i = 0; i < groups.length; i++) {
      if (groups[i].getAttribute("data-lightbox-group") === viewer.id) {
        return groups[i].querySelectorAll("[data-lightbox-index]");
      }
    }
    return [];
  }

  function showPhoto(viewer, index) {
    if (!Number.isFinite(index)) return;
    var items = viewerItems(viewer);
    if (!items.length) return;
    var i = ((index % items.length) + items.length) % items.length;
    var img = viewer.querySelector("[data-lightbox-img]");
    var counter = viewer.querySelector("[data-lightbox-counter]");
    var caption = viewer.querySelector("[data-lightbox-caption]");
    var steppers = viewer.querySelectorAll("[data-lightbox-step]");
    viewer.setAttribute("data-index", String(i));
    for (var s = 0; s < steppers.length; s++) {
      steppers[s].hidden = items.length <= 1;
    }
    if (img) {
      img.removeAttribute("data-broken");
      // srcset first, so the browser picks a variant fitting the viewer
      // (its `sizes`) instead of fetching the full-size fallback.
      img.srcset = items[i].getAttribute("data-full-srcset") || "";
      img.src = items[i].getAttribute("data-full-src") || "";
      img.alt = items[i].getAttribute("data-alt") || "";
    }
    if (counter) counter.textContent = i + 1 + " / " + items.length;
    // The host's photo name, shown only here; empty for unnamed photos.
    if (caption) caption.textContent = items[i].getAttribute("data-caption") || "";
  }

  function stepPhoto(viewer, delta) {
    if (viewerItems(viewer).length <= 1) return;
    showPhoto(viewer, Number(viewer.getAttribute("data-index") || 0) + delta);
  }

  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    if (!target) return;

    var thumb = target.closest("[data-lightbox-index]");
    var group = thumb && thumb.closest("[data-lightbox-group]");
    var viewer =
      group &&
      document.getElementById(group.getAttribute("data-lightbox-group"));
    if (viewer) {
      event.preventDefault();
      activeLightboxGroup = group;
      showPhoto(viewer, Number(thumb.getAttribute("data-lightbox-index")));
      if (typeof viewer.showModal === "function" && !viewer.open)
        viewer.showModal();
      return;
    }
    var stepper = target.closest("[data-lightbox-step]");
    if (stepper) {
      var current = stepper.closest("dialog[data-lightbox]");
      if (current)
        stepPhoto(current, Number(stepper.getAttribute("data-lightbox-step")));
      return;
    }

    var applySlug = target.closest(
      "[data-apply-slug-target][data-apply-slug-value]"
    );
    if (applySlug) {
      event.preventDefault();
      var slugInput = document.getElementById(
        applySlug.getAttribute("data-apply-slug-target")
      );
      if (slugInput instanceof HTMLInputElement) {
        slugInput.value = applySlug.getAttribute("data-apply-slug-value") || "";
        slugInput.focus();
      }
      var suggestionHost = document.getElementById("listing-slug-suggestion");
      if (suggestionHost) {
        suggestionHost.replaceChildren();
      }
      return;
    }

    var opener = target.closest("[data-dialog-open]");
    if (opener) {
      event.preventDefault();
      openDialog(opener.getAttribute("data-dialog-open"));
      return;
    }
    var closer = target.closest("[data-dialog-close]");
    if (closer) {
      var dialog = closer.closest("dialog");
      if (dialog) dialog.close();
      return;
    }
    // A click on the <dialog> element itself landed on its backdrop.
    if (target.tagName === "DIALOG" && target.open) {
      target.close();
      return;
    }
    if (target.closest("[data-theme-cycle]")) {
      cycleTheme();
      return;
    }
    if (target.closest("[data-print]")) {
      window.print();
      return;
    }
    // Close open dropdowns/sheets (<details data-dismiss-outside>) on an
    // outside click.
    var open = document.querySelectorAll("details[data-dismiss-outside][open]");
    for (var i = 0; i < open.length; i++) {
      if (!open[i].contains(target)) open[i].removeAttribute("open");
    }
  });

  document.addEventListener("keydown", function (event) {
    if (event.key !== "Escape") return;
    var open = document.querySelectorAll("details[data-dismiss-outside][open]");
    for (var i = 0; i < open.length; i++) {
      open[i].removeAttribute("open");
      var summary = open[i].querySelector("summary");
      if (summary) summary.focus();
    }
  });

  document.addEventListener("toast", function (event) {
    showToast(event.detail);
  });

  // --- Listing photo uploads (admin): ask the portal for signed URLs, then
  // PUT each file straight to Cloud Storage. No image bytes go through the
  // portal itself.
  document.addEventListener("submit", function (event) {
    var form = event.target instanceof HTMLFormElement ? event.target : null;
    if (!form || !form.hasAttribute("data-upload")) return;
    event.preventDefault();
    var input = form.querySelector('input[type="file"]');
    var status = form.querySelector("[data-upload-status]");
    var say = function (text) {
      if (status) status.textContent = text;
    };
    var files =
      input && input.files ? Array.prototype.slice.call(input.files) : [];
    if (!files.length) {
      say("Choose at least one photo.");
      return;
    }
    say("Uploading " + files.length + " photo(s)…");
    fetch(form.getAttribute("data-upload"), {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify({
        files: files.map(function (f) {
          return { content_type: f.type, size_bytes: f.size };
        }),
      }),
    })
      .then(function (res) {
        if (!res.ok) throw new Error("rejected");
        return res.json();
      })
      .then(function (signed) {
        return Promise.all(
          signed.map(function (s) {
            var file = files[Number(s.client_file_id)];
            // upload_headers are part of the signature (trace context), so send them too.
            var headers = Object.assign(
              { "Content-Type": file.type },
              s.upload_headers || {},
            );
            return fetch(s.upload_url, {
              method: "PUT",
              headers: headers,
              body: file,
            }).then(
              function (r) {
                return r.ok;
              },
              function () {
                return false;
              },
            );
          }),
        );
      })
      .then(function (results) {
        var ok = results.filter(Boolean).length;
        if (input) input.value = "";
        if (!ok) {
          say("Upload failed. Try again.");
          return;
        }
        say(
          (ok === results.length
            ? "Uploaded " + ok + " photo(s)."
            : "Uploaded " +
              ok +
              " of " +
              results.length +
              " photo(s). Try the others again.") + " Processing…",
        );
        waitForPhotos(ok, say);
      })
      .catch(function () {
        say(
          "Upload failed. Check the files (JPEG, PNG or WebP, under 15 MB) and try again.",
        );
      });
  });

  // Photos appear once image_worker has resized them: re-read the page's
  // photo slot every few seconds until the new ones are there.
  function waitForPhotos(added, say) {
    var slot = document.getElementById("listing-photos-slot");
    if (!slot) return;
    var target = Number(slot.getAttribute("data-photo-count") || 0) + added;
    var tries = 0;
    var poll = function () {
      tries += 1;
      fetch(location.href, {
        credentials: "same-origin",
        headers: { Accept: "text/html" },
      })
        .then(function (res) {
          return res.ok ? res.text() : "";
        })
        .then(
          function (html) {
            var fresh = new DOMParser()
              .parseFromString(html, "text/html")
              .getElementById("listing-photos-slot");
            var count = fresh
              ? Number(fresh.getAttribute("data-photo-count") || 0)
              : 0;
            if (fresh && count >= target) {
              slot.replaceWith(fresh);
              say("Photos ready.");
            } else if (tries < 30) {
              setTimeout(poll, 3000);
            } else {
              if (fresh) slot.replaceWith(fresh);
              say(
                "Still processing. Reload the page in a minute to see the rest.",
              );
            }
          },
          function () {
            if (tries < 30) setTimeout(poll, 3000);
          },
        );
    };
    setTimeout(poll, 2000);
  }

  // --- Listing photo reordering (admin): event-delegated HTML5 drag-and-drop
  // and accessible Move earlier/later buttons on #listing-photos. Uses
  // moveBefore (with appendChild fallback) so unsaved name inputs keep focus
  // and text, and rolls back DOM order if the server request fails.
  var draggedPhotoCard = null;
  var draggedPhotoList = null;
  var dropTargetCard = null;
  var lastPhotoPointerTarget = null;

  function photoCards(list) {
    return Array.prototype.filter.call(list.children, function (el) {
      return el.matches && el.matches("li[data-photo]");
    });
  }

  function reorderPhotoNodes(list, orderedCards) {
    var canMoveBefore = typeof list.moveBefore === "function";
    for (var i = 0; i < orderedCards.length; i++) {
      if (canMoveBefore) list.moveBefore(orderedCards[i], null);
      else list.appendChild(orderedCards[i]);
    }
  }

  function syncPhotoGridIndices(list) {
    var cards = photoCards(list);
    var total = cards.length;
    for (var i = 0; i < total; i++) {
      var card = cards[i];
      var idxInput = card.querySelector('input[name="index"]');
      if (idxInput) idxInput.value = String(i);
      var nameInput = card.querySelector('input[name="name"]');
      if (nameInput) nameInput.placeholder = "Photo " + (i + 1);
      var nameLabel = card.querySelector("[data-photo-name-form] label");
      if (nameLabel) nameLabel.textContent = "Name for Photo " + (i + 1);
      var earlierBtn = card.querySelector('[data-photo-move="-1"]');
      if (earlierBtn) {
        earlierBtn.disabled = i === 0;
        earlierBtn.setAttribute(
          "aria-label",
          "Move photo " + (i + 1) + " earlier",
        );
      }
      var laterBtn = card.querySelector('[data-photo-move="1"]');
      if (laterBtn) {
        laterBtn.disabled = i + 1 === total;
        laterBtn.setAttribute(
          "aria-label",
          "Move photo " + (i + 1) + " later",
        );
      }
      var removeBtn = card.querySelector('button[aria-label^="Remove photo "]');
      if (removeBtn) {
        removeBtn.setAttribute("aria-label", "Remove photo " + (i + 1));
      }
      var primaryBtn = card.querySelector("[data-photo-set-primary]");
      if (primaryBtn) {
        primaryBtn.setAttribute(
          "aria-label",
          "Set photo " + (i + 1) + " as primary",
        );
      }
    }
  }

  function announcePhotoOrder(list, text) {
    var slot = list.closest("#listing-photos-slot");
    var status = (slot || document).querySelector("#listing-photos-status");
    if (!status) return;
    status.textContent = "";
    status.textContent = text;
  }

  function clearPhotoDragState() {
    if (draggedPhotoCard) draggedPhotoCard.removeAttribute("data-dragging");
    if (dropTargetCard) dropTargetCard.removeAttribute("data-drop-target");
    if (draggedPhotoList) {
      draggedPhotoList.removeAttribute("data-photo-dragging");
      var stale = draggedPhotoList.querySelectorAll(
        "[data-dragging], [data-drop-target]",
      );
      for (var i = 0; i < stale.length; i++) {
        stale[i].removeAttribute("data-dragging");
        stale[i].removeAttribute("data-drop-target");
      }
    }
    draggedPhotoCard = null;
    draggedPhotoList = null;
    dropTargetCard = null;
  }

  function commitPhotoOrder(list, nextCards, movedCard, focusDir) {
    var previousCards = photoCards(list);
    if (!list._lastConfirmedPhotoOrder) {
      list._lastConfirmedPhotoOrder = previousCards.slice();
    }
    reorderPhotoNodes(list, nextCards);
    syncPhotoGridIndices(list);

    if (focusDir === -1 || focusDir === 1) {
      var preferred = movedCard.querySelector(
        '[data-photo-move="' + focusDir + '"]',
      );
      var fallback = movedCard.querySelector(
        '[data-photo-move="' + -focusDir + '"]',
      );
      var focusTarget =
        preferred && !preferred.disabled ? preferred : fallback;
      if (focusTarget && typeof focusTarget.focus === "function") {
        focusTarget.focus({ preventScroll: true });
      }
    }

    var newIndex = nextCards.indexOf(movedCard);
    var nameInput = movedCard.querySelector('input[name="name"]');
    var rawName = nameInput ? nameInput.value.trim() : "";
    var label = rawName || "Photo " + (newIndex + 1);
    announcePhotoOrder(
      list,
      "Moved " +
        label +
        " to position " +
        (newIndex + 1) +
        " of " +
        nextCards.length +
        ".",
    );

    var url = list.getAttribute("data-reorder-url");
    if (!url) return;
    var seq = (list._photoReorderSeq || 0) + 1;
    list._photoReorderSeq = seq;
    var ids = nextCards
      .map(function (c) {
        return c.getAttribute("data-photo");
      })
      .filter(Boolean);
    var body = new URLSearchParams();
    body.set("image_ids", ids.join(","));

    fetch(url, {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
        "HX-Request": "true",
      },
      body: body.toString(),
    })
      .then(function (res) {
        if (!res.ok) throw new Error("reorder failed");
        list._lastConfirmedPhotoOrder = nextCards.slice();
        if (seq === list._photoReorderSeq) {
          showToast({ message: "Photo order saved", variant: "success" });
        }
      })
      .catch(function () {
        if (seq !== list._photoReorderSeq) return;
        var rollback = (list._lastConfirmedPhotoOrder || previousCards).filter(
          function (c) {
            return c.isConnected;
          },
        );
        reorderPhotoNodes(list, rollback);
        syncPhotoGridIndices(list);
        announcePhotoOrder(
          list,
          "Could not save photo order. Restored previous order.",
        );
        showToast({
          message: "Could not save photo order. Try again.",
          variant: "error",
        });
      });
  }

  document.addEventListener("pointerdown", function (event) {
    lastPhotoPointerTarget = event.target instanceof Element ? event.target : null;
  });

  document.addEventListener("mousedown", function (event) {
    lastPhotoPointerTarget = event.target instanceof Element ? event.target : null;
  });

  document.addEventListener("dragstart", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    var card = target && target.closest("#listing-photos > li[data-photo]");
    if (!card) return;
    if (
      lastPhotoPointerTarget &&
      lastPhotoPointerTarget.closest("input, textarea, select, button")
    ) {
      event.preventDefault();
      return;
    }
    var list = card.closest("#listing-photos");
    if (!list || photoCards(list).length <= 1) {
      event.preventDefault();
      return;
    }
    draggedPhotoCard = card;
    draggedPhotoList = list;
    card.setAttribute("data-dragging", "");
    list.setAttribute("data-photo-dragging", "");
    if (event.dataTransfer) {
      event.dataTransfer.effectAllowed = "move";
      event.dataTransfer.setData(
        "text/plain",
        card.getAttribute("data-photo") || "",
      );
    }
  });

  function handlePhotoDragOver(event) {
    if (!draggedPhotoCard || !draggedPhotoList) return;
    var target = event.target instanceof Element ? event.target : null;
    var overCard = target && target.closest("#listing-photos > li[data-photo]");
    if (!overCard || overCard.closest("#listing-photos") !== draggedPhotoList) {
      return;
    }
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "move";
    if (overCard === draggedPhotoCard) {
      if (dropTargetCard) {
        dropTargetCard.removeAttribute("data-drop-target");
        dropTargetCard = null;
      }
      return;
    }
    if (dropTargetCard && dropTargetCard !== overCard) {
      dropTargetCard.removeAttribute("data-drop-target");
    }
    var cards = photoCards(draggedPhotoList);
    var dragIdx = cards.indexOf(draggedPhotoCard);
    var overIdx = cards.indexOf(overCard);
    dropTargetCard = overCard;
    overCard.setAttribute(
      "data-drop-target",
      dragIdx < overIdx ? "after" : "before",
    );
  }

  document.addEventListener("dragenter", handlePhotoDragOver);
  document.addEventListener("dragover", handlePhotoDragOver);

  document.addEventListener("dragleave", function (event) {
    if (!dropTargetCard) return;
    if (
      event.relatedTarget instanceof Node &&
      dropTargetCard.contains(event.relatedTarget)
    ) {
      return;
    }
    if (event.target === dropTargetCard || dropTargetCard.contains(event.target)) {
      dropTargetCard.removeAttribute("data-drop-target");
      dropTargetCard = null;
    }
  });

  document.addEventListener("drop", function (event) {
    if (!draggedPhotoCard || !draggedPhotoList) return;
    var target = event.target instanceof Element ? event.target : null;
    var targetCard =
      (target && target.closest("#listing-photos > li[data-photo]")) ||
      dropTargetCard;
    var list = draggedPhotoList;
    var moved = draggedPhotoCard;
    if (!targetCard || targetCard.closest("#listing-photos") !== list) {
      clearPhotoDragState();
      return;
    }
    event.preventDefault();
    clearPhotoDragState();
    if (targetCard === moved) return;
    var cards = photoCards(list);
    var dragIdx = cards.indexOf(moved);
    var targetIdx = cards.indexOf(targetCard);
    if (dragIdx === -1 || targetIdx === -1 || dragIdx === targetIdx) return;
    var nextCards = cards.filter(function (c) {
      return c !== moved;
    });
    var insertAt =
      nextCards.indexOf(targetCard) + (dragIdx < targetIdx ? 1 : 0);
    nextCards.splice(insertAt, 0, moved);
    commitPhotoOrder(list, nextCards, moved, null);
  });

  document.addEventListener("dragend", function () {
    clearPhotoDragState();
  });

  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    var moveBtn = target && target.closest("#listing-photos [data-photo-move]");
    if (!moveBtn) return;
    event.preventDefault();
    if (moveBtn.disabled) return;
    var list = moveBtn.closest("#listing-photos");
    var card = moveBtn.closest("li[data-photo]");
    var dir = Number(moveBtn.getAttribute("data-photo-move"));
    if (!list || !card || (dir !== -1 && dir !== 1)) return;
    var cards = photoCards(list);
    var fromIdx = cards.indexOf(card);
    var toIdx = fromIdx + dir;
    if (fromIdx === -1 || toIdx < 0 || toIdx >= cards.length) return;
    var nextCards = cards.slice();
    var swapped = nextCards[toIdx];
    nextCards[toIdx] = nextCards[fromIdx];
    nextCards[fromIdx] = swapped;
    commitPhotoOrder(list, nextCards, card, dir);
  });

  // Clear a form after htmx submits it successfully (e.g. the message box),
  // unless the swapped response fragment is an inline validation alert.
  document.addEventListener("htmx:afterRequest", function (event) {
    var form = event.target instanceof HTMLFormElement ? event.target : null;
    if (
      form &&
      form.hasAttribute("data-reset-on-success") &&
      event.detail &&
      event.detail.successful
    ) {
      var body =
        event.detail.xhr && typeof event.detail.xhr.responseText === "string"
          ? event.detail.xhr.responseText
          : "";
      if (body.indexOf('role="alert"') !== -1) return;
      form.reset();
      var counters = form.querySelectorAll("textarea[data-char-count-target]");
      for (var c = 0; c < counters.length; c++) {
        counters[c].dispatchEvent(new Event("input", { bubbles: true }));
      }
    }
  });

  // --- Pre-arrival message template picker & multi-line composer (#134). --
  function syncCharCount(textarea) {
    var targetId = textarea.getAttribute("data-char-count-target");
    if (!targetId) return;
    var counter = document.getElementById(targetId);
    if (!counter) return;
    var max = Number(
      textarea.getAttribute("data-char-max") ||
        textarea.getAttribute("maxlength") ||
        2000,
    );
    var len = textarea.value.length;
    counter.textContent = len + " / " + max;
    counter.classList.toggle("text-destructive", len > max);
  }

  document.addEventListener("change", function (event) {
    var picker =
      event.target instanceof HTMLSelectElement &&
      event.target.hasAttribute("data-template-picker")
        ? event.target
        : null;
    if (!picker || !picker.value) return;
    var targetId = picker.getAttribute("data-template-picker");
    var textarea = targetId ? document.getElementById(targetId) : null;
    var opt =
      picker.options && picker.selectedIndex >= 0
        ? picker.options[picker.selectedIndex]
        : null;
    var body = opt ? opt.getAttribute("data-template-body") : null;
    if (!(textarea instanceof HTMLTextAreaElement) || body === null) {
      picker.value = "";
      return;
    }
    if (
      textarea.value.trim().length > 0 &&
      !window.confirm("Replace your current draft with this template?")
    ) {
      picker.value = "";
      return;
    }
    textarea.value = body;
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
    textarea.focus();
    picker.value = "";
  });

  document.addEventListener("input", function (event) {
    if (
      event.target instanceof HTMLTextAreaElement &&
      event.target.hasAttribute("data-char-count-target")
    ) {
      syncCharCount(event.target);
    }
  });

  document.addEventListener("keydown", function (event) {
    if (
      event.target instanceof HTMLTextAreaElement &&
      event.target.hasAttribute("data-submit-on-mod-enter") &&
      (event.ctrlKey || event.metaKey) &&
      event.key === "Enter"
    ) {
      event.preventDefault();
      var form = event.target.form;
      if (form) {
        if (typeof form.requestSubmit === "function") {
          form.requestSubmit();
        } else {
          form.submit();
        }
      }
    }
  });

  // --- Broken images: hide the <img> so the placeholder tile behind it
  // shows instead of the browser's broken-image icon and alt text. Error
  // events do not bubble, so listen in the capture phase; images that failed
  // before this script ran are caught by the scan below.
  function markBroken(img) {
    img.setAttribute("data-broken", "");
  }
  document.addEventListener(
    "error",
    function (event) {
      if (event.target instanceof HTMLImageElement) markBroken(event.target);
    },
    true,
  );
  var settled = document.images;
  for (var b = 0; b < settled.length; b++) {
    if (
      settled[b].complete &&
      settled[b].naturalWidth === 0 &&
      settled[b].getAttribute("src")
    )
      markBroken(settled[b]);
  }

  // --- Stay-dates calendar (server-rendered by date_range_calendar). -------
  // An unavailable night can still be the check-out day: the guest leaves that
  // morning. A range may not include any unavailable or past night.
  var DAY_MS = 86400000;

  function parseDay(iso) {
    return iso ? Date.parse(iso + "T00:00:00Z") : Number.NaN;
  }
  function isoDay(ms) {
    return new Date(ms).toISOString().slice(0, 10);
  }

  function calendarParts(root) {
    return {
      checkIn: root.querySelector('input[name="check_in"]'),
      checkOut: root.querySelector('input[name="check_out"]'),
      status: root.querySelector("[data-calendar-status]"),
      buttons: root.querySelectorAll("button[data-date]"),
    };
  }

  function dayButton(root, iso) {
    return root.querySelector('button[data-date="' + iso + '"]');
  }

  // The second month is hidden when the calendar is narrow; its buttons
  // still carry availability but cannot take focus.
  function isShown(el) {
    return el.getClientRects().length > 0;
  }

  function rangeIsFree(root, startIso, endIso) {
    for (var t = parseDay(startIso); t < parseDay(endIso); t += DAY_MS) {
      var btn = dayButton(root, isoDay(t));
      // Nights outside the rendered months are re-checked by the server.
      if (btn && btn.getAttribute("data-state") !== "available") return false;
    }
    return true;
  }

  function paintCalendar(root) {
    var p = calendarParts(root);
    var start = p.checkIn ? p.checkIn.value : "";
    var end = p.checkOut ? p.checkOut.value : "";
    for (var i = 0; i < p.buttons.length; i++) {
      var b = p.buttons[i];
      var iso = b.getAttribute("data-date");
      var t = parseDay(iso);
      var isEnd = iso === start || iso === end;
      b.toggleAttribute("data-selected", isEnd);
      b.toggleAttribute(
        "data-in-range",
        !!(start && end && t > parseDay(start) && t < parseDay(end)),
      );
      if (b.parentElement)
        b.parentElement.setAttribute("aria-selected", isEnd ? "true" : "false");
    }
  }

  function announce(root, text) {
    var status = calendarParts(root).status;
    if (status) status.textContent = text;
  }

  function setRoving(root, button) {
    var buttons = calendarParts(root).buttons;
    for (var i = 0; i < buttons.length; i++)
      buttons[i].setAttribute("tabindex", "-1");
    if (button) button.setAttribute("tabindex", "0");
  }

  function enhanceCalendar(root) {
    root.setAttribute("data-enhanced", "");
    var p = calendarParts(root);
    var focusIso = (p.checkIn && p.checkIn.value) || "";
    var shown = Array.prototype.filter.call(p.buttons, isShown);
    var picked = focusIso && dayButton(root, focusIso);
    var first =
      (picked && isShown(picked) ? picked : null) ||
      shown.filter(function (b) {
        return b.getAttribute("data-state") === "available";
      })[0] ||
      shown[0] ||
      p.buttons[0];
    setRoving(root, first);
    paintCalendar(root);
  }

  function enhanceCalendars(scope) {
    var roots = (scope || document).querySelectorAll("[data-calendar]");
    for (var i = 0; i < roots.length; i++) enhanceCalendar(roots[i]);
  }

  function pickDay(root, button) {
    var p = calendarParts(root);
    if (!p.checkIn || !p.checkOut) return;
    var iso = button.getAttribute("data-date");
    var state = button.getAttribute("data-state");
    var start = p.checkIn.value;
    var choosingEnd =
      start && !p.checkOut.value && parseDay(iso) > parseDay(start);

    if (choosingEnd) {
      if (state === "past" || !rangeIsFree(root, start, iso)) {
        announce(
          root,
          msg(
            "cal_range_unavailable",
            "Those dates include unavailable nights. Choose an earlier check-out.",
          ),
        );
        return;
      }
      p.checkOut.value = iso;
      announce(
        root,
        msg("cal_check_out_selected", "Check-out {date} selected.", {
          date: iso,
        }),
      );
    } else {
      if (state !== "available") {
        announce(
          root,
          msg("cal_night_unavailable", "That night is not available."),
        );
        return;
      }
      p.checkIn.value = iso;
      p.checkOut.value = "";
      announce(
        root,
        msg(
          "cal_check_in_selected",
          "Check-in {date} selected. Choose a check-out date.",
          { date: iso },
        ),
      );
    }
    root.setAttribute("data-check-in", p.checkIn.value);
    root.setAttribute("data-check-out", p.checkOut.value);
    setRoving(root, button);
    paintCalendar(root);
    root.dispatchEvent(new Event("change", { bubbles: true }));
  }

  function moveFocus(root, fromIso, days) {
    var target = dayButton(root, isoDay(parseDay(fromIso) + days * DAY_MS));
    if (target && isShown(target)) {
      setRoving(root, target);
      target.focus();
      return true;
    }
    return false;
  }

  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    var button = target && target.closest("[data-calendar] button[data-date]");
    if (!button) return;
    pickDay(button.closest("[data-calendar]"), button);
  });

  document.addEventListener("keydown", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    var button = target && target.closest("[data-calendar] button[data-date]");
    if (!button) return;
    var root = button.closest("[data-calendar]");
    var iso = button.getAttribute("data-date");
    var t = new Date(parseDay(iso));
    var step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[
      event.key
    ];
    if (event.key === "Home") step = -t.getUTCDay();
    if (event.key === "End") step = 6 - t.getUTCDay();
    if (event.key === "PageUp" || event.key === "PageDown") {
      var forward = event.key === "PageDown";
      var other = new Date(t.getTime());
      other.setUTCMonth(t.getUTCMonth() + (forward ? 1 : -1));
      step = Math.round((other.getTime() - t.getTime()) / DAY_MS);
    }
    if (step === undefined) return;
    event.preventDefault();
    if (!moveFocus(root, iso, step)) {
      // Outside the shown months: ask the server for the next/previous page.
      var nav = root.querySelector(
        step > 0
          ? '[data-calendar-nav="next"]'
          : '[data-calendar-nav="prev"]',
      );
      if (nav && !nav.disabled) nav.click();
    }
  });

  // Typed dates repaint the grid (the change event still bubbles to
  // #booking-dates for htmx).
  document.addEventListener("change", function (event) {
    var input = event.target instanceof Element ? event.target : null;
    var root =
      input &&
      input.matches(
        '[data-calendar] input[name="check_in"], [data-calendar] input[name="check_out"]',
      ) &&
      input.closest("[data-calendar]");
    if (!root) return;
    var p = calendarParts(root);
    root.setAttribute("data-check-in", p.checkIn ? p.checkIn.value : "");
    root.setAttribute("data-check-out", p.checkOut ? p.checkOut.value : "");
    paintCalendar(root);
  });

  // Prev/next month URLs were built when the calendar was rendered, so carry
  // the dates picked since then; otherwise a check-in picked before paging is
  // lost and the next pick starts a new stay instead of ending this one.
  document.addEventListener("htmx:configRequest", function (event) {
    var elt = event.detail?.elt;
    if (
      !(elt instanceof Element) ||
      !elt.matches("[data-calendar] [data-calendar-nav]")
    )
      return;
    var p = calendarParts(elt.closest("[data-calendar]"));
    var url = new URL(event.detail.path, window.location.origin);
    [
      ["check_in", p.checkIn],
      ["check_out", p.checkOut],
    ].forEach(function (pair) {
      var value = pair[1] ? pair[1].value : "";
      if (value) url.searchParams.set(pair[0], value);
      else url.searchParams.delete(pair[0]);
    });
    event.detail.path = url.pathname + url.search;
  });

  // Re-enhance calendars that htmx swaps in (prev/next month), and open
  // dialogs that arrive with data-auto-open (e.g. the cancel confirmation).
  document.addEventListener("htmx:load", function (event) {
    var el = event.target instanceof Element ? event.target : null;
    if (!el) return;
    if (el.matches("[data-calendar]")) enhanceCalendar(el);
    else enhanceCalendars(el);
    convertDateInputs(el);
    var dialogs = el.matches("dialog[data-auto-open]")
      ? [el]
      : el.querySelectorAll("dialog[data-auto-open]");
    for (var i = 0; i < dialogs.length; i++) {
      if (!dialogs[i].open && typeof dialogs[i].showModal === "function")
        dialogs[i].showModal();
    }
    autoDismissToasts(el);
  });

  document.addEventListener("keydown", function (event) {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    var viewer = document.querySelector("dialog[data-lightbox][open]");
    if (!viewer) return;
    event.preventDefault();
    stepPhoto(viewer, event.key === "ArrowLeft" ? -1 : 1);
  });

  // --- Character counters: <p data-char-count="<field id>"> shows
  // "used / maxlength" as the user types (the server renders the first one).
  document.addEventListener("input", function (event) {
    var field = event.target instanceof Element ? event.target : null;
    if (!field || !field.id || !field.hasAttribute("maxlength")) return;
    var counter = document.querySelector(
      '[data-char-count="' + field.id + '"]',
    );
    if (counter)
      counter.textContent =
        field.value.length + " / " + field.getAttribute("maxlength");
  });

  // --- Carousels: [data-carousel] holds a scrolling [data-carousel-track]
  // and [data-carousel-step="-1"|"1"] arrows (server-rendered hidden). The
  // arrows show only when the track overflows, scroll one card per click,
  // and are disabled at either end.
  var reduceMotion =
    window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)");

  function carouselParts(root) {
    return {
      track: root.querySelector("[data-carousel-track]"),
      arrows: root.querySelectorAll("[data-carousel-step]"),
      counter: root.querySelector("[data-carousel-counter]"),
    };
  }

  function updateCarousel(root) {
    var p = carouselParts(root);
    if (!p.track) return;
    var max = p.track.scrollWidth - p.track.clientWidth;
    var overflows = max > 1;
    for (var i = 0; i < p.arrows.length; i++) {
      var back = Number(p.arrows[i].getAttribute("data-carousel-step")) < 0;
      p.arrows[i].hidden = !overflows;
      p.arrows[i].disabled = back
        ? p.track.scrollLeft <= 1
        : p.track.scrollLeft >= max - 1;
    }
    if (p.counter) {
      var card = p.track.firstElementChild;
      var gap = Number.parseFloat(window.getComputedStyle(p.track).columnGap) || 0;
      var slideWidth = card
        ? card.getBoundingClientRect().width + gap
        : p.track.clientWidth;
      var total = p.track.children.length;
      if (total > 0 && slideWidth > 0) {
        var current = Math.min(
          total,
          Math.max(1, Math.round(p.track.scrollLeft / slideWidth) + 1),
        );
        p.counter.textContent = current + " / " + total;
      }
    }
  }

  function updateCarousels() {
    var roots = document.querySelectorAll("[data-carousel]");
    for (var i = 0; i < roots.length; i++) updateCarousel(roots[i]);
  }

  function stepCarousel(root, dir) {
    var track = carouselParts(root).track;
    if (!track) return;
    var card = track.firstElementChild;
    var gap = Number.parseFloat(window.getComputedStyle(track).columnGap) || 0;
    var distance = card
      ? card.getBoundingClientRect().width + gap
      : track.clientWidth;
    if (distance <= 0) return;
    var total = track.children.length;
    var max = Math.max(0, track.scrollWidth - track.clientWidth);
    var maxIndex = total > 0
      ? Math.max(0, Math.min(total - 1, Math.ceil(max / distance)))
      : Math.max(0, Math.ceil(max / distance));
    var now = Date.now();
    var baseIndex =
      typeof root._carouselTarget === "number" &&
      typeof root._carouselTargetAt === "number" &&
      now - root._carouselTargetAt < 500
        ? root._carouselTarget
        : Math.round(track.scrollLeft / distance);
    var targetIndex = Math.max(0, Math.min(maxIndex, baseIndex + dir));
    root._carouselTarget = targetIndex;
    root._carouselTargetAt = now;
    var targetLeft = Math.min(max, targetIndex * distance);
    var instant = Boolean(reduceMotion && reduceMotion.matches);
    track.scrollTo({
      left: targetLeft,
      behavior: instant ? "instant" : "smooth",
    });
    if (instant) {
      updateCarousel(root);
    }
  }

  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    var arrow = target && target.closest("[data-carousel-step]");
    var root = arrow && arrow.closest("[data-carousel]");
    if (root)
      stepCarousel(root, Number(arrow.getAttribute("data-carousel-step")));
  });

  // Scroll events do not bubble; catch track scrolls in the capture phase.
  // Measure at most once per frame per carousel.
  var pendingCarousels = [];
  document.addEventListener(
    "scroll",
    function (event) {
      var track = event.target instanceof Element ? event.target : null;
      var root =
        track &&
        track.matches("[data-carousel-track]") &&
        track.closest("[data-carousel]");
      if (!root || pendingCarousels.indexOf(root) !== -1) return;
      pendingCarousels.push(root);
      if (pendingCarousels.length > 1) return;
      window.requestAnimationFrame(function () {
        var roots = pendingCarousels;
        pendingCarousels = [];
        for (var i = 0; i < roots.length; i++) updateCarousel(roots[i]);
      });
    },
    true,
  );
  // Expanding <details> (e.g. "Show all N suites") gives inner carousels
  // non-zero dimensions so overflow arrows and counters can initialize.
  document.addEventListener(
    "toggle",
    function (event) {
      var details =
        event.target instanceof HTMLDetailsElement ? event.target : null;
      if (!details || !details.open) return;
      var roots = details.querySelectorAll("[data-carousel]");
      for (var i = 0; i < roots.length; i++) updateCarousel(roots[i]);
    },
    true,
  );
  window.addEventListener("resize", updateCarousels);
  // Lazy photos can change card widths after first paint.
  window.addEventListener("load", updateCarousels);

  // Copy buttons: <button data-copy-target="#input-id">. Strict CSP, so no
  // inline handlers; the button text confirms the copy.
  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    var button = target && target.closest("[data-copy-target]");
    if (!button) return;
    var source = document.querySelector(
      button.getAttribute("data-copy-target"),
    );
    if (!source || !navigator.clipboard) return;
    var text = "value" in source ? source.value : source.textContent;
    navigator.clipboard.writeText(text).then(function () {
      var label = button.getAttribute("data-copied-label") || "Copied";
      var original = button.textContent;
      button.textContent = label;
      window.setTimeout(function () {
        button.textContent = original;
      }, 2000);
    });
  });

  // --- Calendar date picker popup for [data-date-picker] inputs. -----------
  var dpPopup = null;
  var dpCurrentInput = null;
  var dpViewYear = 0;
  var dpViewMonth = 0; // 0-11

  var MONTH_NAMES = msgList(
    "month_names",
    [
      "January",
      "February",
      "March",
      "April",
      "May",
      "June",
      "July",
      "August",
      "September",
      "October",
      "November",
      "December",
    ],
    12,
  );
  var DAY_NAMES = msgList(
    "day_names",
    ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"],
    7,
  );

  function padZero(n) {
    return (n < 10 ? "0" : "") + n;
  }

  function formatIso(year, monthIndex, day) {
    return year + "-" + padZero(monthIndex + 1) + "-" + padZero(day);
  }

  function parseIsoDate(val) {
    if (!val || typeof val !== "string") return null;
    var m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(val.trim());
    if (!m) return null;
    var y = Number(m[1]),
      mo = Number(m[2]) - 1,
      d = Number(m[3]);
    var dt = new Date(y, mo, d);
    if (dt.getFullYear() === y && dt.getMonth() === mo && dt.getDate() === d) {
      return { year: y, month: mo, day: d };
    }
    return null;
  }

  function createDatePickerPopup() {
    if (dpPopup) return dpPopup;
    dpPopup = document.createElement("div");
    dpPopup.className = "op-datepicker-popup";
    dpPopup.setAttribute("role", "dialog");
    dpPopup.setAttribute("aria-label", msg("date_picker", "Date picker"));
    document.body.appendChild(dpPopup);
    return dpPopup;
  }

  function positionDatePicker(input) {
    var rect = input.getBoundingClientRect();
    var popupHeight = 280;
    var top = rect.bottom + window.scrollY + 4;
    if (
      rect.bottom + popupHeight > window.innerHeight &&
      rect.top - popupHeight > 0
    ) {
      top = rect.top + window.scrollY - popupHeight - 4;
    }
    var left = rect.left + window.scrollX;
    var width = 280;
    if (left + width > window.innerWidth - 12) {
      left = Math.max(12, window.innerWidth - width - 12);
    }
    dpPopup.style.top = top + "px";
    dpPopup.style.left = left + "px";
  }

  function renderDatePicker() {
    if (!dpPopup || !dpCurrentInput) return;
    dpPopup.innerHTML = "";

    var header = document.createElement("div");
    header.className = "op-dp-header";

    var prevBtn = document.createElement("button");
    prevBtn.type = "button";
    prevBtn.className = "op-dp-nav";
    prevBtn.setAttribute("aria-label", msg("previous_month", "Previous month"));
    prevBtn.textContent = "‹";
    prevBtn.addEventListener("click", function (e) {
      e.preventDefault();
      e.stopPropagation();
      dpViewMonth -= 1;
      if (dpViewMonth < 0) {
        dpViewMonth = 11;
        dpViewYear -= 1;
      }
      renderDatePicker();
    });

    var title = document.createElement("span");
    title.className = "op-dp-title";
    title.textContent = msg("month_caption", "{month} {year}", {
      month: MONTH_NAMES[dpViewMonth],
      year: dpViewYear,
    });

    var nextBtn = document.createElement("button");
    nextBtn.type = "button";
    nextBtn.className = "op-dp-nav";
    nextBtn.setAttribute("aria-label", msg("next_month", "Next month"));
    nextBtn.textContent = "›";
    nextBtn.addEventListener("click", function (e) {
      e.preventDefault();
      e.stopPropagation();
      dpViewMonth += 1;
      if (dpViewMonth > 11) {
        dpViewMonth = 0;
        dpViewYear += 1;
      }
      renderDatePicker();
    });

    header.appendChild(prevBtn);
    header.appendChild(title);
    header.appendChild(nextBtn);
    dpPopup.appendChild(header);

    var grid = document.createElement("div");
    grid.className = "op-dp-grid";

    for (var i = 0; i < DAY_NAMES.length; i++) {
      var dh = document.createElement("div");
      dh.className = "op-dp-dayhead";
      dh.textContent = DAY_NAMES[i];
      grid.appendChild(dh);
    }

    var firstDayOfWeek = new Date(dpViewYear, dpViewMonth, 1).getDay();
    var daysInMonth = new Date(dpViewYear, dpViewMonth + 1, 0).getDate();

    var minVal = dpCurrentInput.getAttribute("min") || "";
    var maxVal = dpCurrentInput.getAttribute("max") || "";
    var currVal = parseIsoDate(dpCurrentInput.value);
    var now = new Date();
    var todayIso = formatIso(now.getFullYear(), now.getMonth(), now.getDate());

    for (var b = 0; b < firstDayOfWeek; b++) {
      var blank = document.createElement("div");
      grid.appendChild(blank);
    }

    for (var d = 1; d <= daysInMonth; d++) {
      var dayBtn = document.createElement("button");
      dayBtn.type = "button";
      dayBtn.className = "op-dp-day";
      dayBtn.textContent = String(d);
      var iso = formatIso(dpViewYear, dpViewMonth, d);

      if (
        currVal &&
        currVal.year === dpViewYear &&
        currVal.month === dpViewMonth &&
        currVal.day === d
      ) {
        dayBtn.classList.add("op-dp-selected");
      }
      if (iso === todayIso) {
        dayBtn.classList.add("op-dp-today");
      }
      if ((minVal && iso < minVal) || (maxVal && iso > maxVal)) {
        dayBtn.disabled = true;
      } else {
        (function (dateString) {
          dayBtn.addEventListener("click", function (e) {
            e.preventDefault();
            e.stopPropagation();
            if (dpCurrentInput) {
              dpCurrentInput.value = dateString;
              dpCurrentInput.dispatchEvent(
                new Event("input", { bubbles: true }),
              );
              dpCurrentInput.dispatchEvent(
                new Event("change", { bubbles: true }),
              );
            }
            closeDatePicker();
          });
        })(iso);
      }
      grid.appendChild(dayBtn);
    }

    dpPopup.appendChild(grid);
  }

  function openDatePicker(input) {
    if (input.closest("[data-calendar]")) return;
    createDatePickerPopup();
    dpCurrentInput = input;
    var parsed = parseIsoDate(input.value);
    var now = new Date();
    if (parsed) {
      dpViewYear = parsed.year;
      dpViewMonth = parsed.month;
    } else {
      var minParsed = parseIsoDate(input.getAttribute("min"));
      if (
        minParsed &&
        (now.getFullYear() < minParsed.year ||
          (now.getFullYear() === minParsed.year &&
            now.getMonth() < minParsed.month))
      ) {
        dpViewYear = minParsed.year;
        dpViewMonth = minParsed.month;
      } else {
        dpViewYear = now.getFullYear();
        dpViewMonth = now.getMonth();
      }
    }
    positionDatePicker(input);
    renderDatePicker();
    dpPopup.classList.add("op-open");
  }

  function closeDatePicker() {
    if (dpPopup) {
      dpPopup.classList.remove("op-open");
    }
    dpCurrentInput = null;
  }

  // Convert any native date inputs to text with data-date-picker for consistent YYYY-MM-DD display
  function convertDateInputs(scope) {
    var inputs = (scope || document).querySelectorAll('input[type="date"]');
    for (var i = 0; i < inputs.length; i++) {
      var inp = inputs[i];
      if (inp.closest("[data-calendar]")) continue;
      inp.type = "text";
      inp.setAttribute("data-date-picker", "");
      inp.setAttribute("placeholder", "yyyy-mm-dd");
      inp.setAttribute("pattern", "\\d{4}-\\d{2}-\\d{2}");
      inp.setAttribute("autocomplete", "off");
    }
  }

  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    if (target.matches("input[data-date-picker]")) {
      openDatePicker(target);
      return;
    }
    if (dpPopup && dpPopup.classList.contains("op-open")) {
      if (!dpPopup.contains(target) && target !== dpCurrentInput) {
        closeDatePicker();
      }
    }
  });

  document.addEventListener("keydown", function (event) {
    if (
      event.key === "Escape" &&
      dpPopup &&
      dpPopup.classList.contains("op-open")
    ) {
      closeDatePicker();
    }
  });

  window.addEventListener("resize", function () {
    if (dpPopup && dpPopup.classList.contains("op-open") && dpCurrentInput) {
      positionDatePicker(dpCurrentInput);
    }
  });
  document.addEventListener(
    "scroll",
    function () {
      if (dpPopup && dpPopup.classList.contains("op-open") && dpCurrentInput) {
        positionDatePicker(dpCurrentInput);
      }
    },
    true,
  );

  // ----- Listing page: mark the section in view in the sticky section nav.
  function watchSectionNav() {
    var nav = document.querySelector("[data-section-nav]");
    if (!nav || !("IntersectionObserver" in window)) return;
    var links = Array.prototype.slice.call(nav.querySelectorAll("[data-section-link]"));
    var sections = links
      .map(function (a) { return document.getElementById(a.getAttribute("data-section-link")); })
      .filter(Boolean);
    if (!sections.length) return;
    var visible = {};
    function mark() {
      var current = null;
      sections.forEach(function (s) { if (!current && visible[s.id]) current = s.id; });
      links.forEach(function (a) {
        if (current && a.getAttribute("data-section-link") === current) {
          a.setAttribute("aria-current", "true");
        } else {
          a.removeAttribute("aria-current");
        }
      });
    }
    var observer = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (e) { visible[e.target.id] = e.isIntersecting; });
        mark();
      },
      { rootMargin: "-80px 0px -55% 0px" },
    );
    sections.forEach(function (s) { observer.observe(s); });
  }

  // ----- Listing studio: reorder fixed form rows (ribbon items, amenity
  // groups). Field names carry the row number, so moving a row swaps the
  // values of two rows; without JS the host orders rows by slot.
  function rowFields(row) {
    return Array.prototype.slice.call(row.querySelectorAll("input, select, textarea"));
  }

  function swapRows(a, b) {
    var fa = rowFields(a);
    var fb = rowFields(b);
    fa.forEach(function (field, i) {
      var other = fb[i];
      if (!other) return;
      var v = field.value;
      field.value = other.value;
      other.value = v;
    });
  }

  function addReorderButtons(editor, rowSelector) {
    var rows = Array.prototype.slice.call(editor.querySelectorAll(rowSelector));
    rows.forEach(function (row, i) {
      if (row.querySelector("[data-row-move]")) return;
      var bar = document.createElement("div");
      bar.className = "flex justify-end gap-1";
      [["up", -1, "\u2191"], ["down", 1, "\u2193"]].forEach(function (spec) {
        var target = i + spec[1];
        var button = document.createElement("button");
        button.type = "button";
        button.setAttribute("data-row-move", spec[0]);
        button.setAttribute("aria-label", "Move row " + (i + 1) + " " + spec[0]);
        button.className = "size-8 rounded-md border border-border text-sm disabled:opacity-40";
        button.textContent = spec[2];
        button.disabled = target < 0 || target >= rows.length;
        button.addEventListener("click", function () {
          swapRows(row, rows[target]);
          var moved = rowFields(rows[target])[0];
          if (moved) moved.focus();
          editor.dispatchEvent(new Event("input", { bubbles: true }));
        });
        bar.appendChild(button);
      });
      row.appendChild(bar);
    });
  }

  // "Prefill from listing facts": bedrooms, bathrooms and maximum guests go
  // first in the ribbon; the host's other items keep their order after them.
  function prefillRibbon(editor) {
    var form = editor.closest("form");
    if (!form) return;
    function num(name) {
      var field = form.querySelector('[name="' + name + '"]');
      var n = field ? parseInt(field.value, 10) : NaN;
      return isNaN(n) ? 0 : Math.max(0, n);
    }
    var baths = num("full_bathrooms") + num("half_bathrooms") / 2;
    var facts = [
      ["bed", String(num("bedrooms")), "Bedrooms"],
      ["bath", String(baths), "Bathrooms"],
      ["guests", String(num("max_guests")), "Max guests"],
    ];
    var rows = Array.prototype.slice.call(editor.querySelectorAll("[data-ribbon-row]"));
    var others = rows
      .map(function (row) { return rowFields(row).map(function (f) { return f.value; }); })
      .filter(function (v) {
        var filled = (v[1] || "").trim() || (v[2] || "").trim();
        return filled && ["bed", "bath", "guests"].indexOf(v[0]) === -1;
      });
    var values = facts.concat(others).slice(0, rows.length);
    rows.forEach(function (row, i) {
      var fields = rowFields(row);
      var v = values[i] || [fields[0] ? fields[0].options[0].value : "", "", ""];
      fields.forEach(function (field, j) { field.value = v[j] || ""; });
    });
  }

  function enhanceListingStudio() {
    var ribbon = document.querySelector("[data-ribbon-editor]");
    if (ribbon) {
      addReorderButtons(ribbon, "[data-ribbon-row]");
      if (!ribbon.querySelector("[data-ribbon-prefill]")) {
        var prefill = document.createElement("button");
        prefill.type = "button";
        prefill.setAttribute("data-ribbon-prefill", "");
        prefill.className = "h-9 w-fit rounded-lg border border-border px-3 text-sm";
        prefill.textContent = "Prefill from listing facts";
        prefill.addEventListener("click", function () { prefillRibbon(ribbon); });
        ribbon.appendChild(prefill);
      }
    }
    var amenities = document.querySelector("[data-amenity-editor]");
    if (amenities) addReorderButtons(amenities, "[data-amenity-slot]");
  }

  // ----- Listing studio: multi-photo suite picker. Stores ordered UUIDs in
  // the hidden [data-suite-images-input] CSV field and keeps the selected strip,
  // option aria-pressed states, and max-photo cap in sync without innerHTML.
  function isSafeThumbUrl(url) {
    return (
      typeof url === "string" &&
      (/^https?:\/\//.test(url) || (url.startsWith("/") && !url.startsWith("//")))
    );
  }

  function suitePickerOptions(picker) {
    var byId = Object.create(null);
    var buttons = picker.querySelectorAll("[data-suite-photo-option]");
    for (var i = 0; i < buttons.length; i++) {
      var id = buttons[i].getAttribute("data-suite-photo-option");
      if (!id) continue;
      byId[id] = {
        button: buttons[i],
        id: id,
        label: buttons[i].getAttribute("data-photo-label") || id,
        thumb: buttons[i].getAttribute("data-photo-thumb") || "",
      };
    }
    return byId;
  }

  function suitePickerSelectedIds(picker, optionsById) {
    var input = picker.querySelector("[data-suite-images-input]");
    if (!input || !input.value) return [];
    var seen = Object.create(null);
    var ids = [];
    input.value.split(",").forEach(function (raw) {
      var id = raw.trim();
      if (!id || seen[id] || !optionsById[id]) return;
      seen[id] = true;
      ids.push(id);
    });
    return ids;
  }

  function renderSuitePicker(picker, ids, optionsById, focusSpec) {
    var max = Math.max(1, Number(picker.getAttribute("data-max-photos")) || 10);
    var cleanIds = ids.slice(0, max);
    var selectedSet = Object.create(null);
    cleanIds.forEach(function (id) { selectedSet[id] = true; });

    var input = picker.querySelector("[data-suite-images-input]");
    if (input) input.value = cleanIds.join(",");

    var count = picker.querySelector("[data-suite-photo-count]");
    if (count) count.textContent = cleanIds.length + " / " + max;

    var empty = picker.querySelector("[data-suite-selected-empty]");
    if (empty) empty.hidden = cleanIds.length > 0;

    var optionButtons = picker.querySelectorAll("[data-suite-photo-option]");
    for (var i = 0; i < optionButtons.length; i++) {
      var optId = optionButtons[i].getAttribute("data-suite-photo-option");
      var pressed = Boolean(optId && selectedSet[optId]);
      optionButtons[i].setAttribute("aria-pressed", pressed ? "true" : "false");
      optionButtons[i].disabled = !pressed && cleanIds.length >= max;
    }

    var list = picker.querySelector("[data-suite-selected-list]");
    if (!list) return;
    var nodes = [];
    var focusTarget = null;

    cleanIds.forEach(function (id, index) {
      var meta = optionsById[id];
      if (!meta) return;

      var li = document.createElement("li");
      li.setAttribute("data-suite-selected-item", "");
      li.setAttribute("data-photo-id", id);
      li.className = "flex items-center gap-2 rounded-md border border-border bg-card p-1.5";

      if (isSafeThumbUrl(meta.thumb)) {
        var img = document.createElement("img");
        img.src = meta.thumb;
        img.alt = meta.label;
        img.loading = "lazy";
        img.className = "size-10 shrink-0 rounded object-cover bg-photo-placeholder";
        li.appendChild(img);
      }

      var labelSpan = document.createElement("span");
      labelSpan.className = "min-w-0 flex-1 truncate text-xs";
      labelSpan.textContent = meta.label;
      li.appendChild(labelSpan);

      if (index === 0) {
        var cover = document.createElement("span");
        cover.setAttribute("data-suite-cover-badge", "");
        cover.className = "shrink-0 rounded-full bg-primary/10 px-2 py-0.5 text-[10px] font-medium text-primary";
        cover.textContent = "Cover";
        li.appendChild(cover);
      }

      var moveLeft = document.createElement("button");
      moveLeft.type = "button";
      moveLeft.setAttribute("data-suite-photo-move", "-1");
      moveLeft.setAttribute("data-photo-id", id);
      moveLeft.setAttribute("aria-label", "Move " + meta.label + " earlier");
      moveLeft.className = "size-7 shrink-0 rounded border border-border text-xs disabled:opacity-40";
      moveLeft.textContent = "\u2190";
      moveLeft.disabled = index === 0;
      li.appendChild(moveLeft);

      var moveRight = document.createElement("button");
      moveRight.type = "button";
      moveRight.setAttribute("data-suite-photo-move", "1");
      moveRight.setAttribute("data-photo-id", id);
      moveRight.setAttribute("aria-label", "Move " + meta.label + " later");
      moveRight.className = "size-7 shrink-0 rounded border border-border text-xs disabled:opacity-40";
      moveRight.textContent = "\u2192";
      moveRight.disabled = index + 1 === cleanIds.length;
      li.appendChild(moveRight);

      var removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.setAttribute("data-suite-photo-remove", "");
      removeBtn.setAttribute("data-photo-id", id);
      removeBtn.setAttribute("aria-label", "Remove " + meta.label);
      removeBtn.className = "size-7 shrink-0 rounded border border-border text-xs text-destructive";
      removeBtn.textContent = "\u00d7";
      li.appendChild(removeBtn);

      if (focusSpec) {
        if (focusSpec.kind === "move" && focusSpec.id === id) {
          var preferred = focusSpec.dir < 0 ? moveLeft : moveRight;
          var fallback = focusSpec.dir < 0 ? moveRight : moveLeft;
          focusTarget = !preferred.disabled
            ? preferred
            : !fallback.disabled
              ? fallback
              : removeBtn;
        } else if (focusSpec.kind === "remove" && focusSpec.index === index) {
          focusTarget = removeBtn;
        }
      }

      nodes.push(li);
    });

    list.replaceChildren.apply(list, nodes);

    if (focusSpec) {
      if (!focusTarget && focusSpec.kind === "remove" && nodes.length > 0) {
        focusTarget = nodes[nodes.length - 1].querySelector("[data-suite-photo-remove]");
      }
      if (!focusTarget && focusSpec.kind === "remove") {
        focusTarget = picker.querySelector("summary");
      }
      if (focusTarget && typeof focusTarget.focus === "function") {
        focusTarget.focus();
      }
    }
  }

  document.addEventListener("click", function (event) {
    var target = event.target instanceof Element ? event.target : null;
    if (!target) return;

    var optionBtn = target.closest("[data-suite-photo-option]");
    if (optionBtn) {
      var picker = optionBtn.closest("[data-suite-photo-picker]");
      if (!picker) return;
      var id = optionBtn.getAttribute("data-suite-photo-option");
      if (!id) return;
      var optionsById = suitePickerOptions(picker);
      if (!optionsById[id]) return;
      var max = Math.max(1, Number(picker.getAttribute("data-max-photos")) || 10);
      var ids = suitePickerSelectedIds(picker, optionsById);
      var existing = ids.indexOf(id);
      if (existing !== -1) {
        ids.splice(existing, 1);
      } else if (ids.length < max) {
        ids.push(id);
      }
      renderSuitePicker(picker, ids, optionsById, null);
      return;
    }

    var moveBtn = target.closest("[data-suite-photo-move]");
    if (moveBtn) {
      var movePicker = moveBtn.closest("[data-suite-photo-picker]");
      if (!movePicker) return;
      var moveId = moveBtn.getAttribute("data-photo-id");
      var dir = Number(moveBtn.getAttribute("data-suite-photo-move"));
      if (!moveId || !Number.isFinite(dir)) return;
      var moveOptions = suitePickerOptions(movePicker);
      var moveIds = suitePickerSelectedIds(movePicker, moveOptions);
      var fromIndex = moveIds.indexOf(moveId);
      if (fromIndex === -1) return;
      var toIndex = fromIndex + dir;
      if (toIndex < 0 || toIndex >= moveIds.length) return;
      var swapped = moveIds[toIndex];
      moveIds[toIndex] = moveIds[fromIndex];
      moveIds[fromIndex] = swapped;
      renderSuitePicker(movePicker, moveIds, moveOptions, {
        kind: "move",
        id: moveId,
        dir: dir,
      });
      return;
    }

    var removeBtn = target.closest("[data-suite-photo-remove]");
    if (removeBtn) {
      var removePicker = removeBtn.closest("[data-suite-photo-picker]");
      if (!removePicker) return;
      var removeId = removeBtn.getAttribute("data-photo-id");
      if (!removeId) return;
      var removeOptions = suitePickerOptions(removePicker);
      var removeIds = suitePickerSelectedIds(removePicker, removeOptions);
      var idx = removeIds.indexOf(removeId);
      if (idx === -1) return;
      removeIds.splice(idx, 1);
      renderSuitePicker(removePicker, removeIds, removeOptions, {
        kind: "remove",
        index: idx,
      });
    }
  });

  // --- Maps (spec 103 §1.11): nothing map-related is requested until a
  // [data-map] container is within 200px of the viewport. Then the
  // stylesheet, pmtiles.js and map.js load once per page, and map.js builds
  // the map. A map more than two viewports away is ended to cap WebGL
  // contexts; it is built again if it comes back.
  var mapAssets = null;

  function loadScript(src) {
    return new Promise(function (resolve, reject) {
      var script = document.createElement("script");
      script.src = src;
      script.onload = resolve;
      script.onerror = function () {
        reject(new Error("couldn't load " + src));
      };
      document.head.appendChild(script);
    });
  }

  function loadMapAssets(el) {
    if (!mapAssets) {
      var css = document.createElement("link");
      css.rel = "stylesheet";
      css.href = el.getAttribute("data-map-css");
      document.head.appendChild(css);
      mapAssets = loadScript(el.getAttribute("data-pmtiles-js")).then(function () {
        return loadScript(el.getAttribute("data-map-init"));
      });
      mapAssets.catch(function () {
        mapAssets = null;
      });
    }
    return mapAssets;
  }

  function mapUnavailable(el, reason) {
    var canvas = el.querySelector("[data-map-canvas]");
    var fallback = el.querySelector("[data-map-fallback]");
    if (canvas) canvas.hidden = true;
    if (fallback) fallback.hidden = false;
    el.setAttribute("data-map-state", "failed");
    console.warn("Map unavailable:", reason);
  }

  function startMap(el) {
    loadMapAssets(el)
      .then(function () {
        window.OurPlacesMap.init(el);
      })
      .catch(function (e) {
        mapUnavailable(el, (e && e.message) || "map scripts failed");
      });
  }

  var mapNear = null;
  var mapFar = null;

  function watchMaps(scope) {
    var maps = scope.querySelectorAll ? scope.querySelectorAll("[data-map]") : [];
    if (!maps.length || !("IntersectionObserver" in window)) return;
    if (!mapNear) {
      mapNear = new IntersectionObserver(
        function (entries) {
          entries.forEach(function (entry) {
            if (entry.isIntersecting) startMap(entry.target);
          });
        },
        { rootMargin: "200px" }
      );
      mapFar = new IntersectionObserver(
        function (entries) {
          entries.forEach(function (entry) {
            if (!entry.isIntersecting && window.OurPlacesMap) {
              window.OurPlacesMap.remove(entry.target);
            }
          });
        },
        { rootMargin: "200% 0px" }
      );
    }
    for (var i = 0; i < maps.length; i++) {
      if (maps[i].__opWatched) continue;
      maps[i].__opWatched = true;
      mapNear.observe(maps[i]);
      mapFar.observe(maps[i]);
    }
  }

  function syncAddonUnitPrice(select) {
    var form = select.closest("form");
    if (!form) return;
    var priceInput = form.querySelector("[data-addon-unit-price]");
    if (!priceInput) return;
    var isQuote = select.value === "quote_on_request";
    priceInput.disabled = isQuote;
    if (isQuote) {
      priceInput.value = "";
      priceInput.placeholder = "Quote on request (cleared)";
    } else {
      priceInput.placeholder = "0.00";
    }
  }

  function syncAddonPriceFields(scope) {
    if (!scope) return;
    if (scope.matches?.("[data-addon-pricing-unit]")) {
      syncAddonUnitPrice(scope);
    }
    scope.querySelectorAll?.("[data-addon-pricing-unit]").forEach(syncAddonUnitPrice);
  }

  document.addEventListener("change", function (e) {
    var select = e.target?.closest?.("[data-addon-pricing-unit]");
    if (select) syncAddonUnitPrice(select);
  });

  document.addEventListener("htmx:load", function (e) {
    watchMaps(e.target);
    syncAddonPriceFields(e.target);
  });

  // /listings List/Map toggle (phones): the links work without JavaScript;
  // here they switch in place and keep the URL in step. A map shown for the
  // first time starts through the observers; one already built is resized.
  function showResults(results, view) {
    var list = results.querySelector("[data-results-list]");
    var map = results.querySelector("[data-results-map]");
    if (!list || !map) return;
    var onMap = view === "map";
    results.setAttribute("data-view", view);
    list.classList.toggle("hidden", onMap);
    list.classList.toggle("md:grid", onMap);
    list.classList.toggle("grid", !onMap);
    map.classList.toggle("hidden", !onMap);
    results.querySelectorAll("[data-view-link]").forEach(function (a) {
      if (a.getAttribute("data-view-link") === view) a.setAttribute("aria-current", "page");
      else a.removeAttribute("aria-current");
    });
    var container = map.querySelector("[data-map]");
    if (onMap && container && window.OurPlacesMap) window.OurPlacesMap.resize(container);
  }

  document.addEventListener("click", function (e) {
    var link = e.target.closest && e.target.closest("[data-view-link]");
    if (!link || e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    var results = link.closest("[data-results]");
    if (!results) return;
    e.preventDefault();
    showResults(results, link.getAttribute("data-view-link"));
    history.replaceState(history.state, "", link.getAttribute("href"));
  });

  function init() {
    applyTheme(currentTheme());
    watchMaps(document);
    enhanceCalendars(document);
    convertDateInputs(document);
    updateCarousels();
    storeTimezoneOffset();
    watchSectionNav();
    enhanceListingStudio();
    syncAddonPriceFields(document);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }

  window.OurPlacesUi = { showToast: showToast, cycleTheme: cycleTheme };
})();
