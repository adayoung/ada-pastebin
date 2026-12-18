'use strict';

// Ask before regenerating, since the old key stops working straight away.
(function () {
  window.addEventListener('DOMContentLoaded', () => {
    const form = document.getElementById('regenerate-key');
    if (!form) {
      return;
    }

    form.addEventListener('submit', (event) => {
      const sure = window.confirm(
        'Make a new API key? The old one will stop working right away, ' +
        'so any scripts using it will need the new one.'
      );
      if (!sure) {
        event.preventDefault();
      }
    });
  });
})();
