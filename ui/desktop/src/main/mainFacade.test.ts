import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import ts from 'typescript';
import { describe, expect, it, vi } from 'vitest';

const directlyImportedModules = [
  'allowlist',
  'appIpc',
  'applicationMenu',
  'backendCertificateTrust',
  'fileIpc',
  'menuLocalization',
  'rendererIpc',
  'settingsIpc',
  'systemIpc',
  'windowChrome',
] as const;

const facade = ts.createSourceFile(
  'main.ts',
  fs.readFileSync(path.join(process.cwd(), 'src', 'main.ts'), 'utf8'),
  ts.ScriptTarget.Latest,
  true
);

function runStatement(
  predicate: (statement: ts.Statement) => boolean,
  bindings: Record<string, unknown>
) {
  const statement = facade.statements.find(predicate);
  expect(statement).toBeDefined();
  const compiled = ts.transpileModule(statement!.getText(facade), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  });
  vm.runInNewContext(compiled.outputText, bindings);
}

describe('full Desktop compatibility facade', () => {
  it('queues links until React is ready and delivers them even while other resources are loading', async () => {
    const reactReadyWindows = new Set<number>();
    const queuePendingDeepLink = vi.fn();
    const processProtocolUrl = vi.fn();
    const window = {
      id: 7,
      isMinimized: () => false,
      focus: vi.fn(),
      webContents: { isLoadingMainFrame: () => true },
    };
    const bindings = {
      windowMap: new Map([[7, window]]),
      reactReadyWindows,
      queuePendingDeepLink,
      processProtocolUrl,
      deliverRendererProtocolUrl: undefined as unknown as (
        url: string,
        parsed: URL
      ) => Promise<void>,
    };
    runStatement(
      (s) => ts.isFunctionDeclaration(s) && s.name?.text === 'deliverRendererProtocolUrl',
      bindings
    );
    const url = new URL('gosling://sessions/shared');
    await bindings.deliverRendererProtocolUrl(url.href, url);
    expect(queuePendingDeepLink).toHaveBeenCalledWith(7, url.href);
    expect(processProtocolUrl).not.toHaveBeenCalled();
    reactReadyWindows.add(7);
    await bindings.deliverRendererProtocolUrl(url.href, url);
    expect(processProtocolUrl).toHaveBeenCalledWith(url.href, url, window);
  });

  it('does not dispatch startup or open-url links in a secondary instance', async () => {
    const app = { on: vi.fn(), whenReady: vi.fn() };
    const findGoslingProtocolUrl = vi.fn();
    const bindings = {
      app,
      process: { platform: 'linux' },
      shouldQuitForSingleInstance: true,
      findGoslingProtocolUrl,
    };
    runStatement(
      (s) =>
        ts.isIfStatement(s) && s.getText(facade).includes('findGoslingProtocolUrl(process.argv)'),
      bindings
    );
    runStatement(
      (s) => ts.isExpressionStatement(s) && s.getText(facade).startsWith("app.on('open-url'"),
      bindings
    );
    await app.on.mock.calls[0][1]({}, 'gosling://sessions/shared');
    expect(findGoslingProtocolUrl).not.toHaveBeenCalled();
    expect(app.whenReady).not.toHaveBeenCalled();
  });

  it('schedules a single exit when quit events overlap', async () => {
    const bindings = {
      shutdownCleanupComplete: false,
      shutdownCleanupPromise: null as Promise<void> | null,
      runShutdownCleanup: vi.fn(async () => {}),
      app: { exit: vi.fn() },
      scheduleShutdownCleanup: undefined as unknown as (event: {
        preventDefault: () => void;
      }) => void,
    };
    runStatement(
      (s) => ts.isFunctionDeclaration(s) && s.name?.text === 'scheduleShutdownCleanup',
      bindings
    );
    const preventDefault = vi.fn();
    bindings.scheduleShutdownCleanup({ preventDefault });
    bindings.scheduleShutdownCleanup({ preventDefault });
    await bindings.shutdownCleanupPromise;
    expect(preventDefault).toHaveBeenCalledTimes(2);
    expect(bindings.runShutdownCleanup).toHaveBeenCalledOnce();
    expect(bindings.app.exit).toHaveBeenCalledOnce();
  });

  it.each([false, true])(
    'awaits pending last-window cleanup with no active leases and email failure %s',
    async (failed) => {
      let resolve!: () => void;
      const pending = new Promise<void>((done) => {
        resolve = done;
      });
      const cleanupAll = vi.fn(() => pending);
      const bindings = {
        desktopEmail: {
          stop: failed ? vi.fn().mockRejectedValue(new Error('stop failed')) : vi.fn(),
        },
        sessionRecoveryRegistry: { clearAll: vi.fn() },
        goslingServeLeases: { activeLeaseCount: () => 0, cleanupAll },
        cleanupRecordedBackendProcesses: vi.fn(),
        BACKEND_PROCESS_REGISTRY_PATH: '',
        log: { error: vi.fn() },
        clearAllWakelocks: vi.fn(),
        globalShortcut: { unregisterAll: vi.fn() },
        runShutdownCleanup: undefined as unknown as () => Promise<void>,
      };
      runStatement(
        (s) => ts.isFunctionDeclaration(s) && s.name?.text === 'runShutdownCleanup',
        bindings
      );
      const shutdown = bindings.runShutdownCleanup();
      await vi.waitFor(() => expect(cleanupAll).toHaveBeenCalledOnce());
      expect(bindings.cleanupRecordedBackendProcesses).not.toHaveBeenCalled();
      resolve();
      await shutdown;
      expect(bindings.cleanupRecordedBackendProcesses).toHaveBeenCalledOnce();
    }
  );

  it('keeps every extracted owner wired through the original entrypoint', () => {
    const mainSource = fs.readFileSync(path.join(process.cwd(), 'src', 'main.ts'), 'utf8');
    const rendererIpcSource = fs.readFileSync(
      path.join(process.cwd(), 'src', 'main', 'rendererIpc.ts'),
      'utf8'
    );

    expect(mainSource).toContain('Full Desktop compatibility facade');
    for (const moduleName of directlyImportedModules) {
      expect(mainSource).toContain(`from './main/${moduleName}'`);
    }
    expect(rendererIpcSource).toContain("from './gitIpc'");
  });

  it('keeps Forge pointed at the compatibility facade', () => {
    const forgeConfig = fs.readFileSync(path.join(process.cwd(), 'forge.config.ts'), 'utf8');

    expect(forgeConfig).toContain("entry: 'src/main.ts'");
    expect(forgeConfig).toContain("config: 'vite.main.config.mts'");
  });
});
