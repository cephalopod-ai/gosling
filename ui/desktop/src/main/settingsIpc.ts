// Owns renderer settings and research-library IPC handlers.
// Extracted from ui/desktop/src/main.ts in a behavior-preserving modularization.
// The compatibility facade imports registerSettingsIpcHandlers; it re-exports none.

import type { App, IpcMain } from 'electron';
import { dialog } from 'electron';
import fs from 'node:fs/promises';
import path from 'node:path';
import { getGitRepoRoot, isPathGitIgnored } from './gitIpc';
import { searchMcpRegistry } from './mcpRegistry';
import { withProcessFileLock } from '../utils/processFileLock';
import type { RendererDirectoryGrantRegistry } from '../utils/rendererDirectoryGrants';
import {
  defaultResearchLibraryPath,
  importResearchLibraryFiles,
  listResearchLibraryFiles,
  RESEARCH_LIBRARY_FOLDER_NAME,
} from '../utils/researchLibrary';
import type { Settings, SettingKey } from '../utils/settings';
import {
  isSettingKey,
  isSettingValue,
  sameExternalBackend,
  setSettingValue,
} from '../utils/settings';
import { desktopCommandChannels } from '../ipc/channels';

// A research library folder is gosling's own scratch space, not something the
// user's repo should track by default — mirrors ensure_gitignored_if_in_repo
// in crates/gosling/src/workspace/service.rs for workspace output folders.
export async function ensureGitignoredIfInRepo(directoryPath: string): Promise<void> {
  const repoRoot = await getGitRepoRoot(directoryPath);
  if (!repoRoot) return;
  if (await isPathGitIgnored(repoRoot, directoryPath)) return;

  const parent = path.dirname(directoryPath);
  const name = path.basename(directoryPath);
  if (/[\r\n]/.test(name)) return;
  const entry = `/${name.replace(/[\\*?[\] ]/g, '\\$&')}/`;
  const gitignorePath = path.join(parent, '.gitignore');
  const approval = await dialog.showMessageBox({
    type: 'question',
    title: 'Ignore Research Library files in Git?',
    message: `Add ${entry} to ${gitignorePath}?`,
    detail:
      'This keeps Research Library files out of Git. Cancel leaves your ignore rules unchanged.',
    buttons: ['Cancel', 'Add ignore rule'],
    defaultId: 0,
    cancelId: 0,
  });
  if (approval.response !== 1) return;
  try {
    await withProcessFileLock(gitignorePath, async () => {
      let contents = '';
      try {
        contents = await fs.readFile(gitignorePath, 'utf8');
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
      }
      if (contents.split('\n').some((line) => line.trim() === entry)) return;
      const separator = contents && !contents.endsWith('\n') ? '\n' : '';
      const file = await fs.open(gitignorePath, 'a');
      try {
        await file.writeFile(`${separator}${entry}\n`, 'utf8');
        await file.sync();
      } finally {
        await file.close();
      }
    });
  } catch (error) {
    console.warn('Failed to add research library folder to .gitignore:', error);
  }
}

export interface SettingsIpcDependencies {
  app: App;
  goslingPathRoot?: string;
  getSettings: () => Settings;
  updateSettings: (modifier: (settings: Settings) => void) => void;
  getExternalBackendSecret: () => string;
  setExternalBackendSecret: (secret: string) => void;
  updateConfiguredLocale: () => void;
  registerGlobalShortcuts: () => void;
  setAutoDownloadDisabled: (disabled: boolean) => void;
  rendererDirectoryGrants: RendererDirectoryGrantRegistry;
}

export const SETTINGS_IPC_CHANNELS = [
  desktopCommandChannels.getSetting,
  desktopCommandChannels.getSettings,
  desktopCommandChannels.setSetting,
  desktopCommandChannels.getResearchLibraryPath,
  desktopCommandChannels.chooseResearchLibraryPath,
  desktopCommandChannels.listResearchLibraryFiles,
  desktopCommandChannels.searchMcpRegistry,
  desktopCommandChannels.importResearchLibraryFiles,
] as const;

