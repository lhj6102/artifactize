// artifactize.dev: the header's download button, the language and theme settings, play/pause
// and captions for the promo video on pages that have it, the install downloads and tabs, the
// story's scroll cue and the desktop recordings. The promo pauses while it is off screen and
// never autoplays under reduced motion.

// The words this script writes, in the page's language (<html lang>); English otherwise.
var WORDS = {
  en: {
    copy: 'Copy',
    copied: 'Copied',
    pressToCopy: function (keys) { return 'Press ' + keys + ' to copy'; },
  },
  ko: {
    copy: '복사',
    copied: '명령을 복사했습니다',
    pressToCopy: function (keys) { return keys + '를 눌러 복사하세요'; },
  },
};
var TEXT = WORDS[document.documentElement.lang] || WORDS.en;

// The visitor's desktop OS: 'macos', 'windows' or 'linux'; '' on a phone or tablet.
function detectOS() {
  var platform = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || '';
  var agent = navigator.userAgent || '';
  if (/win/i.test(platform) || /Windows/.test(agent)) return 'windows';
  if (/iPhone|iPad|iPod|Android/.test(agent)) return '';
  if (/mac/i.test(platform) || /Macintosh|Mac OS X/.test(agent)) return 'macos';
  return 'linux';
}

// A disclosure (button + panel) that closes on Escape, on a click outside and when focus
// leaves it.
function dismissible(box, isOpen, close) {
  document.addEventListener('click', function (event) {
    if (isOpen() && !box.contains(event.target)) close(false);
  });
  box.addEventListener('keydown', function (event) {
    if (event.key === 'Escape' && isOpen()) {
      close(true);
      event.preventDefault();
    }
  });
  box.addEventListener('focusout', function (event) {
    if (isOpen() && event.relatedTarget && !box.contains(event.relatedTarget)) close(false);
  });
}

// Header download: one click downloads the app for the visitor's OS; the arrow beside it
// lists every platform. Without JS, or on a phone, the button leads to the install section.
(function () {
  var box = document.querySelector('[data-get]');
  if (!box) return;
  var main = box.querySelector('[data-get-main]');
  var more = box.querySelector('.get-more');
  var menu = box.querySelector('.get-menu');
  var os = detectOS();
  var link = os && menu.querySelector('[data-os="' + os + '"]');
  if (link) {
    main.href = link.href;
    main.setAttribute('data-os', os);
    link.setAttribute('aria-current', 'true');
  }

  function open() { return more.getAttribute('aria-expanded') === 'true'; }
  function close(focus) {
    more.setAttribute('aria-expanded', 'false');
    menu.hidden = true;
    if (focus) more.focus();
  }
  more.hidden = false;
  more.addEventListener('click', function () {
    var show = !open();
    more.setAttribute('aria-expanded', show ? 'true' : 'false');
    menu.hidden = !show;
  });
  dismissible(box, open, close);
})();

// Below 768 px the header shows a menu button instead of its links and download button;
// it opens the links full screen. Escape, the close button or a wider window closes it.
(function () {
  var toggle = document.querySelector('.menu-toggle');
  var panel = document.getElementById('mnav');
  if (!toggle || !panel) return;
  var root = document.documentElement;
  var close = panel.querySelector('.mnav-close');

  function set(open, focus) {
    panel.hidden = !open;
    toggle.setAttribute('aria-expanded', open ? 'true' : 'false');
    root.classList.toggle('mnav-open', open);
    if (focus) (open ? close : toggle).focus();
  }

  toggle.hidden = false;
  document.querySelector('.top').classList.add('has-menu');
  toggle.addEventListener('click', function () { set(true, true); });
  close.addEventListener('click', function () { set(false, true); });
  panel.addEventListener('keydown', function (event) {
    if (event.key === 'Escape') {
      set(false, true);
      event.preventDefault();
    } else if (event.key === 'Tab') {
      // Keep focus inside the open menu.
      var items = panel.querySelectorAll('a, button');
      var first = items[0];
      var last = items[items.length - 1];
      if (event.shiftKey && document.activeElement === first) {
        last.focus();
        event.preventDefault();
      } else if (!event.shiftKey && document.activeElement === last) {
        first.focus();
        event.preventDefault();
      }
    }
  });
  if (window.matchMedia) {
    var wide = window.matchMedia('(min-width: 768px)');
    var onChange = function (event) { if (event.matches && !panel.hidden) set(false, false); };
    if (wide.addEventListener) wide.addEventListener('change', onChange);
    else if (wide.addListener) wide.addListener(onChange);
  }
})();

