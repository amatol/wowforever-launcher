// Forever Launcher UI. Everything privileged happens in Rust (src-tauri); this file only calls its commands.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

let state = null;      // snapshot from get_state
let draft = null;      // settings being edited in the drawer
let toastTimer = 0;
let clientStatus = null;
let updating = false;
let restoring = false;
let launcherUpdate = null;
let launcherUpdating = false;
let clientReady = true;
let setupReady = false;
let preparing = false;
let checksInfo = null;
let autoUpdateTried = false;
let autoPlayActive = false;
let autoPlayStarted = false;
let autoPlayLaunched = false;
let lastClientLogPercent = -1;
let accountAvatar = { email: null, dataUrl: null, pendingFor: null };

try {
  const savedLog = localStorage.getItem('foreverLauncherLog');
  if (savedLog) $('log').textContent = savedLog;
} catch (e) {
  console.debug('log restore:', e);
}

function toast(text) {
  const t = $('toast');
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 4500);
}

function log(line) {
  const pre = $('log');
  const time = new Date().toLocaleTimeString(lang);
  pre.textContent += `[${time}] ${line}\n`;
  // Журнал переживает перезапуск лаунчера, чтобы быстрые ошибки не терялись.
  try {
    localStorage.setItem('foreverLauncherLog', pre.textContent.slice(-200000));
  } catch (e) {
    console.debug('log save:', e);
  }
  pre.scrollTop = pre.scrollHeight;
}

function setStep(text, kind = '') {
  const s = $('step');
  s.textContent = text;
  s.className = 'step' + (kind ? ' ' + kind : '');
}

