// @vitest-environment node
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { dialog, Menu, shell } from 'electron';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { desktopCommandChannels } from '../ipc/channels';
import { createWindowChrome } from '../main/windowChrome';
import { githubUpdater } from './githubUpdater';
import { registerUpdateIpcHandlers, setAutoDownloadDisabled } from './autoUpdater';

vi.mock('electron', () => ({
  app: { getVersion: () => '1.0.0' },
  BrowserWindow: { getAllWindows: () => [] },
  dialog: { showMessageBox: vi.fn(async () => ({ response: 1 })) },
  ipcMain: { emit: vi.fn() },
  shell: { showItemInFolder: vi.fn() },
  Menu: { buildFromTemplate: vi.fn() },
  nativeImage: { createFromPath: () => ({ setTemplateImage: vi.fn() }) },
  Tray: class {
    setToolTip = vi.fn();
    setImage = vi.fn();
    setContextMenu = vi.fn();
    on = vi.fn();
    destroy = vi.fn();
  },
}));
vi.mock('electron-updater', () => ({
  autoUpdater: {
    currentVersion: { version: '1.0.0' },
    getFeedURL: vi.fn(),
    checkForUpdates: vi.fn(async () => {
      throw new Error('No published versions');
    }),
  },
}));
vi.mock('./githubUpdater', () => ({
  githubUpdater: { checkForUpdates: vi.fn(), downloadUpdate: vi.fn() },
}));
vi.mock('./logger', () => ({ default: { info: vi.fn(), error: vi.fn() } }));
vi.mock('./recentDirs', () => ({ loadRecentDirs: () => ['/unapproved'] }));
vi.mock('./analytics', () => ({
  trackUpdateCheckStarted: vi.fn(),
  trackUpdateCheckCompleted: vi.fn(),
  trackUpdateDownloadStarted: vi.fn(),
  trackUpdateDownloadProgress: vi.fn(),
  trackUpdateDownloadCompleted: vi.fn(),
  trackUpdateInstallInitiated: vi.fn(),
}));

describe('GitHub fallback handoff', () => {
  const handle = vi.fn();
  registerUpdateIpcHandlers({ handle });
  const handler = (channel: string) => handle.mock.calls.find(([name]) => name === channel)![1];
  const check = handler(desktopCommandChannels.checkForUpdates);
  const download = handler(desktopCommandChannels.downloadUpdate);
  const install = handler(desktopCommandChannels.installUpdate);
  let directory: string;
  let archive: string;

  async function offer(latestVersion: string) {
    vi.mocked(githubUpdater.checkForUpdates).mockResolvedValueOnce({
      updateAvailable: true,
      latestVersion,
      downloadUrl:
        'https://github.com/example/gosling/releases/download/v' + latestVersion + '/Gosling.zip',
    });
    expect(await check()).toMatchObject({ error: null });
  }

  beforeEach(async () => {
    setAutoDownloadDisabled(true);
    vi.mocked(shell.showItemInFolder).mockClear();
    directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-install-'));
    archive = path.join(directory, 'Gosling-2.0.0.zip');
    await fs.writeFile(archive, 'test download');
    await offer('2.0.0');
  });

  afterEach(async () => {
    await fs.rm(directory, { recursive: true, force: true });
  });

  it('reveals the downloaded ZIP and explains that extraction is manual', async () => {
    const result = { success: true, downloadPath: archive, extractedPath: directory };
    vi.mocked(githubUpdater.downloadUpdate).mockResolvedValueOnce(result);
    expect(await download()).toMatchObject({ success: true });
    await install();
    expect(shell.showItemInFolder).toHaveBeenCalledWith(archive);
    expect(dialog.showMessageBox).toHaveBeenCalledWith(
      expect.objectContaining({ detail: expect.stringMatching(/extract the zip/i) })
    );
    await fs.unlink(archive);
    await fs.mkdir(archive);
    await expect(install()).rejects.toThrow('Update file not found');
    expect(shell.showItemInFolder).toHaveBeenCalledOnce();
  });

  it('does not install a late download as a newer release', async () => {
    let finish!: () => void;
    vi.mocked(githubUpdater.downloadUpdate).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = () => resolve({ success: true, downloadPath: archive });
        })
    );
    const pending = download();
    await offer('3.0.0');
    finish();
    await expect(pending).resolves.toMatchObject({ success: false });
    await expect(install()).rejects.toThrow('Please download the update first');
    expect(shell.showItemInFolder).not.toHaveBeenCalled();
  });
});

it('uses the approved recent folder when reopening a chat from the tray', async () => {
  const createChat = vi.fn();
  const app = {} as never;
  vi.stubGlobal('process', { ...process, resourcesPath: process.cwd() });
  const chrome = createWindowChrome({
    app,
    appConfig: {},
    getConfiguredGoslingLocale: vi.fn(),
    getAppUrl: vi.fn(),
    workingDirsByWindow: new Map(),
    reactReadyWindows: new Set(),
    updateSettings: vi.fn(),
    createChat,
    firstGrantedRecentDirectory: () => '/approved',
    rendererDirectoryGrants: {} as never,
    log: { info: vi.fn() },
  });
  try {
    chrome.createTray();
    const calls = vi.mocked(Menu.buildFromTemplate).mock.calls;
    const [items] = calls[calls.length - 1];
    const show = items.find((item) => item.label === 'Show Window')!;
    await show.click!({} as never, undefined, {} as never);
    expect(createChat).toHaveBeenCalledWith(app, { dir: '/approved' });
  } finally {
    chrome.destroyTray();
    vi.unstubAllGlobals();
  }
});
