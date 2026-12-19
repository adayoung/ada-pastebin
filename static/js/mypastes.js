"use strict";

(function () {
  // The edit and delete buttons on the list, like the ones on a paste's own page.
  // They start hidden because they need JavaScript; download is a plain link.
  function setUpPasteActions() {
    const modalEl = document.getElementById("edit-paste-modal");
    const form = document.getElementById("edit-paste-form");
    const fields = document.getElementById("edit-paste-fields");
    if (!modalEl || !form || !fields) {
      return;
    }

    const modal = new bootstrap.Modal(modalEl);
    const csrfToken = form.elements["csrf_token"].value;
    let editing = null;

    document
      .querySelectorAll(".js-edit, .js-delete")
      .forEach((button) => button.classList.remove("d-none"));

    // Both actions end by reloading, so the list, its page count and any
    // search the visitor had going are all up to date again.
    const send = (method, url, params) =>
      fetch(url, {
        method: method,
        headers: {
          "Content-Type": "application/x-www-form-urlencoded",
          "X-Requested-With": "XMLHttpRequest",
        },
        body: new URLSearchParams(params).toString(),
      });

    document.addEventListener("click", (e) => {
      const edit = e.target.closest(".js-edit");
      if (edit) {
        e.preventDefault();
        editing = edit.dataset.pasteId;
        form.elements["title"].value = edit.dataset.title;
        form.elements["tags"].value = edit.dataset.tags;
        modal.show();
        return;
      }

      const del = e.target.closest(".js-delete");
      if (del) {
        e.preventDefault();
        if (!confirm(`Delete "${del.dataset.name}"? This can't be undone.`)) {
          return;
        }

        del.setAttribute("disabled", true);
        send("DELETE", "/pastebin/" + encodeURIComponent(del.dataset.pasteId), {
          csrf_token: csrfToken,
        })
          .then((response) => {
            if (!response.ok) {
              throw new Error(`${response.status}: ${response.statusText}`);
            }
            location.reload();
          })
          .catch((error) => {
            del.removeAttribute("disabled");
            alert(`Oops, we couldn't delete this paste :( ${error.message}`);
          });
      }
    });

    form.addEventListener("submit", (e) => {
      e.preventDefault();
      if (editing === null) {
        return;
      }

      const data = new FormData(form);
      fields.setAttribute("disabled", true);
      send("PATCH", "/pastebin/" + encodeURIComponent(editing), {
        csrf_token: data.get("csrf_token"),
        title: data.get("title"),
        tags: data.get("tags"),
      })
        .then((response) => {
          if (!response.ok) {
            throw new Error(`${response.status}: ${response.statusText}`);
          }
          location.reload();
        })
        .catch((error) => {
          fields.removeAttribute("disabled");
          alert(`Oops, we couldn't edit this paste :( ${error.message}`);
        });
    });
  }

  window.addEventListener("DOMContentLoaded", () => {
    // The server writes every time as "YYYY-MM-DD HH:MM UTC". Show them in the
    // viewer's own timezone instead, the same way the search page does.
    document.querySelectorAll("time[datetime]").forEach((el) => {
      const date = new Date(el.getAttribute("datetime"));
      if (Number.isNaN(date.getTime())) {
        return;
      }

      el.textContent = date.toLocaleString();
      el.title = date.toTimeString();
    });

    setUpPasteActions();

    // The "Found in this browser" card: a select-all box over the ticks, and no
    // Claim button while nothing is ticked. Without JavaScript every box is
    // ticked to begin with and the button just works, so the select-all box
    // stays hidden until there's something to run it.
    const all = document.getElementById("claim-all");
    const button = document.getElementById("claim-button");
    const boxes = Array.from(document.querySelectorAll(".claim-box"));
    if (!all || !button || boxes.length === 0) {
      return;
    }

    const refresh = () => {
      const ticked = boxes.filter((box) => box.checked).length;
      all.checked = ticked === boxes.length;
      all.indeterminate = ticked > 0 && ticked < boxes.length;
      button.disabled = ticked === 0;
    };

    all.classList.remove("d-none");
    all.addEventListener("change", () => {
      boxes.forEach((box) => {
        box.checked = all.checked;
      });
      refresh();
    });
    boxes.forEach((box) => box.addEventListener("change", refresh));
    refresh();
  });
})();
