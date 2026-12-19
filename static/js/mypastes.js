"use strict";

(function () {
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
