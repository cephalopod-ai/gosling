import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import vm from 'node:vm';
import ts from 'typescript';
import { clipboard, dialog, shell } from 'electron';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { registerFileIpcHandlers } from './fileIpc';
import {
  assertArtifactFileAccess,
  resolveArtifactFileCapability,
} from '../utils/artifactFileAccess';
import { ArtifactRoutingRegistry } from '../utils/artifactRoutingRegistry';
import { RendererDirectoryGrantRegistry } from '../utils/rendererDirectoryGrants';
import { assertPathWithinRoots } from '../utils/rendererFileAccess';
import { expandTilde } from '../utils/pathUtils';

vi.mock('electron', () => ({
  clipboard: { write: vi.fn(), writeText: vi.fn() },
  dialog: { showMessageBox: vi.fn(), showOpenDialog: vi.fn(), showSaveDialog: vi.fn() },
  shell: { openPath: vi.fn().mockResolvedValue(''), showItemInFolder: vi.fn(), trashItem: vi.fn() },
}));

const temporaryDirectories: string[] = [];

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(shell.trashItem).mockReset().mockResolvedValue(undefined);
});
afterEach(async () => {
  await Promise.all(
    temporaryDirectories
      .splice(0)
      .map((directory) => fs.rm(directory, { recursive: true, force: true }))
  );
});

async function createMainFileIpc() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-main-artifacts-'));
  temporaryDirectories.push(root);
  const launchRoot = path.join(root, 'launch');
  const outputRoot = path.join(root, 'documents');
  await fs.mkdir(launchRoot);
  await fs.mkdir(outputRoot);
  const reportPath = path.join(outputRoot, 'repair-plan.md');
  await fs.writeFile(reportPath, '# Repair plan\n\nSession output.');
  const directoryGrants = new RendererDirectoryGrantRegistry(path.join(root, 'grants.json'));
  directoryGrants.grantSelectedPath(7, launchRoot, false);

  // Execute the live facade's authorization and dependency wiring, not the unused controller.
  // Exclude Electron startup so the regression cannot open windows or touch user settings.
  const source = ts.createSourceFile(
    'main.ts',
    await fs.readFile(path.join(process.cwd(), 'src/main.ts'), 'utf8'),
    ts.ScriptTarget.Latest,
    true
  );
  const functionNames = new Set([
    'resolveRendererPath',
    'rendererFileRoots',
    'assertRendererFileAccess',
    'assertRendererArtifactFileAccess',
    'assertArtifactOutputRootAccess',
    'validateArtifactRoutingConfig',
  ]);
  const functions = source.statements.filter(
    (statement) =>
      ts.isFunctionDeclaration(statement) && functionNames.has(statement.name?.text ?? '')
  );
  const productTypes = source.statements.find(
    (statement) =>
      ts.isVariableStatement(statement) &&
      statement.declarationList.declarations.some(
        (declaration) => declaration.name.getText(source) === 'ARTIFACT_PRODUCT_TYPES'
      )
  );
  const registration = source.statements.find(
    (statement) =>
      ts.isExpressionStatement(statement) &&
      ts.isCallExpression(statement.expression) &&
      statement.expression.expression.getText(source) === 'registerFileIpcHandlers'
  );
  expect(functions).toHaveLength(functionNames.size);
  expect(productTypes).toBeDefined();
  expect(registration).toBeDefined();
  const executable = [productTypes!, ...functions, registration!]
    .map((statement) => statement.getText(source))
    .join('\n');
  type Handler = (event: { sender: { id: number } }, ...args: unknown[]) => Promise<unknown>;
  const handlers = new Map<string, Handler>();
  vm.runInNewContext(
    ts.transpileModule(executable, { compilerOptions: { target: ts.ScriptTarget.ES2022 } })
      .outputText,
    {
      fs,
      path,
      expandTilde,
      assertPathWithinRoots,
      assertArtifactFileAccess,
      resolveArtifactFileCapability,
      rendererDirectoryGrants: directoryGrants,
      rendererArtifactFileGrants: new Map<number, Set<string>>(),
      artifactRoutingRegistry: new ArtifactRoutingRegistry(),
      registerFileIpcHandlers,
      ipcMain: { handle: (channel: string, handler: Handler) => handlers.set(channel, handler) },
      getAllowList: async () => [],
    }
  );
  const invoke = (channel: string, webContentsId: number, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    if (!handler) throw new Error(`Missing file IPC handler: ${channel}`);
    return handler({ sender: { id: webContentsId } }, ...args);
  };
  const publish = (artifactFiles: string[]) =>
    invoke('set-artifact-routing-config', 7, { outputs: [], artifactFiles });
  const pickReport = async () => {
    vi.mocked(dialog.showOpenDialog).mockResolvedValueOnce({
      canceled: false,
      filePaths: [reportPath],
    });
    expect(await invoke('select-artifact-file', 7)).toBe(await fs.realpath(reportPath));
  };
  return { invoke, publish, pickReport, reportPath, outputRoot, launchRoot, directoryGrants };
}

