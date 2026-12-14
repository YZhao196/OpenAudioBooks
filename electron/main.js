'use strict';

const { app, BrowserWindow, dialog, shell, ipcMain } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const http = require('node:http');
const crypto = require('node:crypto');
const { spawn, execFileSync } = require('node:child_process');

const APP_ID = 'com.yzhao.openaudiobooks';
const APP_NAME = 'OpenAudioBooks';

// Set before getPath('userData') so the data folder is stable even before the
// bundle's CFBundleName is read.
app.setName(APP_NAME);

const ROOT = app.getAppPath();
// app.isPackaged is false when Electron is launched from an app folder inside
// its own resources directory, which is how the installers ship the app.
const PACKAGED = /[\\/]resources[\\/]app$/.test(ROOT) || app.isPackaged;
const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';
const USER_DATA = app.getPath('userData');
const RUNTIME = path.join(USER_DATA, 'runtime');
const PYTHON = path.join(RUNTIME, 'venv', 'bin', 'python');
const SETUP_STAMP = path.join(RUNTIME, 'setup-stamp');

let window = null;
let server = null;
let port = 0;
// True while the setup window is the only window: closing it on success must
// not hit window-all-closed before the main window exists.
let setupActive = false;

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.setAppUserModelId(APP_ID);
  app.on('second-instance', () => {
    if (!window) return;
    if (window.isMinimized()) window.restore();
    window.focus();
  });

  app.whenReady().then(launch).catch((error) => {
    dialog.showErrorBox(APP_NAME, error.message || String(error));
    app.quit();
  });
}

async function launch() {
  if (needsRuntimeSetup()) {
    const ready = await showSetupWindow();
    if (!ready) return;
  }

  port = Number(process.env.PORT) || (await freePort());
  startServer(port);
  try {
    await waitForServer(port);
  } catch (error) {
    stopServer();
    dialog.showErrorBox(APP_NAME, error.message);
    app.quit();
    return;
  }

  window = new BrowserWindow({
    width: 1280,
    height: 880,
    minWidth: 980,
    minHeight: 640,
    backgroundColor: '#101012',
    icon: iconPath(),
    autoHideMenuBar: true,
    title: APP_NAME,
    show: false,
    frame: isMac,
    titleBarStyle: isMac ? 'hiddenInset' : undefined,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      spellcheck: false
    }
  });

  window.loadURL(`http://127.0.0.1:${port}/`);
  window.once('ready-to-show', () => window.show());
  window.on('closed', () => {
    window = null;
  });
  window.on('maximize', () => window?.webContents.send('window:maximized', true));
  window.on('unmaximize', () => window?.webContents.send('window:maximized', false));

  const base = `http://127.0.0.1:${port}`;
  window.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:/i.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  window.webContents.on('will-navigate', (event, url) => {
    if (url.startsWith(base)) return;
    event.preventDefault();
    if (/^https?:/i.test(url)) shell.openExternal(url);
  });
  setupActive = false;
}

// The stamp covers both pinned inputs so an app update that changes either the
// packages or the bundled Python re-runs setup instead of launching a stale venv.
function runtimeStamp() {
  const hash = crypto.createHash('sha256');
  for (const file of [
    path.join(ROOT, 'requirements-tts-mac.txt'),
    path.join(ROOT, 'runtime', 'python-version')
  ]) {
    try {
      hash.update(fs.readFileSync(file));
    } catch {
      hash.update('');
    }
    hash.update('\0');
  }
  return hash.digest('hex');
}

function bundledPythonVersion() {
  try {
    return fs.readFileSync(path.join(ROOT, 'runtime', 'python-version'), 'utf8').trim();
  } catch {
    return '';
  }
}

function needsRuntimeSetup() {
  if (!PACKAGED || !isMac) return false;
  try {
    if (!fs.existsSync(PYTHON)) return true;
    return fs.readFileSync(SETUP_STAMP, 'utf8').trim() !== runtimeStamp();
  } catch {
    return true;
  }
}