// The header link to the section the page belongs to (Blog) is marked current.
(function () {
  var path = location.pathname.replace(/^\/ko\//, '/');
  Array.prototype.forEach.call(document.querySelectorAll('[data-nav]'), function (link) {
    var target = link.getAttribute('href').replace(/^\/ko\//, '/');
    if (path.indexOf(target) === 0) link.setAttribute('aria-current', path === target ? 'page' : 'true');
  });
})();

// Settings (bottom right): the language links work without JS; the theme buttons need it.
// The theme is dark (the docs' "navy") or light, stored under the docs' localStorage key so
// the choice carries across the site.
(function () {
  var box = document.querySelector('[data-prefs]');
  if (!box) return;
  var root = document.documentElement;
  var buttons = box.querySelectorAll('[data-theme-choice]');
  function sync() {
    var theme = root.getAttribute('data-theme') === 'light' ? 'light' : 'dark';
    Array.prototype.forEach.call(buttons, function (button) {
      button.setAttribute('aria-pressed', button.getAttribute('data-theme-choice') === theme ? 'true' : 'false');
    });
    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute('content', theme === 'light' ? '#FFFFFF' : '#090B0F');
  }
  Array.prototype.forEach.call(buttons, function (button) {
    button.addEventListener('click', function () {
      var light = button.getAttribute('data-theme-choice') === 'light';
      root.setAttribute('data-theme', light ? 'light' : 'dark');
      try {
        localStorage.setItem('mdbook-theme', light ? 'light' : 'navy');
      } catch (e) {}
      sync();
    });
  });
  box.querySelector('[data-theme-choices]').hidden = false;
  sync();
  dismissible(box, function () { return box.open; }, function (focus) {
    box.open = false;
    if (focus) box.querySelector('summary').focus();
  });
})();

(function () {
  var video = document.getElementById('promo');
  if (!video) return;
  var play = document.getElementById('promo-play');
  var cc = document.getElementById('promo-cc');
  var label = play.querySelector('.vc-label');
  var userPaused = document.documentElement.classList.contains('reduced-motion');
  var visible = true;

  function sync() {
    var paused = video.paused;
    play.setAttribute('aria-pressed', paused ? 'true' : 'false');
    play.setAttribute('aria-label', paused ? 'Play the video' : 'Pause the video');
    label.textContent = paused ? 'Play' : 'Pause';
  }

  play.hidden = false;
  play.addEventListener('click', function () {
    if (video.paused) {
      userPaused = false;
      var p = video.play();
      if (p && p.catch) p.catch(function () {});
    } else {
      userPaused = true;
      video.pause();
    }
  });
  video.addEventListener('play', sync);
  video.addEventListener('pause', sync);
  sync();

  var track = video.textTracks && video.textTracks[0];
  if (track) {
    track.mode = 'hidden';
    cc.hidden = false;
    cc.setAttribute('aria-label', 'Show captions');
    cc.addEventListener('click', function () {
      var on = track.mode !== 'showing';
      track.mode = on ? 'showing' : 'hidden';
      cc.setAttribute('aria-pressed', on ? 'true' : 'false');
      cc.setAttribute('aria-label', on ? 'Hide captions' : 'Show captions');
    });
  }

  if ('IntersectionObserver' in window) {
    new IntersectionObserver(function (entries) {
      visible = entries[0].isIntersecting;
      if (!visible && !video.paused) {
        video.pause();
      } else if (visible && video.paused && !userPaused) {
        var p = video.play();
        if (p && p.catch) p.catch(function () {});
      }
    }, { threshold: 0.15 }).observe(video);
  }
})();

// Hero product showcase tabs: switch between the four real desktop app views
// (this project's own Artifact Graph growing, running evaluations, seeing results on the
// Artifact Graph, opening a Human review). Without JS the tab bar stays hidden and all four
// views remain visible.
(function () {
  var showcase = document.querySelector('[data-showcase]');
  if (!showcase) return;
  var list = showcase.querySelector('[role="tablist"]');
  var tabs = Array.prototype.slice.call(showcase.querySelectorAll('[role="tab"]'));
  if (!list || !tabs.length) return;

  function select(tab, focus) {
    tabs.forEach(function (t) {
      var on = t === tab;
      t.setAttribute('aria-selected', on ? 'true' : 'false');
      t.tabIndex = on ? 0 : -1;
      var panel = document.getElementById(t.getAttribute('aria-controls'));
      if (panel) panel.hidden = !on;
    });
    if (focus) tab.focus();
  }

  function step(by) {
    var current = tabs.indexOf(document.activeElement);
    if (current < 0) {
      current = tabs.findIndex(function (t) { return t.getAttribute('aria-selected') === 'true'; });
    }
    select(tabs[(current + by + tabs.length) % tabs.length], true);
  }

  tabs.forEach(function (tab) {
    tab.addEventListener('click', function () { select(tab, false); });
  });
  list.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowRight') step(1);
    else if (event.key === 'ArrowLeft') step(-1);
    else if (event.key === 'Home') select(tabs[0], true);
    else if (event.key === 'End') select(tabs[tabs.length - 1], true);
    else return;
    event.preventDefault();
  });

  var startX = null;
  showcase.addEventListener('touchstart', function (event) {
    startX = event.touches.length === 1 ? event.touches[0].clientX : null;
  }, { passive: true });
  showcase.addEventListener('touchend', function (event) {
    if (startX === null) return;
    var dx = event.changedTouches[0].clientX - startX;
    startX = null;
    if (Math.abs(dx) < 50) return;
    var current = tabs.findIndex(function (t) { return t.getAttribute('aria-selected') === 'true'; });
    select(tabs[(current + (dx < 0 ? 1 : -1) + tabs.length) % tabs.length], false);
  }, { passive: true });

  list.hidden = false;
  select(tabs[0], false);
})();

