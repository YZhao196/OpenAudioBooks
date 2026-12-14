'use strict';

const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('setup', {
  onLog: (callback) => ipcRenderer.on('setup:log', (_event, line) => callback(String(line))),
  onState: (callback) =>
    ipcRenderer.on('setup:state', (_event, state, detail) => callback(String(state), detail ? String(detail) : '')),
  retry: () => ipcRenderer.send('setup:retry'),
  quit: () => ipcRenderer.send('setup:quit')
});
