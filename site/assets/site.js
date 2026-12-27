// Shared behaviour: theme toggle, mobile nav, code highlighting, copy buttons, interactive
// diagnostics demo, diagnostics search and site-wide search modal.
(() => {
  const root = document.documentElement;
  const siteRoot = document.body.dataset.root || '';

  // Theme: follows the system until the visitor picks one.
  const themeBtn = document.querySelector('.theme');
  if (themeBtn) {
    const mq = matchMedia('(prefers-color-scheme: dark)');
    const dark = () => root.dataset.theme ? root.dataset.theme === 'dark' : mq.matches;
    const label = () => themeBtn.setAttribute('aria-label', dark() ? 'Use light theme' : 'Use dark theme');
    label();
    mq.addEventListener?.('change', label);
    themeBtn.addEventListener('click', () => {
      root.dataset.theme = dark() ? 'light' : 'dark';
      try { localStorage.setItem('theme', root.dataset.theme); } catch {}
      label();
    });
  }

  // Mobile menu drawer.
  const menuBtn = document.querySelector('.menu-btn');
  const siteNav = document.getElementById('site-nav');
  if (menuBtn && siteNav) {
    const setOpen = open => {
      siteNav.classList.toggle('open', open);
      menuBtn.setAttribute('aria-expanded', String(open));
      menuBtn.setAttribute('aria-label', open ? 'Close menu' : 'Menu');
    };
    menuBtn.addEventListener('click', () => {
      const open = !siteNav.classList.contains('open');
      setOpen(open);
      if (open) siteNav.querySelector('a')?.focus();
    });
    document.addEventListener('keydown', e => {
      if (e.key === 'Escape' && siteNav.classList.contains('open')) {
        setOpen(false);
        menuBtn.focus();
      }
    });
    document.addEventListener('click', e => {
      if (siteNav.classList.contains('open') && !siteNav.contains(e.target) && !menuBtn.contains(e.target)) {
        setOpen(false);
      }
    });
    siteNav.querySelectorAll('a').forEach(a => a.addEventListener('click', () => setOpen(false)));
  }

  // Highlighting. Write code as plain escaped text in <pre data-lang="sisu|sh|out|json">.
  const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  const KW = 'fn|let|mut|var|const|if|else|while|for|loop|in|return|break|continue|class|struct|enum|interface|extend|type|any|pub|import|weak|match|is|self|true|false|None|todo|fail|move';
  const sisuRe = new RegExp(`(\\/\\/.*$)|("(?:[^"\\\\]|\\\\.)*")|('(?:[^'\\\\]|\\\\.)')|(@[a-z_]\\w*)|\\b(${KW})\\b|\\b([A-Z]\\w*|string|f64|i64|bool|char|u8|unit|never)\\b|\\b(\\d[\\d_]*(?:\\.\\d+)?)\\b`, 'g');
  const hlStr = s => `<span class="st">${s.replace(/\{([^{}]+)\}/g, '<span class="in">{$1}</span>')}</span>`;
  const hlSisu = line => esc(line).replace(sisuRe, (m, c, s, ch, at, k, t, n) =>
    c ? `<span class="cm">${c}</span>`
    : s ? hlStr(s)
    : ch ? `<span class="st">${ch}</span>`
    : at ? `<span class="at">${at}</span>`
    : k ? `<span class="kw">${k}</span>`
    : t ? `<span class="ty">${t}</span>`
    : `<span class="nu">${n}</span>`);
  const hlSh = line => line.startsWith('$')
    ? `<span class="p">$</span>${esc(line.slice(1)).replace(/(#.*)$/, '<span class="cm">$1</span>')}`
    : esc(line);
  const jsonRe = /("(?:[^"\\]|\\.)*")(\s*:)?|\b(true|false|null)\b|\b(-?\d+(?:\.\d+)?)\b/g;
  const hlJson = line => esc(line).replace(jsonRe, (m, s, colon, b, n) =>
    s ? (colon ? `<span class="jk">${s}</span>${colon}` : `<span class="st">${s}</span>`)
    : b ? `<span class="kw">${b}</span>`
    : `<span class="nu">${n}</span>`);

  document.querySelectorAll('pre[data-lang]').forEach(pre => {
    const raw = pre.textContent.replace(/^\n|\n$/g, '');
    pre.dataset.raw = raw;
    const f = { sisu: hlSisu, sh: hlSh, json: hlJson, out: esc }[pre.dataset.lang] || esc;
    const mark = Number(pre.dataset.mark);
    pre.innerHTML = raw.split('\n').map((l, i) => `<span class="ln${i + 1 === mark ? ' hl' : ''}">${f(l)}</span>`).join('');
  });

  // Copy buttons on captioned code panels, plus keyboard-scrollable <pre> accessibility.
  const copyText = pre => {
    const raw = pre.dataset.raw ?? pre.textContent.replace(/^\n|\n$/g, '');
    if (pre.dataset.lang === 'sh') {
      const cmds = raw.split('\n').filter(l => l.startsWith('$ ')).map(l => l.slice(2));
      return cmds.length ? cmds.join('\n') : raw;
    }
    return raw;
  };
  document.querySelectorAll('figure.code').forEach(fig => {
    const cap = fig.querySelector(':scope > figcaption.cap');
    const pre = fig.querySelector(':scope > pre');
    if (!cap || !pre) return;
    const lang = pre.dataset.lang;
    if (pre.dataset.copy === 'none' || !lang || lang === 'out') return;
    const targetName = (cap.firstElementChild ?? cap).textContent.trim();
    const baseLabel = `Copy ${targetName}`;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'copy-btn';
    btn.textContent = 'Copy';
    btn.setAttribute('aria-label', baseLabel);
    btn.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(copyText(pre));
        btn.textContent = 'Copied';
        btn.dataset.copied = 'true';
        btn.setAttribute('aria-label', `Copied ${targetName}`);
        setTimeout(() => { btn.textContent = 'Copy'; delete btn.dataset.copied; btn.setAttribute('aria-label', baseLabel); }, 1600);
      } catch {
        btn.textContent = 'Failed';
        btn.setAttribute('aria-label', `Copy failed for ${targetName}`);
        setTimeout(() => { btn.textContent = 'Copy'; btn.setAttribute('aria-label', baseLabel); }, 1600);
      }
    });
    cap.appendChild(btn);
  });

  const markScrollablePres = () => {
    document.querySelectorAll('pre').forEach(pre => {
      if (pre.scrollWidth > pre.clientWidth + 2) {
        pre.tabIndex = 0;
        pre.setAttribute('role', 'region');
        if (!pre.getAttribute('aria-label')) pre.setAttribute('aria-label', 'Scrollable code block');
      }
    });
  };
  markScrollablePres();
  window.addEventListener('resize', markScrollablePres, { passive: true });

  // Interactive diagnostics showcase on the home page (WAI-ARIA APG Tabs).
  document.querySelectorAll('[data-dx-demo]').forEach(demo => {
    const tabs = [...demo.querySelectorAll('[role="tab"]')];
    const panels = tabs.map(t => document.getElementById(t.getAttribute('aria-controls')));
    const selectTab = (idx, focus) => {
      tabs.forEach((t, i) => {
        const on = i === idx;
        t.setAttribute('aria-selected', String(on));
        t.tabIndex = on ? 0 : -1;
        if (panels[i]) panels[i].hidden = !on;
      });
      if (focus) tabs[idx].focus();
      markScrollablePres();
    };
    tabs.forEach((tab, idx) => {
      tab.addEventListener('click', () => selectTab(idx, false));
      tab.addEventListener('keydown', e => {
        if (e.key === 'ArrowRight') { e.preventDefault(); selectTab((idx + 1) % tabs.length, true); }
        else if (e.key === 'ArrowLeft') { e.preventDefault(); selectTab((idx - 1 + tabs.length) % tabs.length, true); }
        else if (e.key === 'Home') { e.preventDefault(); selectTab(0, true); }
        else if (e.key === 'End') { e.preventDefault(); selectTab(tabs.length - 1, true); }
      });
    });

    panels.forEach(panel => {
      if (!panel) return;
      const fixBtn = panel.querySelector('[data-action="fix"]');
      const broken = panel.querySelector('[data-state="broken"]');
      const fixed = panel.querySelector('[data-state="fixed"]');
      if (fixBtn && broken && fixed) {
        const defaultLabel = fixBtn.textContent;
        fixBtn.addEventListener('click', () => {
          const isFixed = panel.dataset.fixed !== 'true';
          panel.dataset.fixed = String(isFixed);
          broken.hidden = isFixed;
          fixed.hidden = !isFixed;
          fixBtn.textContent = isFixed ? 'Show broken code' : defaultLabel;
          markScrollablePres();
        });
      }
      const viewBtns = [...panel.querySelectorAll('[data-set-view]')];
      viewBtns.forEach(btn => btn.addEventListener('click', () => {
        const view = btn.dataset.setView;
        viewBtns.forEach(b => b.setAttribute('aria-pressed', String(b.dataset.setView === view)));
        panel.querySelectorAll('[data-pane]').forEach(p => { p.hidden = p.dataset.pane !== view; });
        markScrollablePres();
      }));
    });
  });

  // Diagnostics index search: code prefix, or prefix of a title word for every typed word.
  const rows = [...document.querySelectorAll('li[data-code]')];
  const dxInput = document.querySelector('.dx input[name="q"]');
  if (rows.length && dxInput) {
    const status = document.querySelector('.dx-none');
    const filter = () => {
      const query = dxInput.value.trim();
      const code = query.toUpperCase();
      const typed = query.toLowerCase().split(/\s+/).filter(Boolean);
      let shown = 0;
      rows.forEach(li => {
        const title = li.dataset.words.split(' ').flatMap(w => [w, ...w.split(/[^\p{L}\p{N}_]+/u)]).filter(Boolean);
        li.hidden = !(li.dataset.code.startsWith(code) || typed.every(t => title.some(w => w.startsWith(t))));
        if (!li.hidden) shown++;
      });
      document.querySelectorAll('.dx-index ul.rows').forEach(ul => {
        ul.hidden = !ul.querySelector('li:not([hidden])');
        const heading = ul.previousElementSibling;
        heading.hidden = ul.hidden;
        const link = document.querySelector(`.dx aside a[href="#${heading.id}"]`);
        if (link) link.parentElement.hidden = ul.hidden;
      });
      if (!query) status.textContent = '';
      else status.textContent = shown ? `Showing ${shown} of ${rows.length} diagnostics.` : `No diagnostic matches “${query}”.`;
    };
    dxInput.value = new URLSearchParams(location.search).get('q') || '';
    dxInput.addEventListener('input', filter);
    dxInput.form.addEventListener('submit', e => {
      e.preventDefault();
      const li = rows.find(li => li.dataset.code === dxInput.value.trim().toUpperCase());
      if (li) location.href = li.querySelector('a').href;
    });
    filter();
  }

  // Site-wide search dialog (loads assets/search.json on first open).
  const searchBtn = document.querySelector('.search-btn');
  if (searchBtn) {
    const kbd = searchBtn.querySelector('kbd');
    if (kbd && /Mac|iPhone|iPad/.test(navigator.platform || '')) kbd.textContent = '⌘K';
    let dlg = null;
    let index = null;

    const ensureDialog = () => {
      if (dlg) return dlg;
      dlg = document.createElement('dialog');
      dlg.className = 'search-dlg';
      dlg.setAttribute('aria-label', 'Search Sisu');
      dlg.innerHTML = `<div class="sd-head"><input type="search" placeholder="Search pages, reference, or error code (E0166)..." aria-label="Search Sisu"><button type="button" class="sd-close">Esc</button></div><p class="sd-status" role="status">Type to search.</p><ul class="sd-list"></ul>`;
      document.body.appendChild(dlg);
      const input = dlg.querySelector('input');
      const list = dlg.querySelector('.sd-list');
      const status = dlg.querySelector('.sd-status');
      dlg.querySelector('.sd-close').addEventListener('click', () => dlg.close());
      dlg.addEventListener('click', e => { if (e.target === dlg) dlg.close(); });
      list.addEventListener('click', e => { if (e.target.closest('a')) dlg.close(); });

      const render = () => {
        if (!index) return;
        const q = input.value.trim().toLowerCase();
        const terms = q.split(/\s+/).filter(Boolean);
        let hits;
        if (!terms.length) {
          hits = index.filter(e => e.k === 'Page' || e.k === 'Reference').slice(0, 10);
          status.textContent = 'Pages and reference topics. Type to filter.';
        } else {
          hits = index
            .map(e => {
              const t = e.t.toLowerCase();
              const hay = `${t} ${e.k.toLowerCase()} ${e.d.toLowerCase()}`;
              if (!terms.every(w => hay.includes(w))) return null;
              let score = 0;
              if (t.startsWith(q)) score += 4;
              else if (terms.every(w => t.includes(w))) score += 2;
              if (e.k === 'Page' || e.k === 'Reference') score += 1;
              return { e, score };
            })
            .filter(Boolean)
            .sort((a, b) => b.score - a.score)
            .slice(0, 14)
            .map(x => x.e);
          status.textContent = hits.length ? `${hits.length} match${hits.length === 1 ? '' : 'es'}.` : `No results for “${input.value.trim()}”.`;
        }
        list.innerHTML = hits.map(h => `<li><a href="${siteRoot}${h.u}"><b>${esc(h.t)}</b><span>${esc(h.k)}</span></a></li>`).join('');
      };

      input.addEventListener('input', render);
      dlg.addEventListener('keydown', e => {
        const links = [...list.querySelectorAll('a')];
        if (!links.length) return;
        const idx = links.indexOf(document.activeElement);
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          links[idx < 0 ? 0 : (idx + 1) % links.length].focus();
        } else if (e.key === 'ArrowUp') {
          e.preventDefault();
          if (idx <= 0) input.focus();
          else links[idx - 1].focus();
        } else if (e.key === 'Enter' && document.activeElement === input) {
          e.preventDefault();
          links[0].click();
        }
      });

      dlg._render = render;
      return dlg;
    };

    const openSearch = async () => {
      const d = ensureDialog();
      if (!d.open) d.showModal();
      const input = d.querySelector('input');
      input.focus();
      input.select();
      if (!index) {
        d.querySelector('.sd-status').textContent = 'Loading search index...';
        try {
          const res = await fetch(`${siteRoot}assets/search.json`);
          index = await res.json();
          d._render();
        } catch {
          d.querySelector('.sd-status').textContent = 'Search index unavailable.';
        }
      } else {
        d._render();
      }
    };

    searchBtn.addEventListener('click', openSearch);
    document.addEventListener('keydown', e => {
      if (e.key.toLowerCase() === 'k' && (e.metaKey || e.ctrlKey)) {
        e.preventDefault();
        openSearch();
      }
    });
  }
})();
