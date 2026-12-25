'use strict';

(function () {
  window.addEventListener('DOMContentLoaded', () => {
    let offset = 220;
    let rateLimit = false;

    document.addEventListener('scroll', () => {
      if (!rateLimit) {
        window.requestAnimationFrame(function() {
          if (window.scrollY > offset) {
            document.getElementById('back-to-top').classList.remove('d-none');
          } else {
            document.getElementById('back-to-top').classList.add('d-none');
          }
          rateLimit = false;
        }, {
          passive: true
        });

        rateLimit = true;
      }
    });
  });
})();

window.addEventListener("load", function () {
  window.cookieconsent.initialise({
    "palette": {
      "popup": {
        "background": "#ffffff",
        "text": "#212529"
      },
      "button": {
        "background": "#0d6efd"
      }
    },
    "theme": "edgeless",
    "content": {
      "href": "https://ada-young.com/pastebin/about#PrivacyPolicy"
    }
  })
});

// Festive season: 1 December to 6 January, by the visitor's own clock.
(function () {
  const today = new Date();
  if (today.getMonth() === 11 || (today.getMonth() === 0 && today.getDate() <= 6)) {
    document.documentElement.classList.add('festive');
  }
})();