// Install: the visitor's OS gets the primary download button and its command tab
// first. Without JS no download stands out and every command panel shows; with it,
// the tabs pick one, and arrow keys, Home/End or a sideways swipe switch between them.
(function () {
  var install = document.querySelector('[data-install]');
  if (!install) return;

  // A phone gets no download highlight and the Linux commands.
  var os = detectOS();

  Array.prototype.forEach.call(install.querySelectorAll('.download'), function (link) {
    if (link.getAttribute('data-os') !== os) return;
    link.classList.remove('btn-ghost');
    link.classList.add('btn-primary');
  });

  var list = install.querySelector('[role="tablist"]');
  var tabs = Array.prototype.slice.call(install.querySelectorAll('[role="tab"]'));
  if (!list || !tabs.length) return;

  function select(tab, focus) {
    tabs.forEach(function (t) {
      var on = t === tab;
      t.setAttribute('aria-selected', on ? 'true' : 'false');
      t.tabIndex = on ? 0 : -1;
      var panel = document.getElementById(t.getAttribute('aria-controls'));
      if (panel) panel.hidden = !on;
    });
    if (focus) tab.focus();
  }

  function step(by) {
    var current = tabs.indexOf(document.activeElement);
    if (current < 0) {
      current = tabs.findIndex(function (t) { return t.getAttribute('aria-selected') === 'true'; });
    }
    select(tabs[(current + by + tabs.length) % tabs.length], true);
  }

  tabs.forEach(function (tab) {
    tab.addEventListener('click', function () { select(tab, false); });
  });
  list.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowRight') step(1);
    else if (event.key === 'ArrowLeft') step(-1);
    else if (event.key === 'Home') select(tabs[0], true);
    else if (event.key === 'End') select(tabs[tabs.length - 1], true);
    else return;
    event.preventDefault();
  });

  var startX = null;
  install.addEventListener('touchstart', function (event) {
    startX = event.touches.length === 1 ? event.touches[0].clientX : null;
  }, { passive: true });
  install.addEventListener('touchend', function (event) {
    if (startX === null) return;
    var dx = event.changedTouches[0].clientX - startX;
    startX = null;
    if (Math.abs(dx) < 50) return;
    var current = tabs.findIndex(function (t) { return t.getAttribute('aria-selected') === 'true'; });
    select(tabs[(current + (dx < 0 ? 1 : -1) + tabs.length) % tabs.length], false);
  }, { passive: true });

  list.hidden = false;
  select(tabs.filter(function (t) { return t.getAttribute('data-os') === (os || 'linux'); })[0] || tabs[0], false);
})();

