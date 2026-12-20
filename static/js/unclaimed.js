'use strict';

// A small nudge at the bottom right: "some of your pastes aren't in an account
// yet". The server keeps the _pb_session cookie only while a browser has pastes
// nobody owns, so the cookie being there is the whole signal. We can't read what
// is in it (it's encrypted), and we don't need to.
//
// This must never take focus. The paste form is focused on purpose so people can
// paste, then press Alt+Enter or Ctrl+Enter, and a popup that grabbed focus (or
// made the textarea lose it) would break that.
(function () {
  const COOKIE_NAMES = ['_pb_session', '__Secure-_pb_session'];
  const CONSENT_COOKIE = 'cookieconsent_status';
  const CONSENT_ANSWERS = ['allow', 'deny', 'dismiss'];
  const DISMISS_KEY = 'claim_dismissed';
  const DISMISS_DAYS = 30;
  const DAY_MS = 24 * 60 * 60 * 1000;
  const DESKTOP_QUERY = '(min-width: 992px)'; // Bootstrap's "lg"
  const MY_PASTES_PATH = /^\/pastebin\/mypastes\/?$/;

  // The value of the first cookie called one of `names`, or '' without one.
  function readCookie(cookieString, names) {
    for (const part of cookieString.split(';')) {
      const at = part.indexOf('=');
      if (at < 1) {
        continue;
      }
      if (names.includes(part.slice(0, at).trim())) {
        return part.slice(at + 1).trim();
      }
    }
    return '';
  }

  function hasSessionCookie(cookieString) {
    return readCookie(cookieString, COOKIE_NAMES).length > 0;
  }

  // The cookie banner (see base.js) stays up until the visitor answers it, and
  // then remembers the answer in this cookie. No answer means it's on screen
  // right now, and two things asking for attention at once is too crowded.
  function consentBannerShowing(cookieString) {
    return !CONSENT_ANSWERS.includes(readCookie(cookieString, [CONSENT_COOKIE]));
  }

  // Dismissed less than DISMISS_DAYS ago. A missing, mangled or future stamp
  // counts as not dismissed, so a bad value can't hide the popup for good.
  function dismissedRecently(stored, now) {
    if (!stored) {
      return false;
    }
    const stamp = Number(stored);
    if (!Number.isFinite(stamp)) {
      return false;
    }
    const age = now - stamp;
    return age >= 0 && age < DISMISS_DAYS * DAY_MS;
  }

  // Some browsers throw when local storage is blocked. Then a dismissal couldn't
  // be remembered, and a popup that keeps coming back is worse than no popup.
  function readDismissal() {
    try {
      return { ok: true, value: window.localStorage.getItem(DISMISS_KEY) };
    } catch (error) {
      return { ok: false, value: null };
    }
  }

  function saveDismissal(now) {
    try {
      window.localStorage.setItem(DISMISS_KEY, String(now));
    } catch (error) {
      // Nothing to do, the popup is gone for this page at least.
    }
  }

  function buildPopup() {
    const popup = document.createElement('div');
    popup.id = 'claim-popup';
    // Hidden below the desktop breakpoint even if the window is resized later.
    popup.className = 'card shadow-sm d-none d-lg-block';
    // A polite status message, not a dialog: screen readers mention it without
    // being pulled away from what they are doing.
    popup.setAttribute('role', 'status');

    const body = document.createElement('div');
    body.className = 'card-body p-3';

    const text = document.createElement('p');
    text.className = 'small mb-2';
    text.textContent = "\u{1F423} Some of your pastes aren't in an account yet. You can claim them on My Pastes!";

    const buttons = document.createElement('div');
    buttons.className = 'd-flex gap-2 justify-content-end';

    const dismiss = document.createElement('button');
    dismiss.type = 'button';
    dismiss.id = 'claim-popup-dismiss';
    dismiss.className = 'btn btn-sm btn-outline-secondary';
    dismiss.textContent = 'Dismiss';

    const open = document.createElement('a');
    open.className = 'btn btn-sm btn-primary';
    open.href = '/pastebin/mypastes';
    open.textContent = 'My Pastes';

    buttons.append(dismiss, open);
    body.append(text, buttons);
    popup.append(body);
    return { popup, dismiss };
  }

  function show() {
    const { popup, dismiss } = buildPopup();

    // Where focus was before anyone touched the popup, so it can go back there
    // if the popup had it when it closed.
    let lastOutside = document.activeElement;
    document.addEventListener('focusin', (event) => {
      if (!popup.contains(event.target)) {
        lastOutside = event.target;
      }
    });

    // Clicking a button would normally move focus onto it and out of the paste
    // form. Stopping the default on mousedown leaves focus where it was; the
    // click itself still goes through.
    popup.addEventListener('mousedown', (event) => event.preventDefault());

    dismiss.addEventListener('click', () => {
      saveDismissal(Date.now());

      // Only a keyboard user can have focus in here (a click never moves it).
      // Closing the popup would drop it on the page, so hand it back.
      const hadFocus = popup.contains(document.activeElement);
      popup.remove();
      if (hadFocus && lastOutside && document.contains(lastOutside)) {
        lastOutside.focus();
      }
    });

    // Last thing in the body, so it's also last in the tab order.
    document.body.append(popup);
  }

  function run() {
    if (!window.matchMedia(DESKTOP_QUERY).matches) {
      return;
    }
    // My Pastes is where the claiming happens, no need to point at it there.
    if (MY_PASTES_PATH.test(window.location.pathname)) {
      return;
    }
    if (!hasSessionCookie(document.cookie)) {
      return;
    }
    // Wait for the next page if the banner is up. Nothing is lost: the popup
    // isn't dismissed, so it shows once the banner has been answered.
    if (consentBannerShowing(document.cookie)) {
      return;
    }

    const dismissal = readDismissal();
    if (!dismissal.ok || dismissedRecently(dismissal.value, Date.now())) {
      return;
    }

    show();
  }

  if (document.readyState === 'loading') {
    window.addEventListener('DOMContentLoaded', run);
  } else {
    run();
  }
})();
