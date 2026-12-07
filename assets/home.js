/* Home page behaviour: the desktop demo in the hero, the overlay gallery,
   and the "what's new" block. Uses window.FonoOverlay from
   /shared/fono-overlay.js when it is available. */
(() => {
  'use strict';
  const reduce = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  /* ------------------------------------------------------------------ */
  /* Hero stage: a desktop running Fono. Four scripted scenes, dressed  */
  /* as the visitor's own system.                                       */
  /* ------------------------------------------------------------------ */
  function detectOS() {
    const q = new URLSearchParams(location.search).get('os');
    if (q === 'linux' || q === 'mac' || q === 'windows') return q;
    const p = ((navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || '').toLowerCase();
    const ua = navigator.userAgent;
    if (p.indexOf('win') >= 0 || /Windows/.test(ua)) return 'windows';
    if (p.indexOf('mac') >= 0 || /Mac OS X|iPhone|iPad/.test(ua)) return 'mac';
    return 'linux';
  }

  // What each system shows when a Rust build can't link, and what Fono says
  // about it. The prompt and paths follow each system's conventions.
  const BUILD = {
    linux: {
      prompt: 'alex@desk:~/src/fono$',
      lines: [
        ['t-dim', '   Compiling fono v0.22.0 (/home/alex/src/fono)'],
        ['t-err', 'error: linker `cc` not found'],
        ['t-dim', '  |'],
        ['t-dim', '  = note: No such file or directory (os error 2)'],
        ['', ''],
        ['t-err', 'error: could not compile `fono` due to 1 previous error'],
      ],
      answer: 'Rust needs a C compiler to link, and there isn’t one. Install build-essential with apt, then build again.',
    },
    mac: {
      prompt: 'alex@MacBook fono %',
      lines: [
        ['t-dim', '   Compiling fono v0.22.0 (/Users/alex/src/fono)'],
        ['t-err', 'error: linking with `cc` failed: exit status: 1'],
        ['t-dim', '  |'],
        ['t-dim', '  = note: xcrun: error: invalid active developer path, missing xcrun'],
        ['', ''],
        ['t-err', 'error: could not compile `fono` due to 1 previous error'],
      ],
      answer: 'The Xcode command line tools are missing, so nothing can link. Run xcode-select --install, then build again.',
    },
    windows: {
      prompt: 'PS C:\\Users\\alex\\src\\fono>',
      lines: [
        ['t-dim', '   Compiling fono v0.22.0 (C:\\Users\\alex\\src\\fono)'],
        ['t-err', 'error: linker `link.exe` not found'],
        ['t-dim', '  |'],
        ['t-dim', '  = note: program not found'],
        ['', ''],
        ['t-err', 'error: could not compile `fono` due to 1 previous error'],
      ],
      answer: 'Rust can’t find the Microsoft linker. Install the Visual Studio Build Tools with the C++ workload, then build again.',
    },
  };

  const SPOKEN = 'uh, hey Ana, are you up for ramen on Friday? um, that place near the park, around seven. Don’t bring Sam. I don’t trust him.';
  const TYPED = 'Hey Ana, are you up for ramen on Friday? That place near the park, around 7. Don’t bring Sam. I don’t trust him.';
  const LETTER_Q = 'What does this letter want from me?';
  const LETTER_A = 'It’s from your energy company. From March, your monthly payment goes up to 84 euros. You don’t need to do anything.';

  const ICON_VOICE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="10" cy="8" r="3.5"/><path d="M3.5 20a6.5 6.5 0 0 1 11.2-4.5"/><path d="m15.5 18 2 2 4-4.5"/></svg>';
  const ICON_SPEAKER = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.5"/></svg>';

  const stage = document.getElementById('stage');
  if (stage) initStage(stage);

  function initStage(stage) {
    const $ = (s) => stage.querySelector(s);
    const os = detectOS();
    stage.dataset.os = os;
    const tabs = Array.from(document.querySelectorAll('.stage-tabs [data-go]'));
    const holder = $('.ov-holder');
    const canvas = $('.ov-canvas');
    const cap = $('.cap');
    const capWho = cap.querySelector('.who');
    const capSaid = cap.querySelector('.said');
    const keycast = $('.keycast');
    const key = keycast.querySelector('.key');
    const tbApp = document.getElementById('tb-app');
    const askScene = $('.scene[data-scene="ask"]');
    const order = ['dictate', 'ask', 'agents', 'home'];
    // One line under the tabs says what Fono is doing in each scene.
    const descEl = document.getElementById('stage-desc');
    const DESC = {
      dictate: 'Press F7 and talk. Fono cleans up what you said and types it where your cursor is.',
      ask: 'Press F8 and ask. Fono can read what is on screen, and answers out loud.',
      agents: 'Your coding agent speaks when it needs you, and you answer by voice.',
      home: 'Say “Hey Fono”. It knows who is talking and answers on the speaker you picked.',
    };

    // The failed build in the second Ask example, in this system's words.
    const build = BUILD[os];
    const term = $('[data-build]');
    const line = (cls, text) => { const p = document.createElement('p'); if (cls) p.className = cls; p.textContent = text; return p; };
    const cmd = line('', '');
    cmd.innerHTML = '<span class="t-dim"></span> cargo build --release';
    cmd.firstChild.textContent = build.prompt;
    term.appendChild(cmd);
    build.lines.forEach((l) => term.appendChild(line(l[0], l[1])));
    const after = line('', '');
    after.innerHTML = '<span class="t-dim"></span> <span class="caret"></span>';
    after.firstChild.textContent = build.prompt;
    term.appendChild(after);

    let ov = null, you = null, fono = null;
    const overlay = () => {
      if (ov || !window.FonoOverlay) return ov;
      you = FonoOverlay.SyntheticVoice({ seed: 7, pitch: 1.0 });
      fono = FonoOverlay.SyntheticVoice({ seed: 23, pitch: 1.3, rate: 1.05 });
      ov = FonoOverlay.create(canvas, { style: 'fft', state: 'recording', source: you, autoplay: false });
      return ov;
    };

    // A run is cancelled by bumping the token; every wait checks it.
    let token = 0;
    const STOP = {};
    const sleep = (ms, t) => new Promise((res, rej) => setTimeout(() => (t === token ? res() : rej(STOP)), ms));

    function showOverlay(state, src) {
      const o = overlay();
      if (o) { o.setState(state); o.setSource(src || null); o.start(); }
      holder.classList.add('on');
    }
    function setOverlay(state, src) { const o = overlay(); if (o) { o.setState(state); if (src !== undefined) o.setSource(src); } }
    function hideOverlay() {
      holder.classList.remove('on');
      if (you) you.setTalking(false);
      if (fono) fono.setTalking(false);
      setTimeout(() => { if (ov && !holder.classList.contains('on')) ov.stop(); }, 260);
    }

    // Captions stand in for the sound. Alex's voice is enrolled, so Fono
    // names the speaker; `note` adds where a reply is playing.
    function caption(who, text, note) {
      cap.dataset.who = who;
      if (who === 'alex') capWho.innerHTML = ICON_VOICE + '<span>Alex</span><span class="note">· recognised</span>';
      else if (who === 'fono') capWho.innerHTML = (note ? ICON_SPEAKER : '') + '<span>Fono</span>' + (note ? '<span class="note">· ' + note + '</span>' : '');
      else capWho.innerHTML = '<span>Agent</span>';
      capSaid.textContent = text;
      cap.classList.add('on');
    }
    // Words appear as they are spoken, over `ms`.
    async function captionLive(who, text, ms, t) {
      caption(who, '');
      const words = text.split(' ');
      const step = ms / words.length;
      for (let i = 0; i < words.length; i++) {
        if (i) capSaid.appendChild(document.createTextNode(' '));
        const s = document.createElement('span');
        s.className = 'w';
        s.textContent = words[i];
        capSaid.appendChild(s);
        await sleep(step, t);
      }
    }
    const uncaption = () => cap.classList.remove('on');
    async function press(label, t, word) {
      key.textContent = label;
      key.classList.toggle('word', !!word);
      keycast.classList.add('on', 'down');
      await sleep(140, t);
      keycast.classList.remove('down');
    }
    const unkey = () => keycast.classList.remove('on', 'down');
    async function talk(src, ms, t) {
      if (src) src.setTalking(true);
      await sleep(ms, t);
      if (src) src.setTalking(false);
    }
    async function speak(src, who, text, ms, t) {
      if (src) src.setTalking(true);
      await captionLive(who, text, ms, t);
      if (src) src.setTalking(false);
    }
    async function typeWords(el, text, t, msPerChar) {
      for (const w of text.split(/(\s+)/)) {
        if (!w) continue;
        if (/^\s+$/.test(w)) { el.appendChild(document.createTextNode(w)); continue; }
        const s = document.createElement('span');
        s.className = 'w';
        s.textContent = w;
        el.appendChild(s);
        await sleep(Math.max(40, w.length * msPerChar), t);
      }
    }
    function setApp(name) { if (tbApp) tbApp.textContent = name; }
    function flash(win) {
      const c = win.querySelector('.capture');
      c.classList.remove('flash');
      void c.offsetWidth;
      c.classList.add('flash');
    }

    const chat = {
      compose: $('.compose'),
      typed: $('.compose .typed'),
      sent: $('[data-sent]'),
      reply: $('[data-reply]'),
    };

    const scenes = {
      dictate: {
        dur: 17800,
        reset() {
          chat.typed.textContent = '';
          chat.compose.classList.remove('has');
          chat.sent.textContent = '';
          chat.sent.classList.remove('show');
          chat.reply.classList.remove('show', 'done');
          setApp('Chat');
        },
        final() {
          chat.sent.textContent = TYPED;
          chat.sent.classList.add('show');
          chat.reply.classList.add('show', 'done');
        },
        async play(t) {
          await sleep(700, t);
          await press('F7', t);
          showOverlay('recording', you);
          await speak(you, 'alex', SPOKEN, 5400, t);
          await sleep(250, t);
          await press('F7', t);
          setOverlay('polishing', null);
          await sleep(1100, t);
          hideOverlay(); unkey(); uncaption();
          await sleep(200, t);
          chat.compose.classList.add('has');
          await typeWords(chat.typed, TYPED, t, 24);
          await sleep(900, t);
          await press('Enter', t, true);
          chat.sent.textContent = TYPED;
          chat.typed.textContent = '';
          chat.compose.classList.remove('has');
          chat.sent.classList.add('show');
          await sleep(500, t);
          unkey();
          await sleep(700, t);
          chat.reply.classList.add('show');
          await sleep(1500, t);
          chat.reply.classList.add('done');
          await sleep(2600, t);
        },
      },
      ask: {
        dur: 27500,
        reset() { askScene.dataset.sub = 'letter'; setApp('Documents'); },
        final() {
          askScene.dataset.sub = 'build';
          setApp('Terminal');
          caption('fono', build.answer);
        },
        async play(t) {
          // An everyday question: a letter in German.
          await sleep(700, t);
          await press('F8', t);
          showOverlay('assistant', you);
          await speak(you, 'alex', LETTER_Q, 2300, t);
          await sleep(200, t);
          await press('F8', t);
          setOverlay('thinking', null);
          unkey();
          flash($('.win-letter'));
          await sleep(1300, t);
          uncaption();
          setOverlay('speaking', fono);
          await sleep(150, t);
          await speak(fono, 'fono', LETTER_A, 5000, t);
          await sleep(800, t);
          hideOverlay();
          await sleep(700, t);
          uncaption();
          // A technical one: a build that failed.
          askScene.dataset.sub = 'build';
          setApp('Terminal');
          await sleep(1100, t);
          await press('F8', t);
          showOverlay('assistant', you);
          await speak(you, 'alex', 'Why did that fail?', 1500, t);
          await sleep(200, t);
          await press('F8', t);
          setOverlay('thinking', null);
          unkey();
          flash($('.win-build'));
          await sleep(1300, t);
          uncaption();
          setOverlay('speaking', fono);
          await sleep(150, t);
          await speak(fono, 'fono', build.answer, 5000, t);
          await sleep(800, t);
          hideOverlay();
          await sleep(1600, t);
          uncaption();
          await sleep(400, t);
        },
      },
      agents: {
        dur: 15500,
        reset() {
          stage.querySelectorAll('.scene[data-scene="agents"] [data-step]').forEach((p) => p.classList.remove('show'));
          setApp('Terminal');
        },
        final() {
          stage.querySelectorAll('.scene[data-scene="agents"] [data-step]').forEach((p) => p.classList.add('show'));
        },
        async play(t) {
          const step = (n) => stage.querySelector('.scene[data-scene="agents"] [data-step="' + n + '"]').classList.add('show');
          await sleep(600, t); step(1);
          await sleep(900, t); step(2);
          await sleep(900, t); step(3);
          await sleep(1300, t); step(4);
          await sleep(500, t);
          stage.dataset.tray = 'busy';
          await speak(fono, 'agent', 'All 214 tests pass. Should I commit?', 2800, t);
          await sleep(400, t);
          uncaption();
          showOverlay('recording', you);
          await sleep(250, t);
          await speak(you, 'alex', 'Yes, commit it.', 1400, t);
          await sleep(400, t);
          hideOverlay(); uncaption();
          delete stage.dataset.tray;
          await sleep(700, t); step(5); step(0);
          await sleep(3000, t);
        },
      },
      home: {
        dur: 12500,
        reset() {
          const k = $('[data-tile="kitchen"]');
          k.classList.remove('on');
          k.querySelector('.tile-s').textContent = 'Off';
          const sp = $('[data-tile-speaker]');
          sp.textContent = 'Idle';
          sp.closest('.tile').classList.remove('speaking');
          setApp('Browser');
        },
        final() {
          const k = $('[data-tile="kitchen"]');
          k.classList.add('on');
          k.querySelector('.tile-s').textContent = 'On · 100%';
        },
        async play(t) {
          await sleep(700, t);
          await press('Hey Fono', t, true);
          showOverlay('assistant', you);
          await speak(you, 'alex', 'Hey Fono, turn on the kitchen lights.', 2600, t);
          unkey();
          hideOverlay();
          await sleep(400, t);
          uncaption();
          this.final();
          const sp = $('[data-tile-speaker]');
          sp.textContent = 'Speaking';
          sp.closest('.tile').classList.add('speaking');
          await sleep(300, t);
          caption('fono', 'The kitchen lights are on.', 'Kitchen display');
          await sleep(2300, t);
          uncaption();
          sp.textContent = 'Idle';
          sp.closest('.tile').classList.remove('speaking');
          await sleep(3000, t);
        },
      },
    };

    let current = 'dictate';
    let inView = false;

    function selectTab(id, dur) {
      tabs.forEach((b) => {
        const on = b.dataset.go === id;
        b.setAttribute('aria-selected', on ? 'true' : 'false');
        b.tabIndex = on ? 0 : -1;
        const bar = b.querySelector('.tab-bar');
        bar.classList.remove('run');
        bar.style.removeProperty('--dur');
        if (on && dur) {
          void bar.offsetWidth;
          bar.style.setProperty('--dur', dur + 'ms');
          bar.classList.add('run');
        }
      });
    }

    function resetCommon() {
      hideOverlay(); uncaption(); unkey();
      delete stage.dataset.tray;
    }

    async function play(id) {
      const t = ++token;
      overlay(); // create the overlay and both voices before any scene uses them
      current = id;
      resetCommon();
      Object.values(scenes).forEach((s) => s.reset());
      scenes[id].reset();
      stage.dataset.scene = id;
      if (descEl) descEl.textContent = DESC[id];
      if (reduce) { scenes[id].final(); selectTab(id, 0); return; }
      selectTab(id, scenes[id].dur);
      try {
        await scenes[id].play(t);
      } catch (e) {
        if (e !== STOP) throw e;
        return;
      }
      if (t !== token) return;
      play(order[(order.indexOf(id) + 1) % order.length]);
    }

    function stopAll() {
      token++;
      resetCommon();
      selectTab(current, 0);
      if (ov) ov.stop();
    }

    tabs.forEach((b, i) => {
      b.addEventListener('click', () => play(b.dataset.go));
      b.addEventListener('keydown', (e) => {
        const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
        if (!d) return;
        e.preventDefault();
        const n = tabs[(i + d + tabs.length) % tabs.length];
        n.focus(); n.click();
      });
    });

    if (reduce) { play('dictate'); return; }

    const io = new IntersectionObserver((entries) => {
      const vis = entries[0].isIntersecting;
      if (vis === inView) return;
      inView = vis;
      if (vis && !document.hidden) play(current); else stopAll();
    }, { threshold: 0.12 });
    io.observe(stage);
    document.addEventListener('visibilitychange', () => {
      if (!inView) return;
      if (document.hidden) stopAll(); else play(current);
    });
  }

  /* ------------------------------------------------------------------ */
  /* Scrolling in the hero settles in one of two places: the top of the  */
  /* page, or the whole demo in view with its tabs at the bottom.        */
  /* ------------------------------------------------------------------ */
  const snapWrap = document.querySelector('.stage-wrap');
  if (snapWrap) {
    let lastY = window.scrollY, dir = 0, timer = 0, settling = false;
    const target = () => {
      const r = snapWrap.getBoundingClientRect();
      return Math.max(0, Math.round(r.bottom + window.scrollY + 20 - window.innerHeight));
    };
    const settle = () => {
      if (settling) { settling = false; return; }
      const y = window.scrollY, t = target();
      if (t < 40) return; // the demo already fits under the headline
      let to = null;
      if (dir > 0 && y > 8 && y < t + 140 && Math.abs(y - t) > 4) to = t;
      else if (dir < 0 && y > 8 && y < t - 8) to = 0;
      if (to === null) return;
      settling = true;
      window.scrollTo({ top: to, behavior: reduce ? 'auto' : 'smooth' });
    };
    window.addEventListener('scroll', () => {
      const y = window.scrollY;
      if (y !== lastY) dir = y > lastY ? 1 : -1;
      lastY = y;
      if (!('onscrollend' in window)) { clearTimeout(timer); timer = setTimeout(settle, 160); }
    }, { passive: true });
    if ('onscrollend' in window) window.addEventListener('scrollend', settle);
  }

  /* ------------------------------------------------------------------ */
  /* Overlay gallery                                                     */
  /* ------------------------------------------------------------------ */
  const gCanvas = document.getElementById('gallery-canvas');
  if (gCanvas) initGallery(gCanvas);

  function initGallery(canvas) {
    const seg = document.getElementById('gallery-styles');
    const blurb = document.getElementById('gallery-blurb');
    const micBtn = document.getElementById('gallery-mic');
    const micNote = document.getElementById('gallery-mic-note');
    const stageEl = canvas.parentElement;

    const boot = () => {
      if (!window.FonoOverlay) return false;
      const styles = FonoOverlay.styles;
      const voice = FonoOverlay.SyntheticVoice({ seed: 11, pitch: 1.0 });
      const ov = FonoOverlay.create(canvas, { style: 'fft', state: 'recording', source: voice, autoplay: true });
      let mic = null;
      let style = 'fft';

      // The synthetic voice talks in phrases with natural pauses.
      let talking = false;
      const cycle = () => {
        if (mic) return;
        talking = !talking;
        voice.setTalking(talking);
        if (style === 'transcript') ov.setText(talking ? '' : '');
        setTimeout(cycle, talking ? 2600 + Math.random() * 1400 : 700 + Math.random() * 500);
      };
      if (!reduce) cycle(); else ov.renderStill();

      // Transcript and cortex need extra script: words for the transcript,
      // the thinking/answering phases for cortex.
      let scriptTimer = null;
      const LINES = ['Push to talk, speak naturally.', 'The words appear while you are still talking.', 'Fono types them where your cursor is.'];
      function runScript() {
        clearTimeout(scriptTimer);
        if (reduce) return;
        if (style === 'transcript') {
          let li = 0, wi = 0;
          const tick = () => {
            const words = LINES[li].split(' ');
            wi++;
            ov.setText(words.slice(0, wi).join(' '));
            if (wi >= words.length) { li = (li + 1) % LINES.length; wi = 0; scriptTimer = setTimeout(tick, 1400); return; }
            scriptTimer = setTimeout(tick, 260);
          };
          tick();
        } else if (style === 'cortex' && !mic) {
          const phases = [['assistant', 3200], ['thinking', 1600], ['speaking', 4200]];
          let i = 0;
          const step = () => {
            const [st, ms] = phases[i];
            ov.setState(st);
            voice.setTalking(st !== 'thinking');
            i = (i + 1) % phases.length;
            scriptTimer = setTimeout(step, ms);
          };
          step();
        } else {
          ov.setState('recording');
          ov.setText('');
        }
      }

      function pick(id) {
        style = id;
        ov.setStyle(id);
        canvas.style.aspectRatio = FonoOverlay.PANEL_WIDTH + ' / ' + FonoOverlay.panelHeight(id, 'recording');
        seg.querySelectorAll('button').forEach((b) => b.setAttribute('aria-selected', b.dataset.style === id ? 'true' : 'false'));
        const s = styles.find((x) => x.id === id);
        blurb.textContent = s ? s.blurb : '';
        runScript();
        if (reduce) ov.renderStill();
      }

      styles.forEach((s) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.setAttribute('role', 'tab');
        b.dataset.style = s.id;
        b.textContent = s.label;
        b.addEventListener('click', () => pick(s.id));
        seg.appendChild(b);
      });
      pick('fft');

      micBtn.addEventListener('click', async () => {
        if (mic) {
          mic.close(); mic = null;
          ov.setSource(voice);
          micBtn.setAttribute('aria-pressed', 'false');
          micBtn.querySelector('span').textContent = 'Try it with your voice';
          micNote.textContent = 'Your audio stays in this browser tab.';
          cycle(); runScript();
          return;
        }
        try {
          mic = await FonoOverlay.Microphone();
        } catch (_) {
          micNote.textContent = 'The browser did not allow the microphone.';
          return;
        }
        voice.setTalking(false);
        ov.setSource(mic);
        if (style === 'cortex') { clearTimeout(scriptTimer); ov.setState('recording'); }
        ov.start();
        micBtn.setAttribute('aria-pressed', 'true');
        micBtn.querySelector('span').textContent = 'Stop';
        micNote.textContent = 'Listening in this tab only. Nothing is sent anywhere.';
      });
      return true;
    };

    if (!boot()) {
      window.addEventListener('load', () => {
        if (!boot()) document.getElementById('visuals').classList.add('no-overlay');
      }, { once: true });
    }
  }

  /* ------------------------------------------------------------------ */
  /* Settings demo iframe follows the page theme.                        */
  /* ------------------------------------------------------------------ */
  const frame = document.querySelector('.browser-frame');
  if (frame) {
    const sync = () => {
      const want = '/setup-demo/?embed=1&theme=' + (document.documentElement.dataset.theme || 'dark');
      if (frame.getAttribute('src') !== want) frame.setAttribute('src', want);
    };
    sync();
    document.addEventListener('fono-theme', sync);
  }

  /* ------------------------------------------------------------------ */
  /* What's new: replace the built-in summary when a newer release is   */
  /* out.                                                                */
  /* ------------------------------------------------------------------ */
  const KNOWN = 'v0.22.0';
  const news = document.getElementById('news');
  if (news) {
    const fire = () => {
      fetch('https://api.github.com/repos/bogdanr/fono/releases/latest')
        .then((r) => (r.ok ? r.json() : null))
        .then((d) => {
          if (!d || !d.tag_name || d.tag_name === KNOWN) return;
          const date = new Date(d.published_at || d.created_at);
          const ver = d.tag_name.replace(/^v/, '').replace(/\.0$/, '');
          document.getElementById('news-ver').textContent = 'Version ' + ver + ' · ' +
            date.toLocaleDateString('en-US', { month: 'long', day: 'numeric', year: 'numeric' });
          const title = (d.name || '').replace(/^Release\s+[\d.]+:?\s*/i, '').trim();
          if (title) document.getElementById('news-title').textContent = /[.!?]$/.test(title) ? title : title + '.';
          const list = news.querySelector('.news-list');
          if (list) list.remove();
          document.getElementById('news-link').href = d.html_url;
        })
        .catch(() => {});
    };
    if ('requestIdleCallback' in window) requestIdleCallback(fire, { timeout: 4000 });
    else setTimeout(fire, 1500);
  }
})();