// Copy buttons for the install commands. The panel's data-copy holds the exact command,
// without the prompt or comments. Without the Clipboard API, or when it refuses (an
// insecure context), the command is selected for Ctrl+C instead. Without JS the buttons
// stay hidden.
(function () {
  var keys = /Mac|iPhone|iPad/.test(navigator.platform || '') ? 'Cmd+C' : 'Ctrl+C';
  Array.prototype.forEach.call(document.querySelectorAll('[data-copy]'), function (panel) {
    var button = panel.querySelector('.copy');
    var status = panel.querySelector('[data-copy-status]');
    var command = panel.querySelector('[data-command]');
    var text = panel.getAttribute('data-copy');
    if (!button || !status || !text) return;
    var timer = 0;

    function show(message, state, ms) {
      clearTimeout(timer);
      button.textContent = message;
      button.setAttribute('data-state', state);
      // Clear first, so the same message is announced again.
      status.textContent = '';
      setTimeout(function () { status.textContent = message; }, 50);
      timer = setTimeout(function () {
        button.textContent = TEXT.copy;
        button.removeAttribute('data-state');
        status.textContent = '';
      }, ms);
    }

    function selectCommand() {
      var selection = window.getSelection();
      if (command && selection) {
        var range = document.createRange();
        range.selectNodeContents(command);
        selection.removeAllRanges();
        selection.addRange(range);
      }
      show(TEXT.pressToCopy(keys), 'select', 4000);
    }

    button.addEventListener('click', function () {
      if (!navigator.clipboard || !navigator.clipboard.writeText) {
        selectCommand();
        return;
      }
      navigator.clipboard.writeText(text).then(function () {
        show(TEXT.copied, 'copied', 2000);
      }, selectCommand);
    });
    // The class makes room for the button.
    button.textContent = TEXT.copy;
    panel.classList.add('copyable');
    button.hidden = false;
  });
})();

// The story's scroll cue: shown while the story fills the middle of the screen, with a
// bar that fills as the steps advance and an arrow until the last step.
(function () {
  var cue = document.querySelector('[data-story-scroll]');
  var steps = document.querySelector('.story-steps');
  if (!cue || !steps) return;
  var frame = 0;

  function update() {
    frame = 0;
    var box = steps.getBoundingClientRect();
    var middle = window.innerHeight / 2;
    var progress = Math.min(1, Math.max(0, (middle - box.top) / Math.max(1, box.height - middle)));
    cue.style.setProperty('--story-progress', progress.toFixed(3));
    cue.classList.toggle('is-visible', box.top < middle && box.bottom > middle);
    cue.classList.toggle('is-end', progress > 0.97);
  }

  function schedule() {
    if (!frame) frame = requestAnimationFrame(update);
  }

  window.addEventListener('scroll', schedule, { passive: true });
  window.addEventListener('resize', schedule);
  update();
})();
