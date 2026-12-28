(() => {
  'use strict';

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

  const FALLBACK_VOICES = [
    ['af_heart', 'Heart', 'Female', 'en-US', 'American English', 'A'],
    ['af_bella', 'Bella', 'Female', 'en-US', 'American English', 'A-'],
    ['af_nicole', 'Nicole', 'Female', 'en-US', 'American English', 'B-'],
    ['af_sarah', 'Sarah', 'Female', 'en-US', 'American English', 'C+'],
    ['af_aoede', 'Aoede', 'Female', 'en-US', 'American English', 'C+'],
    ['af_kore', 'Kore', 'Female', 'en-US', 'American English', 'C+'],
    ['af_alloy', 'Alloy', 'Female', 'en-US', 'American English', 'C'],
    ['af_nova', 'Nova', 'Female', 'en-US', 'American English', 'C'],
    ['am_fenrir', 'Fenrir', 'Male', 'en-US', 'American English', 'C+'],
    ['am_michael', 'Michael', 'Male', 'en-US', 'American English', 'C+'],
    ['am_puck', 'Puck', 'Male', 'en-US', 'American English', 'C+'],
    ['am_echo', 'Echo', 'Male', 'en-US', 'American English', 'D'],
    ['am_eric', 'Eric', 'Male', 'en-US', 'American English', 'D'],
    ['am_onyx', 'Onyx', 'Male', 'en-US', 'American English', 'D'],
    ['bf_emma', 'Emma', 'Female', 'en-GB', 'British English', 'B-'],
    ['bf_isabella', 'Isabella', 'Female', 'en-GB', 'British English', 'C'],
    ['bm_george', 'George', 'Male', 'en-GB', 'British English', 'C'],
    ['bm_fable', 'Fable', 'Male', 'en-GB', 'British English', 'C'],
    ['bm_daniel', 'Daniel', 'Male', 'en-GB', 'British English', 'D'],
    ['bm_lewis', 'Lewis', 'Male', 'en-GB', 'British English', 'D+']
  ].map(([ShortName, Name, Gender, Locale, LocaleName, Grade]) => ({
    ShortName,
    Name,
    Gender,
    Locale,
    LocaleName,
    Grade,
    Engine: 'kokoro',
    Provider: ''
  }));

  const LOCALE_PRIORITY = [
    'en-US', 'en-GB', 'fast-en-GB', 'fast-en-US', 'en-AU', 'en-NZ', 'en-CA', 'en-IE', 'en-IN', 'en-ZA',
    'fr-FR', 'es-ES', 'it-IT', 'pt-BR', 'hi-IN', 'ja-JP', 'zh-CN'
  ];

  const MODELS = [
    {
      id: 'kokoro',
      label: 'Kokoro-82M · best expression',
      hint: 'Good for expression — natural intonation and phrasing, about 3× slower than Piper High.'
    },
    {
      id: 'piper-high',
      label: 'Piper High · fast and clear',
      hint: 'Good for speed — high-quality fast voices, clearer than the medium models.'
    },
    {
      id: 'piper-medium',
      label: 'Piper Medium · fastest',
      hint: 'Good for speed — the fastest models; delivery is flatter and more even.'
    }
  ];

  function modelOfVoice(voice) {
    if (!voice) return null;
    if (voice.Engine === 'piper') return voice.Grade === 'High' ? 'piper-high' : 'piper-medium';
    return 'kokoro';
  }

  function voicesForModel(model = state.model) {
    return state.voices.filter((voice) => modelOfVoice(voice) === model);
  }
  const ACTIVE = new Set(['queued', 'running']);
  const FINAL = new Set(['done', 'error', 'cancelled', 'interrupted']);
  const MAX_UPLOAD = 120 * 1024 * 1024;

  const state = {
    settings: null,
    engine: { phase: 'starting', message: 'Checking the Kokoro engine…', online: false, ready: false, loading: false, logs: [] },
    engineTimer: null,
    ffmpeg: true,
    voices: FALLBACK_VOICES,
    voicesLive: false,
    model: 'kokoro',
    voiceDownloading: false,
    book: null,
    selected: new Set(),
    job: null,
    jobBookId: null,
    jobSource: null,
    library: [],
    libQuery: '',
    libSort: 'newest',
    settingsTab: 'engine',
    uploading: false,
    processing: null,
    resultOnly: false,
    view: 'new',
    tick: null,
    serverDown: false,
    libraryBusy: false,
    manuscriptCache: new Map(),
    ms: {
      key: '',
      data: null,
      chapters: [],
      timed: [],
      spans: [],
      sections: new Map(),
      current: -1,
      renderBudget: 200000,
      renderedChars: 0,
      renderedUpTo: 0,
      text: ''
    }
  };

  const els = {};
  const pdfDocuments = new Map();
  const previewCache = new Map();
  const previewRequests = new Map();
  const previewStarted = new Set();
  let activePreviewAudio = null;

  /* ------------------------------------------------------------ helpers */

  const SVG_TAGS = new Set(['svg', 'path', 'circle', 'rect', 'line', 'polyline', 'polygon', 'g']);
  const SVG_NS = 'http://www.w3.org/2000/svg';

  function h(tag, attrs, ...children) {
    const svg = SVG_TAGS.has(tag);
    const node = svg ? document.createElementNS(SVG_NS, tag) : document.createElement(tag);
    for (const [key, value] of Object.entries(attrs || {})) {
      if (value === null || value === undefined || value === false) continue;
      if (key === 'class') {
        if (svg) node.setAttribute('class', value);
        else node.className = value;
      } else if (key === 'dataset') Object.assign(node.dataset, value);
      else if (key === 'text') node.textContent = value;
      else node.setAttribute(key, value === true ? '' : String(value));
    }
    for (const child of children.flat(Infinity)) {
      if (child === null || child === undefined || child === false) continue;
      node.append(child.nodeType ? child : document.createTextNode(String(child)));
    }
    return node;
  }

  const nf = new Intl.NumberFormat('en-AU');
  const fmtNum = (n) => nf.format(Math.round(Number(n) || 0));
  const plural = (n, word) => `${fmtNum(n)} ${word}${Number(n) === 1 ? '' : 's'}`;

  function fmtDur(seconds) {
    const sec = Math.max(0, Math.round(Number(seconds) || 0));
    if (sec < 60) return `${Math.max(1, sec)} s`;
    const hh = Math.floor(sec / 3600);
    const mm = Math.round((sec % 3600) / 60);
    if (hh) return `${hh} h ${String(mm).padStart(2, '0')} m`;
    return `${Math.max(1, mm)} min`;
  }

  function fmtClock(seconds) {
    const sec = Math.max(0, Math.round(Number(seconds) || 0));
    const hh = Math.floor(sec / 3600);
    const mm = Math.floor((sec % 3600) / 60);
    const ss = sec % 60;
    return hh ? `${hh}:${String(mm).padStart(2, '0')}:${String(ss).padStart(2, '0')}` : `${mm}:${String(ss).padStart(2, '0')}`;
  }

  function fmtBytes(bytes) {
    const n = Number(bytes) || 0;
    if (!n) return '—';
    if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
    return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  }

  function fmtDate(ts, withTime) {
    if (!ts) return '—';
    const date = new Date(ts);
    const base = date.toLocaleDateString('en-AU', { day: 'numeric', month: 'short' });
    if (!withTime) return base;
    return `${base}, ${date.toLocaleTimeString('en-AU', { hour: '2-digit', minute: '2-digit' })}`;
  }

  function voiceShort(name) {
    const voice = state.voices.find((item) => item.ShortName === name);
    if (voice && voice.Name) return voice.Name;
    return String(name || '').replace(/^[a-z]{2}_/, '').replace(/[_-]+/g, ' ') || '—';
  }

  function engineReady() {
    return Boolean(state.engine && state.engine.phase === 'ready');
  }

  function isActive(job) {
    return Boolean(job && ACTIVE.has(job.status));
  }

  function api(path, { method = 'GET', body } = {}) {
    return fetch(path, {
      method,
      headers: body ? { 'content-type': 'application/json' } : undefined,
      body: body ? JSON.stringify(body) : undefined
    }).then(async (res) => {
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        const error = new Error(data.error || `Request failed (${res.status}).`);
        error.status = res.status;
        throw error;
      }
      return data;
    });
  }

  function toast(title, text = '', kind = 'done') {
    const region = els.toasts;
    const node = h('div', { class: 'toast', role: 'status' },
      h('span', { class: `status st-${kind}` }, h('i')),
      h('div', {}, h('b', { text: title }), text ? h('span', { text }) : null),
      (() => {
        const close = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Dismiss', text: '×' });
        close.addEventListener('click', () => node.remove());
        return close;
      })()
    );
    region.append(node);
    while (region.children.length > 3) region.firstElementChild.remove();
    setTimeout(() => node.remove(), 5200);
  }

  function renderUpdatePopup(info) {
    if (!info || !info.available || !info.latest) return;
    if (localStorage.getItem('ab.updateDismissed') === info.latest) return;
    if (document.querySelector('.update-pop')) return;

    const dismiss = h('button', { class: 'btn ghost sm', type: 'button', text: 'Dismiss' });
    const status = h('div', { class: 'update-pop-status', hidden: true });
    const bar = h('div', { class: 'update-pop-bar', hidden: true }, h('span'));
    const actions = [
      h('a', {
        class: 'btn ghost sm',
        href: info.url,
        target: '_blank',
        rel: 'noopener noreferrer',
        text: 'View release'
      })
    ];
    let updateButton = null;
    if (info.canUpdate) {
      updateButton = h('button', { class: 'btn solid sm', type: 'button', text: 'Update now' });
      actions.unshift(updateButton);
    }
    actions.push(dismiss);
    const pop = h('div', { class: 'update-pop', role: 'status' },
      h('div', { class: 'update-pop-head' },
        h('span', { class: 'status st-plan' }, h('i'), 'Update available'),
        h('span', { class: 'panel-sub', text: `v${info.latest} · you have v${info.current}` })
      ),
      status,
      bar,
      h('div', { class: 'update-pop-actions' }, ...actions)
    );
    dismiss.addEventListener('click', () => {
      localStorage.setItem('ab.updateDismissed', info.latest);
      pop.remove();
    });

    function setStatus(text, kind = '') {
      status.hidden = false;
      status.textContent = text;
      status.classList.toggle('is-error', kind === 'error');
    }
    function setProgress(fraction) {
      bar.hidden = false;
      const pct = Math.max(0, Math.min(100, Math.round(fraction * 100)));
      bar.firstElementChild.style.width = `${pct}%`;
    }
    function failed(message) {
      setStatus(message || 'The update failed. Try again.', 'error');
      if (updateButton) {
        updateButton.disabled = false;
        updateButton.textContent = 'Retry update';
      }
      dismiss.disabled = false;
    }
    async function pollUpdate() {
      let st;
      try {
        const res = await fetch('/api/update/status');
        st = await res.json();
      } catch {
        setTimeout(pollUpdate, 900);
        return;
      }
      if (!st || !st.phase) {
        setTimeout(pollUpdate, 500);
        return;
      }
      if (st.phase === 'downloading') {
        const fraction = st.total ? st.received / st.total : Number(st.progress) || 0;
        setProgress(fraction);
        setStatus(`Downloading update… ${Math.round(fraction * 100)}%`);
        setTimeout(pollUpdate, 300);
      } else if (st.phase === 'verifying') {
        setProgress(1);
        setStatus('Verifying the update…');
        setTimeout(pollUpdate, 300);
      } else if (st.phase === 'installing') {
        setProgress(1);
        setStatus('Installing the update — OpenAudioBooks will restart automatically.');
        setTimeout(pollUpdate, 500);
      } else if (st.phase === 'error') {
        failed(st.error || st.message);
      } else {
        setTimeout(pollUpdate, 500);
      }
    }
    if (updateButton) {
      updateButton.addEventListener('click', async () => {
        updateButton.disabled = true;
        dismiss.disabled = true;
        setProgress(0);
        setStatus('Starting the update…');
        try {
          const res = await fetch('/api/update/install', {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: '{}'
          });
          const data = await res.json().catch(() => ({}));
          if (!res.ok) throw new Error(data.error || 'Could not start the update.');
          pollUpdate();
        } catch (error) {
          failed(error.message);
        }
      });
    }
    document.body.append(pop);
  }

  async function checkForUpdate() {
    try {
      renderUpdatePopup(await api('/api/update'));
    } catch {
      /* offline: try again later */
    }
  }

  let confirmResolve = null;
  function askConfirm({ title, text, label }) {
    els.confirmTitle.textContent = title;
    els.confirmText.textContent = text;
    els.confirmYes.textContent = label || 'Remove';
    els.confirm.showModal();
    return new Promise((resolve) => {
      confirmResolve = resolve;
    });
  }

  function settleConfirm(value) {
    if (els.confirm.open) els.confirm.close();
    if (confirmResolve) {
      confirmResolve(value);
      confirmResolve = null;
    }
  }

  /* --------------------------------------------------------------- theme */

  function applyTheme(theme) {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem('ab.theme', theme);
    const btn = els.themeToggle;
    if (btn) {
      btn.setAttribute('aria-label', theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme');
      btn.innerHTML =
        theme === 'dark'
          ? '<svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M2 12h2M20 12h2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M19.1 4.9l-1.4 1.4M6.3 17.7l-1.4 1.4"/></svg>'
          : '<svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><path d="M20 14.5A8 8 0 0 1 9.5 4 8 8 0 1 0 20 14.5z"/></svg>';
    }
  }

  /* ------------------------------------------------------- desktop shell */

  const MAXIMIZE_ICON = '<rect x="5" y="5" width="14" height="14" rx="1"/>';
  const RESTORE_ICON =
    '<rect x="4" y="8" width="11" height="11" rx="1"/><path d="M8 8V5h11v11h-3"/>';

  function initDesktopShell() {
    const desktop = window.desktop;
    if (!desktop) return;
    document.body.classList.add('is-desktop');
    if (desktop.platform === 'darwin') {
      document.body.classList.add('is-mac');
      return;
    }

    const controls = $('#window-controls');
    if (!controls) return;
    controls.hidden = false;
    $('#win-min').addEventListener('click', () => desktop.minimize());
    $('#win-max').addEventListener('click', () => desktop.toggleMaximize());
    $('#win-close').addEventListener('click', () => desktop.close());

    const topbar = document.querySelector('.topbar');
    topbar?.addEventListener('dblclick', (event) => {
      if (event.target.closest('button, a, input, select, textarea')) return;
      desktop.toggleMaximize();
    });

    const maxButton = $('#win-max');
    const maxIcon = $('#win-max-icon');
    desktop.onMaximizeChange((maximized) => {
      if (!maxButton || !maxIcon) return;
      maxButton.setAttribute('aria-label', maximized ? 'Restore' : 'Maximise');
      maxButton.title = maximized ? 'Restore' : 'Maximise';
      maxIcon.innerHTML = maximized ? RESTORE_ICON : MAXIMIZE_ICON;
    });
  }

  /* ---------------------------------------------------------------- views */

  const CRUMBS = { new: 'New audiobook', library: 'Library', settings: 'Settings' };

  function setView(name) {
    if (!CRUMBS[name]) return;
    state.view = name;
    for (const section of $$('.view-section')) section.hidden = section.id !== `view-${name}`;
    for (const item of $$('.rail-item[data-view], .mnav [data-view]')) {
      if (item.dataset.view === name) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    }
    els.crumb.textContent = CRUMBS[name];
    if (name === 'settings') {
      renderEnginePanel();
      renderSettings();
    }
    if (name === 'library') loadLibrary();
    if (name === 'new') renderNewView();
    els.viewer.scrollTop = 0;
  }

  /* --------------------------------------------------------------- engine */

  const ENGINE_LABELS = {
    ready: ['st-done', 'Ready'],
    loading: ['st-run', 'Loading model'],
    starting: ['st-run', 'Starting'],
    error: ['st-block', 'Error'],
    stopped: ['st-block', 'Offline'],
    disabled: ['st-plan', 'Not started']
  };

  function renderEnginePanel() {
    if (!els.engineState) return;
    const engine = state.engine || {};
    const [cls, label] = ENGINE_LABELS[engine.phase] || ['st-plan', 'Checking…'];
    els.engineState.className = `status ${cls}`;
    els.engineState.innerHTML = `<i></i>${label}`;

    const piperVoices = state.voices.filter((voice) => String(voice.ShortName).startsWith('piper_'));
    const piperProvider = piperVoices[0]?.Provider;
    const rows = [
      ['Kokoro', state.settings?.model || 'Kokoro-82M'],
      ['Piper', piperVoices.length ? `${fmtNum(piperVoices.length)} voices · ${piperProvider === 'directml' ? 'DirectML' : 'CPU'}` : 'Not installed'],
      ['Voices', engine.voices ? fmtNum(engine.voices) : '—'],
      ['Runtime', engine.torch ? `PyTorch ${engine.torch}${engine.cuda ? ' · CUDA' : ' · CPU'}` : '—'],
      ['ffmpeg', state.ffmpeg === false ? 'Missing' : 'Available'],
      ['License', state.settings?.license || 'Apache-2.0']
    ];
    els.engineKv.replaceChildren(...rows.flatMap(([key, value]) => [h('dt', { text: key }), h('dd', { text: value })]));

    const message = state.serverDown ? 'The local server is offline.' : engine.message || '';
    const show = Boolean(message) && !engine.ready;
    els.engineError.hidden = !show;
    els.engineErrorText.textContent = message;
    if (state.ffmpeg === false && els.engineError.hidden) {
      els.engineError.hidden = false;
      els.engineErrorText.textContent = 'ffmpeg is missing. Install it so chapters can be encoded to MP3.';
    }
    els.engineLogs.hidden = !(engine.logs && engine.logs.length);
    els.engineLogText.textContent = (engine.logs || []).join('\n');
  }

  function readerValue(key, fallback) {
    try {
      const value = localStorage.getItem(key);
      return value === null ? fallback : value;
    } catch {
      return fallback;
    }
  }

  function applyReaderPreferences() {
    if (!els.manuscriptBody) return;
    els.manuscriptBody.style.fontSize = `${Number(readerValue('ab.readerFont', '14')) || 14}px`;
    els.manuscriptBody.classList.toggle('is-readable', readerValue('ab.readerWidth', 'full') === 'readable');
  }

  function setSettingsTab(name) {
    state.settingsTab = name;
    for (const tab of $$('[data-settings-tab]')) {
      tab.setAttribute('aria-selected', tab.dataset.settingsTab === name ? 'true' : 'false');
    }
    for (const panel of $$('[data-settings-panel]')) {
      panel.hidden = panel.dataset.settingsPanel !== name;
    }
  }

  function renderAbout() {
    if (!els.aboutKv) return;
    const engine = state.engine || {};
    const rows = [
      ['Version', state.settings?.version || '—'],
      ['Engine', engine.ready ? 'Ready' : engine.phase || '—'],
      ['Voices', engine.voices ? fmtNum(engine.voices) : '—'],
      ['Runtime', engine.torch ? `PyTorch ${engine.torch}${engine.cuda ? ' · CUDA' : ' · CPU'}` : '—'],
      ['ffmpeg', state.ffmpeg === false ? 'Missing' : 'Available'],
      ['License', state.settings?.license || 'Apache-2.0']
    ];
    els.aboutKv.replaceChildren(...rows.flatMap(([key, value]) => [h('dt', { text: key }), h('dd', { text: value })]));
  }

  async function loadStorage() {
    if (!els.storageKv) return;
    try {
      const data = await api('/api/storage');
      els.storagePath.textContent = data.dataDir;
      const size = (bytes) => (bytes ? fmtBytes(bytes) : '0 KB');
      const rows = [
        ['Jobs', `${fmtNum(data.finishedJobs)} finished · ${fmtNum(data.activeJobs)} active`],
        ['Audiobook data', size(data.jobsBytes)],
        ['Voice previews', `${size(data.previewsBytes)} · ${fmtNum(data.previewsFiles)} files`],
        ['Uploaded files', size(data.booksBytes)],
        ['Temporary audio', size(data.tmpBytes)],
        ['Total', `${size(data.totalBytes)} of ${fmtNum(data.budgetGb || 0)} GB budget`]
      ];
      els.storageKv.replaceChildren(...rows.flatMap(([key, value]) => [h('dt', { text: key }), h('dd', { text: value })]));
      if (data.overBudget) {
        toast(
          'Storage budget is full',
          'New audiobooks are refused until you delete finished jobs or raise the budget.',
          'block'
        );
      }
    } catch (error) {
      els.storageKv.replaceChildren(h('dt', { text: 'Storage' }), h('dd', { text: error.message }));
    }
  }

  let pendingSettings = {};
  let settingsTimer = null;
  function queueSettingsSave(patch) {
    Object.assign(pendingSettings, patch);
    if (els.settingsSaveState) {
      els.settingsSaveState.textContent = 'Saving…';
      els.settingsSaveState.classList.add('is-saving');
    }
    clearTimeout(settingsTimer);
    settingsTimer = setTimeout(async () => {
      const body = pendingSettings;
      pendingSettings = {};
      try {
        const data = await api('/api/settings', { method: 'POST', body });
        state.settings = { ...(state.settings || {}), ...data };
        state.engine = data.engine || state.engine;
        state.ffmpeg = Boolean(data.ffmpeg);
        els.settingsSaveState.textContent = 'Saved';
        els.settingsSaveState.classList.remove('is-saving');
        renderEstimate();
        updateGenerateState();
      } catch (error) {
        els.settingsSaveState.textContent = 'Could not save';
        els.settingsSaveState.classList.remove('is-saving');
        toast('Could not save settings', error.message, 'block');
      }
    }, 250);
  }

  function renderSettings() {
    if (!els.setChunk) return;
    setSettingsTab(state.settingsTab || 'engine');
    els.setChunk.value = String(state.settings?.chunkChars || 2000);
    els.setAlign.checked = state.settings?.align !== false;
    if (els.setUpdates) els.setUpdates.checked = state.settings?.checkUpdates !== false;
    els.setRetention.value = String(state.settings?.retentionDays || 0);
    if (els.setBudget) els.setBudget.value = String(state.settings?.storageBudgetGb || 20);
    els.setTheme.value = document.documentElement.dataset.theme || 'dark';
    els.setFont.value = readerValue('ab.readerFont', '14');
    els.setWidth.value = readerValue('ab.readerWidth', 'full');
    els.setAutoscroll.checked = readerValue('ab.autoScroll', '1') !== '0';
    els.setResume.checked = readerValue('ab.resume', '1') !== '0';
    renderAbout();
    if (els.storagePath && state.settingsTab === 'storage') loadStorage();
  }

  async function loadSettings() {
    try {
      const data = await api('/api/settings');
      state.settings = data;
      state.engine = data.engine || state.engine;
      state.ffmpeg = Boolean(data.ffmpeg);
      state.serverDown = false;
    } catch {
      state.serverDown = true;
    }
    updateEngineNotice();
    renderEnginePanel();
    if (state.view === 'settings') renderSettings();
    applyReaderPreferences();
    renderEstimate();
    updateGenerateState();
  }

  async function refreshEngine() {
    if (state.engineBusy) return;
    state.engineBusy = true;
    clearTimeout(state.engineTimer);
    try {
      const data = await api('/api/health');
      const { engine: engineData, ffmpeg, ...settings } = data;
      state.settings = { ...(state.settings || {}), ...settings };
      state.engine = engineData || state.engine;
      state.ffmpeg = Boolean(ffmpeg);
      state.serverDown = false;
    } catch {
      state.serverDown = true;
    } finally {
      state.engineBusy = false;
    }

    updateEngineNotice();
    renderEnginePanel();
    if (state.view === 'settings') renderSettings();
    updateGenerateState();
    renderEstimate();
    if (state.engine?.ready) {
      if (!state.voicesLive) loadVoices();
      else prefetchVoicePreviews(els.voiceLocale.value);
    }

    const phase = state.engine?.phase;
    const delay = phase === 'ready' ? 20000 : ['error', 'stopped', 'disabled'].includes(phase) ? 10000 : 2500;
    state.engineTimer = setTimeout(refreshEngine, delay);
  }

  function updateRailState() {
    const narrow = window.matchMedia('(max-width: 900px)').matches;
    const collapsed = narrow
      ? !els.win.classList.contains('rail-open')
      : els.win.classList.contains('is-collapsed');
    els.railToggle.dataset.state = collapsed ? 'collapsed' : 'expanded';
    els.railToggle.setAttribute('aria-pressed', collapsed ? 'true' : 'false');
    els.railToggle.setAttribute('aria-label', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
    els.railToggle.title = collapsed ? 'Expand sidebar' : 'Collapse sidebar';
  }

  function updateEngineNotice() {
    const engine = state.engine || {};
    let text = '';
    if (state.serverDown) {
      text = 'The local server is not reachable.';
    } else if (engine.phase === 'loading' || engine.phase === 'starting') {
      text =
        'Kokoro is loading the 82M model. The first run downloads about 330 MB; generation becomes available when it is ready.';
    } else if (engine.phase === 'error') {
      text = `Kokoro engine error: ${engine.message || 'open Settings for the log.'}`;
    } else if (engine.phase === 'stopped' || engine.phase === 'disabled') {
      text = engine.message || 'The Kokoro engine is not running. Open Settings for the log.';
    } else if (state.ffmpeg === false) {
      text = 'ffmpeg is missing. Install ffmpeg so chapters can be encoded to MP3.';
    }
    els.engineNotice.hidden = !text;
    els.engineNoticeText.textContent = text;
  }

  /* --------------------------------------------------------------- voices */

  async function loadVoices(force = false) {
    try {
      const res = await fetch(`/api/voices${force ? '?force=1' : ''}`);
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error || 'Voices unavailable.');
      if (!Array.isArray(data.voices) || !data.voices.length) throw new Error('No voices returned.');
      state.voices = data.voices.map((v) => ({
        ShortName: v.id || v.ShortName || '',
        Name: v.name || v.Name || '',
        Gender: v.gender || v.Gender || '',
        Locale: v.locale || v.Locale || 'en-US',
        LocaleName: v.localeName || v.LocaleName || v.locale || '',
        Grade: v.grade || v.Grade || '',
        Engine: v.engine || (String(v.id || '').startsWith('piper_') ? 'piper' : 'kokoro'),
        Provider: v.provider || v.Provider || ''
      }));
      state.voicesLive = true;
    } catch (error) {
      state.voices = FALLBACK_VOICES;
      state.voicesLive = false;
      if (force) toast('Could not load voices', error.message, 'block');
    }
    populateVoiceControls();
  }

  function previewKey(voice, speed) {
    return `${voice}|${Number(speed || 1).toFixed(2)}`;
  }

  function loadVoicePreview(voice, speed) {
    const key = previewKey(voice, speed);
    if (previewCache.has(key)) return Promise.resolve(previewCache.get(key));
    if (previewRequests.has(key)) return previewRequests.get(key);
    const request = fetch('/api/voices/preview', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ voice, speed: Number(speed) || 1 })
    })
      .then(async (response) => {
        if (!response.ok) {
          const data = await response.json().catch(() => ({}));
          throw new Error(data.error || `Preview failed (${response.status}).`);
        }
        const blob = await response.blob();
        const url = URL.createObjectURL(blob);
        previewCache.set(key, url);
        return url;
      })
      .finally(() => previewRequests.delete(key));
    previewRequests.set(key, request);
    return request;
  }

  function prefetchVoicePreviews(locale) {
    if (!engineReady() || !locale) return;
    const speed = Number(els.speed?.value) || 1;
    const key = `${locale}|${speed}`;
    if (previewStarted.has(key)) return;
    previewStarted.add(key);
    const selected = els.voiceName?.value;
    const voices = voicesForModel()
      .filter((voice) => (voice.Locale || 'en-US') === locale)
      .sort((a, b) => Number(b.ShortName === selected) - Number(a.ShortName === selected));
    (async () => {
      for (const voice of voices) {
        if (!engineReady() || !voice.ShortName) return;
        try {
          await loadVoicePreview(voice.ShortName, speed);
        } catch {
          return;
        }
      }
    })();
  }

  function populateModelControl() {
    if (!els.voiceModel) return;
    const savedVoice = state.voices.find((voice) => voice.ShortName === localStorage.getItem('ab.voice'));
    const saved = localStorage.getItem('ab.model');
    state.model = MODELS.some((model) => model.id === saved)
      ? saved
      : modelOfVoice(savedVoice) || 'kokoro';
    els.voiceModel.replaceChildren(...MODELS.map((model) => h('option', { value: model.id, text: model.label })));
    els.voiceModel.value = state.model;
    updateModelHint();
  }

  function updateModelHint() {
    if (!els.modelHint) return;
    const model = MODELS.find((item) => item.id === state.model) || MODELS[0];
    els.modelHint.textContent = model.hint;
  }

  function setModel(model) {
    if (!MODELS.some((item) => item.id === model)) return;
    state.model = model;
    localStorage.setItem('ab.model', model);
    updateModelHint();
    const savedVoice = state.voices.find((voice) => voice.ShortName === localStorage.getItem('ab.voice'));
    const keep = savedVoice && modelOfVoice(savedVoice) === model ? savedVoice : null;
    populateVoiceControls(keep ? keep.ShortName : null);
  }

  function populateVoiceControls(preferredVoice = null) {
    const locales = new Map();
    for (const voice of voicesForModel()) {
      const locale = voice.Locale || 'en-US';
      if (!locales.has(locale)) {
        locales.set(locale, { locale, name: voice.LocaleName || locale, voices: [] });
      }
      locales.get(locale).voices.push(voice);
    }
    const ordered = [...locales.values()].sort((a, b) => {
      const ai = LOCALE_PRIORITY.indexOf(a.locale);
      const bi = LOCALE_PRIORITY.indexOf(b.locale);
      if (ai !== -1 || bi !== -1) return (ai === -1 ? 99 : ai) - (bi === -1 ? 99 : bi);
      return a.name.localeCompare(b.name);
    });

    const savedVoice = preferredVoice || localStorage.getItem('ab.voice');
    const savedLocale = savedVoice
      ? state.voices.find((voice) => voice.ShortName === savedVoice)?.Locale
      : null;
    const previousLocale = savedLocale || els.voiceLocale.value || localStorage.getItem('ab.locale') || 'en-US';
    const activeLocale = ordered.some((l) => l.locale === previousLocale)
      ? previousLocale
      : ordered.some((l) => l.locale === 'en-US')
        ? 'en-US'
        : ordered[0]?.locale;

    els.voiceLocale.replaceChildren(
      ...ordered.map((entry) => h('option', { value: entry.locale, text: `${entry.name} (${entry.voices.length})` }))
    );
    if (activeLocale) els.voiceLocale.value = activeLocale;
    fillVoicesForLocale(activeLocale, savedVoice);
    prefetchVoicePreviews(activeLocale);
    updateVoiceDownload();
  }

  function updateVoiceDownload() {
    if (!els.voiceDownload) return;
    els.voiceDownloadBtn.disabled = Boolean(state.voiceDownloading);
    els.voiceDownloadBtn.textContent = state.voiceDownloading ? 'Downloading…' : 'Download voices';
    const piperModel = state.model === 'piper-high' || state.model === 'piper-medium';
    const show = piperModel && voicesForModel().length === 0;
    els.voiceDownload.hidden = !show;
    if (!show) return;
    const high = state.model === 'piper-high';
    els.voiceDownloadNote.textContent = high
      ? 'No Piper High voices are installed yet. Download Cori and Ryan, about 225 MB.'
      : 'No Piper Medium voices are installed yet. Download four voices, about 250 MB.';
  }

  async function downloadVoices() {
    if (state.voiceDownloading) return;
    state.voiceDownloading = true;
    updateVoiceDownload();
    try {
      await api('/api/voices/download', { method: 'POST', body: { group: state.model } });
      toast('Voices downloaded', 'The fast voices are ready to use.', 'done');
      await loadVoices(true);
    } catch (error) {
      toast('Could not download voices', error.message, 'block');
    } finally {
      state.voiceDownloading = false;
      updateVoiceDownload();
    }
  }

  function fillVoicesForLocale(locale, preferred) {
    const list = voicesForModel().filter((v) => (v.Locale || 'en-US') === locale);
    const saved = preferred || localStorage.getItem('ab.voice');
    els.voiceName.replaceChildren(
      ...list.map((voice) =>
        h('option', {
          value: voice.ShortName,
          text: `${voice.Name || voiceShort(voice.ShortName)}${voice.Gender ? ` · ${voice.Gender}` : ''}${voice.Grade ? ` · ${voice.Grade}` : ''}`
        })
      )
    );
    if (list.some((v) => v.ShortName === saved)) els.voiceName.value = saved;
    else if (list.some((v) => v.ShortName === 'af_heart')) els.voiceName.value = 'af_heart';
    else if (list.length) els.voiceName.value = list[0].ShortName;
    els.voiceName.disabled = !list.length;
    renderEstimate();
    updateGenerateState();
  }

  /* ---------------------------------------------------------------- book */

  function renderBook() {
    const book = state.book;
    if (!book) {
      els.bookArea.hidden = true;
      return;
    }
    els.bookArea.hidden = false;
    els.bookTitle.textContent = book.title;
    els.bookMeta.textContent = `${book.format} · ${plural(book.chapters.length, 'chapter')} · ${fmtNum(book.totalWords)} words · ≈ ${fmtDur(book.seconds)} reading`;
    els.bookCover.textContent = (book.title.trim()[0] || 'B').toUpperCase();

    els.bookTags.replaceChildren(
      h('span', { class: 'tag', text: book.format }),
      h('span', { class: 'tag', text: `${fmtNum(book.totalChars)} characters` }),
      h('span', { class: 'tag', text: plural(book.chapters.length, 'chapter') })
    );

    const rows = book.chapters.map((chapter) => {
      const hasPages = book.format === 'PDF' && chapter.pageStart && chapter.pageEnd;
      return h('tr', {
        class: hasPages ? 'chapter-row is-expandable' : 'chapter-row',
        dataset: { chapter: String(chapter.index) },
        tabindex: hasPages ? '0' : null,
        'aria-expanded': hasPages ? 'false' : null,
        title: hasPages ? 'Click to show the source pages' : null
      },
        h('td', { class: 'cell-check' },
          h('input', {
            class: 'checkbox',
            type: 'checkbox',
            dataset: { chk: String(chapter.index) },
            'aria-label': `Select ${chapter.title}`,
            checked: state.selected.has(chapter.index)
          })
        ),
        h('td', {},
          h('span', { class: 'cell-title', text: chapter.title }),
          h('span', {
            class: 'cell-sub',
            text: `${fmtNum(chapter.chars)} characters${chapter.frontMatter ? ' · front/back matter' : ''}${hasPages ? ' · click to view pages' : ''}`
          })
        ),
        h('td', { class: 'num', text: fmtNum(chapter.words) }),
        h('td', { class: 'num', text: fmtDur(chapter.seconds) }),
        h(
          'td',
          { dataset: { state: '' } },
          statusNode(chapter.frontMatter ? { label: 'Front matter', cls: 'st-dim' } : { label: 'Ready', cls: 'st-plan' })
        )
      );
    });
    els.chapterBody.replaceChildren(...rows);
    updateChapterSub();
    updateChapterStates(state.job && state.jobBookId === book.bookId ? state.job : null);
  }

  // pdf.js 4.x is loaded as an ES module by pdf-boot.js. Wait for it rather
  // than assuming the global exists when a preview is first opened.
  let pdfJsReady = null;
  function waitForPdfJs() {
    if (window.pdfjsLib) return Promise.resolve(window.pdfjsLib);
    if (!pdfJsReady) {
      pdfJsReady = new Promise((resolve, reject) => {
        const timer = window.setTimeout(
          () => reject(new Error('Page previews are unavailable in this browser.')),
          15000
        );
        window.addEventListener(
          'pdfjs-ready',
          () => {
            window.clearTimeout(timer);
            resolve(window.pdfjsLib);
          },
          { once: true }
        );
        window.addEventListener(
          'pdfjs-error',
          (event) => {
            window.clearTimeout(timer);
            reject(event?.detail || new Error('Page previews are unavailable in this browser.'));
          },
          { once: true }
        );
      }).catch((error) => {
        pdfJsReady = null;
        throw error;
      });
    }
    return pdfJsReady;
  }

  function pdfDocument(bookId) {
    if (!pdfDocuments.has(bookId)) {
      const loading = waitForPdfJs()
        .then((pdfjsLib) => {
          pdfjsLib.GlobalWorkerOptions.workerSrc = '/vendor/pdf.worker.mjs';
          return pdfjsLib.getDocument({
            url: `/api/books/${encodeURIComponent(bookId)}/file`,
            // CVE-2024-4367: never compile Type-3 glyphs with new Function().
            isEvalSupported: false
          }).promise;
        })
        .catch((error) => {
          pdfDocuments.delete(bookId);
          throw error;
        });
      pdfDocuments.set(bookId, loading);
    }
    return pdfDocuments.get(bookId);
  }

  async function renderPageStrip(strip, chapter) {
    strip.replaceChildren(h('div', { class: 'page-loading', text: 'Rendering pages…' }));
    const book = state.book;
    if (!book) return;
    try {
      const document = await pdfDocument(book.bookId);
      const start = Math.max(1, Number(chapter.pageStart) || 1);
      const end = Math.min(document.numPages, Number(chapter.pageEnd) || start);
      strip.replaceChildren();
      for (let pageNumber = start; pageNumber <= end; pageNumber += 1) {
        if (!strip.isConnected) return;
        const page = await document.getPage(pageNumber);
        const base = page.getViewport({ scale: 1 });
        const scale = Math.min(1.35, 260 / base.width);
        const ratio = Math.min(2, window.devicePixelRatio || 1);
        const viewport = page.getViewport({ scale: scale * ratio });
        const canvas = h('canvas', {
          width: Math.ceil(viewport.width),
          height: Math.ceil(viewport.height),
          'aria-label': `Page ${pageNumber}`
        });
        await page.render({ canvasContext: canvas.getContext('2d', { alpha: false }), viewport }).promise;
        if (!strip.isConnected) return;
        strip.append(
          h(
            'figure',
            {
              class: 'page-shot',
              dataset: { page: String(pageNumber) },
              tabindex: '0',
              role: 'button',
              'aria-label': `Enlarge page ${pageNumber}`,
              title: 'Click to enlarge',
            },
            canvas,
            h('figcaption', { text: `Page ${pageNumber}` })
          )
        );
      }
      if (!strip.children.length) {
        strip.append(h('div', { class: 'page-loading', text: 'No page images were found for this range.' }));
      }
    } catch (error) {
      strip.replaceChildren(h('div', { class: 'page-loading', text: `Could not render the source pages. ${error.message || ''}`.trim() }));
    }
  }

  function togglePagePreview(row, chapter) {
    const existing = row.nextElementSibling;
    if (existing && existing.classList.contains('chapter-preview')) {
      existing.remove();
      row.classList.remove('is-open');
      row.setAttribute('aria-expanded', 'false');
      return;
    }
    row.classList.add('is-open');
    row.setAttribute('aria-expanded', 'true');
    const strip = h('div', { class: 'page-strip' });
    const cell = h('td', { colspan: '5' },
      h('div', { class: 'page-preview' },
        h('div', { class: 'page-preview-head' },
          h('span', { class: 'page-preview-title', text: `Pages ${chapter.pageStart}–${chapter.pageEnd}` }),
          h('span', { class: 'page-preview-hint', text: 'Source pages from the uploaded PDF' })
        ),
        strip
      )
    );
    const previewRow = h('tr', { class: 'chapter-preview' }, cell);
    row.after(previewRow);
    renderPageStrip(strip, chapter);
  }

  let pageLightbox = null;
  let lightboxToken = 0;
  const pageCanvases = new Map();
  const pageCanvasJobs = new Map();
  const PAGE_CACHE_LIMIT = 6;

  function pageCacheKey(bookId, pageNumber) {
    return `${bookId}:${pageNumber}`;
  }

  function trimPageCache(bookId, center) {
    const prefix = `${bookId}:`;
    const keys = [...pageCanvases.keys()].filter((key) => key.startsWith(prefix));
    if (keys.length <= PAGE_CACHE_LIMIT) return;
    keys.sort(
      (a, b) =>
        Math.abs(Number(a.slice(prefix.length)) - center) -
        Math.abs(Number(b.slice(prefix.length)) - center)
    );
    for (const key of keys.slice(PAGE_CACHE_LIMIT)) pageCanvases.delete(key);
  }

  function pageCanvas(book, document, pageNumber) {
    const key = pageCacheKey(book.bookId, pageNumber);
    if (pageCanvases.has(key)) return Promise.resolve(pageCanvases.get(key));
    if (pageCanvasJobs.has(key)) return pageCanvasJobs.get(key);
    const job = (async () => {
      const page = await document.getPage(pageNumber);
      const base = page.getViewport({ scale: 1 });
      const scale = Math.min(2.4, 1400 / base.width);
      const ratio = Math.min(1.5, window.devicePixelRatio || 1);
      const viewport = page.getViewport({ scale: scale * ratio });
      const canvas = h('canvas', {
        width: Math.ceil(viewport.width),
        height: Math.ceil(viewport.height),
        'aria-label': `Enlarged page ${pageNumber}`
      });
      await page.render({ canvasContext: canvas.getContext('2d', { alpha: false }), viewport }).promise;
      canvas.style.width = `${Math.round(base.width * scale)}px`;
      canvas.style.maxWidth = '100%';
      canvas.style.height = 'auto';
      pageCanvases.set(key, canvas);
      trimPageCache(book.bookId, pageNumber);
      return canvas;
    })().finally(() => pageCanvasJobs.delete(key));
    pageCanvasJobs.set(key, job);
    return job;
  }

  function preloadLightboxNeighbors(book, document, center, total) {
    if (!book) return;
    [center + 1, center - 1, center + 2, center - 2].forEach((pageNumber, index) => {
      if (pageNumber < 1 || pageNumber > total) return;
      const key = pageCacheKey(book.bookId, pageNumber);
      if (pageCanvases.has(key) || pageCanvasJobs.has(key)) return;
      const run = () => pageCanvas(book, document, pageNumber).catch(() => {});
      if (index < 2) window.setTimeout(run, 30);
      else if ('requestIdleCallback' in window) window.requestIdleCallback(run, { timeout: 1000 });
      else window.setTimeout(run, 300);
    });
  }

  function ensurePageLightbox() {
    if (pageLightbox) return pageLightbox;
    const title = h('span', { class: 'page-lightbox-title', text: 'Page' });
    const previous = h('button', {
      class: 'page-lightbox-arrow page-lightbox-arrow-prev',
      type: 'button',
      'aria-label': 'Previous page',
      title: 'Previous page (←)',
      text: '←'
    });
    const next = h('button', {
      class: 'page-lightbox-arrow page-lightbox-arrow-next',
      type: 'button',
      'aria-label': 'Next page',
      title: 'Next page (→)',
      text: '→'
    });
    const close = h('button', {
      class: 'btn ghost sm page-lightbox-close',
      type: 'button',
      'aria-label': 'Close enlarged page',
      text: 'Close'
    });
    const canvasWrap = h('div', { class: 'page-lightbox-canvas' });
    const panel = h(
      'div',
      { class: 'page-lightbox-panel', role: 'dialog', 'aria-modal': 'true', 'aria-label': 'Enlarged page' },
      h('div', { class: 'page-lightbox-head' }, title, close),
      previous,
      next,
      canvasWrap
    );
    const overlay = h('div', { class: 'page-lightbox', hidden: true }, panel);
    overlay.addEventListener('click', (event) => {
      if (event.target === overlay) closePageLightbox();
    });
    close.addEventListener('click', closePageLightbox);
    previous.addEventListener('click', () => showLightboxPage((pageLightbox?.page || 1) - 1));
    next.addEventListener('click', () => showLightboxPage((pageLightbox?.page || 1) + 1));
    document.body.append(overlay);
    pageLightbox = {
      overlay,
      panel,
      title,
      previous,
      next,
      close,
      canvasWrap,
      returnFocus: null,
      page: 0,
      total: 0
    };
    return pageLightbox;
  }

  function closePageLightbox() {
    if (!pageLightbox || pageLightbox.overlay.hidden) return;
    lightboxToken += 1;
    pageLightbox.overlay.hidden = true;
    pageLightbox.canvasWrap.replaceChildren();
    document.body.classList.remove('has-lightbox');
    if (pageLightbox.returnFocus?.isConnected) pageLightbox.returnFocus.focus();
    pageLightbox.returnFocus = null;
  }

  function openPageLightbox(pageNumber) {
    const book = state.book;
    if (!book || !pageNumber) return;
    const box = ensurePageLightbox();
    box.returnFocus = document.activeElement;
    box.page = 0;
    box.total = 0;
    box.overlay.hidden = false;
    document.body.classList.add('has-lightbox');
    box.close.focus();
    showLightboxPage(pageNumber);
  }

  async function showLightboxPage(pageNumber) {
    const book = state.book;
    if (!book || !pageNumber) return;
    const box = ensurePageLightbox();
    const request = Math.max(1, Number(pageNumber) || 1);
    const key = pageCacheKey(book.bookId, request);
    const cached = pageCanvases.get(key);
    box.page = request;
    box.title.textContent = box.total ? `Page ${request} of ${box.total}` : `Page ${request}`;
    box.previous.disabled = request <= 1;
    box.next.disabled = box.total ? request >= box.total : true;
    if (cached) box.canvasWrap.replaceChildren(cached);
    else if (!pageCanvasJobs.has(key)) {
      box.canvasWrap.replaceChildren(h('div', { class: 'page-loading', text: 'Rendering page…' }));
    }
    const token = ++lightboxToken;

    try {
      const document = await pdfDocument(book.bookId);
      if (token !== lightboxToken) return;
      box.total = document.numPages;
      if (request > box.total) {
        showLightboxPage(box.total);
        return;
      }
      if (!cached) {
        const canvas = await pageCanvas(book, document, request);
        if (token !== lightboxToken) return;
        box.canvasWrap.replaceChildren(canvas);
      }
      box.title.textContent = `Page ${request} of ${box.total}`;
      box.previous.disabled = request <= 1;
      box.next.disabled = request >= box.total;
      preloadLightboxNeighbors(book, document, request, box.total);
    } catch (error) {
      if (token !== lightboxToken) return;
      box.canvasWrap.replaceChildren(
        h('div', { class: 'page-loading', text: `Could not render this page. ${error.message || ''}`.trim() })
      );
    }
  }

  function statusNode({ label, cls }) {
    return h('span', { class: `status ${cls}` }, h('i'), label);
  }

  function setStateCell(cell, info) {
    if (!cell) return;
    cell.replaceChildren(statusNode(info));
  }

  function updateChapterStates(job) {
    const rows = $$('#chapter-body tr');
    const locked = Boolean(job && isActive(job));
    els.selectAll.disabled = locked;
    els.selectAllBtn.disabled = locked;
    const included = job ? new Set(job.chapters.map((chapter) => chapter.index)) : null;
    for (const row of rows) {
      const index = Number(row.dataset.chapter);
      const cell = $('[data-state]', row);
      const checkbox = $('input[data-chk]', row);
      const chapter = job?.chapters.find((c) => c.index === index);
      if (included && !included.has(index)) {
        row.hidden = true;
        continue;
      }
      row.hidden = false;
      if (!job) {
        const bookChapter = state.book?.chapters.find((c) => c.index === index);
        setStateCell(
          cell,
          bookChapter?.frontMatter ? { label: 'Front matter', cls: 'st-dim' } : { label: 'Ready', cls: 'st-plan' }
        );
        checkbox.disabled = false;
        continue;
      }
      checkbox.disabled = isActive(job);
      if (!chapter) {
        setStateCell(cell, { label: 'Not selected', cls: 'st-dim' });
        continue;
      }
      const map = {
        queued: { label: 'Queued', cls: 'st-plan' },
        running: { label: 'Reading', cls: 'st-run' },
        done: { label: 'Done', cls: 'st-done' },
        error: { label: 'Failed', cls: 'st-block' },
        skipped: { label: 'Not selected', cls: 'st-dim' }
      };
      setStateCell(cell, map[chapter.status] || { label: 'Ready', cls: 'st-plan' });
    }
  }

  function updateChapterSub() {
    if (!state.book) return;
    const selected = state.book.chapters.filter((c) => state.selected.has(c.index));
    const chars = selected.reduce((sum, c) => sum + c.chars, 0);
    const compact = window.matchMedia('(max-width: 620px)').matches;
    els.chapterSub.textContent = compact
      ? `${selected.length} of ${state.book.chapters.length} · ${fmtNum(chars)} characters`
      : `${selected.length} of ${state.book.chapters.length} selected · ${fmtNum(chars)} characters`;
    const all = selected.length === state.book.chapters.length;
    els.selectAllBtn.textContent = all ? 'Select none' : 'Select all';
    els.selectAll.checked = all && selected.length > 0;
    els.selectAll.indeterminate = selected.length > 0 && !all;
  }

  function renderEstimate() {
    const book = state.book;
    const chunk = Math.max(500, Number(state.settings?.chunkChars) || 2000);
    const selected = book ? book.chapters.filter((c) => state.selected.has(c.index)) : [];
    let chars = 0;
    let words = 0;
    let parts = 0;
    for (const chapter of selected) {
      chars += chapter.chars;
      words += chapter.words;
      parts += Math.max(1, Math.ceil(chapter.chars / chunk));
    }
    const readingSeconds = words / 2.55;
    const voiceId = els.voiceName?.value || '';
    const fastVoice = String(voiceId).startsWith('piper_');
    const provider = state.voices.find((voice) => voice.ShortName === voiceId)?.Provider;
    const gpuVoice = fastVoice && provider === 'directml';
    let processingSeconds = readingSeconds * (fastVoice ? (gpuVoice ? 0.09 : 0.11) : 0.45);
    if (
      state.job &&
      isActive(state.job) &&
      state.job.completedRequests > 0 &&
      state.job.startedAt &&
      state.job.voice === voiceId
    ) {
      const elapsed = (Date.now() - state.job.startedAt) / 1000;
      processingSeconds = (elapsed / state.job.completedRequests) * parts;
    }
    const engineLabel = fastVoice ? `Piper on ${gpuVoice ? 'GPU' : 'CPU'}` : 'Kokoro on CPU';
    const rows = [
      ['Chapters', `${selected.length} of ${book ? book.chapters.length : 0} selected`],
      ['Characters', fmtNum(chars)],
      ['Reading time', `≈ ${fmtDur(readingSeconds)}`],
      ['Processing time', `≈ ${fmtDur(processingSeconds)} with ${engineLabel}`],
      ['Parts', fmtNum(parts)]
    ];
    els.estimate.replaceChildren(
      ...rows.flatMap(([key, value]) => [h('dt', { text: key }), h('dd', { text: value })])
    );
  }

  function updateGenerateState() {
    const engine = state.engine || {};
    const ready = engineReady();
    const sameBookActive = Boolean(
      state.book && isActive(state.job) && state.jobBookId === state.book.bookId
    );
    const otherActive = state.library.some((job) => isActive(job)) && !sameBookActive;
    const disabled =
      !state.book ||
      !state.selected.size ||
      !els.voiceName?.value ||
      state.uploading ||
      sameBookActive ||
      !ready ||
      state.ffmpeg === false ||
      state.serverDown;
    els.generate.disabled = disabled;

    let hint = '';
    let note = '';
    let showNote = false;
    if (state.serverDown) {
      hint = 'The local server is not reachable.';
    } else if (engine.phase === 'loading' || engine.phase === 'starting') {
      hint = 'Kokoro is loading the model — this can take a few minutes on first run.';
      note = 'The Kokoro model is loading. Generation unlocks when it is ready.';
      showNote = true;
    } else if (engine.phase === 'error' || engine.phase === 'stopped' || engine.phase === 'disabled' || !engine.online) {
      hint = 'The Kokoro engine is offline. See Settings.';
      note = engine.message || 'The Kokoro engine is offline. Open Settings for the log.';
      showNote = true;
    } else if (state.ffmpeg === false) {
      hint = 'ffmpeg is required to encode MP3 chapters.';
      note = 'ffmpeg is missing. Install it and restart the app.';
      showNote = true;
    } else if (sameBookActive) {
      hint = 'This book is already processing.';
    } else if (!state.book) {
      hint = 'Upload a book to begin.';
    } else if (!state.selected.size) {
      hint = 'Select at least one chapter.';
    } else if (otherActive) {
      hint = 'Another generation is running; this book will queue behind it.';
    } else if (String(els.voiceName.value).startsWith('piper_')) {
      const provider = state.voices.find((voice) => voice.ShortName === els.voiceName.value)?.Provider;
      hint = `Fast Piper synthesis on ${provider === 'directml' ? 'GPU (DirectML)' : 'CPU'}. Word timings are aligned on the CPU.`;
    } else {
      hint = 'Synthesised locally by Kokoro-82M. No quota, no API key.';
    }
    els.generateHint.textContent = hint;
    els.engineNote.hidden = !showNote;
    els.engineNoteText.textContent = note;
  }

  /* ----------------------------------------------------------- manuscript */

  function manuscriptSourceKey() {
    return `${state.book ? state.book.bookId : ''}|${state.job ? state.job.id : ''}|${state.job ? state.job.status : ''}`;
  }

  function tokenizeText(text) {
    return String(text || '').match(/[\p{L}\p{N}][\p{L}\p{N}'’\-]*/gu) || [];
  }

  async function loadManuscriptData(key) {
    if (state.job) {
      const cacheKey = `${state.job.id}:${state.job.status}`;
      if (state.manuscriptCache.has(cacheKey)) return state.manuscriptCache.get(cacheKey);
      const data = await api(`/api/jobs/${state.job.id}/manuscript`);
      state.manuscriptCache.set(cacheKey, data);
      return data;
    }
    if (state.book) {
      return {
        title: state.book.title,
        audio: false,
        chapters: state.book.chapters.map((chapter) => ({
          index: chapter.index,
          title: chapter.title,
          text: chapter.text,
          timing: null,
          status: 'queued'
        }))
      };
    }
    return null;
  }

  function prepareManuscript(data) {
    let tokenStart = 0;
    const chapters = (data.chapters || []).map((chapter) => {
      const count = tokenizeText(chapter.text).length;
      const timing = chapter.timing;
      let times = null;
      let startSec = 0;
      let durationSec = 0;
      if (data.audio && timing) {
        startSec = Number(timing.startSec) || 0;
        durationSec = Number(timing.durationSec) || 0;
        const wordTimes = Array.isArray(timing.wordTimes) ? timing.wordTimes : null;
        times = new Array(count);
        for (let i = 0; i < count; i += 1) {
          if (wordTimes && wordTimes.length === count) times[i] = Number(wordTimes[i]) || 0;
          else times[i] = count ? (i / count) * durationSec : 0;
        }
      }
      const prepared = { ...chapter, tokenStart, tokenCount: count, times, startSec, durationSec };
      tokenStart += count;
      return prepared;
    });
    return {
      ...data,
      chapters,
      timed: chapters.filter((chapter) => chapter.times).sort((a, b) => a.startSec - b.startSec)
    };
  }

  function updateManuscriptNote() {
    const ms = state.ms;
    let note = 'Generate the audiobook to jump to any word.';
    if (state.job) {
      if (!state.job.audio) {
        note = ['cancelled', 'error', 'interrupted'].includes(state.job.status)
          ? 'This job did not produce a finished audiobook.'
          : 'Word jumps become available when generation finishes.';
      } else if (ms.timed.length) {
        const missing = ms.chapters.some((chapter) => !chapter.times);
        note = missing
          ? 'Click any word in a generated chapter; some chapters were not generated.'
          : 'Click any word to play from that point.';
      } else {
        note = 'No generated audio is available for this manuscript.';
      }
    }
    els.manuscriptNote.textContent = note;
  }

  function updateManuscriptJumpable() {
    const can = Boolean(state.job && state.job.audio && state.ms.timed.length);
    els.manuscriptBody.classList.toggle('is-jumpable', can);
  }

  async function ensureManuscript(force = false) {
    if (!state.book && !state.job) {
      els.manuscriptPanel.hidden = true;
      return;
    }
    els.manuscriptPanel.hidden = false;
    const key = manuscriptSourceKey();
    if (!force && state.ms.key === key) return;

    state.ms.key = key;
    state.ms.data = null;
    state.ms.chapters = [];
    state.ms.timed = [];
    state.ms.spans = [];
    state.ms.sections = new Map();
    state.ms.current = -1;
    state.ms.text = '';
    state.ms.renderBudget = 200000;
    state.ms.renderedChars = 0;
    state.ms.renderedUpTo = 0;
    els.manuscriptTime.textContent = '';
    els.manuscriptMore.hidden = true;
    els.manuscriptBody.replaceChildren(
      h('div', { class: 'manuscript-empty' }, h('div', { class: 'sk w-80' }), h('div', { class: 'sk w-60 sk-gap' }))
    );

    try {
      const data = await loadManuscriptData(key);
      if (!data || state.ms.key !== key) return;
      const prepared = prepareManuscript(data);
      state.ms.data = prepared;
      state.ms.chapters = prepared.chapters;
      state.ms.timed = prepared.timed;
      state.ms.text = prepared.chapters.map((chapter) => chapter.text).join('\n\n');
      const visible = state.job
        ? prepared.chapters.length > 0
        : prepared.chapters.some((chapter) => state.selected.has(chapter.index));
      if (!visible) {
        els.manuscriptBody.replaceChildren(
          h('p', {
            class: 'manuscript-empty',
            text: state.job ? 'No chapters were generated for this job.' : 'Select chapters to preview their text.'
          })
        );
        updateManuscriptNote();
        updateManuscriptJumpable();
        return;
      }
      els.manuscriptBody.replaceChildren();
      renderMoreManuscript();
      updateManuscriptNote();
      updateManuscriptJumpable();
    } catch (error) {
      if (state.ms.key !== key) return;
      els.manuscriptBody.replaceChildren(h('p', { class: 'manuscript-empty', text: error.message }));
    }
  }

  function renderChapterSection(chapter) {
    const section = h('section', {
      class: 'manuscript-chapter',
      dataset: { chapter: String(chapter.index) }
    });
    const spans = [];
    let local = 0;
    const wordRe = /[\p{L}\p{N}][\p{L}\p{N}'’\-]*/gu;
    const paragraphs = String(chapter.text || '')
      .split(/\n{2,}/)
      .map((paragraph) => paragraph.trim())
      .filter(Boolean);
    for (const paragraph of paragraphs) {
      const node = document.createElement('p');
      let last = 0;
      let match;
      wordRe.lastIndex = 0;
      while ((match = wordRe.exec(paragraph))) {
        if (match.index > last) node.append(paragraph.slice(last, match.index));
        const span = h(
          'span',
          { class: 'word', dataset: { token: String(chapter.tokenStart + local) } },
          match[0]
        );
        node.append(span);
        spans.push(span);
        local += 1;
        last = match.index + match[0].length;
      }
      if (last < paragraph.length) node.append(paragraph.slice(last));
      section.append(node);
    }
    return { section, spans, chars: String(chapter.text || '').length };
  }

  function insertManuscriptSection(section, index) {
    els.manuscriptBody.querySelector('.manuscript-empty')?.remove();
    const next = [...state.ms.sections.entries()]
      .filter(([key]) => key > index)
      .sort((a, b) => a[0] - b[0])[0]?.[1];
    if (next) els.manuscriptBody.insertBefore(section, next);
    else els.manuscriptBody.append(section);
  }

  function updateManuscriptMore() {
    const ms = state.ms;
    const more = ms.chapters.some(
      (chapter, index) =>
        index >= ms.renderedUpTo &&
        (state.job || state.selected.has(chapter.index)) &&
        !ms.sections.has(chapter.index)
    );
    els.manuscriptMore.hidden = !more;
    els.manuscriptMore.textContent = more ? 'Load more' : '';
  }

  function renderMoreManuscript() {
    const ms = state.ms;
    if (!ms.chapters.length) return;
    while (ms.renderedUpTo < ms.chapters.length) {
      if (ms.renderedChars >= ms.renderBudget && ms.sections.size) break;
      const chapter = ms.chapters[ms.renderedUpTo];
      ms.renderedUpTo += 1;
      if (!state.job && !state.selected.has(chapter.index)) continue;
      if (ms.sections.has(chapter.index)) continue;
      const { section, spans, chars } = renderChapterSection(chapter);
      insertManuscriptSection(section, chapter.index);
      ms.sections.set(chapter.index, section);
      ms.spans.push(...spans);
      ms.renderedChars += chars;
    }
    updateManuscriptMore();
    updateManuscriptJumpable();
  }

  function syncManuscriptSelection(focusIndex = null) {
    const ms = state.ms;
    if (!state.book || state.job || !ms.chapters.length) {
      ensureManuscript();
      return;
    }
    const wanted = ms.chapters.filter((chapter) => state.selected.has(chapter.index));
    if (!wanted.length) {
      for (const section of ms.sections.values()) section.remove();
      ms.sections.clear();
      ms.spans = [];
      ms.renderedChars = 0;
      els.manuscriptBody.replaceChildren(
        h('p', { class: 'manuscript-empty', text: 'Select chapters to preview their text.' })
      );
      updateManuscriptMore();
      updateManuscriptNote();
      updateManuscriptJumpable();
      return;
    }
    els.manuscriptBody.querySelector('.manuscript-empty')?.remove();
    for (const [index, section] of [...ms.sections]) {
      if (state.selected.has(index)) continue;
      const chapter = ms.chapters.find((item) => item.index === index);
      section.remove();
      ms.sections.delete(index);
      if (chapter) ms.renderedChars = Math.max(0, ms.renderedChars - String(chapter.text || '').length);
    }
    let missing = wanted.filter((chapter) => !ms.sections.has(chapter.index));
    if (focusIndex !== null) {
      missing = missing.filter((chapter) => chapter.index === focusIndex);
    }
    for (const chapter of missing) {
      if (focusIndex === null && ms.renderedChars >= ms.renderBudget && ms.sections.size) break;
      const { section, spans, chars } = renderChapterSection(chapter);
      insertManuscriptSection(section, chapter.index);
      ms.sections.set(chapter.index, section);
      ms.spans.push(...spans);
      ms.renderedChars += chars;
    }
    updateManuscriptMore();
    updateManuscriptNote();
    updateManuscriptJumpable();
  }

  function chapterForToken(token) {
    const chapters = state.ms.chapters;
    let low = 0;
    let high = chapters.length - 1;
    let found = null;
    while (low <= high) {
      const mid = (low + high) >> 1;
      if (chapters[mid].tokenStart <= token) {
        found = chapters[mid];
        low = mid + 1;
      } else {
        high = mid - 1;
      }
    }
    return found;
  }

  function timedChapterAt(time) {
    const timed = state.ms.timed;
    if (!timed.length) return null;
    let low = 0;
    let high = timed.length - 1;
    let found = timed[0];
    while (low <= high) {
      const mid = (low + high) >> 1;
      if (timed[mid].startSec <= time) {
        found = timed[mid];
        low = mid + 1;
      } else {
        high = mid - 1;
      }
    }
    return found;
  }

  let seekVersion = 0;

  function playCombinedAt(time) {
    const job = state.job;
    if (!job) return;
    const audio = els.resultAudio;
    const url = `/api/jobs/${job.id}/audio`;
    const version = (seekVersion += 1);
    const target = Math.max(0, Number(time) || 0);

    const apply = () => {
      if (version !== seekVersion) return;
      try {
        audio.currentTime = target;
      } catch {
        /* media may not be ready yet */
      }
      audio.hidden = false;
      audio.play().catch(() => {});
      setTimeout(() => {
        if (version !== seekVersion) return;
        if (audio.readyState >= 1 && Math.abs(audio.currentTime - target) > 0.6) {
          try {
            audio.currentTime = target;
          } catch {
            /* ignore */
          }
        }
      }, 250);
    };

    const sameSource = audio.getAttribute('src') === url;
    const needsReload = audio.dataset.mode !== 'combined' || !sameSource;
    audio.dataset.mode = 'combined';

    if (!needsReload && audio.readyState >= 1) {
      apply();
      return;
    }
    if (needsReload) {
      audio.pause();
      audio.src = url;
      audio.load();
    }

    const whenReady = () => {
      audio.removeEventListener('loadedmetadata', whenReady);
      audio.removeEventListener('canplay', whenReady);
      apply();
    };
    audio.addEventListener('loadedmetadata', whenReady);
    audio.addEventListener('canplay', whenReady);
    if (audio.readyState >= 1) whenReady();
  }

  function jumpToWord(token) {
    const chapter = chapterForToken(token);
    if (!state.job || !state.job.audio || !chapter || !chapter.times) return;
    const local = token - chapter.tokenStart;
    const time = chapter.startSec + (Number(chapter.times[local]) || 0);
    playCombinedAt(time);
    highlightManuscriptWord(token, true);
  }

  function highlightManuscriptWord(index, scroll) {
    const spans = state.ms.spans;
    const span = spans[index];
    if (!span) return;
    if (state.ms.current === index) {
      if (scroll) scrollManuscriptTo(span);
      return;
    }
    if (state.ms.current >= 0 && spans[state.ms.current]) spans[state.ms.current].classList.remove('is-speaking');
    state.ms.current = index;
    span.classList.add('is-speaking');
    if (scroll) scrollManuscriptTo(span);
  }

  function scrollManuscriptTo(span) {
    if (els.manuscriptPanel.hidden || readerValue('ab.autoScroll', '1') === '0') return;
    const body = els.manuscriptBody;
    const bodyRect = body.getBoundingClientRect();
    const spanRect = span.getBoundingClientRect();
    if (spanRect.top < bodyRect.top + 10 || spanRect.bottom > bodyRect.bottom - 10) {
      body.scrollTop += spanRect.top - bodyRect.top - body.clientHeight * 0.35;
    }
  }

  function clearManuscriptHighlight() {
    if (state.ms.current >= 0 && state.ms.spans[state.ms.current]) {
      state.ms.spans[state.ms.current].classList.remove('is-speaking');
    }
    state.ms.current = -1;
  }

  let highlightRaf = null;

  function startHighlightLoop() {
    if (highlightRaf) return;
    const tick = () => {
      highlightRaf = null;
      if (els.resultAudio.paused || els.resultAudio.ended) return;
      syncManuscriptToAudio();
      highlightRaf = requestAnimationFrame(tick);
    };
    highlightRaf = requestAnimationFrame(tick);
  }

  function stopHighlightLoop() {
    if (highlightRaf) {
      cancelAnimationFrame(highlightRaf);
      highlightRaf = null;
    }
  }

  function syncManuscriptToAudio() {
    const audio = els.resultAudio;
    if (audio.dataset.mode === 'combined' && state.job && state.job.audio && state.ms.timed.length) {
      const chapter = timedChapterAt(audio.currentTime);
      if (chapter && chapter.times) {
        const relative = audio.currentTime - chapter.startSec;
        if (relative < -0.4) {
          clearManuscriptHighlight();
        } else {
          const times = chapter.times;
          let low = 0;
          let high = times.length - 1;
          let index = 0;
          while (low <= high) {
            const mid = (low + high) >> 1;
            if (times[mid] <= relative) {
              index = mid;
              low = mid + 1;
            } else {
              high = mid - 1;
            }
          }
          highlightManuscriptWord(chapter.tokenStart + index, true);
        }
      } else {
        clearManuscriptHighlight();
      }
    } else if (audio.dataset.mode !== 'combined') {
      clearManuscriptHighlight();
    }
    const label = !audio.hidden && audio.currentTime ? fmtClock(audio.currentTime) : '';
    if (els.manuscriptTime.textContent !== label) els.manuscriptTime.textContent = label;
  }

  /* -------------------------------------------------------------- uploads */

  function chooseFile() {
    if (state.uploading) return;
    els.fileInput.value = '';
    els.fileInput.click();
  }

  function resetUploadUI() {
    els.drop.classList.remove('is-busy', 'is-over');
    els.uploadProgress.hidden = true;
    els.uploadBar.style.width = '0%';
    els.uploadBar.parentElement.classList.remove('is-idle');
  }

  function showUploadError(message) {
    els.uploadError.hidden = false;
    els.uploadError.textContent = message;
  }

  function uploadFile(file) {
    if (!file) return;
    if (state.uploading) return;
    const ext = (file.name.match(/\.([^.]+)$/) || [, ''])[1].toLowerCase();
    const supported = [
      'epub', 'azw3', 'azw', 'mobi', 'prc', 'pdb',
      'pdf', 'docx', 'odt', 'rtf', 'html', 'htm', 'xhtml', 'fb2',
      'txt', 'text', 'md', 'markdown'
    ];
    if (!supported.includes(ext)) {
      showUploadError(
        `Unsupported file type${ext ? ` “.${ext}”` : ''}. Use EPUB, AZW3/MOBI, PDF, DOCX, ODT, RTF, HTML, FB2, TXT or Markdown.`
      );
      return;
    }
    if (file.size > MAX_UPLOAD) {
      showUploadError(`This file is ${fmtBytes(file.size)}. The limit is 120 MB.`);
      return;
    }

    state.uploading = true;
    state.processing = { name: file.name, stage: `Uploading · 0%`, progress: 0 };
    els.uploadError.hidden = true;
    els.drop.classList.add('is-busy');
    els.drop.classList.remove('is-over');
    els.uploadProgress.hidden = false;
    els.uploadLabel.textContent = `Uploading ${file.name}…`;
    els.uploadBar.style.width = '0%';
    els.uploadBar.parentElement.classList.remove('is-idle');
    if (state.view === 'library') renderLibrary();
    updateGenerateState();

    const xhr = new XMLHttpRequest();
    xhr.open('POST', `/api/books?name=${encodeURIComponent(file.name)}`);
    xhr.setRequestHeader('Content-Type', file.type || 'application/octet-stream');
    xhr.responseType = 'text';

    xhr.upload.onprogress = (event) => {
      if (!event.lengthComputable) return;
      const pct = Math.min(100, Math.round((event.loaded / event.total) * 100));
      els.uploadBar.style.width = `${pct}%`;
      els.uploadLabel.textContent =
        pct >= 100 ? 'Reading the book and detecting chapters…' : `Uploading ${file.name} · ${pct}%`;
      if (state.processing) {
        state.processing.progress = pct;
        state.processing.stage = pct >= 100 ? 'Reading chapters…' : `Uploading · ${pct}%`;
        if (state.view === 'library') renderLibraryThrottled();
      }
    };

    xhr.onload = () => {
      state.uploading = false;
      state.processing = null;
      els.drop.classList.remove('is-busy');
      if (state.view === 'library') renderLibrary();
      let data = null;
      try {
        data = JSON.parse(xhr.responseText);
      } catch {
        data = null;
      }
      if (xhr.status >= 200 && xhr.status < 300 && data && data.bookId) {
        resetUploadUI();
        finishUpload(data);
      } else {
        resetUploadUI();
        const message = (data && data.error) || `Upload failed (${xhr.status}).`;
        showUploadError(message);
        toast('Could not read that book', message, 'block');
        updateGenerateState();
      }
    };

    xhr.onerror = () => {
      state.uploading = false;
      state.processing = null;
      resetUploadUI();
      if (state.view === 'library') renderLibrary();
      showUploadError('The upload did not reach the local server.');
      toast('Upload failed', 'Is the server still running?', 'block');
      updateGenerateState();
    };

    xhr.send(file);
  }

  function finishUpload(data) {
    state.processing = null;
    state.book = data;
    pdfDocuments.clear();
    pageCanvases.clear();
    pageCanvasJobs.clear();
    const contentChapters = data.chapters.filter((chapter) => !chapter.frontMatter);
    state.selected = new Set((contentChapters.length ? contentChapters : data.chapters).map((c) => c.index));
    state.job = null;
    state.jobBookId = null;
    state.resultOnly = false;
    state.ms.key = '';
    state.ms.chapters = [];
    state.ms.timed = [];
    state.ms.spans = [];
    state.ms.text = '';
    state.ms.current = -1;
    closeSource();
    stopTick();
    els.resultAudio.pause();
    els.resultAudio.removeAttribute('src');
    els.resultAudio.dataset.job = '';
    els.resultAudio.dataset.mode = '';
    els.resultAudio.hidden = true;
    els.resultAudio.load();
    els.fileInput.value = '';
    renderBook();
    renderNewView();
    renderEstimate();
    updateGenerateState();
    toast('Book ready', `${plural(data.chapters.length, 'chapter')} · ${fmtNum(data.totalChars)} characters`, 'done');
    for (const warning of (data.warnings || []).slice(0, 2)) toast('Note', warning, 'plan');
    els.viewer.scrollTop = 0;
  }

  /* ----------------------------------------------------------------- jobs */

  async function generate() {
    if (els.generate.disabled) return;
    if (!engineReady()) {
      toast('Kokoro is not ready yet', state.engine?.message || 'Wait for the model to load.', 'block');
      setView('settings');
      return;
    }
    if (state.ffmpeg === false) {
      toast('ffmpeg is missing', 'Install ffmpeg and restart the app.', 'block');
      return;
    }
    const chapters = [...state.selected].sort((a, b) => a - b);
    const payload = {
      bookId: state.book.bookId,
      chapters,
      voice: els.voiceName.value,
      speed: Number(els.speed.value) || 1
    };
    els.generate.disabled = true;
    state.processing = { name: state.book.title, stage: 'Starting generation…', progress: null };
    if (state.view === 'library') renderLibrary();
    try {
      const data = await api('/api/jobs', { method: 'POST', body: payload });
      state.processing = null;
      state.job = data.job;
      state.jobBookId = state.book.bookId;
      state.resultOnly = false;
      els.resultAudio.pause();
      els.resultAudio.hidden = true;
      closeSource();
      renderNewView();
      renderJobProgress();
      updateChapterStates(state.job);
      connectSSE(data.job.id);
      startTick();
      updateGenerateState();
      loadLibrary();
      els.jobPanel.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    } catch (error) {
      state.processing = null;
      if (state.view === 'library') renderLibrary();
      toast('Could not start', error.message, 'block');
      if (error.status === 503) setView('settings');
      updateGenerateState();
    }
  }

  function connectSSE(id) {
    closeSource();
    const source = new EventSource(`/api/jobs/${id}/events`);
    state.jobSource = source;
    source.onmessage = (event) => {
      let job;
      try {
        job = JSON.parse(event.data);
      } catch {
        return;
      }
      handleJobUpdate(job);
    };
    source.onerror = () => {
      if (state.job && FINAL.has(state.job.status)) closeSource();
    };
  }

  function closeSource() {
    if (state.jobSource) {
      state.jobSource.close();
      state.jobSource = null;
    }
  }

  function handleJobUpdate(job) {
    const before = state.job?.status;
    state.job = job;
    const rowIndex = state.library.findIndex((item) => item.id === job.id);
    if (rowIndex >= 0) state.library[rowIndex] = job;
    else state.library.unshift(job);
    if (state.view === 'library') renderLibrary();
    renderRailRecent();
    renderNewView();
    renderJobProgress();
    if (job.id === state.job?.id) updateChapterStates(job);
    if (FINAL.has(job.status)) {
      closeSource();
      stopTick();
      renderResult();
      if (before !== job.status) {
        if (job.status === 'done') {
          toast('Audiobook ready', job.title, 'done');
          requestAnimationFrame(() => els.manuscriptPanel.scrollIntoView({ behavior: 'smooth', block: 'start' }));
        } else if (job.status === 'error') {
          toast('Generation failed', job.error || 'Kokoro returned an error.', 'block');
        } else if (job.status === 'cancelled') {
          toast('Generation cancelled', '', 'plan');
        }
      }
      loadLibrary();
      updateGenerateState();
      renderEstimate();
    }
  }

  function renderJobChapters(job) {
    const active = isActive(job);
    const done = job.chapters.filter((chapter) => chapter.status === 'done');
    const show = job.status !== 'done' && (active || done.length > 0);
    els.jobReady.hidden = !show;
    if (!show) {
      els.jobReadyList.replaceChildren();
      return;
    }
    els.jobReadyCount.textContent = `${fmtNum(done.length)} of ${fmtNum(job.chapters.length)} ready`;

    const rows = job.chapters.map((chapter) => {
      const ready = chapter.status === 'done';
      const label =
        chapter.status === 'running'
          ? 'Generating…'
          : chapter.status === 'queued'
            ? 'Queued'
            : chapter.status === 'error'
              ? 'Failed'
              : chapter.status === 'skipped'
                ? 'Not selected'
                : ready
                  ? 'Ready'
                  : 'Waiting';

      const play = ready
        ? h('button', {
            class: 'icon-btn row-play',
            type: 'button',
            'aria-label': `Play ${chapter.title}`,
            dataset: { play: String(chapter.index) }
          }, h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' }, h('path', { d: 'M8 5v14l11-7z', fill: 'currentColor', stroke: 'none' })))
        : h('span', { class: 'job-ready-dot', 'aria-hidden': 'true' });
      const download = ready
        ? h('a', {
            class: 'icon-btn',
            href: `/api/jobs/${job.id}/chapter/${chapter.index}`,
            download: '',
            'aria-label': `Download ${chapter.title}`,
            title: 'Download chapter'
          }, h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' }, h('path', { d: 'M12 4v11' }), h('path', { d: 'm7 10 5 5 5-5' }), h('path', { d: 'M4 19h16' })))
        : null;

      return h('div', {
        class: ready ? 'row' : 'row is-pending',
        dataset: { row: String(chapter.index) }
      },
        play,
        h('div', { class: 'row-main' },
          h('span', { class: 'row-title', text: chapter.title }),
          h('span', {
            class: 'row-sub',
            text: ready ? `${fmtDur(chapter.durationSec)} · ${fmtBytes(chapter.bytes)}` : label
          })
        ),
        h('span', { class: 'row-end' },
          ready ? h('span', { class: 'tag', text: 'MP3' }) : null,
          download
        )
      );
    });
    els.jobReadyList.replaceChildren(...rows);

    if (els.jobReadyList.dataset.bound !== '1') {
      els.jobReadyList.dataset.bound = '1';
      els.jobReadyList.addEventListener('click', (event) => {
        const button = event.target.closest('[data-play]');
        if (!button || !state.job) return;
        const index = Number(button.dataset.play);
        els.resultAudio.dataset.mode = 'chapter';
        els.resultAudio.src = `/api/jobs/${state.job.id}/chapter/${index}`;
        els.resultAudio.hidden = false;
        els.resultAudio.play().catch(() => {});
        clearManuscriptHighlight();
        els.manuscriptTime.textContent = '';
        for (const row of $$('.job-ready-list .row')) row.classList.remove('is-selected');
        button.closest('.row')?.classList.add('is-selected');
      });
    }
  }

  function renderJobProgress() {
    const job = state.job;
    if (!job) return;
    const labels = {
      queued: ['st-plan', 'Queued'],
      running: ['st-run', 'Generating'],
      done: ['st-done', 'Done'],
      error: ['st-block', 'Failed'],
      cancelled: ['st-dim', 'Cancelled'],
      interrupted: ['st-block', 'Interrupted']
    };
    const [cls, label] = labels[job.status] || ['st-run', 'Working'];
    els.jobStatus.className = `status ${cls}`;
    els.jobStatus.innerHTML = `<i></i>${label}`;

    els.jobCount.textContent = job.totalRequests
      ? `${fmtNum(job.completedRequests)} of ${fmtNum(job.totalRequests)} parts`
      : '';

    const pct = job.totalRequests ? Math.min(100, Math.round((job.completedRequests / job.totalRequests) * 100)) : 0;
    els.jobBar.style.width = `${job.status === 'done' ? 100 : pct}%`;
    els.jobBar.parentElement.classList.toggle('is-idle', pct === 0 && job.status === 'queued');

    const current = job.chapters.find((c) => c.status === 'running');
    if (current) {
      els.jobChapter.textContent = `${current.title} · part ${Math.min(current.completed + 1, current.requests)} of ${current.requests}`;
    } else if (job.status === 'done') {
      els.jobChapter.textContent = `${job.chapters.filter((c) => c.status === 'done').length} chapters produced`;
    } else {
      els.jobChapter.textContent = job.message || '';
    }

    els.jobMessage.textContent = job.message || '';
    els.jobError.hidden = !(job.status === 'error' || job.status === 'interrupted');
    els.jobErrorText.textContent = job.error || job.message || '';
    els.cancelBtn.hidden = !isActive(job);
    els.cancelBtn.disabled = !isActive(job);
    renderJobChapters(job);
    updateJobTime();
  }

  function updateJobTime() {
    const job = state.job;
    if (!job) return;
    const reading = jobReadingSeconds(job);
    const readingLabel = reading ? ` · Reading ${fmtDur(reading)}` : '';
    if (ACTIVE.has(job.status)) {
      const elapsed = job.startedAt ? (Date.now() - job.startedAt) / 1000 : 0;
      const remaining = Math.max(0, job.totalRequests - job.completedRequests);
      const eta = job.completedRequests > 0 ? (elapsed / job.completedRequests) * remaining : null;
      els.jobTime.textContent = `Processing ${fmtClock(elapsed)} elapsed${eta !== null ? ` · ~${fmtDur(eta)} left` : ''}${readingLabel}`;
    } else if (job.finishedAt) {
      const processing = job.startedAt ? (job.finishedAt - job.startedAt) / 1000 : 0;
      els.jobTime.textContent = processing
        ? `Processed in ${fmtClock(processing)}${readingLabel}`
        : `Finished ${fmtDate(job.finishedAt, true)}${readingLabel}`;
    } else {
      els.jobTime.textContent = readingLabel.replace(/^ · /, '');
    }
  }

  let jobRefreshBusy = false;
  async function refreshActiveJob() {
    const job = state.job;
    if (jobRefreshBusy || !job || !isActive(job)) return;
    jobRefreshBusy = true;
    try {
      const data = await api(`/api/jobs/${job.id}`);
      if (state.job && state.job.id === job.id && data.job) handleJobUpdate(data.job);
    } catch {
      /* keep the last known state */
    } finally {
      jobRefreshBusy = false;
    }
  }

  function startTick() {
    if (state.tick) return;
    let ticks = 0;
    state.tick = setInterval(() => {
      updateJobTime();
      ticks += 1;
      if (ticks % 2 === 0) refreshActiveJob();
    }, 1000);
  }

  function stopTick() {
    if (state.tick) {
      clearInterval(state.tick);
      state.tick = null;
    }
  }

  async function cancelJob() {
    if (!state.job || !isActive(state.job)) return;
    els.cancelBtn.disabled = true;
    try {
      const data = await api(`/api/jobs/${state.job.id}/cancel`, { method: 'POST' });
      handleJobUpdate(data.job);
    } catch (error) {
      toast('Could not cancel', error.message, 'block');
      els.cancelBtn.disabled = false;
    }
  }

  /* --------------------------------------------------------------- result */

  function renderResult() {
    const job = state.job;
    if (!job || job.status !== 'done' || !job.audio) return;
    const done = job.chapters.filter((c) => c.status === 'done');
    const seconds = done.reduce((sum, c) => sum + (c.durationSec || 0), 0);
    const speed = Number(job.speed) || 1;
    const speedLabel = Math.abs(speed - 1) > 0.001 ? ` · ${speed.toFixed(1)}×` : '';
    const processing = job.startedAt && job.finishedAt ? (job.finishedAt - job.startedAt) / 1000 : 0;
    els.resultSub.textContent = [
      job.title,
      `${voiceShort(job.voice)}${speedLabel}`,
      plural(done.length, 'chapter'),
      `≈ ${fmtDur(seconds)} reading`,
      processing ? `processed in ${fmtClock(processing)}` : null,
      `${fmtNum(job.charsUsed || job.chars)} characters synthesized`
    ].filter(Boolean).join(' · ');

    els.dlMp3.href = `/api/jobs/${job.id}/audio`;
    els.dlZip.href = `/api/jobs/${job.id}/zip`;
    els.dlZip.hidden = !job.zip;

    if (els.resultAudio.dataset.job !== job.id) {
      els.resultAudio.pause();
      els.resultAudio.dataset.job = job.id;
      els.resultAudio.dataset.mode = 'combined';
      els.resultAudio.src = `/api/jobs/${job.id}/audio`;
      els.resultAudio.load();
      if (readerValue('ab.resume', '1') !== '0') {
        const saved = Number(localStorage.getItem(`ab.resume.${job.id}`)) || 0;
        if (saved > 3) {
          els.resultAudio.addEventListener(
            'loadedmetadata',
            () => {
              if (Number.isFinite(els.resultAudio.duration) && saved < els.resultAudio.duration - 5) {
                els.resultAudio.currentTime = saved;
              }
            },
            { once: true }
          );
        }
      }
    }
    els.resultAudio.hidden = false;

    const rows = done.map((chapter) => {
      const play = h('button', {
        class: 'icon-btn row-play',
        type: 'button',
        'aria-label': `Play ${chapter.title}`,
        dataset: { play: String(chapter.index) }
      }, h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' }, h('path', { d: 'M8 5v14l11-7z', fill: 'currentColor', stroke: 'none' })));

      const download = h('a', {
        class: 'icon-btn',
        href: `/api/jobs/${job.id}/chapter/${chapter.index}`,
        download: '',
        'aria-label': `Download ${chapter.title}`,
        title: 'Download chapter'
      }, h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' }, h('path', { d: 'M12 4v11' }), h('path', { d: 'm7 10 5 5 5-5' }), h('path', { d: 'M4 19h16' })));

      return h('div', { class: 'row', dataset: { row: String(chapter.index) } },
        play,
        h('div', { class: 'row-main' },
          h('span', { class: 'row-title', text: chapter.title }),
          h('span', { class: 'row-sub', text: `${fmtDur(chapter.durationSec)} · ${fmtBytes(chapter.bytes)}` })
        ),
        h('span', { class: 'row-end' }, h('span', { class: 'tag', text: 'MP3' }), download)
      );
    });
    els.resultChapters.replaceChildren(...rows);

    if (els.resultChapters.dataset.bound !== '1') {
      els.resultChapters.dataset.bound = '1';
      els.resultChapters.addEventListener('click', (event) => {
        const button = event.target.closest('[data-play]');
        if (!button || !state.job) return;
        const index = Number(button.dataset.play);
        els.resultAudio.dataset.mode = 'chapter';
        els.resultAudio.src = `/api/jobs/${state.job.id}/chapter/${index}`;
        els.resultAudio.hidden = false;
        els.resultAudio.play().catch(() => {});
        clearManuscriptHighlight();
        els.manuscriptTime.textContent = '';
        for (const row of $$('.result-list .row', els.resultChapters)) row.classList.remove('is-selected');
        button.closest('.row')?.classList.add('is-selected');
      });
      els.resultAudio.addEventListener('ended', () => {
        for (const row of $$('.result-list .row', els.resultChapters)) row.classList.remove('is-selected');
      });
    }
  }

  /* --------------------------------------------------------------- render */

  function renderNewView() {
    const hasBook = Boolean(state.book);
    const hasJob = Boolean(state.job);
    const done = hasJob && state.job.status === 'done' && state.job.audio;
    const showBook = hasBook && !state.resultOnly && !hasJob;

    els.emptyArea.hidden = hasBook || hasJob;
    els.bookArea.hidden = !showBook;
    els.jobPanel.hidden = !(hasJob && !done);
    els.resultPanel.hidden = !done;
    els.newReset.hidden = !hasJob;
    els.jobStage.classList.toggle('with-queue', hasJob && !done);

    const hasText = hasBook || hasJob;
    els.manuscriptPanel.hidden = !hasText;
    if (hasText) ensureManuscript();
    if (!done && els.resultAudio.dataset.mode !== 'chapter') els.resultAudio.hidden = true;

    if (done) renderResult();
    updateGenerateState();
  }

  /* -------------------------------------------------------------- library */

  async function loadLibrary() {
    if (state.libraryBusy) return;
    state.libraryBusy = true;
    try {
      const data = await api('/api/jobs');
      state.library = data.jobs || [];
    } catch {
      state.library = state.library || [];
    } finally {
      state.libraryBusy = false;
    }
    renderRailRecent();
    renderLibrary();
  }

  function startLibraryPoll() {
    setInterval(() => {
      if (state.library.some((job) => isActive(job)) || state.processing) loadLibrary();
    }, 3000);
  }

  function jobStatusInfo(job) {
    if (job.status === 'running' || job.status === 'queued') {
      const total = job.totalRequests || 0;
      const done = job.completedRequests || 0;
      return { cls: 'st-run', text: total ? `Processing · ${done}/${total} parts` : 'Processing' };
    }
    if (job.status === 'done') return { cls: 'st-done', text: 'Done' };
    if (job.status === 'cancelled') return { cls: 'st-dim', text: 'Cancelled' };
    if (job.status === 'interrupted') return { cls: 'st-block', text: 'Interrupted' };
    return { cls: 'st-block', text: 'Failed' };
  }

  function jobLength(job) {
    const chapters = job.chapters.filter((c) => c.status === 'done' || c.status === 'queued' || c.status === 'running');
    return chapters.reduce((sum, c) => sum + (c.durationSec || 0), 0);
  }

  function jobReadingSeconds(job) {
    return (job.chapters || []).reduce((sum, chapter) => sum + (Number(chapter.durationSec) || 0), 0);
  }

  function renderRailRecent() {
    const recent = state.library.slice(0, 4);
    if (!recent.length) {
      els.railRecent.replaceChildren(h('span', { class: 'recent-empty', text: 'Nothing yet' }));
      return;
    }
    els.railRecent.replaceChildren(
      ...recent.map((job) => {
        const button = h('button', { class: 'rail-item', type: 'button', title: job.title, 'aria-label': job.title },
          h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' },
            h('path', { d: 'M4 5a2 2 0 0 1 2-2h11a1 1 0 0 1 1 1v16H6a2 2 0 0 1-2-2z' }),
            h('path', { d: 'M4 17h14' })
          ),
          h('span', { text: job.title })
        );
        button.addEventListener('click', () => openJob(job));
        return button;
      })
    );
  }

  let libraryRenderAt = 0;
  function renderLibraryThrottled() {
    const now = Date.now();
    if (now - libraryRenderAt < 200) return;
    libraryRenderAt = now;
    renderLibrary();
  }

  function renderLibrary() {
    const query = state.libQuery.trim().toLowerCase();
    const jobs = state.library
      .filter((job) => !query || `${job.title} ${job.voice} ${job.status}`.toLowerCase().includes(query))
      .sort((a, b) => {
        if (state.libSort === 'oldest') return a.createdAt - b.createdAt;
        if (state.libSort === 'title') return String(a.title).localeCompare(String(b.title));
        if (state.libSort === 'status') return String(a.status).localeCompare(String(b.status));
        return b.createdAt - a.createdAt;
      });
    const processing = state.processing;
    els.libCount.textContent = String(jobs.length + (processing ? 1 : 0));
    els.libEmpty.hidden = state.library.length > 0 || Boolean(processing);
    els.libWrap.hidden = jobs.length === 0 && !processing && !query;

    const processingRow = processing
      ? h('tr', { class: 'is-processing' },
          h('td', {},
            h('div', { class: 'lib-title-cell' },
              h('span', { class: 'cell-title', text: processing.name }),
              h('span', { class: 'cell-sub', text: processing.stage || 'Processing…' })
            )
          ),
          h('td', { text: '—' }),
          h('td', { class: 'num', text: '—' }),
          h('td', { class: 'num', text: '—' }),
          h('td', { text: 'Now' }),
          h('td', {}, statusNode({ label: processing.progress != null ? `Processing · ${processing.progress}%` : 'Processing', cls: 'st-run' })),
          h('td', { class: 'cell-actions' })
        )
      : null;

    els.libBody.replaceChildren(
      ...(processingRow ? [processingRow] : []),
      ...jobs.map((job) => {
        const info = jobStatusInfo(job);
        const done = job.chapters.filter((c) => c.status === 'done').length;
        const selected = job.chapters.filter((c) => c.status !== 'skipped').length;
        const active = isActive(job);

        const open = h('button', { class: 'btn ghost sm', type: 'button', text: 'Open' });
        open.addEventListener('click', () => openJob(job));

        const actions = [open];
        if (job.audio) {
          actions.push(
            h('a', {
              class: 'icon-btn',
              href: `/api/jobs/${job.id}/audio`,
              download: '',
              title: 'Download full book MP3',
              'aria-label': `Download ${job.title}`
            }, h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' },
              h('path', { d: 'M12 4v11' }), h('path', { d: 'm7 10 5 5 5-5' }), h('path', { d: 'M4 19h16' })
            ))
          );
        }
        if (!active) {
          const remove = h('button', { class: 'icon-btn', type: 'button', title: 'Remove', 'aria-label': `Remove ${job.title}` },
            h('svg', { class: 'ico', viewBox: '0 0 24 24', 'aria-hidden': 'true' },
              h('path', { d: 'M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13' })
            )
          );
          remove.addEventListener('click', () => removeJob(job));
          actions.push(remove);
        }

        return h('tr', {},
          h('td', {},
            h('div', { class: 'lib-title-cell' },
              h('span', { class: 'cell-title', text: job.title }),
              h('span', {
                class: 'cell-sub',
                text: active ? job.message || 'Processing…' : `${job.format || 'Book'} · ${fmtNum(job.chars)} characters`
              })
            )
          ),
          h('td', { text: `${voiceShort(job.voice)}${job.speed && Math.abs(Number(job.speed) - 1) > 0.001 ? ` · ${Number(job.speed).toFixed(1)}×` : ''}` }),
          h('td', { class: 'num', text: `${done} / ${selected}` }),
          h('td', { class: 'num', text: `≈ ${fmtDur(jobLength(job))}` }),
          h('td', { text: fmtDate(job.createdAt) }),
          h('td', {}, statusNode({ label: info.text, cls: info.cls })),
          h('td', { class: 'cell-actions' }, h('div', { class: 'lib-actions' }, ...actions))
        );
      })
    );
    if (!jobs.length && query && !processing) {
      els.libBody.append(
        h('tr', {}, h('td', { colspan: '7', class: 'hint', text: `No audiobooks match “${state.libQuery.trim()}”.` }))
      );
    }
  }

  function openJob(job) {
    closeSource();
    stopTick();
    state.job = job;
    state.book = null;
    state.selected.clear();
    state.jobBookId = null;
    state.resultOnly = true;
    state.ms.key = '';
    setView('new');
    renderNewView();
    renderJobProgress();
    renderResult();
    if (isActive(job)) {
      connectSSE(job.id);
      startTick();
    }
  }

  async function removeJob(job) {
    const ok = await askConfirm({
      title: 'Remove audiobook?',
      text: `“${job.title}” and its generated audio will be deleted from this computer. This cannot be undone.`,
      label: 'Remove'
    });
    if (!ok) return;
    try {
      await api(`/api/jobs/${job.id}`, { method: 'DELETE' });
      if (state.job && state.job.id === job.id) {
        state.job = null;
        state.resultOnly = false;
        renderNewView();
      }
      toast('Audiobook removed', job.title, 'done');
      await loadLibrary();
    } catch (error) {
      toast('Could not remove', error.message, 'block');
    }
  }

  function resetNew() {
    closeSource();
    stopTick();
    state.job = null;
    state.jobBookId = null;
    state.book = null;
    state.selected.clear();
    state.resultOnly = false;
    state.uploading = false;
    state.ms.key = '';
    state.ms.chapters = [];
    state.ms.timed = [];
    state.ms.spans = [];
    state.ms.text = '';
    resetUploadUI();
    els.uploadError.hidden = true;
    els.fileInput.value = '';
    els.resultAudio.pause();
    els.resultAudio.removeAttribute('src');
    els.resultAudio.dataset.job = '';
    els.resultAudio.dataset.mode = '';
    els.resultAudio.load();
    setView('new');
    renderNewView();
  }

  /* ---------------------------------------------------------------- misc */

  function bind() {
    Object.assign(els, {
      win: $('#win'),
      viewer: $('#viewer'),
      crumb: $('#crumb'),
      themeToggle: $('#theme-toggle'),
      railToggle: $('#rail-toggle'),
      railRecent: $('#rail-recent'),
      libCount: $('#lib-count'),
      engineNotice: $('#engine-notice'),
      engineNoticeText: $('#engine-notice-text'),
      emptyArea: $('#empty-area'),
      bookArea: $('#book-area'),
      drop: $('#drop'),
      fileInput: $('#file-input'),
      uploadProgress: $('#upload-progress'),
      uploadBar: $('#upload-bar'),
      uploadLabel: $('#upload-label'),
      uploadError: $('#upload-error'),
      bookCover: $('#book-cover'),
      bookTitle: $('#book-title'),
      bookMeta: $('#book-meta'),
      bookTags: $('#book-tags'),
      chapterBody: $('#chapter-body'),
      chapterSub: $('#chapter-sub'),
      selectAll: $('#select-all'),
      selectAllBtn: $('#select-all-btn'),
      voiceModel: $('#voice-model'),
      voiceDownload: $('#voice-download'),
      voiceDownloadNote: $('#voice-download-note'),
      voiceDownloadBtn: $('#voice-download-btn'),
      modelHint: $('#model-hint'),
      voiceLocale: $('#voice-locale'),
      voiceName: $('#voice-name'),
      voicePreview: $('#voice-preview'),
      speed: $('#speed'),
      estimate: $('#estimate'),
      engineNote: $('#engine-note'),
      engineNoteText: $('#engine-note-text'),
      generate: $('#generate'),
      generateHint: $('#generate-hint'),
      jobPanel: $('#job-panel'),
      jobStatus: $('#job-status'),
      jobCount: $('#job-count'),
      jobBar: $('#job-bar'),
      jobChapter: $('#job-chapter'),
      jobTime: $('#job-time'),
      jobMessage: $('#job-message'),
      jobError: $('#job-error'),
      jobErrorText: $('#job-error-text'),
      jobReady: $('#job-ready'),
      jobReadyCount: $('#job-ready-count'),
      jobReadyList: $('#job-ready-list'),
      cancelBtn: $('#cancel-btn'),
      manuscriptPanel: $('#manuscript-panel'),
      manuscriptNote: $('#manuscript-note'),
      manuscriptMore: $('#manuscript-more'),
      manuscriptTime: $('#manuscript-time'),
      manuscriptBody: $('#manuscript-body'),
      previewBtn: $('#preview-btn'),
      resultPanel: $('#result-panel'),
      resultSub: $('#result-sub'),
      resultAudio: $('#result-audio'),
      resultChapters: $('#result-chapters'),
      dlMp3: $('#dl-mp3'),
      dlZip: $('#dl-zip'),
      newReset: $('#new-reset'),
      libEmpty: $('#lib-empty'),
      libWrap: $('#lib-wrap'),
      libBody: $('#lib-body'),
      engineState: $('#engine-state'),
      engineKv: $('#engine-kv'),
      engineError: $('#engine-error'),
      engineErrorText: $('#engine-error-text'),
      settingsSaveState: $('#settings-save-state'),
      setChunk: $('#set-chunk'),
      setAlign: $('#set-align'),
      setUpdates: $('#set-updates'),
      setRetention: $('#set-retention'),
      setBudget: $('#set-budget'),
      setTheme: $('#set-theme'),
      setFont: $('#set-font'),
      setWidth: $('#set-width'),
      setAutoscroll: $('#set-autoscroll'),
      setResume: $('#set-resume'),
      storagePath: $('#storage-path'),
      storageKv: $('#storage-kv'),
      storageRefresh: $('#storage-refresh'),
      storageClearPreviews: $('#storage-clear-previews'),
      storageClearTemp: $('#storage-clear-temp'),
      storageClearFinished: $('#storage-clear-finished'),
      aboutKv: $('#about-kv'),
      jobStage: $('#job-stage'),
      libSearch: $('#lib-search'),
      libSort: $('#lib-sort'),
      engineLogs: $('#engine-logs'),
      engineLogText: $('#engine-log-text'),
      refreshEngine: $('#refresh-engine'),
      restartEngine: $('#restart-engine'),
      about: $('#about-dialog'),
      confirm: $('#confirm-dialog'),
      confirmTitle: $('#confirm-title'),
      confirmText: $('#confirm-text'),
      confirmYes: $('#confirm-yes'),
      toasts: $('#toasts')
    });

    document.addEventListener('click', (event) => {
      const trigger = event.target.closest('[data-view]');
      if (!trigger) return;
      if (trigger.dataset.view === 'new' && !state.book) {
        resetNew();
        return;
      }
      setView(trigger.dataset.view);
    });

    els.railToggle.addEventListener('click', () => {
      const collapsed = els.railToggle.dataset.state === 'collapsed';
      if (collapsed) {
        els.win.classList.add('rail-open');
        els.win.classList.remove('is-collapsed');
      } else {
        els.win.classList.remove('rail-open');
        els.win.classList.add('is-collapsed');
      }
      localStorage.setItem('ab.railOpen', collapsed ? '1' : '0');
      localStorage.setItem('ab.rail', collapsed ? '0' : '1');
      updateRailState();
    });

    els.themeToggle.addEventListener('click', () => {
      applyTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark');
    });

    $('#help-btn').addEventListener('click', () => els.about.showModal());
    els.about.addEventListener('click', (event) => {
      if (event.target === els.about || event.target.closest('[data-close-dialog]')) els.about.close();
    });

    els.confirm.addEventListener('click', (event) => {
      if (event.target === els.confirm) settleConfirm(false);
      const target = event.target.closest('[data-confirm]');
      if (target) settleConfirm(target.dataset.confirm === 'yes');
    });
    els.confirm.addEventListener('close', () => settleConfirm(false));

    els.drop.addEventListener('click', chooseFile);
    els.drop.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        chooseFile();
      }
    });
    els.drop.addEventListener('dragover', (event) => {
      event.preventDefault();
      els.drop.classList.add('is-over');
    });
    els.drop.addEventListener('dragleave', () => els.drop.classList.remove('is-over'));
    els.drop.addEventListener('drop', (event) => {
      event.preventDefault();
      els.drop.classList.remove('is-over');
      const file = event.dataTransfer?.files?.[0];
      if (file) uploadFile(file);
    });
    window.addEventListener('dragover', (event) => event.preventDefault());
    window.addEventListener('drop', (event) => event.preventDefault());
    els.fileInput.addEventListener('change', () => {
      const file = els.fileInput.files?.[0];
      if (file) uploadFile(file);
    });

    els.previewBtn.addEventListener('click', () => {
      ensureManuscript();
      els.manuscriptPanel.scrollIntoView({ behavior: 'smooth', block: 'start' });
    });

    els.manuscriptMore.addEventListener('click', () => {
      if (!state.ms.chapters.length) return;
      state.ms.renderBudget = state.ms.renderedChars + 200000;
      renderMoreManuscript();
    });

    let manuscriptDown = null;
    els.manuscriptBody.addEventListener('mousedown', (event) => {
      manuscriptDown = { x: event.clientX, y: event.clientY };
      if (els.manuscriptBody.classList.contains('is-jumpable')) event.preventDefault();
    });
    els.manuscriptBody.addEventListener('click', (event) => {
      const word = event.target.closest('.word');
      if (!word) return;
      // A mouse click that ended a text-selection drag should not jump.
      // Programmatic and keyboard clicks (detail === 0) have no drag.
      if (event.detail !== 0 && manuscriptDown) {
        if (Math.abs(event.clientX - manuscriptDown.x) > 4 || Math.abs(event.clientY - manuscriptDown.y) > 4) return;
      }
      if (!els.manuscriptBody.classList.contains('is-jumpable')) return;
      jumpToWord(Number(word.dataset.token));
    });

    els.resultAudio.addEventListener('play', startHighlightLoop);
    els.resultAudio.addEventListener('pause', () => {
      stopHighlightLoop();
      syncManuscriptToAudio();
    });
    els.resultAudio.addEventListener('seeking', syncManuscriptToAudio);
    els.resultAudio.addEventListener('seeked', syncManuscriptToAudio);
    els.resultAudio.addEventListener('timeupdate', syncManuscriptToAudio);
    let resumeSavedAt = 0;
    els.resultAudio.addEventListener('timeupdate', () => {
      if (
        readerValue('ab.resume', '1') === '0' ||
        !state.job ||
        els.resultAudio.dataset.mode !== 'combined' ||
        Date.now() - resumeSavedAt < 3000
      ) {
        return;
      }
      resumeSavedAt = Date.now();
      try {
        localStorage.setItem(`ab.resume.${state.job.id}`, String(els.resultAudio.currentTime));
      } catch {
        /* storage is optional */
      }
    });
    els.resultAudio.addEventListener('emptied', () => {
      stopHighlightLoop();
      clearManuscriptHighlight();
    });
    els.resultAudio.addEventListener('ended', () => {
      stopHighlightLoop();
      clearManuscriptHighlight();
      syncManuscriptToAudio();
    });

    $('#replace-btn').addEventListener('click', chooseFile);
    $('#remove-book').addEventListener('click', resetNew);
    els.newReset.addEventListener('click', resetNew);

    els.libSearch?.addEventListener('input', () => {
      state.libQuery = els.libSearch.value;
      renderLibrary();
    });
    els.libSort?.addEventListener('change', () => {
      state.libSort = els.libSort.value;
      renderLibrary();
    });

    for (const tab of $$('[data-settings-tab]')) {
      tab.addEventListener('click', () => {
        setSettingsTab(tab.dataset.settingsTab);
        if (tab.dataset.settingsTab === 'storage') loadStorage();
        if (tab.dataset.settingsTab === 'about') renderAbout();
      });
    }
    els.setChunk?.addEventListener('change', () => queueSettingsSave({ chunkChars: Number(els.setChunk.value) }));
    els.setAlign?.addEventListener('change', () => queueSettingsSave({ align: els.setAlign.checked }));
    els.setUpdates?.addEventListener('change', () => queueSettingsSave({ checkUpdates: els.setUpdates.checked }));
    els.setRetention?.addEventListener('change', () => queueSettingsSave({ retentionDays: Number(els.setRetention.value) }));
    els.setBudget?.addEventListener('change', () => queueSettingsSave({ storageBudgetGb: Number(els.setBudget.value) }));
    els.setTheme?.addEventListener('change', () => {
      applyTheme(els.setTheme.value);
      renderSettings();
    });
    els.setFont?.addEventListener('change', () => {
      localStorage.setItem('ab.readerFont', els.setFont.value);
      applyReaderPreferences();
    });
    els.setWidth?.addEventListener('change', () => {
      localStorage.setItem('ab.readerWidth', els.setWidth.value);
      applyReaderPreferences();
    });
    els.setAutoscroll?.addEventListener('change', () => localStorage.setItem('ab.autoScroll', els.setAutoscroll.checked ? '1' : '0'));
    els.setResume?.addEventListener('change', () => localStorage.setItem('ab.resume', els.setResume.checked ? '1' : '0'));
    els.storageRefresh?.addEventListener('click', loadStorage);
    els.storageClearPreviews?.addEventListener('click', async () => {
      try {
        const data = await api('/api/storage/previews', { method: 'POST' });
        for (const url of previewCache.values()) URL.revokeObjectURL(url);
        previewCache.clear();
        previewStarted.clear();
        toast('Voice previews cleared', `${fmtNum(data.removed)} cached files removed.`, 'done');
        loadStorage();
      } catch (error) {
        toast('Could not clear previews', error.message, 'block');
      }
    });
    els.storageClearTemp?.addEventListener('click', async () => {
      try {
        const data = await api('/api/storage/temp', { method: 'POST' });
        toast('Temporary audio cleared', `${fmtNum(data.removed)} files removed.`, 'done');
        loadStorage();
      } catch (error) {
        toast('Could not clear temporary audio', error.message, 'block');
      }
    });
    els.storageClearFinished?.addEventListener('click', async () => {
      const ok = await askConfirm({
        title: 'Delete finished jobs?',
        text: 'All finished, cancelled and failed audiobooks will be removed from this computer. Active jobs are kept.',
        label: 'Delete'
      });
      if (!ok) return;
      try {
        const data = await api('/api/storage/finished-jobs', { method: 'POST' });
        if (state.job && !isActive(state.job)) {
          closeSource();
          stopTick();
          state.job = null;
          state.resultOnly = false;
          renderNewView();
        }
        toast('Finished jobs deleted', `${fmtNum(data.removed)} job${data.removed === 1 ? '' : 's'} removed.`, 'done');
        await loadLibrary();
        loadStorage();
      } catch (error) {
        toast('Could not delete jobs', error.message, 'block');
      }
    });

    els.selectAll.addEventListener('change', () => {
      if (!state.book) return;
      if (els.selectAll.checked) state.book.chapters.forEach((c) => state.selected.add(c.index));
      else state.selected.clear();
      syncChapterCheckboxes();
      updateChapterSub();
      renderEstimate();
      updateGenerateState();
      syncManuscriptSelection();
    });

    els.selectAllBtn.addEventListener('click', () => {
      if (!state.book) return;
      const all = state.selected.size === state.book.chapters.length;
      state.selected.clear();
      if (!all) state.book.chapters.forEach((c) => state.selected.add(c.index));
      syncChapterCheckboxes();
      updateChapterSub();
      renderEstimate();
      updateGenerateState();
      syncManuscriptSelection();
    });

    els.chapterBody.addEventListener('change', (event) => {
      const checkbox = event.target.closest('input[data-chk]');
      if (!checkbox) return;
      const index = Number(checkbox.dataset.chk);
      if (checkbox.checked) state.selected.add(index);
      else state.selected.delete(index);
      updateChapterSub();
      renderEstimate();
      updateGenerateState();
      syncManuscriptSelection(index);
    });

    els.chapterBody.addEventListener('click', (event) => {
      const checkCell = event.target.closest('td.cell-check');
      if (checkCell) {
        const box = checkCell.querySelector('input[data-chk]');
        if (box && event.target !== box && !box.disabled) box.click();
        return;
      }
      const shot = event.target.closest('.page-shot');
      if (shot) {
        event.stopPropagation();
        openPageLightbox(Number(shot.dataset.page));
        return;
      }
      if (event.target.closest('input, button, a, label, select, textarea')) return;
      const row = event.target.closest('tr.chapter-row[data-chapter]');
      if (!row || !state.book) return;
      const chapter = state.book.chapters.find((item) => item.index === Number(row.dataset.chapter));
      if (!chapter || !chapter.pageStart || !chapter.pageEnd) return;
      togglePagePreview(row, chapter);
    });

    els.chapterBody.addEventListener('keydown', (event) => {
      const shot = event.target.closest('.page-shot');
      if (shot && (event.key === 'Enter' || event.key === ' ')) {
        event.preventDefault();
        openPageLightbox(Number(shot.dataset.page));
        return;
      }
      if (event.key !== 'Enter' && event.key !== ' ') return;
      if (event.target.closest('input, button, a, label, select, textarea')) return;
      const row = event.target.closest('tr.chapter-row[data-chapter]');
      if (!row || !state.book) return;
      const chapter = state.book.chapters.find((item) => item.index === Number(row.dataset.chapter));
      if (!chapter || !chapter.pageStart || !chapter.pageEnd) return;
      event.preventDefault();
      togglePagePreview(row, chapter);
    });

    document.addEventListener('keydown', (event) => {
      if (!pageLightbox || pageLightbox.overlay.hidden) return;
      if (event.key === 'Escape') {
        closePageLightbox();
        return;
      }
      if (event.target instanceof Element && event.target.closest('input, select, textarea')) return;
      if (event.key === 'ArrowLeft') {
        event.preventDefault();
        showLightboxPage(pageLightbox.page - 1);
      } else if (event.key === 'ArrowRight') {
        event.preventDefault();
        showLightboxPage(pageLightbox.page + 1);
      }
    });

    els.voiceModel.addEventListener('change', () => setModel(els.voiceModel.value));
    els.voiceDownloadBtn.addEventListener('click', downloadVoices);
    els.voiceLocale.addEventListener('change', () => {
      localStorage.setItem('ab.locale', els.voiceLocale.value);
      fillVoicesForLocale(els.voiceLocale.value);
      prefetchVoicePreviews(els.voiceLocale.value);
    });
    els.voiceName.addEventListener('change', () => {
      localStorage.setItem('ab.voice', els.voiceName.value);
      localStorage.setItem('ab.locale', els.voiceLocale.value);
      renderEstimate();
      updateGenerateState();
      loadVoicePreview(els.voiceName.value, Number(els.speed.value) || 1).catch(() => {});
    });

    function playPreview(url) {
      if (activePreviewAudio) activePreviewAudio.pause();
      activePreviewAudio = new Audio(url);
      activePreviewAudio.addEventListener('ended', () => {
        activePreviewAudio = null;
      }, { once: true });
      return activePreviewAudio.play().catch(() => {});
    }

    els.voicePreview.addEventListener('click', async () => {
      if (!engineReady()) {
        toast('Kokoro is not ready yet', state.engine?.message || 'Wait for the model to load.', 'block');
        return;
      }
      const voice = els.voiceName.value;
      if (!voice) return;
      const speed = Number(els.speed.value) || 1;
      const ready = previewCache.get(previewKey(voice, speed));
      const label = els.voicePreview.textContent;
      try {
        if (ready) {
          await playPreview(ready);
          return;
        }
        els.voicePreview.disabled = true;
        els.voicePreview.textContent = 'Loading…';
        const url = await loadVoicePreview(voice, speed);
        await playPreview(url);
      } catch (error) {
        toast('Could not preview voice', error.message, 'block');
      } finally {
        els.voicePreview.disabled = false;
        els.voicePreview.textContent = label;
      }
    });
    els.speed.addEventListener('change', () => {
      localStorage.setItem('ab.speed', els.speed.value);
      prefetchVoicePreviews(els.voiceLocale.value);
    });

    els.generate.addEventListener('click', generate);
    els.cancelBtn.addEventListener('click', cancelJob);

    els.refreshEngine.addEventListener('click', async () => {
      els.refreshEngine.disabled = true;
      try {
        await refreshEngine();
        await loadVoices(true);
        renderEnginePanel();
        toast(
          'Engine status refreshed',
          state.engine?.ready ? 'Kokoro is ready.' : state.engine?.message || 'Not ready yet.',
          state.engine?.ready ? 'done' : 'plan'
        );
      } finally {
        els.refreshEngine.disabled = false;
      }
    });

    els.restartEngine.addEventListener('click', async () => {
      if (isActive(state.job)) {
        toast('A generation is running', 'Cancel it before restarting the engine.', 'block');
        return;
      }
      els.restartEngine.disabled = true;
      toast('Restarting Kokoro', 'Reloading the model can take a few seconds.', 'run');
      try {
        const data = await api('/api/engine/restart', { method: 'POST' });
        state.engine = data.engine || state.engine;
        state.ffmpeg = Boolean(data.ffmpeg);
        updateEngineNotice();
        renderEnginePanel();
        updateGenerateState();
        clearTimeout(state.engineTimer);
        state.engineTimer = setTimeout(refreshEngine, 1500);
      } catch (error) {
        toast('Could not restart Kokoro', error.message, 'block');
      } finally {
        els.restartEngine.disabled = false;
      }
    });

    window.addEventListener('beforeunload', closeSource);
  }

  function syncChapterCheckboxes() {
    for (const checkbox of $$('#chapter-body input[data-chk]')) {
      checkbox.checked = state.selected.has(Number(checkbox.dataset.chk));
    }
  }

  async function init() {
    bind();
    initDesktopShell();
    applyReaderPreferences();

    applyTheme(localStorage.getItem('ab.theme') || 'dark');
    if (localStorage.getItem('ab.rail') === '1') els.win.classList.add('is-collapsed');
    if (localStorage.getItem('ab.railOpen') === '1') {
      els.win.classList.add('rail-open');
      els.win.classList.remove('is-collapsed');
    }
    updateRailState();
    window.matchMedia('(max-width: 900px)').addEventListener('change', updateRailState);
    if (localStorage.getItem('ab.speed')) els.speed.value = localStorage.getItem('ab.speed');

    populateModelControl();
    els.railRecent.replaceChildren(h('span', { class: 'recent-empty', text: 'Loading…' }));
    setView('new');
    renderEstimate();
    updateGenerateState();

    await loadSettings();
    loadVoices();
    loadLibrary();
    startLibraryPoll();
    refreshEngine();
    checkForUpdate();
    setInterval(checkForUpdate, 6 * 60 * 60 * 1000);

    // A small handle for debugging from the browser console / e2e checks.
    window.__ab = { state, uploadFile, generate, setView, openJob, checkForUpdate };
  }

  init();
})();
