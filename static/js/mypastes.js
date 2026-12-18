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
  });
})();