describe('live main artifact authorization', () => {
  it('preserves explicit parent grants in the native mixed file and directory dialog', async () => {
    const { invoke, reportPath, outputRoot, directoryGrants } = await createMainFileIpc();
    vi.mocked(dialog.showOpenDialog).mockResolvedValueOnce({
      canceled: false,
      filePaths: [reportPath],
    });
    expect(await invoke('select-file-or-directory', 7)).toBe(reportPath);
    expect(directoryGrants.isGrantedDirectory(7, outputRoot)).toBe(true);
  });

  it.skipIf(process.platform === 'win32')(
    'does not follow a replacement symlink at a previously approved directory root',
    async () => {
      const { invoke, reportPath, launchRoot, outputRoot } = await createMainFileIpc();
      await fs.rmdir(launchRoot);
      await fs.symlink(outputRoot, launchRoot, 'dir');
      expect(await invoke('read-artifact-file', 7, reportPath)).toMatchObject({ found: false });
      expect(
        await invoke('read-artifact-file', 7, path.join(launchRoot, path.basename(reportPath)))
      ).toMatchObject({ found: false });
      expect(await invoke('trash-artifact-files', 7, [reportPath])).toMatchObject([
        { status: 'failed' },
      ]);
      expect(shell.trashItem).not.toHaveBeenCalled();
    }
  );
  it('copies complete UTF-8 contents beyond the preview limit, including relative paths', async () => {
    const { invoke, pickReport, reportPath, outputRoot } = await createMainFileIpc();
    const contents = '# Report\n\n' + 'é — 😀\n'.repeat(220_000) + '\nFinal paragraph.';
    await fs.writeFile(reportPath, contents);
    await pickReport();
    expect(await invoke('read-artifact-file', 7, reportPath)).toMatchObject({ truncated: true });
    await invoke('copy-artifact-contents', 7, path.basename(reportPath), outputRoot);
    expect(clipboard.writeText).toHaveBeenCalledWith(contents);
    expect(dialog.showOpenDialog).toHaveBeenCalledTimes(1);
  });

  it('blocks unauthorized copy contents requests without changing the clipboard', async () => {
    const { invoke, pickReport, reportPath, outputRoot, launchRoot } = await createMainFileIpc();
    const neighbor = path.join(outputRoot, 'private.md');
    await fs.writeFile(neighbor, 'Private');
    const link = path.join(launchRoot, 'escape.md');
    await fs.symlink(neighbor, link);
    await pickReport();
    for (const [windowId, file] of [
      [8, reportPath],
      [7, neighbor],
      [7, link],
      [7, launchRoot],
      [7, path.join(launchRoot, 'missing.md')],
    ] as const) {
      await expect(invoke('copy-artifact-contents', windowId, file)).rejects.toThrow();
    }
    expect(clipboard.writeText).not.toHaveBeenCalled();
  });

  it('rejects oversized and non-text copy contents without copying a partial file', async () => {
    const { invoke, reportPath, launchRoot } = await createMainFileIpc();
    const oversized = path.join(launchRoot, 'large.txt');
    await fs.copyFile(reportPath, oversized);
    await fs.truncate(oversized, 20 * 1024 * 1024 + 1);
    await expect(invoke('copy-artifact-contents', 7, oversized)).rejects.toThrow('20 MiB');
    const binary = path.join(launchRoot, 'binary.txt');
    await fs.writeFile(binary, new Uint8Array([65, 0, 66]));
    await expect(invoke('copy-artifact-contents', 7, binary)).rejects.toThrow('UTF-8');
    await fs.writeFile(binary, new Uint8Array([0xff, 0xfe]));
    await expect(invoke('copy-artifact-contents', 7, binary)).rejects.toThrow('UTF-8');
    expect(clipboard.writeText).not.toHaveBeenCalled();
  });

  it('rejects a large binary after one bounded read', async () => {
    const { invoke, launchRoot } = await createMainFileIpc();
    const binary = path.join(launchRoot, 'large-binary.txt');
    await fs.writeFile(binary, new Uint8Array([65, 0, 66]));
    await fs.truncate(binary, 20 * 1024 * 1024);
    const handle = await fs.open(binary, 'r');
    const read = vi.spyOn(handle, 'read');
    const close = vi.spyOn(handle, 'close');
    const open = vi.spyOn(fs, 'open').mockResolvedValueOnce(handle);
    try {
      await expect(invoke('copy-artifact-contents', 7, binary)).rejects.toThrow('UTF-8');
      expect(read).toHaveBeenCalledOnce();
      expect(read.mock.calls[0][0]).toHaveLength(64 * 1024);
      expect(close).toHaveBeenCalledOnce();
      expect(clipboard.writeText).not.toHaveBeenCalled();
    } finally {
      open.mockRestore();
      read.mockRestore();
      close.mockRestore();
    }
  });

  it('preserves split UTF-8 characters and rejects a malformed final chunk', async () => {
    const { invoke, pickReport, reportPath } = await createMainFileIpc();
    const content = 'a'.repeat(64 * 1024 - 1) + '😀é';
    await fs.writeFile(reportPath, content);
    await pickReport();
    await invoke('copy-artifact-contents', 7, reportPath);
    expect(clipboard.writeText).toHaveBeenCalledWith(content);
    vi.mocked(clipboard.writeText).mockClear();
    for (const suffix of [new Uint8Array([0xe2, 0x82]), new Uint8Array([0])]) {
      await fs.writeFile(reportPath, content);
      await fs.appendFile(reportPath, suffix);
      await expect(invoke('copy-artifact-contents', 7, reportPath)).rejects.toThrow('UTF-8');
      expect(clipboard.writeText).not.toHaveBeenCalled();
    }
  });

  it('copies an empty text file successfully', async () => {
    const { invoke, pickReport, reportPath } = await createMainFileIpc();
    await fs.writeFile(reportPath, '');
    await pickReport();
    await invoke('copy-artifact-contents', 7, reportPath);
    expect(clipboard.writeText).toHaveBeenCalledWith('');
  });

  it('returns filesystem creation and modification times and observes later file changes', async () => {
    const { invoke, pickReport, reportPath } = await createMainFileIpc();
    await pickReport();
    const modified = new Date('2025-06-01T09:10:11.000Z');
    await fs.utimes(reportPath, modified, modified);
    const stats = await fs.stat(reportPath);
    expect(await invoke('get-artifact-file-timestamps', 7, [reportPath, reportPath])).toEqual({
      [reportPath]: {
        createdAt: stats.birthtimeMs === 0 ? null : stats.birthtime.toISOString(),
        modifiedAt: modified.toISOString(),
      },
    });
    const updated = new Date('2026-09-08T12:34:56.000Z');
    await fs.utimes(reportPath, updated, updated);
    expect(await invoke('get-artifact-file-timestamps', 7, [reportPath])).toMatchObject({
      [reportPath]: { modifiedAt: updated.toISOString() },
    });
    expect(dialog.showOpenDialog).toHaveBeenCalledTimes(1);
    expect(shell.openPath).not.toHaveBeenCalled();
  });

  it('keeps missing, directory, neighboring, other-window and escaping-symlink timestamps unavailable', async () => {
    const { invoke, pickReport, reportPath, outputRoot, launchRoot } = await createMainFileIpc();
    const privatePath = path.join(outputRoot, 'private.md');
    const missingPath = path.join(launchRoot, 'missing.md');
    const escapedPath = path.join(launchRoot, 'escape.md');
    await fs.writeFile(privatePath, 'private');
    await fs.symlink(privatePath, escapedPath);
    await pickReport();
    expect(
      await invoke('get-artifact-file-timestamps', 7, [
        privatePath,
        missingPath,
        launchRoot,
        escapedPath,
      ])
    ).toEqual({
      [privatePath]: null,
      [missingPath]: null,
      [launchRoot]: null,
      [escapedPath]: null,
    });
    expect(await invoke('get-artifact-file-timestamps', 8, [reportPath])).toEqual({
      [reportPath]: null,
    });
  });

  it('does not substitute ctime when filesystem creation time is unavailable', async () => {
    const { invoke, pickReport, reportPath } = await createMainFileIpc();
    await pickReport();
    const stats = await fs.stat(reportPath);
    stats.birthtimeMs = 0;
    stats.birthtime = new Date(0);
    const stat = vi.spyOn(fs, 'stat').mockResolvedValueOnce(stats);
    try {
      expect(await invoke('get-artifact-file-timestamps', 7, [reportPath])).toEqual({
        [reportPath]: { createdAt: null, modifiedAt: stats.mtime.toISOString() },
      });
    } finally {
      stat.mockRestore();
    }
  });

  it('rejects malformed or oversized timestamp batches', async () => {
    const { invoke, reportPath } = await createMainFileIpc();
    for (const request of [null, [12], [''], ['x'.repeat(4097)], Array(201).fill(reportPath)]) {
      await expect(invoke('get-artifact-file-timestamps', 7, request)).rejects.toThrow(
        'Invalid artifact timestamp batch'
      );
    }
  });

  it('classifies repository documents, worktrees and missing files without guessing from directory names', async () => {
    const { invoke, launchRoot } = await createMainFileIpc();
    const repo = path.join(launchRoot, 'project');
    const worktree = path.join(launchRoot, 'worktree');
    const ordinary = path.join(launchRoot, 'src');
    await fs.mkdir(path.join(repo, '.git'), { recursive: true });
    await fs.mkdir(path.join(repo, 'docs'));
    await fs.mkdir(worktree);
    await fs.writeFile(path.join(worktree, '.git'), 'gitdir: /elsewhere/worktrees/topic');
    await fs.mkdir(ordinary);
    const repoDoc = path.join(repo, 'docs', 'README.md');
    const missingDoc = path.join(repo, 'docs', 'removed.pdf');
    const worktreeData = path.join(worktree, 'data.json');
    const ordinaryDoc = path.join(ordinary, 'report.md');
    await fs.writeFile(repoDoc, '# Repository documentation');
    await fs.writeFile(worktreeData, '{}');
    await fs.writeFile(ordinaryDoc, '# Deliverable');
    expect(
      await invoke('classify-artifact-repositories', 7, [
        repoDoc,
        missingDoc,
        worktreeData,
        ordinaryDoc,
        repoDoc,
      ])
    ).toEqual({ repositoryPaths: [repoDoc, missingDoc, worktreeData], unavailablePaths: [] });
    expect(dialog.showOpenDialog).not.toHaveBeenCalled();
    expect(shell.openPath).not.toHaveBeenCalled();
  });

  it('guards repository classification with the exact per-window file capability', async () => {
    const { invoke, pickReport, reportPath, outputRoot, launchRoot } = await createMainFileIpc();
    await fs.mkdir(path.join(outputRoot, '.git'));
    const sibling = path.join(outputRoot, 'private.md');
    await fs.writeFile(sibling, 'private');
    await pickReport();
    expect(await invoke('classify-artifact-repositories', 7, [reportPath, sibling])).toEqual({
      repositoryPaths: [reportPath],
      unavailablePaths: [sibling],
    });
    expect(await invoke('classify-artifact-repositories', 8, [reportPath])).toEqual({
      repositoryPaths: [],
      unavailablePaths: [reportPath],
    });
    const escaped = path.join(launchRoot, 'escape.md');
    await fs.symlink(sibling, escaped);
    expect(await invoke('classify-artifact-repositories', 7, [escaped])).toEqual({
      repositoryPaths: [],
      unavailablePaths: [escaped],
    });
    expect(await invoke('read-file', 7, reportPath)).toMatchObject({
      error: expect.stringContaining('outside approved roots'),
    });
  });

  it('rejects invalid or oversized repository classification batches', async () => {
    const { invoke, reportPath } = await createMainFileIpc();
    for (const request of [null, [12], [''], Array(201).fill(reportPath)]) {
      await expect(invoke('classify-artifact-repositories', 7, request)).rejects.toThrow(
        'Invalid artifact repository batch'
      );
    }
  });

  it('refuses renderer-only artifact access outside approved roots', async () => {
    const { invoke, publish, reportPath } = await createMainFileIpc();
    expect(await publish([reportPath])).toBe(false);
    expect(await invoke('read-artifact-file', 7, reportPath)).toMatchObject({
      found: false,
      error: expect.stringContaining('outside approved roots'),
    });
    for (const action of ['open-artifact-file', 'reveal-artifact-file', 'copy-artifact-contents']) {
      await expect(invoke(action, 7, reportPath)).rejects.toThrow('outside approved roots');
    }
    expect(await invoke('trash-artifact-files', 7, [reportPath])).toMatchObject([
      { status: 'failed', error: expect.stringContaining('outside approved roots') },
    ]);
    expect(shell.openPath).not.toHaveBeenCalled();
    expect(shell.showItemInFolder).not.toHaveBeenCalled();
    expect(shell.trashItem).not.toHaveBeenCalled();
    expect(dialog.showOpenDialog).not.toHaveBeenCalled();
  });

  it('reveals unsupported files instead of launching them', async () => {
    const { invoke, launchRoot } = await createMainFileIpc();
    for (const file of [
      'script.command',
      'run.bat',
      'app.ps1',
      'executable.app',
      'link.desktop',
      'run.EXE',
    ]) {
      const filePath = path.join(launchRoot, file);
      await fs.writeFile(filePath, 'content');
      expect(await invoke('open-artifact-file', 7, filePath)).toBe(false);
      expect(shell.showItemInFolder).toHaveBeenCalledWith(await fs.realpath(filePath));
    }
    expect(shell.openPath).not.toHaveBeenCalled();
  });

  it('supports relative previews, document titles, open and reveal through the same capability', async () => {
    const { invoke, pickReport, reportPath, outputRoot } = await createMainFileIpc();
    await pickReport();
    expect(
      await invoke('read-artifact-file', 7, path.basename(reportPath), outputRoot)
    ).toMatchObject({ error: null });
    expect(await invoke('read-artifact-titles', 7, [{ filePath: reportPath }])).toEqual({
      [reportPath]: 'Repair plan',
    });
    expect(await invoke('open-artifact-file', 7, reportPath)).toBe(true);
    await invoke('reveal-artifact-file', 7, reportPath);
    expect(shell.openPath).toHaveBeenCalledWith(await fs.realpath(reportPath));
    expect(shell.showItemInFolder).toHaveBeenCalledWith(await fs.realpath(reportPath));
    expect(dialog.showOpenDialog).toHaveBeenCalledTimes(1);
  });

  it('previews a folder the user approved in an earlier run without asking again', async () => {
    const { invoke, reportPath, outputRoot, directoryGrants } = await createMainFileIpc();

    // What the picker records when the user clicks "Select this file to grant access".
    directoryGrants.grantSelectedPath(7, outputRoot);

    // A later window in a later run: the stored grant still counts, so an agent
    // deliverable under that folder previews without a second authorization.
    expect(await invoke('read-artifact-file', 8, reportPath)).toMatchObject({
      content: '# Repair plan\n\nSession output.',
      error: null,
      found: true,
    });
    expect(dialog.showOpenDialog).not.toHaveBeenCalled();
  });

  it('does not grant neighboring files, another window or generic file IPC', async () => {
    const { invoke, pickReport, reportPath, outputRoot } = await createMainFileIpc();
    const sibling = path.join(outputRoot, 'private.md');
    await fs.writeFile(sibling, 'private');
    await pickReport();
    for (const [windowId, filePath] of [
      [7, sibling],
      [8, reportPath],
    ] as const) {
      expect(await invoke('read-artifact-file', windowId, filePath)).toMatchObject({
        error: expect.stringContaining('outside approved roots'),
      });
    }
    expect(await invoke('read-file', 7, reportPath)).toMatchObject({
      error: expect.stringContaining('outside approved roots'),
    });
  });

  it('never turns a routing change into a new grant or widens a native grant to trash access', async () => {
    const { invoke, publish, pickReport, reportPath, outputRoot } = await createMainFileIpc();
    const nextReport = path.join(outputRoot, 'next.md');
    await fs.writeFile(nextReport, '# Next');
    await pickReport();
    expect(await publish([nextReport])).toBe(false);
    await invoke('set-artifact-routing-config', 7, null);
    expect(await invoke('read-artifact-file', 7, reportPath)).toMatchObject({ error: null });
    expect(await invoke('read-artifact-file', 7, nextReport)).toMatchObject({
      error: expect.stringContaining('outside approved roots'),
    });
    expect(await invoke('trash-artifact-files', 7, [reportPath])).toMatchObject([
      { status: 'failed' },
    ]);
    expect(shell.trashItem).not.toHaveBeenCalled();
  });

  it('trashes an authorized output once and reports each denied or failed file honestly', async () => {
    const { invoke, publish, outputRoot, launchRoot } = await createMainFileIpc();
    const reportPath = path.join(launchRoot, 'authorized.md');
    await fs.writeFile(reportPath, 'approved');
    const failedFile = path.join(launchRoot, 'failed.md');
    const deniedFile = path.join(outputRoot, 'private.md');
    await fs.writeFile(failedFile, 'keep');
    await fs.writeFile(deniedFile, 'private');
    expect(await publish([reportPath])).toBe(true);
    vi.mocked(shell.trashItem).mockImplementation(async (filePath) => {
      if (filePath === (await fs.realpath(failedFile))) {
        throw Object.assign(new Error('Trash is unavailable'), { code: 'ENOENT' });
      }
    });
    const result = await invoke('trash-artifact-files', 7, [
      reportPath,
      reportPath,
      deniedFile,
      failedFile,
    ]);
    expect(result).toEqual([
      { path: reportPath, status: 'trashed' },
      {
        path: deniedFile,
        status: 'failed',
        error: expect.stringContaining('outside approved roots'),
      },
      { path: failedFile, status: 'failed', error: 'Trash is unavailable' },
    ]);
    expect(shell.trashItem).toHaveBeenCalledTimes(2);
    expect(shell.trashItem).toHaveBeenCalledWith(await fs.realpath(reportPath));
    expect(await fs.readFile(failedFile, 'utf8')).toBe('keep');
    expect(await fs.readFile(deniedFile, 'utf8')).toBe('private');
  });

  it('does not trash folders, symlinks or another window’s session files', async () => {
    const { invoke, publish, launchRoot } = await createMainFileIpc();
    const reportPath = path.join(launchRoot, 'authorized.md');
    await fs.writeFile(reportPath, 'approved');
    expect(await publish([reportPath])).toBe(true);
    const link = path.join(launchRoot, 'link.md');
    await fs.symlink(reportPath, link);
    expect(await invoke('trash-artifact-files', 7, [launchRoot, link])).toEqual([
      { path: launchRoot, status: 'failed', error: expect.stringContaining('Only regular files') },
      { path: link, status: 'failed', error: expect.stringContaining('Only regular files') },
    ]);
    expect(await invoke('trash-artifact-files', 8, [reportPath])).toEqual([
      {
        path: reportPath,
        status: 'failed',
        error: expect.stringContaining('outside approved roots'),
      },
    ]);
    expect(shell.trashItem).not.toHaveBeenCalled();
  });

  it('reports already-missing authorized files without claiming to have trashed them', async () => {
    const { invoke, launchRoot } = await createMainFileIpc();
    const missing = path.join(launchRoot, 'missing.md');
    expect(await invoke('trash-artifact-files', 7, [missing])).toEqual([
      { path: missing, status: 'missing' },
    ]);
    expect(shell.trashItem).not.toHaveBeenCalled();
  });

  it('rejects malformed and oversized Trash batches before touching any file', async () => {
    const { invoke, reportPath } = await createMainFileIpc();
    for (const requested of [
      null,
      [],
      ['relative.md'],
      [123],
      [reportPath, '../escape.md'],
      Array(501).fill(reportPath),
    ]) {
      await expect(invoke('trash-artifact-files', 7, requested)).rejects.toThrow('Select between');
    }
    expect(shell.trashItem).not.toHaveBeenCalled();
  });

  it('still rejects source files and directories as session document capabilities', async () => {
    const { publish, outputRoot } = await createMainFileIpc();
    const source = path.join(outputRoot, 'source.ts');
    const directory = path.join(outputRoot, 'directory.md');
    await fs.writeFile(source, 'export {};');
    await fs.mkdir(directory);
    expect(await publish([source, directory])).toBe(false);
  });

  it('does not grant the outside target of a workspace symlink named in the session inventory', async () => {
    const { invoke, publish, launchRoot } = await createMainFileIpc();
    const reportPath = path.join(launchRoot, 'authorized.md');
    await fs.writeFile(reportPath, 'approved');
    const outsideRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-outside-secret-'));
    temporaryDirectories.push(outsideRoot);
    const secret = path.join(outsideRoot, 'outside-note.md');
    await fs.writeFile(secret, 'OUTSIDE-ROOT-MARKER');
    const fileLink = path.join(launchRoot, 'link-note.md');
    await fs.symlink(secret, fileLink);
    const directoryLink = path.join(launchRoot, 'linked-dir');
    await fs.symlink(outsideRoot, directoryLink);

    expect(await publish([fileLink, path.join(directoryLink, 'outside-note.md')])).toBe(false);
    for (const filePath of [secret, fileLink, path.join(directoryLink, 'outside-note.md')]) {
      expect(await invoke('read-artifact-file', 7, filePath)).toMatchObject({
        content: '',
        error: expect.stringContaining('outside approved roots'),
      });
      await expect(invoke('copy-artifact-contents', 7, filePath)).rejects.toThrow(
        'outside approved roots'
      );
    }

    expect(await publish([reportPath, fileLink])).toBe(true);
    expect(await invoke('read-artifact-file', 7, reportPath)).toMatchObject({ error: null });
    expect(await invoke('read-artifact-file', 7, fileLink)).toMatchObject({
      error: expect.stringContaining('outside approved roots'),
    });
    expect(clipboard.writeText).not.toHaveBeenCalled();
  });

  it('keeps granting a workspace symlink whose target stays inside the approved roots', async () => {
    const { invoke, publish, launchRoot } = await createMainFileIpc();
    const inside = path.join(launchRoot, 'real-note.md');
    await fs.writeFile(inside, 'inside');
    const link = path.join(launchRoot, 'link-note.md');
    await fs.symlink(inside, link);
    expect(await publish([link])).toBe(true);
    expect(await invoke('read-artifact-file', 7, link)).toMatchObject({
      content: 'inside',
      error: null,
    });
  });

  it.each(['read-artifact-file', 'read-file', 'read-artifact-titles'])(
    'blocks symlinks swapped into %s after authorization',
    async (channel) => {
      const { invoke, launchRoot, outputRoot } = await createMainFileIpc();
      const reportPath = path.join(launchRoot, 'authorized.md');
      await fs.writeFile(reportPath, '# Report');
      const secret = path.join(outputRoot, 'private.md');
      await fs.writeFile(secret, '# SWAPPED-SECRET-MARKER');
      const canonicalReport = await fs.realpath(reportPath);
      const originalOpen = fs.open.bind(fs);
      const open = vi.spyOn(fs, 'open').mockImplementation(async (filePath, ...rest) => {
        if (filePath === canonicalReport) {
          await fs.unlink(canonicalReport);
          await fs.symlink(secret, canonicalReport);
        }
        return originalOpen(filePath, ...rest);
      });
      try {
        const result = await invoke(
          channel,
          7,
          channel === 'read-artifact-titles' ? [{ filePath: reportPath }] : reportPath
        );
        expect(open).toHaveBeenCalledWith(canonicalReport, expect.any(Number));
        if (channel === 'read-artifact-titles') expect(result).toEqual({});
        else expect(result).toMatchObject({ found: false });
        expect(JSON.stringify(result)).not.toContain('SWAPPED-SECRET-MARKER');
      } finally {
        open.mockRestore();
      }
    }
  );

  it('rejects a symlink retargeted after validation and preserves ordinary directory access', async () => {
    const { invoke, pickReport, reportPath, outputRoot, launchRoot } = await createMainFileIpc();
    await pickReport();
    const otherFile = path.join(outputRoot, 'other.txt');
    await fs.writeFile(otherFile, 'private');
    await fs.unlink(reportPath);
    await fs.symlink(otherFile, reportPath);
    expect(await invoke('read-artifact-file', 7, reportPath)).toMatchObject({
      error: expect.stringContaining('outside approved roots'),
    });
    const launchFile = path.join(launchRoot, 'allowed.txt');
    await fs.writeFile(launchFile, 'allowed');
    expect(await invoke('read-artifact-file', 7, launchFile)).toMatchObject({
      content: 'allowed',
      error: null,
    });
  });
});
