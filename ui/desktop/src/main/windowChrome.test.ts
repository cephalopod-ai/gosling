import { beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserWindow, dialog } from 'electron';
import os from 'node:os';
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

  it('carries an explicit native selection into the new window even for home', async () => {
    const createChat = vi.fn();
    const grantSelectedPath = vi.fn();
    vi.mocked(BrowserWindow.getFocusedWindow).mockReturnValue({
      id: 42,
      webContents: { id: 6 },
    } as BrowserWindow);
    vi.mocked(dialog.showOpenDialog).mockResolvedValue({
      canceled: false,
      filePaths: [os.homedir()],
    });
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
      rendererDirectoryGrants: { grantSelectedPath } as never,
      log: { info: vi.fn() } as never,
    });

    await chrome.openDirectoryDialog();
    expect(dialog.showOpenDialog).toHaveBeenCalledWith(
      expect.objectContaining({ defaultPath: os.tmpdir() })
    );
    expect(createChat).toHaveBeenCalledWith(app, { nativeDirectorySelection: os.homedir() });
    expect(grantSelectedPath).toHaveBeenCalledWith(6, os.homedir());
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
