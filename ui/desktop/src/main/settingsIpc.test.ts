// @vitest-environment node
import { execFile } from 'node:child_process';
import { dialog } from 'electron';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { describe, expect, it, vi } from 'vitest';
import {
  ensureGitignoredIfInRepo,
  registerSettingsIpcHandlers,
  SETTINGS_IPC_CHANNELS,
} from './settingsIpc';
import { desktopCommandChannels } from '../ipc/channels';
import { RendererDirectoryGrantRegistry } from '../utils/rendererDirectoryGrants';
import { defaultSettings, type Settings } from '../utils/settings';

vi.mock('electron', () => ({
  dialog: { showOpenDialog: vi.fn(), showMessageBox: vi.fn(async () => ({ response: 1 })) },
}));

describe('settings IPC registration', () => {
  function settingsFixture(grants?: RendererDirectoryGrantRegistry) {
    const handle = vi.fn();
    const settings: Settings = { ...defaultSettings };
    let secret = '';
    const updateSettings = vi.fn((modifier: (settings: Settings) => void) => modifier(settings));
    registerSettingsIpcHandlers(
      { handle },
      {
        app: {} as never,
        getSettings: () => settings,
        updateSettings,
        getExternalBackendSecret: () => secret,
        setExternalBackendSecret: (value) => {
          secret = value;
        },
        updateConfiguredLocale: vi.fn(),
        registerGlobalShortcuts: vi.fn(),
        setAutoDownloadDisabled: vi.fn(),
        rendererDirectoryGrants: grants ?? ({} as never),
      }
    );
    const invoke = (channel: string, id: number, ...args: unknown[]) =>
      handle.mock.calls.find(([name]) => name === channel)![1]({ sender: { id } }, ...args);
    return { settings, updateSettings, invoke, handle, getSecret: () => secret };
  }

  it('only forwards Registry searches from the main frame to the fixed metadata endpoint', async () => {
    const { handle } = settingsFixture();
    const search = handle.mock.calls.find(
      ([channel]) => channel === desktopCommandChannels.searchMcpRegistry
    )![1];
    const fetch = vi.fn().mockResolvedValue(Response.json({ servers: [] }));
    vi.stubGlobal('fetch', fetch);
    try {
      const mainFrame = {};
      const sender = { mainFrame };
      expect(() => search({ sender, senderFrame: {} }, 'weather')).toThrow('desktop window');
      expect(fetch).not.toHaveBeenCalled();
      await expect(search({ sender, senderFrame: mainFrame }, 'weather')).resolves.toEqual([]);
      expect(fetch).toHaveBeenCalledOnce();
      expect(fetch.mock.calls[0][0].origin).toBe('https://registry.modelcontextprotocol.io');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it.each([{ url: 'https://new.example.com' }, { certFingerprint: 'ab'.repeat(32) }])(
    'requires a new external secret after changing %o',
    (change) => {
      const { settings, invoke, getSecret } = settingsFixture();
      const set = (value: Settings['externalGoslingd']) =>
        invoke(desktopCommandChannels.setSetting, 7, 'externalGoslingd', value);
      set({ enabled: true, url: 'https://old.example.com', secret: 'original' });
      set({ ...settings.externalGoslingd, enabled: false });
      expect(getSecret()).toBe('original');
      expect(settings.externalGoslingd.secret).toBe('');
      set({ ...settings.externalGoslingd, ...change, enabled: true });
      expect(getSecret()).toBe('');
      expect(settings.externalGoslingd.secretConfigured).toBe(false);
    }
  );

  it('keeps the old backend secret if writing replacement settings fails', () => {
    const { settings, updateSettings, invoke, getSecret } = settingsFixture();
    const set = (secret: string) =>
      invoke(desktopCommandChannels.setSetting, 7, 'externalGoslingd', {
        enabled: true,
        url: 'https://old.example.com',
        secret,
      });
    set('original');
    updateSettings.mockImplementationOnce(() => {
      throw new Error('disk full');
    });
    expect(() => set('replacement')).toThrow('disk full');
    expect(getSecret()).toBe('original');
    expect(settings.externalGoslingd.secret).toBe('');
  });

  it('requires a live grant for a custom research library and lets the user choose again', async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-research-'));
    try {
      const grants = new RendererDirectoryGrantRegistry(path.join(root, 'stored.json'));
      const { settings, invoke } = settingsFixture(grants);
      const custom = await fs.realpath(root);
      settings.researchLibraryPath = custom;
      grants.grantSelectedPath(7, custom, false);
      await expect(invoke(desktopCommandChannels.getResearchLibraryPath, 7)).resolves.toBe(custom);
      await expect(invoke(desktopCommandChannels.getResearchLibraryPath, 8)).rejects.toThrow(
        'native folder chooser'
      );
      grants.clearTransient(7);
      await expect(invoke(desktopCommandChannels.listResearchLibraryFiles, 7)).rejects.toThrow(
        'native folder chooser'
      );
      vi.mocked(dialog.showOpenDialog).mockResolvedValueOnce({
        canceled: false,
        filePaths: [root],
      });
      await expect(invoke(desktopCommandChannels.chooseResearchLibraryPath, 8)).resolves.toBe(
        custom
      );
      expect(grants.isGrantedDirectory(8, custom)).toBe(true);
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it('registers every original settings and research channel once', () => {
    const handle = vi.fn();
    registerSettingsIpcHandlers(
      { handle },
      {
        app: {} as never,
        getSettings: vi.fn(),
        updateSettings: vi.fn(),
        getExternalBackendSecret: vi.fn(),
        setExternalBackendSecret: vi.fn(),
        updateConfiguredLocale: vi.fn(),
        registerGlobalShortcuts: vi.fn(),
        setAutoDownloadDisabled: vi.fn(),
        rendererDirectoryGrants: {} as never,
      }
    );
    expect(handle.mock.calls.map(([channel]) => channel)).toEqual(SETTINGS_IPC_CHANNELS);
  });

  it('only accepts approved archive directories from the sending window', async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-archive-'));
    try {
      const grants = new RendererDirectoryGrantRegistry(path.join(root, 'stored.json'));
      const { settings, invoke } = settingsFixture(grants);
      const setArchive = (value: string | null) =>
        invoke(desktopCommandChannels.setSetting, 7, 'archiveFolder', value);
      grants.grantSelectedPath(8, root, false);
      expect(() => setArchive(root)).toThrow('native folder chooser');
      expect(() => setArchive(path.parse(root).root)).toThrow('native folder chooser');
      expect(settings.archiveFolder).toBeNull();
      grants.grantSelectedPath(7, root);
      setArchive(root);
      expect(settings.archiveFolder).toBe(await fs.realpath(root));
      setArchive(null);
      expect(settings.archiveFolder).toBeNull();
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it('keeps the default research library inside an isolated Gosling path root', async () => {
    const pathRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-isolated-root-'));
    const handlers = new Map<string, (...args: never[]) => unknown>();
    const grantSelectedPath = vi.fn();

    registerSettingsIpcHandlers(
      {
        handle: vi.fn((channel, handler) => {
          handlers.set(channel, handler as (...args: never[]) => unknown);
        }),
      },
      {
        app: { getPath: vi.fn(() => '/Users/operator/Documents') } as never,
        goslingPathRoot: pathRoot,
        getSettings: () => ({ ...defaultSettings }),
        updateSettings: vi.fn(),
        getExternalBackendSecret: vi.fn(() => ''),
        setExternalBackendSecret: vi.fn(),
        updateConfiguredLocale: vi.fn(),
        registerGlobalShortcuts: vi.fn(),
        setAutoDownloadDisabled: vi.fn(),
        rendererDirectoryGrants: { grantSelectedPath } as never,
      }
    );

    const getResearchLibraryPath = handlers.get(desktopCommandChannels.getResearchLibraryPath);
    const libraryPath = await getResearchLibraryPath?.({ sender: { id: 17 } } as never);

    expect(libraryPath).toBe(path.join(pathRoot, 'Gosling Research Library'));
    expect(grantSelectedPath).toHaveBeenCalledWith(17, libraryPath);
    await expect(fs.stat(libraryPath as string)).resolves.toMatchObject({});
  });
});

describe('ensureGitignoredIfInRepo', () => {
  const runGit = promisify(execFile);

  async function makeRepo() {
    const repo = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-gitignore-test-'));
    await runGit('git', ['-C', repo, 'init', '--quiet']);
    return repo;
  }

  it('adds a nested library folder to a .gitignore beside it', async () => {
    const repo = await makeRepo();
    const libraryPath = path.join(repo, 'Library');
    await fs.mkdir(libraryPath);

    await ensureGitignoredIfInRepo(libraryPath);

    const gitignore = await fs.readFile(path.join(repo, '.gitignore'), 'utf8');
    expect(gitignore).toBe('/Library/\n');
  });

  it('does not duplicate the entry on repeated calls', async () => {
    const repo = await makeRepo();
    const libraryPath = path.join(repo, 'Library');
    await fs.mkdir(libraryPath);

    await ensureGitignoredIfInRepo(libraryPath);
    await ensureGitignoredIfInRepo(libraryPath);

    const gitignore = await fs.readFile(path.join(repo, '.gitignore'), 'utf8');
    expect(gitignore).toBe('/Library/\n');
  });

  it('preserves existing rules under concurrent additions', async () => {
    const repo = await makeRepo();
    await fs.writeFile(path.join(repo, '.gitignore'), 'existing-rule');
    const first = path.join(repo, 'Library');
    const second = path.join(repo, 'Other');
    await fs.mkdir(first);
    await fs.mkdir(second);
    await Promise.all([ensureGitignoredIfInRepo(first), ensureGitignoredIfInRepo(second)]);
    const rules = await fs.readFile(path.join(repo, '.gitignore'), 'utf8');
    expect(rules.startsWith('existing-rule\n')).toBe(true);
    expect(rules).toContain('/Library/\n');
    expect(rules).toContain('/Other/\n');
  });

  it('leaves ignore rules unchanged when native confirmation is canceled', async () => {
    const repo = await makeRepo();
    const library = path.join(repo, 'Library');
    await fs.mkdir(library);
    vi.mocked(dialog.showMessageBox).mockResolvedValueOnce({ response: 0, checkboxChecked: false });
    await ensureGitignoredIfInRepo(library);
    await expect(fs.access(path.join(repo, '.gitignore'))).rejects.toThrow();
  });

  it('leaves no .gitignore behind outside a git repository', async () => {
    const plainDir = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-no-repo-test-'));
    const libraryPath = path.join(plainDir, 'Library');
    await fs.mkdir(libraryPath);

    await ensureGitignoredIfInRepo(libraryPath);

    await expect(fs.access(path.join(plainDir, '.gitignore'))).rejects.toThrow();
  });
});
