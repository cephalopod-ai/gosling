// @vitest-environment node
import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanupRecordedBackendProcesses, registerBackendProcess } from './backendProcessRegistry';

const { windowsExec } = vi.hoisted(() => ({ windowsExec: vi.fn() }));
vi.mock('child_process', async (importOriginal) => {
  const actual = await importOriginal<typeof import('child_process')>();
  windowsExec.mockImplementation(actual.execFile);
  return { ...actual, execFile: windowsExec };
});

const temporaryDirectories: string[] = [];
const spawnedProcesses: ChildProcess[] = [];

afterEach(async () => {
  vi.restoreAllMocks();
  for (const child of spawnedProcesses.splice(0)) {
    if (child.pid && !child.killed) child.kill('SIGKILL');
  }
  await Promise.all(
    temporaryDirectories
      .splice(0)
      .map((directory) => fs.rm(directory, { recursive: true, force: true }))
  );
});

// A real, controllable process rather than a mocked one: cleanupRecordedBackendProcesses
// decides liveness with process.kill(pid, 0) against actual OS state, which a fake pid
// number cannot exercise honestly.
function spawnSleeper(): ChildProcess {
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)']);
  spawnedProcesses.push(child);
  return child;
}

function waitForExit(child: ChildProcess): Promise<void> {
  return new Promise((resolve) => child.once('exit', () => resolve()));
}

const processRecord = {
  pid: 42,
  parentPid: 1,
  binaryPath: '/tmp/gosling',
  args: ['serve', '--platform', 'desktop'],
  workingDir: '/tmp',
  startedAt: '2026-08-27T00:00:00.000Z',
};

describe('Windows backend identity', () => {
  it('records a live identity and guards stale cleanup with its creation time', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');
    const record = { ...processRecord, binaryPath: 'C:\\Gosling\\gosling.exe', parentPid: 4242 };
    const platform = Object.getOwnPropertyDescriptor(process, 'platform')!;
    Object.defineProperty(process, 'platform', { value: 'win32' });
    try {
      const kill = vi.spyOn(process, 'kill').mockImplementation((pid) => {
        if (pid === record.pid) return true;
        throw Object.assign(new Error('No such process'), { code: 'ESRCH' });
      });
      windowsExec.mockClear();
      windowsExec.mockImplementationOnce((_shell, _args, _options, callback) =>
        callback(null, '134000000000000001\n')
      );
      await registerBackendProcess(registryPath, record);
      expect(JSON.parse(await fs.readFile(registryPath, 'utf8')).processes).toEqual([
        { ...record, windowsCreationTime: '134000000000000001' },
      ]);

      windowsExec.mockImplementationOnce((_shell, args: string[], _options, callback) => {
        const script = args[args.length - 1];
        expect(script).toContain('$backend.Handle');
        expect(script).toContain('$backend.Path');
        expect(script).toContain("if ($creationTime -ne '134000000000000001')");
        expect(script.indexOf('$creationTime -ne')).toBeLessThan(script.indexOf('taskkill.exe'));
        callback(null, 'different');
      });
      const logger = { info: vi.fn(), error: vi.fn(), warn: vi.fn() };
      await cleanupRecordedBackendProcesses(registryPath, logger);
      expect(JSON.parse(await fs.readFile(registryPath, 'utf8')).processes).toEqual([]);
      expect(kill.mock.calls.every(([, signal]) => signal === 0)).toBe(true);

      await fs.writeFile(registryPath, JSON.stringify({ version: 1, processes: [record] }));
      await cleanupRecordedBackendProcesses(registryPath, logger);
      expect(windowsExec).toHaveBeenCalledTimes(2);
    } finally {
      Object.defineProperty(process, 'platform', platform);
    }
  });
});

describe('backend process registry persistence', () => {
  it('publishes a complete registry through a same-directory rename', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');
    const rename = vi.spyOn(fs, 'rename');

    await registerBackendProcess(registryPath, processRecord);

    const publication = rename.mock.calls.filter(([, destination]) => destination === registryPath);
    expect(publication).toHaveLength(1);
    const [temporaryPath, destinationPath] = publication[0];
    expect(path.dirname(temporaryPath.toString())).toBe(directory);
    expect(destinationPath).toBe(registryPath);
    expect(JSON.parse(await fs.readFile(registryPath, 'utf8'))).toEqual({
      version: 1,
      processes: [processRecord],
    });
    expect((await fs.readdir(directory)).some((name) => name.endsWith('.tmp'))).toBe(false);
  });

  it('removes the temporary registry when publication fails', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');
    const rename = fs.rename;
    vi.spyOn(fs, 'rename').mockImplementation((source, destination) =>
      destination === registryPath
        ? Promise.reject(new Error('simulated rename failure'))
        : rename(source, destination)
    );

    await expect(registerBackendProcess(registryPath, processRecord)).rejects.toThrow(
      'simulated rename failure'
    );

    expect((await fs.readdir(directory)).some((name) => name.endsWith('.tmp'))).toBe(false);
  });
});

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function pollUntil(predicate: () => boolean, timeoutMs = 3000): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return true;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  return predicate();
}

const silentLogger = { info: () => {}, error: () => {} };

// The command line has to look like a real `gosling serve --platform desktop`
// invocation, since isRecordedGoslingServeProcess shells out to the real `ps`
// rather than trusting the registry's own recorded args.
const GOSLING_SERVE_SHAPE_ARGS = [
  '-e',
  'setInterval(() => {}, 1000)',
  '--',
  'serve',
  '--platform',
  'desktop',
];