export function registerSettingsIpcHandlers(
  targetIpcMain: Pick<IpcMain, 'handle'>,
  dependencies: SettingsIpcDependencies
): void {
  const {
    app,
    goslingPathRoot,
    getSettings,
    updateSettings,
    getExternalBackendSecret,
    setExternalBackendSecret,
    updateConfiguredLocale,
    registerGlobalShortcuts,
    setAutoDownloadDisabled,
    rendererDirectoryGrants,
  } = dependencies;

  function rendererSettingValue(settings: Settings, key: SettingKey): Settings[SettingKey] {
    if (key === 'externalGoslingd') {
      return {
        ...settings.externalGoslingd,
        secret: '',
        secretConfigured: getExternalBackendSecret().length > 0,
      };
    }
    return settings[key];
  }

  function configuredResearchLibraryPath(): string {
    return path.resolve(
      getSettings().researchLibraryPath ??
        (goslingPathRoot
          ? path.join(goslingPathRoot, RESEARCH_LIBRARY_FOLDER_NAME)
          : defaultResearchLibraryPath(app.getPath('documents')))
    );
  }

  async function ensureResearchLibrary(rendererId: number): Promise<string> {
    const libraryPath = configuredResearchLibraryPath();
    if (getSettings().researchLibraryPath === null) {
      await fs.mkdir(libraryPath, { recursive: true });
      rendererDirectoryGrants.grantSelectedPath(rendererId, libraryPath);
    } else if (!rendererDirectoryGrants.isGrantedDirectory(rendererId, libraryPath)) {
      throw new Error('Choose the Research Library again with the native folder chooser');
    }
    await ensureGitignoredIfInRepo(libraryPath);
    return libraryPath;
  }

  targetIpcMain.handle(desktopCommandChannels.getSetting, (_event, key: unknown) => {
    if (!isSettingKey(key)) throw new Error('Invalid setting key');
    return rendererSettingValue(getSettings(), key);
  });
  targetIpcMain.handle(desktopCommandChannels.getSettings, (_event, keys: unknown) => {
    if (!Array.isArray(keys) || keys.length > 64 || !keys.every(isSettingKey)) {
      throw new Error('Invalid settings key list');
    }
    const settings = getSettings();
    const values: Record<string, unknown> = {};
    for (const key of keys) values[key] = rendererSettingValue(settings, key);
    return values;
  });
  targetIpcMain.handle(desktopCommandChannels.setSetting, (event, key: unknown, value: unknown) => {
    if (!isSettingKey(key)) throw new Error('Invalid setting key');
    if (key === 'researchLibraryPath') {
      throw new Error('Research Library location must be changed with the native folder chooser');
    }
    if (key === 'archiveFolder' && value !== null) {
      if (!isSettingValue('archiveFolder', value) || !value)
        throw new Error('Invalid setting value');
      const approved = rendererDirectoryGrants.approvedDirectory(event.sender.id, value);
      if (!approved)
        throw new Error('Choose an approved archive folder with the native folder chooser');
      updateSettings((settings) => setSettingValue(settings, 'archiveFolder', approved));
    } else if (key === 'externalGoslingd') {
      if (!isSettingValue('externalGoslingd', value)) throw new Error('Invalid setting value');
      const secret =
        value.secret ||
        (sameExternalBackend(getSettings().externalGoslingd, value)
          ? getExternalBackendSecret()
          : '');
      const persistedValue: Settings['externalGoslingd'] = {
        ...value,
        secret: '',
        secretConfigured: secret.length > 0,
      };
      updateSettings((settings) => setSettingValue(settings, 'externalGoslingd', persistedValue));
      setExternalBackendSecret(secret);
    } else {
      if (!isSettingValue(key, value)) throw new Error('Invalid setting value');
      updateSettings((settings) => setSettingValue(settings, key, value as Settings[typeof key]));
    }
    if (key === 'language') updateConfiguredLocale();
    // Re-register shortcuts if keyboard shortcuts changed
    if (key === 'keyboardShortcuts') registerGlobalShortcuts();
    if (key === 'disableAutoDownload') setAutoDownloadDisabled(value === true);
  });
  targetIpcMain.handle(desktopCommandChannels.getResearchLibraryPath, async (event) =>
    ensureResearchLibrary(event.sender.id)
  );
  targetIpcMain.handle(desktopCommandChannels.chooseResearchLibraryPath, async (event) => {
    const result = await dialog.showOpenDialog({
      properties: ['openDirectory', 'createDirectory'],
      defaultPath: configuredResearchLibraryPath(),
      title: 'Choose Research Library',
    });
    const selectedPath = result.canceled ? undefined : result.filePaths[0];
    if (!selectedPath) return null;
    const resolvedPath = rendererDirectoryGrants.grantSelectedPath(event.sender.id, selectedPath);
    updateSettings((settings) => setSettingValue(settings, 'researchLibraryPath', resolvedPath));
    await ensureGitignoredIfInRepo(resolvedPath);
    return resolvedPath;
  });
  targetIpcMain.handle(desktopCommandChannels.listResearchLibraryFiles, async (event) => {
    const libraryPath = await ensureResearchLibrary(event.sender.id);
    return listResearchLibraryFiles(libraryPath, getSettings().outputFileExtensions);
  });
  targetIpcMain.handle(desktopCommandChannels.searchMcpRegistry, (event, query: unknown) => {
    if (!event.senderFrame || event.senderFrame !== event.sender.mainFrame) {
      throw new Error('MCP Registry search is available in the desktop window.');
    }
    return searchMcpRegistry(query);
  });
  // The picker is filtered to the extensions the listing shows, so an imported
  // document is never copied in only to stay invisible in the Library tab.
  targetIpcMain.handle(desktopCommandChannels.importResearchLibraryFiles, async (event) => {
    const libraryPath = await ensureResearchLibrary(event.sender.id);
    const result = await dialog.showOpenDialog({
      properties: ['openFile', 'multiSelections'],
      title: 'Add to Research Library',
      filters: [
        { name: 'Research documents', extensions: [...getSettings().outputFileExtensions] },
      ],
    });
    if (result.canceled || result.filePaths.length === 0) {
      return { canceled: true, imported: [], failed: [] };
    }
    return {
      canceled: false,
      ...(await importResearchLibraryFiles(libraryPath, result.filePaths)),
    };
  });
}