function showSetupWindow() {
  return new Promise((resolve) => {
    setupActive = true;
    const setupWindow = new BrowserWindow({
      width: 760,
      height: 560,
      backgroundColor: '#0b0b0b',
      title: `Set up ${APP_NAME}`,
      show: false,
      webPreferences: {
        preload: path.join(__dirname, 'setup-preload.js'),
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true
      }
    });

    let child = null;
    let succeeded = false;
    let settled = false;

    const finish = (ready) => {
      if (settled) return;
      settled = true;
      resolve(ready);
    };
    const send = (channel, ...args) => {
      if (!setupWindow.isDestroyed()) setupWindow.webContents.send(channel, ...args);
    };
    const forward = (stream) => {
      let buffered = '';
      stream.setEncoding('utf8');
      stream.on('data', (chunk) => {
        buffered += chunk;
        const lines = buffered.split('\n');
        buffered = lines.pop();
        for (const line of lines) send('setup:log', line.replace(/\r$/, ''));
      });
      stream.on('end', () => {
        if (buffered) send('setup:log', buffered);
        buffered = '';
      });
    };

    const start = () => {
      if (child || succeeded) return;
      send('setup:state', 'running');
      child = spawn(
        '/bin/bash',
        [
          path.join(ROOT, 'runtime', 'setup-mac.sh'),
          ROOT,
          RUNTIME,
          path.join(ROOT, 'runtime', 'python.tar.gz'),
          runtimeStamp(),
          bundledPythonVersion()
        ],
        {
          cwd: USER_DATA,
          env: { ...process.env, PIP_DISABLE_PIP_VERSION_CHECK: '1', PIP_NO_INPUT: '1' },
          // A process group lets the window closing stop pip and its workers too.
          detached: true,
          stdio: ['ignore', 'pipe', 'pipe']
        }
      );
      forward(child.stdout);
      forward(child.stderr);
      child.on('error', (error) => {
        child = null;
        send('setup:state', 'failed', error.message || String(error));
      });
      child.on('exit', (code) => {
        child = null;
        if (code === 0 && !needsRuntimeSetup()) {
          succeeded = true;
          send('setup:state', 'done');
          setTimeout(() => {
            if (!setupWindow.isDestroyed()) setupWindow.close();
            finish(true);
          }, 900);
          return;
        }
        send(
          'setup:state',
          'failed',
          code === 0 ? 'Setup did not finish.' : `Setup stopped with exit code ${code}.`
        );
      });
    };

    const onRetry = () => start();
    const onQuit = () => app.quit();
    ipcMain.on('setup:retry', onRetry);
    ipcMain.on('setup:quit', onQuit);

    setupWindow.once('ready-to-show', () => setupWindow.show());
    setupWindow.webContents.once('did-finish-load', start);
    setupWindow.on('closed', () => {
      ipcMain.removeListener('setup:retry', onRetry);
      ipcMain.removeListener('setup:quit', onQuit);
      if (child) {
        try {
          process.kill(-child.pid, 'SIGTERM');
        } catch {
          child.kill('SIGTERM');
        }
        child = null;
      }
      if (!succeeded) {
        finish(false);
        app.quit();
      }
    });

    setupWindow.loadFile(path.join(__dirname, 'setup.html'));
  });
}

function iconPath() {
  const candidates = [path.join(ROOT, 'app.ico'), path.join(ROOT, 'installer', 'app.ico')];
  return candidates.find((candidate) => fs.existsSync(candidate));
}

function freePort() {
  return new Promise((resolve, reject) => {
    const probe = net.createServer();
    probe.unref();
    probe.on('error', reject);
    probe.listen(0, '127.0.0.1', () => {
      const assigned = probe.address().port;
      probe.close(() => resolve(assigned));
    });
  });
}

function startServer(serverPort) {
  const env = {
    ...process.env,
    ELECTRON_RUN_AS_NODE: '1',
    PORT: String(serverPort),
    HOST: '127.0.0.1'
  };
  const ffmpeg = path.join(ROOT, 'runtime', 'ffmpeg', isWindows ? 'ffmpeg.exe' : 'ffmpeg');
  if (fs.existsSync(ffmpeg)) env.FFMPEG_PATH = ffmpeg;
  if (PACKAGED) {
    env.OPEN_AUDIOBOOKS_DATA = path.join(USER_DATA, 'data');
    if (isMac) env.KOKORO_PYTHON = PYTHON;
  }

  server = spawn(process.execPath, [path.join(ROOT, 'server.js')], {
    cwd: ROOT,
    env,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe']
  });
  server.stdout.on('data', (chunk) => process.stdout.write(chunk));
  server.stderr.on('data', (chunk) => process.stderr.write(chunk));
  server.on('exit', (code) => {
    if (server) server = null;
    if (code && window && !window.isDestroyed()) {
      dialog.showErrorBox(`${APP_NAME} stopped`, `The local service exited with code ${code}.`);
    }
  });
}

function stopServer() {
  if (!server) return;
  const pid = server.pid;
  server = null;
  try {
    if (isWindows) {
      execFileSync('taskkill', ['/pid', String(pid), '/T', '/F'], { stdio: 'ignore' });
    } else {
      process.kill(pid, 'SIGTERM');
    }
  } catch {
    /* already gone */
  }
}

function waitForServer(serverPort, timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    const attempt = () => {
      if (!server) return reject(new Error('The local service stopped before it was ready.'));
      if (Date.now() > deadline) return reject(new Error('The local service did not start.'));
      const request = http.get(
        {
          host: '127.0.0.1',
          port: serverPort,
          path: '/api/health',
          headers: { 'sec-fetch-site': 'same-origin' },
          timeout: 2500
        },
        (response) => {
          response.resume();
          if (response.statusCode === 200) resolve();
          else setTimeout(attempt, 400);
        }
      );
      request.on('timeout', () => request.destroy());
      request.on('error', () => setTimeout(attempt, 400));
    };
    attempt();
  });
}

ipcMain.on('window:minimize', (event) => {
  BrowserWindow.fromWebContents(event.sender)?.minimize();
});
ipcMain.on('window:toggle-maximize', (event) => {
  const target = BrowserWindow.fromWebContents(event.sender);
  if (!target) return;
  if (target.isMaximized()) target.unmaximize();
  else target.maximize();
});
ipcMain.on('window:close', (event) => {
  BrowserWindow.fromWebContents(event.sender)?.close();
});

app.on('window-all-closed', () => {
  if (setupActive) return;
  stopServer();
  app.quit();
});
app.on('before-quit', stopServer);
app.on('will-quit', stopServer);