describe.skipIf(process.platform === 'win32')('cleanupRecordedBackendProcesses', () => {
  it.each([false, true])(
    'reaps same-group descendants when leader already exited=%s',
    async (leaderExited) => {
      const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
      temporaryDirectories.push(directory);
      const registryPath = path.join(directory, 'backend-processes.json');
      const script = `const { spawn } = require('node:child_process');
      const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
      child.unref();
      console.log(child.pid);
      ${leaderExited ? 'process.exit(0)' : 'setInterval(() => {}, 1000)'};`;
      const backend = spawn(
        process.execPath,
        ['-e', script, '--', 'serve', '--platform', 'desktop'],
        {
          detached: true,
          stdio: ['ignore', 'pipe', 'ignore'],
        }
      );
      spawnedProcesses.push(backend);
      const descendant = await new Promise<number>((resolve) =>
        backend.stdout!.once('data', (data) => resolve(Number(data.toString().trim())))
      );
      try {
        if (leaderExited) await pollUntil(() => backend.exitCode !== null);
        await registerBackendProcess(registryPath, {
          ...processRecord,
          pid: backend.pid!,
          parentPid: process.pid,
          binaryPath: process.execPath,
        });
        await cleanupRecordedBackendProcesses(registryPath, silentLogger);
        expect(await pollUntil(() => !isAlive(descendant))).toBe(true);
        expect(JSON.parse(await fs.readFile(registryPath, 'utf8')).processes).toEqual([]);
      } finally {
        try {
          process.kill(-backend.pid!, 'SIGKILL');
        } catch {
          /* Group already exited. */
        }
      }
    }
  );

  it('preserves a backend registered while stale-process cleanup is in flight', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');
    const backend = spawn(process.execPath, GOSLING_SERVE_SHAPE_ARGS, { detached: true });
    spawnedProcesses.push(backend);
    await registerBackendProcess(registryPath, {
      ...processRecord,
      pid: backend.pid!,
      parentPid: process.pid,
      binaryPath: process.execPath,
    });
    const fresh = { ...processRecord, pid: 987654, startedAt: '2026-10-12T00:00:00.000Z' };
    let registration: Promise<void> | undefined;
    await cleanupRecordedBackendProcesses(registryPath, {
      info: () => {
        registration = registerBackendProcess(registryPath, fresh);
      },
      error: vi.fn(),
    });
    await registration;
    const records = JSON.parse(await fs.readFile(registryPath, 'utf8')).processes;
    expect(records).toEqual([fresh]);
  });

  it('keeps a record whose spawning process is still alive, live or in the registry', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');

    const owner = spawnSleeper();
    const backend = spawn(process.execPath, GOSLING_SERVE_SHAPE_ARGS, { detached: true });
    spawnedProcesses.push(backend);
    await pollUntil(() => isAlive(owner.pid!) && isAlive(backend.pid!));

    const record = {
      pid: backend.pid!,
      parentPid: owner.pid!,
      binaryPath: process.execPath,
      args: ['serve', '--platform', 'desktop'],
      workingDir: directory,
      startedAt: new Date().toISOString(),
    };
    await fs.writeFile(registryPath, JSON.stringify({ version: 1, processes: [record] }));

    // This is the regression the incident produced: a record matching the
    // gosling-serve command-line shape whose owning process (a different,
    // still-running Gosling instance) had not exited was killed anyway.
    await cleanupRecordedBackendProcesses(registryPath, silentLogger);

    expect(isAlive(backend.pid!)).toBe(true);
    expect(JSON.parse(await fs.readFile(registryPath, 'utf8'))).toEqual({
      version: 1,
      processes: [record],
    });
  });

  it('terminates and drops a record whose spawning process has actually exited', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');

    const owner = spawn(process.execPath, ['-e', 'process.exit(0)']);
    spawnedProcesses.push(owner);
    await waitForExit(owner);
    expect(isAlive(owner.pid!)).toBe(false);

    const backend = spawn(process.execPath, GOSLING_SERVE_SHAPE_ARGS, { detached: true });
    spawnedProcesses.push(backend);
    await pollUntil(() => isAlive(backend.pid!));

    const record = {
      pid: backend.pid!,
      parentPid: owner.pid!,
      binaryPath: process.execPath,
      args: ['serve', '--platform', 'desktop'],
      workingDir: directory,
      startedAt: new Date().toISOString(),
    };
    await fs.writeFile(registryPath, JSON.stringify({ version: 1, processes: [record] }));

    await cleanupRecordedBackendProcesses(registryPath, silentLogger);

    expect(await pollUntil(() => !isAlive(backend.pid!))).toBe(true);
    expect(JSON.parse(await fs.readFile(registryPath, 'utf8'))).toEqual({
      version: 1,
      processes: [],
    });
  });

  it('terminates a record spawned by this process, which the quit sweep exists to reclaim', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-process-registry-'));
    temporaryDirectories.push(directory);
    const registryPath = path.join(directory, 'backend-processes.json');

    const backend = spawn(process.execPath, GOSLING_SERVE_SHAPE_ARGS, { detached: true });
    spawnedProcesses.push(backend);
    await pollUntil(() => isAlive(backend.pid!));

    // goslingServe records every backend with parentPid: process.pid, and
    // leaves the record in place when the backend outlives its cleanup
    // deadline. The still-alive-parent guard must not match the caller itself.
    const record = {
      pid: backend.pid!,
      parentPid: process.pid,
      binaryPath: process.execPath,
      args: ['serve', '--platform', 'desktop'],
      workingDir: directory,
      startedAt: new Date().toISOString(),
    };
    await fs.writeFile(registryPath, JSON.stringify({ version: 1, processes: [record] }));

    await cleanupRecordedBackendProcesses(registryPath, silentLogger);

    expect(await pollUntil(() => !isAlive(backend.pid!))).toBe(true);
    expect(JSON.parse(await fs.readFile(registryPath, 'utf8'))).toEqual({
      version: 1,
      processes: [],
    });
  });
});
