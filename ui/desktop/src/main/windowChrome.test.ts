import { beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserWindow, dialog } from 'electron';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { loadRecentDirs } from '../utils/recentDirs';
import { createWindowChrome, installMicrophonePermissions } from './windowChrome';

vi.mock('electron', () => ({
  BrowserWindow: class {
    static getFocusedWindow = vi.fn();
    static getAllWindows = vi.fn(() => []);
    webContents = { on: vi.fn(), setWindowOpenHandler: vi.fn() };
    on = vi.fn();
    getBounds = () => ({ width: 600, height: 80 });
    loadURL = vi.fn();
    setPosition = vi.fn();
    constructor(public options: unknown) {}
  },
  dialog: { showOpenDialog: vi.fn() },
  screen: { getPrimaryDisplay: () => ({ workAreaSize: { width: 1000, height: 800 } }) },
  Tray: class {},
}));
vi.mock('../utils/autoUpdater', () => ({
  getUpdateAvailable: vi.fn(),
  setTrayRef: vi.fn(),
  updateTrayMenu: vi.fn(),
}));
vi.mock('../utils/recentDirs', () => ({ addRecentDir: vi.fn(), loadRecentDirs: vi.fn() }));

describe('window chrome ownership', () => {
  beforeEach(() => vi.clearAllMocks());

  function pickerFixture() {
    const createChat = vi.fn();
    const grantSelectedPath = vi.fn();
    const isGrantedDirectory = vi.fn();
    const isDestroyed = vi.fn(() => false);
    vi.mocked(BrowserWindow.getFocusedWindow).mockReturnValue({
      id: 42,
      webContents: { id: 6 },
      isDestroyed,
    } as unknown as BrowserWindow);
    const app = {} as never;
    const chrome = createWindowChrome({
      app,
      appConfig: {},
      getConfiguredGoslingLocale: vi.fn(),
      getAppUrl: vi.fn(),
      workingDirsByWindow: new Map([[42, os.tmpdir()]]),
      reactReadyWindows: new Set(),
      updateSettings: vi.fn(),
      createChat,
      firstGrantedRecentDirectory: vi.fn(),
      rendererDirectoryGrants: { grantSelectedPath, isGrantedDirectory } as never,
      log: { info: vi.fn() } as never,
    });
    return { app, chrome, createChat, grantSelectedPath, isGrantedDirectory, isDestroyed };
  }

  it('carries an explicit native selection into the new window even for home', async () => {
    const { app, chrome, createChat, grantSelectedPath } = pickerFixture();
    vi.mocked(dialog.showOpenDialog).mockResolvedValue({
      canceled: false,
      filePaths: [os.homedir()],
    });
    await chrome.openDirectoryDialog();
    expect(dialog.showOpenDialog).toHaveBeenCalledWith(
      expect.objectContaining({ defaultPath: os.tmpdir() })
    );
    expect(createChat).toHaveBeenCalledWith(app, { nativeDirectorySelection: os.homedir() });
    expect(grantSelectedPath).toHaveBeenCalledWith(6, os.homedir());
  });

  it('drops a native selection when the owning window closes mid-dialog', async () => {
    const { chrome, grantSelectedPath, isDestroyed, createChat } = pickerFixture();
    vi.mocked(dialog.showOpenDialog).mockResolvedValueOnce({
      canceled: false,
      filePaths: [os.homedir()],
    });
    const pending = chrome.openDirectoryDialog();
    isDestroyed.mockReturnValue(true);
    await expect(pending).resolves.toMatchObject({ canceled: true, filePaths: [] });
    expect(grantSelectedPath).not.toHaveBeenCalled();
    expect(createChat).not.toHaveBeenCalled();
  });

  it('only infers a parent grant from a real file selected in a mixed picker', async () => {
    const { app, chrome, createChat, grantSelectedPath } = pickerFixture();
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-picker-'));
    try {
      const selected = path.join(directory, 'selected');
      vi.mocked(dialog.showOpenDialog).mockResolvedValue({
        canceled: false,
        filePaths: [selected],
      });
      expect(await chrome.openDirectoryDialog()).toMatchObject({ canceled: true, filePaths: [] });
      if (process.platform !== 'win32') {
        await fs.symlink(os.homedir(), selected, 'dir');
        expect(await chrome.openDirectoryDialog()).toMatchObject({ canceled: true, filePaths: [] });
        await fs.unlink(selected);
      }
      expect(grantSelectedPath).not.toHaveBeenCalled();
      expect(createChat).not.toHaveBeenCalled();
      await fs.writeFile(selected, 'ordinary file');
      await chrome.openDirectoryDialog();
      const root = await fs.realpath(directory);
      expect(grantSelectedPath).toHaveBeenCalledWith(6, root);
      expect(createChat).toHaveBeenCalledWith(app, { nativeDirectorySelection: root });
    } finally {
      await fs.rm(directory, { recursive: true, force: true });
    }
  });

  it('rechecks a recent directory when the entry is clicked', async () => {
    const { chrome, createChat, isGrantedDirectory } = pickerFixture();
    vi.mocked(loadRecentDirs).mockReturnValueOnce([os.tmpdir()]);
    isGrantedDirectory.mockReturnValueOnce(true).mockReturnValueOnce(false);
    const [item] = chrome.buildRecentFilesMenu();
    await item.click();
    expect(createChat).not.toHaveBeenCalled();
  });

  it.each(['file:///bundle/index.html', 'http://localhost:5173/'])(
    'only grants audio to the app top-level chat document at %s',
    (url) => {
      const setPermissionRequestHandler = vi.fn();
      const setPermissionCheckHandler = vi.fn();
      const contents = { getURL: () => url + '#/chat' };
      const origin = url.startsWith('file:') ? 'file://' : new URL(url).origin;
      installMicrophonePermissions(
        { setPermissionRequestHandler, setPermissionCheckHandler },
        new URL(url),
        (candidate) => candidate === contents
      );
      const request = setPermissionRequestHandler.mock.calls[0][0];
      const check = setPermissionCheckHandler.mock.calls[0][0];
      const details = {
        isMainFrame: true,
        requestingUrl: url + '#/chat',
        mediaTypes: ['audio'],
        mediaType: 'audio',
      };
      const callback = vi.fn();
      request(contents, 'media', callback, details);
      expect(callback).toHaveBeenLastCalledWith(true);
      expect(check(contents, 'media', origin, details)).toBe(true);
      for (const invalid of [
        { isMainFrame: false },
        { requestingUrl: 'file:///another/index.html' },
        { requestingUrl: 'https://example.test/' },
        { mediaTypes: ['audio', 'video'], mediaType: 'video' },
        { mediaTypes: [], mediaType: 'unknown' },
        { securityOrigin: 'https://example.test' },
      ]) {
        request(contents, 'media', callback, { ...details, ...invalid });
        expect(callback).toHaveBeenLastCalledWith(false);
        expect(check(contents, 'media', origin, { ...details, ...invalid })).toBe(false);
      }
      expect(check(contents, 'media', 'https://example.test', details)).toBe(false);
      request({ ...contents }, 'media', callback, details);
      expect(callback).toHaveBeenLastCalledWith(false);
    }
  );

  it('starts without a tray, exposes the facade and locks down the launcher before loading', () => {
    const windowChrome = createWindowChrome({
      app: {} as never,
      appConfig: {},
      getConfiguredGoslingLocale: vi.fn(),
      getAppUrl: () => new URL('file:///app/index.html'),
      workingDirsByWindow: new Map(),
      reactReadyWindows: new Set(),
      updateSettings: vi.fn(),
      createChat: vi.fn(),
      firstGrantedRecentDirectory: vi.fn(),
      rendererDirectoryGrants: {} as never,
      log: { info: vi.fn() } as never,
    });

    expect(windowChrome.hasTray()).toBe(false);
    expect(Object.keys(windowChrome)).toEqual([
      'createLauncher',
      'destroyTray',
      'createTray',
      'buildRecentFilesMenu',
      'openDirectoryDialog',
      'hasTray',
    ]);
    const launcher = windowChrome.createLauncher();
    expect(launcher).toMatchObject({
      options: {
        webPreferences: {
          webSecurity: true,
          contextIsolation: true,
          sandbox: true,
          nodeIntegration: false,
        },
      },
    });
    const setup = vi.mocked(launcher.webContents.setWindowOpenHandler);
    expect(setup.mock.calls[0][0]({} as never)).toEqual({ action: 'deny' });
    expect(setup.mock.invocationCallOrder[0]).toBeLessThan(
      vi.mocked(launcher.loadURL).mock.invocationCallOrder[0]
    );
    const listeners = vi.mocked(launcher.webContents.on).mock.calls as unknown as [
      string,
      (event: unknown) => void,
    ][];
    const guard = listeners.find(([name]) => name === 'will-navigate')![1];
    const preventDefault = vi.fn();
    guard({ preventDefault });
    expect(preventDefault).toHaveBeenCalledOnce();
  });
});
