/* Fono site — shared behaviour: theme toggle, copy buttons, GitHub star count. */
(() => {
  'use strict';
  const root = document.documentElement;

  // Theme. The inline snippet in <head> already applied the stored or system
  // theme before first paint; this only wires the toggle.
  const media = window.matchMedia('(prefers-color-scheme: light)');
  const apply = (t) => {
    root.dataset.theme = t;
    document.querySelectorAll('meta[name="theme-color"]').forEach((m) => {
      m.content = t === 'light' ? '#ffffff' : '#0b0b0d';
    });
    document.dispatchEvent(new CustomEvent('fono-theme', { detail: { theme: t } }));
  };
  media.addEventListener('change', (e) => {
    let stored = null;
    try { stored = localStorage.getItem('fono-theme'); } catch (_) {}
    if (!stored) apply(e.matches ? 'light' : 'dark');
  });
  document.querySelectorAll('[data-theme-toggle]').forEach((b) => {
    b.addEventListener('click', () => {
      const next = root.dataset.theme === 'light' ? 'dark' : 'light';
      apply(next);
      try { localStorage.setItem('fono-theme', next); } catch (_) {}
    });
  });

  // Copy buttons: <button class="copy" data-copy="text">Copy</button>
  document.querySelectorAll('[data-copy]').forEach((b) => {
    const label = b.textContent;
    b.addEventListener('click', async () => {
      try { await navigator.clipboard.writeText(b.dataset.copy); } catch (_) { return; }
      b.textContent = 'Copied';
      b.setAttribute('data-done', '');
      clearTimeout(b._t);
      b._t = setTimeout(() => { b.textContent = label; b.removeAttribute('data-done'); }, 1600);
    });
  });

  // GitHub star count, cached for six hours. Fills every [data-stars].
  const targets = document.querySelectorAll('[data-stars]');
  if (targets.length) {
    const KEY = 'fono-stars';
    const fmt = (n) => (n >= 10000 ? Math.round(n / 1000) + 'k'
      : n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, '') + 'k' : String(n));
    // Small counts read as "nobody uses this"; show the number once it says something.
    const MIN_SHOWN = 100;
    const show = (n) => {
      if (n < MIN_SHOWN) return;
      targets.forEach((el) => { el.textContent = fmt(n); el.title = n.toLocaleString('en-US') + ' stars'; });
    };
    let cached = null;
    try { cached = JSON.parse(localStorage.getItem(KEY) || 'null'); } catch (_) {}
    if (cached && typeof cached.n === 'number') show(cached.n);
    if (!cached || Date.now() - cached.t > 6 * 3600e3) {
      fetch('https://api.github.com/repos/bogdanr/fono')
        .then((r) => (r.ok ? r.json() : null))
        .then((d) => {
          if (!d || typeof d.stargazers_count !== 'number') return;
          show(d.stargazers_count);
          try { localStorage.setItem(KEY, JSON.stringify({ n: d.stargazers_count, t: Date.now() })); } catch (_) {}
        })
        .catch(() => {});
    }
  }
})();