function formatBytes(bytes) {
  const units = ['Б', 'КиБ', 'МиБ', 'ГиБ', 'ТиБ'];
  let value = Number(bytes) || 0;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toFixed(index === 0 || value >= 10 ? 0 : 1)} ${units[index]}`;
}

function autoShow(text) {
  autoPlayActive = true;
  document.body.classList.add('autoplay-mode');
  $('autoplay').hidden = false;
  $('auto-progress').hidden = true;
  $('auto-bar').style.width = '0%';
  autoDetail(text);
}

function autoDetail(text) {
  if (autoPlayActive) $('auto-detail').textContent = text;
}

function autoProgress(percent) {
  if (!autoPlayActive) return;
  $('auto-progress').hidden = false;
  $('auto-bar').style.width = `${Math.max(0, Math.min(100, Number(percent) || 0))}%`;
}

function autoStop(showWindow = true) {
  autoPlayActive = false;
  autoPlayLaunched = false;
  invoke('cancel_quit').catch(() => {});
  $('autoplay').hidden = true;
  $('auto-progress').hidden = true;
  $('auto-bar').style.width = '0%';
  document.body.classList.remove('autoplay-mode');
  if (showWindow) invoke('show_launcher').catch(() => {});
}

async function maybeAutoPlay() {
  if (autoPlayStarted) return;
  autoPlayStarted = true;
  if (!state.autoplay || !state.email) return;

  autoShow(t('autoStarting'));

  // 1. Launcher update first. The helper restarts it with --play preserved.
  try {
    launcherUpdate = await invoke('launcher_update_status');
  } catch (e) {
    console.debug('launcher update:', e);
  }
  if (launcherUpdate && launcherUpdate.available && launcherUpdate.supported) {
    autoDetail(t('autoLauncherUpdate'));
    installLauncherUpdate();
    return;
  }

  try {
    // 2. Saved session: launcher/login also extends the 30-day token.
    const email = await invoke('refresh_session');
    if (!email) {
      autoStop();
      toast(t('sessionExpired'));
      await refresh();
      return;
    }

    // 3. hosts + CA. With --play it is acceptable to ask for one UAC prompt.
    const checks = await invoke('checks');
    if (!checks.hosts || !checks.certificate) {
      autoDetail(t('autoPreparing'));
      preparing = true;
      let repaired;
      try {
        repaired = await invoke('repair');
      } finally {
        preparing = false;
      }
      if (!repaired.hosts || !repaired.certificate) throw new Error(t('setupNeeded'));
    }

    // 4. Client update with the centered progress bar.
    autoDetail(t('autoCheckingClient'));
    let status = await invoke('client_status');
    if (!status.upToDate) {
      autoProgress(0);
      autoDetail(t('autoUpdatingClient'));
      updating = true;
      try {
        await invoke('update_client');
      } finally {
        updating = false;
      }
      status = await invoke('client_status');
      if (!status.upToDate) throw new Error(t('autoUpdateFailed'));
    }

    // 5. Launch and hide the launcher; the Rust process stays for the key patch.
    autoDetail(t('autoLaunching'));
    await invoke('play');
    autoPlayLaunched = true;
    autoDetail(t('autoRunning'));
    setTimeout(() => {
      if (autoPlayActive) invoke('hide_launcher').catch(() => {});
    }, 2500);

    // 6. Exit 60 seconds after the game was started (Rust timer survives a hidden window).
    invoke('schedule_quit', { seconds: 60 }).catch(() => {});
  } catch (e) {
    autoStop();
    toast(t('autoFailed', { e }));
    await refresh();
  }
}

async function refreshSetupChecks() {
  try {
    checksInfo = await invoke('checks');
    setupReady = !!(checksInfo.hosts && checksInfo.certificate);
  } catch (e) {
    checksInfo = null;
    setupReady = false;
    console.debug('checks:', e);
  }
  const el = $('system-state');
  if (el) {
    if (!checksInfo) {
      el.textContent = t('checks', { e: '—' });
      el.className = 'small ko';
      el.title = '';
    } else {
      el.textContent = `${t('serverAddressCheck')}: ${checksInfo.hosts ? '✓' : '✗'} · ${t('serverCertCheck')}: ${checksInfo.certificate ? '✓' : '✗'}`;
      el.className = 'small ' + (setupReady ? 'ok' : 'ko');
      el.title = `${checksInfo.hostsDetail}\n${checksInfo.certificateDetail}`;
    }
  }
  updatePlayButton();
  return setupReady;
}

async function refreshClientStatus() {
  if (!state || !state.gameFound) {
    clientReady = false;
    $('client-state').textContent = t('clientNotInstalled');
    $('client-notice').hidden = true;
    updatePlayButton();
    return;
  }
  try {
    clientStatus = await invoke('client_status');
    clientReady = clientStatus.upToDate;
    updatePlayButton();
    if (updating) return;
    if (clientStatus.upToDate) {
      $('client-state').textContent = t('clientUpToDate');
      $('client-notice').hidden = true;
    } else {
      $('client-state').textContent = t('clientUpdateAvailable', {
        files: clientStatus.changedFiles,
        size: formatBytes(clientStatus.changedBytes),
      });
      $('client-notice').textContent = t('clientNotice');
      $('client-notice').hidden = !setupReady;
    }
  } catch (e) {
    // Не блокируем игру только из-за недоступного манифеста: сервер мог
    // временно не ответить, а клиент при этом рабочий.
    $('client-state').textContent = t('updateError', { e });
    $('client-notice').hidden = true;
    updatePlayButton();
  }
}

async function refreshLauncherUpdate() {
  try {
    launcherUpdate = await invoke('launcher_update_status');
  } catch (e) {
    console.debug('launcher update:', e);
    $('launcher-update').hidden = true;
    return;
  }
  if (!launcherUpdate.available || !launcherUpdate.supported) {
    $('launcher-update').hidden = true;
    return;
  }
  $('launcher-update-detail').textContent = t('launcherUpdateDetail', {
    version: formatLauncherVersion(launcherUpdate.version),
    size: formatBytes(launcherUpdate.size),
  });
  $('launcher-update-btn').disabled = false;
  $('launcher-update-btn').textContent = t('launcherUpdateButton');
  $('launcher-update').hidden = false;
  // Update the launcher automatically on startup. This keeps old launchers
  // from re-downloading CASC indices with the slow legacy client check.
  if (!autoUpdateTried && !updating && !preparing) {
    autoUpdateTried = true;
    setTimeout(() => {
      if (!launcherUpdating && !updating && !preparing && !autoPlayLaunched && !state.playing) installLauncherUpdate();
    }, 1500);
  }
}

function handleLauncherUpdateEvent(payload) {
  if (['start', 'retry', 'verify', 'log', 'done', 'error'].includes(payload.kind) && payload.message) {
    log(payload.message);
  }
  if (['retry', 'verify', 'log'].includes(payload.kind)) {
    $('launcher-update-detail').textContent = payload.message || '';
    if (autoPlayActive) {
      autoProgress(payload.percent);
      autoDetail(payload.message || '');
    }
    return;
  }
  if (payload.kind === 'start') {
    $('launcher-update-detail').textContent = t('launcherUpdateDownloading');
    if (autoPlayActive) {
      autoProgress(0);
      autoDetail(t('launcherUpdateDownloading'));
    }
    return;
  }
  if (payload.kind === 'progress') {
    const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
    const detail = payload.message || t('launcherUpdateProgress', { percent: percent.toFixed(0) });
    $('launcher-update-detail').textContent = detail;
    if (autoPlayActive) { autoProgress(percent); autoDetail(detail); }
    return;
  }
  if (payload.kind === 'done') {
    $('launcher-update-detail').textContent = t('launcherUpdateDone');
    if (autoPlayActive) autoProgress(100);
    return;
  }
  if (payload.kind === 'error') {
    const message = t('launcherUpdateError', { e: payload.message });
    $('launcher-update-detail').textContent = message;
    toast(message);
    if (autoPlayActive) autoStop();
    launcherUpdating = false;
    updatePlayButton();
    $('launcher-update-btn').disabled = false;
    $('launcher-update-btn').textContent = t('launcherUpdateButton');
  }
}

async function installLauncherUpdate() {
  if (launcherUpdating || updating || preparing || autoPlayLaunched || state?.playing || !launcherUpdate) return;
  launcherUpdating = true;
  updatePlayButton();
  const btn = $('launcher-update-btn');
  btn.disabled = true;
  btn.textContent = t('working');
  $('launcher-update-detail').textContent = t('launcherUpdateDownloading');
  try {
    await invoke('install_launcher_update');
  } catch (e) {
    const message = t('launcherUpdateError', { e });
    log(message);
    $('launcher-update-detail').textContent = message;
    toast(message);
  } finally {
    launcherUpdating = false;
    updatePlayButton();
    btn.disabled = false;
    btn.textContent = t('launcherUpdateButton');
  }
}

function handleUpdateEvent(payload) {
  if (payload.kind === 'reuse') {
    $('update-progress').hidden = false;
    $('update-bar').style.width = `${Math.max(0, Math.min(100, Number(payload.percent) || 0))}%`;
    $('update-detail').textContent = payload.message || '';
    $('client-notice').textContent = payload.message || '';
    $('client-notice').hidden = false;
    if (autoPlayActive) autoDetail(payload.message || '');
    return;
  }
  const progressKey = 'clientProgress';
  const startKey = 'clientStarting';
  const doneKey = restoring ? 'clientRestored' : 'clientDone';
  if (payload.kind === 'start') {
    lastClientLogPercent = -1;
    const startDetail = payload.message || t(startKey);
    log(startDetail);
    $('update-progress').hidden = false;
    $('update-bar').style.width = '0%';
    $('update-detail').textContent = t(startKey);
    $('client-notice').textContent = t(startKey);
    $('client-notice').hidden = false;
    if (autoPlayActive) autoDetail(startDetail);
    return;
  }
  if (payload.kind === 'verify') {
    const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
    $('update-progress').hidden = false;
    $('update-bar').style.width = `${percent}%`;
    const detail = t('clientChecking', { percent: percent.toFixed(1) });
    $('update-detail').textContent = detail;
    $('client-notice').textContent = detail;
    $('client-notice').hidden = false;
    if (autoPlayActive) { autoProgress(percent); autoDetail(detail); }
    return;
  }
  if (payload.kind === 'retry') {
    const detail = payload.message || t(progressKey, { current: payload.current || 0, total: payload.total || 0, percent: Number(payload.percent || 0).toFixed(1) });
    log(detail);
    $('update-detail').textContent = detail;
    $('client-notice').textContent = detail;
    $('client-notice').hidden = false;
    if (autoPlayActive) autoDetail(detail);
    return;
  }
  if (payload.kind === 'log') {
    $('update-detail').textContent = payload.message || '';
    if (payload.message) log(payload.message);
    if (autoPlayActive) autoDetail(payload.message || '');
    return;
  }
  if (payload.kind === 'progress') {
    const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
    $('update-progress').hidden = false;
    $('update-bar').style.width = `${percent}%`;
    const file = payload.file ? ` · ${String(payload.file).split('/').pop()}` : '';
    const detail = t(progressKey, { current: payload.current, total: payload.total, percent: percent.toFixed(1) })
      + (payload.message ? ` · ${payload.message}` : file);
    if (percent >= lastClientLogPercent + 5) {
      lastClientLogPercent = percent;
      log(detail);
    }
    $('update-detail').textContent = detail;
    $('client-notice').textContent = detail;
    $('client-notice').hidden = false;
    if (autoPlayActive) { autoProgress(percent); autoDetail(detail); }
    return;
  }
  if (payload.kind === 'done') {
    restoring = false;
    log(t(doneKey));
    $('update-bar').style.width = '100%';
    $('update-detail').textContent = t(doneKey);
    $('client-notice').textContent = t(doneKey);
    $('client-notice').hidden = false;
    toast(t(doneKey));
    updating = false;
    updatePlayButton();
    refreshClientStatus();
    if (autoPlayActive) {
      autoProgress(100);
      autoDetail(t(doneKey));
    }
    return;
  }
  if (payload.kind === 'error') {
    const message = t('updateError', { e: payload.message });
    log(message);
    $('update-detail').textContent = message;
    $('client-notice').textContent = message;
    $('client-notice').hidden = false;
    toast(message);
    updating = false;
    updatePlayButton();
    if (autoPlayActive) autoDetail(message);
  }
}

async function installClient() {
  if (updating) return;
  updating = true;
  updatePlayButton();
  $('update-progress').hidden = false;
  $('update-bar').style.width = '0%';
  $('update-detail').textContent = t('clientStarting');
  try {
    await invoke('install_client');
    await refresh();
    refreshClientStatus();
    toast(t('clientDone'));
  } catch (e) {
    $('update-detail').textContent = t('updateError', { e });
    toast(t('updateError', { e }));
  } finally {
    updating = false;
    updatePlayButton();
  }
}

async function runUpdate(prefix, command, startKey) {
  if (updating) return;
  updating = true;
  updatePlayButton();
  $('update-progress').hidden = false;
  $('update-bar').style.width = '0%';
  $('update-detail').textContent = t(startKey);
  try {
    await invoke(command);
  } catch (e) {
    $('update-detail').textContent = t('updateError', { e });
    toast(t('updateError', { e }));
  } finally {
    updating = false;
    updatePlayButton();
    refreshClientStatus();
  }
}

async function runRestore() {
  if (updating) return;
  if (!confirm(t('clientRestoreConfirm'))) return;
  updating = true;
  restoring = true;
  updatePlayButton();
  $('update-progress').hidden = false;
  $('update-bar').style.width = '0%';
  $('update-detail').textContent = t('clientRestoringStart');
  $('client-notice').textContent = t('clientRestoringStart');
  $('client-notice').hidden = false;
  try {
    await invoke('restore_client');
  } catch (e) {
    restoring = false;
    $('update-detail').textContent = t('updateError', { e });
    toast(t('updateError', { e }));
  } finally {
    updating = false;
    updatePlayButton();
    refreshClientStatus();
  }
}

async function runRepair() {
  if (preparing || updating) return;
  preparing = true;
  updatePlayButton();
  setStep(t('preparing'));
  try {
    await invoke('repair');
    toast(t('pcReady'));
  } catch (e) {
    setStep(String(e), 'err');
    toast(t('failed', { e }));
  } finally {
    preparing = false;
    await refreshSetupChecks();
    updatePlayButton();
    refreshClientStatus();
  }
}

// ------------------------------------------------------------------------------------------------ state
// '' follows the system language; Rust gets the same language for its messages
function setLanguage(setting) {
  const code = resolveLanguage(setting);
  if (code === lang && document.documentElement.lang === code) return;
  applyLanguage(code);
  if (state) updatePlayButton();
  invoke('set_language', { language: code });
}

async function prepareClientConfig() {
  if (!state || !state.gameFound || state.playing || updating || launcherUpdating) return;
  try {
    await invoke('prepare_client_config');
  } catch (e) {
    console.debug('prepare client config:', e);
  }
}

function formatLauncherVersion(value) {
  const v = String(value || '');
  return /^\d{12}$/.test(v)
    ? `${v.slice(0, 4)}.${v.slice(4, 6)}.${v.slice(6, 8)} ${v.slice(8, 10)}:${v.slice(10, 12)}`
    : v;
}

function applyState() {
  setLanguage(state.settings.language);
  $('realm-field').textContent = t('realm', { name: state.settings.server.name || 'Дримворлд Навсегда' });
  $('version').textContent = `v${formatLauncherVersion(state.version)} · ${{ windows: 'Windows', macos: 'macOS', linux: 'Linux' }[state.platform]}`;
  $('signup').hidden = !state.settings.server.website;
  const logged = !!state.email;
  $('view-login').hidden = logged;
  $('view-play').hidden = !logged;
  $('account').hidden = !logged;
  $('game-field').textContent = `WoW Forever ${state.gameVersion || '1.60.1.70862'}`;
  if (logged) $('account-email').textContent = state.email;
  syncAvatar();
  updatePlayButton();
}

function renderAvatar() {
  const el = $('avatar');
  const email = state && state.email;
  if (!email) {
    el.textContent = '?';
    el.style.backgroundImage = '';
    el.classList.remove('has-image');
    return;
  }
  if (accountAvatar.email === email && accountAvatar.dataUrl) {
    el.textContent = '';
    el.style.backgroundImage = `url("${accountAvatar.dataUrl}")`;
    el.classList.add('has-image');
  } else {
    el.textContent = email[0].toUpperCase();
    el.style.backgroundImage = '';
    el.classList.remove('has-image');
  }
}

function syncAvatar() {
  const email = state && state.email;
  if (!email) {
    accountAvatar = { email: null, dataUrl: null, pendingFor: null };
    renderAvatar();
    return;
  }
  renderAvatar();
  if (accountAvatar.email === email || accountAvatar.pendingFor === email) return;
  accountAvatar.pendingFor = email;
  invoke('launcher_avatar').then((dataUrl) => {
    if (!state || state.email !== email) return;
    accountAvatar = { email, dataUrl: dataUrl || null, pendingFor: null };
    renderAvatar();
  }).catch((e) => {
    console.debug('avatar:', e);
    if (state && state.email === email && accountAvatar.pendingFor === email) accountAvatar.pendingFor = null;
  });
}

async function refresh() {
  state = await invoke('get_state');
  applyState();
  if (state.gameFound) prepareClientConfig();
  await refreshSetupChecks();
  refreshClientStatus();

  // 30-day token: bnetserver extends it on every successful launcher/login.
  // Do it in the background so a slow/offline server does not block the UI.
  // In --play mode the startup flow validates the session explicitly.
  if (!state.autoplay) {
    const current = state;
    invoke('refresh_session').then((email) => {
      if (state !== current) return;
      if (email === null && state.email) {
        state.email = null;
        applyState();
      } else if (email && email !== state.email) {
        state.email = email;
        applyState();
      }
    }).catch((e) => console.debug('session:', e));
  }
}

function updatePlayButton() {
  const play = $('play');
  const hasClient = !!state.gameFound;
  const busy = updating || preparing || launcherUpdating;
  play.textContent = state.playing
    ? t('inGame')
    : busy
      ? t('working')
      : !hasClient
        ? t('playInstall')
        : !setupReady
          ? t('setupFix')
          : !clientReady
            ? t('playUpdate')
            : t('play');
  play.disabled = state.playing || busy;
  play.classList.toggle('running', state.playing);
  if (state.playing || busy) return;
  if (!hasClient) setStep(t('clientNotInstalled'), '');
  else if (!setupReady) {
    setStep(t('setupNeeded'), '');
    $('client-notice').hidden = true;
  } else if (!clientReady) setStep('', '');
  else setStep('', '');
}

async function refreshStatus() {
  const pill = $('status');
  try {
    const s = await invoke('server_status');
    pill.dataset.state = s.online && s.login ? 'online' : s.online || s.login ? 'partial' : 'offline';
    $('status-text').textContent = t(s.online && s.login ? 'online' : s.online || s.login ? 'starting' : 'offline');
  } catch {
    pill.dataset.state = 'offline';
    $('status-text').textContent = t('unreachable');
  }
}

// ------------------------------------------------------------------------------------------------ login
$('login-form').addEventListener('submit', async (ev) => {
  ev.preventDefault();
  const btn = $('login-btn');
  const err = $('login-error');
  err.hidden = true;
  btn.disabled = true;
  btn.textContent = t('loggingIn');
  try {
    await invoke('login', { email: $('email').value, password: $('password').value });
    $('password').value = '';
    await refresh();
  } catch (e) {
    err.textContent = String(e);
    err.hidden = false;
  } finally {
    btn.disabled = false;
    btn.textContent = t('loginButton');
  }
});

$('logout').addEventListener('click', async () => {
  await invoke('logout');
  await refresh();
});

$('signup-link').addEventListener('click', (ev) => {
  ev.preventDefault();
  window.__TAURI__.opener.openUrl(state.settings.server.website);
});

// ------------------------------------------------------------------------------------------------ play
$('play').addEventListener('click', async () => {
  if (updating || preparing || launcherUpdating) return;
  if (!state.gameFound) {
    await installClient();
    return;
  }
  if (!setupReady) {
    await runRepair();
    return;
  }
  if (!clientReady) {
    await runUpdate('client', 'update_client', 'clientStarting');
    return;
  }
  $('log').textContent = '';
  state.playing = true;
  updatePlayButton();
  setStep(t('preparing'));
  try {
    await invoke('play');
  } catch (e) {
    state.playing = false;
    updatePlayButton();
    setStep(String(e), 'err');
    log(t('error', { e }));
    refresh();   // an expired session sends back to the login view
  }
});

$('toggle-log').addEventListener('click', (ev) => {
  ev.preventDefault();
  $('log-box').hidden = !$('log-box').hidden;
});
$('close-log').addEventListener('click', () => ($('log-box').hidden = true));

listen('game', ({ payload }) => {
  const { kind, message } = payload;
  if (kind === 'log') return log(message);
  log(message);
  if (kind === 'step' || kind === 'running') setStep(message);
  if (kind === 'ready') setStep(message, 'ok');
  if (kind === 'error') setStep(message, 'err');
  // A helper warning is visible, but the game is still running: keep Play locked.
  if (kind === 'warning') setStep(message, 'err');
  if (kind === 'closed' && autoPlayActive) {
    invoke('quit_launcher').catch(() => {});
    return;
  }
  if (kind === 'error' && autoPlayActive) {
    autoStop();
    toast(t('autoFailed', { e: message }));
  }
  if (kind === 'closed' || kind === 'error') {
    state.playing = false;
    updatePlayButton();
    if (kind === 'closed') setStep('');
  }
});

// ------------------------------------------------------------------------------------------------ settings
function option(select, value, label) {
  const o = document.createElement('option');
  o.value = value;
  o.textContent = label;
  select.append(o);
}

function fillSettings() {
  draft = structuredClone(state.settings);
  const loc = $('s-locale');
  loc.replaceChildren();
  state.locales.forEach((l) => option(loc, l, l));
  loc.value = draft.locale;
  $('linux-settings').hidden = state.platform !== 'linux';
  if (state.platform === 'linux') {
    const r = $('s-runner');
    r.replaceChildren();
    state.runners.forEach(([name, path]) => option(r, path, name));
    if (![...r.options].some((o) => o.value === draft.linux.runner) && draft.linux.runner) option(r, draft.linux.runner, draft.linux.runner);
    r.value = draft.linux.runner;
    $('s-prefix').value = draft.linux.prefix;
    $('s-gamescope').checked = draft.linux.gamescope;
    $('s-gamescope-args').value = draft.linux.gamescopeArgs;
    $('s-keyboard').value = draft.linux.keyboard;
  }
  const language = $('s-language');
  language.replaceChildren();
  option(language, '', t('systemLanguage'));
  Object.entries(LANGUAGES).forEach(([code, name]) => option(language, code, name));
  language.value = draft.language || '';
}

function openSettings() {
  fillSettings();
  refreshClientStatus();
  refreshSetupChecks();
  $('settings').hidden = false;
  $('scrim').hidden = false;
}

function closeSettings() {
  $('settings').hidden = true;
  $('scrim').hidden = true;
}

async function pick(input, title) {
  const dir = await window.__TAURI__.dialog.open({ directory: true, title, defaultPath: input.value || undefined });
  if (dir) input.value = dir;
}

$('open-settings').addEventListener('click', openSettings);
$('client-notice').addEventListener('click', openSettings);
$('play-settings').addEventListener('click', openSettings);
$('close-settings').addEventListener('click', closeSettings);
$('cancel-settings').addEventListener('click', closeSettings);
$('scrim').addEventListener('click', closeSettings);
$('pick-prefix').addEventListener('click', () => pick($('s-prefix'), t('pickPrefix')));
document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !$('settings').hidden) closeSettings(); });

$('restore-client').addEventListener('click', runRestore);
$('launcher-update-btn').addEventListener('click', installLauncherUpdate);
listen('client', ({ payload }) => handleUpdateEvent(payload));
listen('launcher-update', ({ payload }) => handleLauncherUpdateEvent(payload));

$('save-settings').addEventListener('click', async () => {
  draft.locale = $('s-locale').value;
  draft.language = $('s-language').value;
  if (state.platform === 'linux') {
    draft.linux.runner = $('s-runner').value;
    draft.linux.prefix = $('s-prefix').value.trim();
    draft.linux.gamescope = $('s-gamescope').checked;
    draft.linux.gamescopeArgs = $('s-gamescope-args').value.trim();
    draft.linux.keyboard = $('s-keyboard').value.trim();
  }
  try {
    await invoke('save_settings', { settings: draft });
    closeSettings();
    await refresh();
    refreshStatus();
    refreshNews();
    refreshLauncherUpdate();
    toast(t('saved'));
  } catch (e) {
    toast(t('saveFailed', { e }));
  }
});

// ------------------------------------------------------------------------------------------------ news
// shown until the website has a blog (<website>/api/news)
const defaultNews = () => [1, 2, 3].map((i) => ({ tag: t(`news${i}Tag`), title: t(`news${i}`), image: '', summary: '', text: '' }));
let newsItems = [];
let newsIndex = -1;   // the post open in the news window, -1 = list

function newsDate(value) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(value));
  if (!m) return '';
  return new Date(+m[1], m[2] - 1, +m[3]).toLocaleDateString(lang, { day: 'numeric', month: 'long', year: 'numeric' });
}

// teaser for the main screen: the explicit summary, else the first paragraph of the post
function newsSummary(n) {
  if (n.summary) return n.summary;
  return String(n.text || '').split(/\n\s*\n/)[0].trim();
}

async function refreshNews() {
  let items = [];
  try {
    items = await invoke('news');
  } catch (e) {
    console.debug('news:', e);
  }
  const fromSite = items.length > 0;
  newsItems = fromSite ? items : defaultNews();
  const [latest, ...older] = newsItems;
  renderHero(latest);
  const cards = older.slice(0, 3);
  $('news-box').hidden = cards.length === 0;
  $('news-more').hidden = newsItems.length < 2;
  $('news').replaceChildren(...cards.map((n) => {
    const card = document.createElement('button');
    card.className = 'news-card';
    card.type = 'button';
    // a drawn placeholder when the post has no image (or it does not load)
    const thumb = () => Object.assign(document.createElement('div'), { className: 'thumb', textContent: 'F' });
    let img = thumb();
    if (n.image) {
      img = document.createElement('img');
      img.src = n.image;
      img.alt = '';
      img.onerror = () => img.replaceWith(thumb());
    }
    const body = document.createElement('div');
    body.className = 'body';
    const tag = document.createElement('span');
    tag.className = 'tag';
    tag.textContent = n.tag || t('newsTag');
    const title = document.createElement('strong');
    title.textContent = n.title;
    body.append(tag, title);
    if (n.date) {
      const date = document.createElement('span');
      date.className = 'date';
      date.textContent = newsDate(n.date);
      body.append(date);
    }
    card.append(img, body);
    card.addEventListener('click', () => openNewsItem(newsItems.indexOf(n)));
    return card;
  }));
}

function renderHero(n) {
  const hero = $('hero');
  hero.hidden = !n;
  if (!n) return;
  $('hero-tag').textContent = n.tag || t('newsTag');
  $('hero-date').textContent = n.date ? newsDate(n.date) : '';
  $('hero-title').textContent = n.title;
  const teaser = newsSummary(n);
  $('hero-text').textContent = teaser;
  $('hero-text').hidden = !teaser;
  $('hero-more').hidden = false;
  const media = $('hero-media');
  media.replaceChildren();
  if (n.image) {
    const img = document.createElement('img');
    img.src = n.image;
    img.alt = '';
    img.onerror = () => img.remove();
    media.append(img);
  }
  hero.onclick = () => openNewsItem(0);
}

// ------------------------------------------------------------------------------------------------ news window
function newsMeta(n) {
  const meta = document.createElement('div');
  meta.className = 'news-window-meta';
  const tag = document.createElement('span');
  tag.className = 'tag';
  tag.textContent = n.tag || t('newsTag');
  meta.append(tag);
  if (n.date) {
    const date = document.createElement('span');
    date.className = 'date';
    date.textContent = newsDate(n.date);
    meta.append(date);
  }
  return meta;
}

function openNewsWindow() {
  $('news-view').hidden = false;
  document.body.classList.add('news-open');
}

function closeNews() {
  $('news-view').hidden = true;
  document.body.classList.remove('news-open');
  newsIndex = -1;
}

function openNewsItem(index) {
  const n = newsItems[index];
  if (!n) return openNewsList();
  newsIndex = index;
  const body = $('news-view-body');
  const article = document.createElement('article');
  article.className = 'news-window-post';
  const title = document.createElement('h2');
  title.id = 'news-view-title';
  title.textContent = n.title;
  article.append(newsMeta(n), title);
  if (n.image) {
    const img = document.createElement('img');
    img.src = n.image;
    img.alt = '';
    img.onerror = () => img.remove();
    article.append(img);
  }
  const text = String(n.text || n.summary || '').trim();
  if (text) {
    const content = document.createElement('div');
    content.className = 'news-window-text';
    // blank lines separate paragraphs, single line breaks stay inside a paragraph
    text.split(/\n\s*\n/).forEach((part) => {
      const p = document.createElement('p');
      p.textContent = part;
      content.append(p);
    });
    article.append(content);
  }
  body.replaceChildren(article);
  body.scrollTop = 0;
  $('news-back').hidden = newsItems.length < 2;
  openNewsWindow();
}

function openNewsList() {
  newsIndex = -1;
  const body = $('news-view-body');
  const list = document.createElement('div');
  list.className = 'news-window-list';
  const title = document.createElement('h2');
  title.id = 'news-view-title';
  title.textContent = t('allNews');
  list.append(title);
  newsItems.forEach((n, i) => {
    const row = document.createElement('button');
    row.className = 'news-row';
    row.type = 'button';
    const head = newsMeta(n);
    const name = document.createElement('strong');
    name.textContent = n.title;
    const teaser = document.createElement('span');
    teaser.className = 'news-row-text';
    teaser.textContent = newsSummary(n);
    row.append(head, name);
    if (teaser.textContent) row.append(teaser);
    row.addEventListener('click', () => openNewsItem(i));
    list.append(row);
  });
  body.replaceChildren(list);
  body.scrollTop = 0;
  $('news-back').hidden = true;
  openNewsWindow();
}

$('news-more').addEventListener('click', (ev) => { ev.preventDefault(); openNewsList(); });
$('news-close').addEventListener('click', closeNews);
$('news-back').addEventListener('click', openNewsList);
$('news-view').addEventListener('click', (ev) => { if (ev.target === $('news-view')) closeNews(); });
document.addEventListener('keydown', (ev) => {
  if (ev.key === 'Escape' && !$('news-view').hidden) closeNews();
});

// ------------------------------------------------------------------------------------------------ background
function rotateBackground() {
  const slides = [...document.querySelectorAll('.backdrop .bg')];
  let current = Math.floor(Math.random() * slides.length);
  slides[current].classList.add('on');
  setInterval(() => {
    slides[current].classList.remove('on');
    current = (current + 1) % slides.length;
    slides[current].classList.add('on');
  }, 20000);
}

// ------------------------------------------------------------------------------------------------ start
rotateBackground();
(async () => {
  await refresh();
  refreshStatus();
  refreshNews();
  refreshLauncherUpdate();
  setInterval(refreshStatus, 20000);
  setInterval(prepareClientConfig, 60000);
  await maybeAutoPlay();
})();
