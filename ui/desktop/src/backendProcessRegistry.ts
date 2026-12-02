import { execFile, spawn } from 'child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import type { Logger } from './goslingServe';
import { withProcessFileLock } from './utils/processFileLock';

export interface BackendProcessRecord {
  pid: number;
  parentPid: number;
  binaryPath: string;
  args: string[];
  workingDir: string;
  startedAt: string;
  windowsCreationTime?: string;
}

interface BackendProcessRegistryFile {
  version: 1;
  processes: BackendProcessRecord[];
}

const TERMINATE_GRACE_MS = 3000;
const POLL_INTERVAL_MS = 100;
const registryUpdateQueues = new Map<string, Promise<void>>();

const runWindowsProcessQuery = (script: string): Promise<string | null> =>
  new Promise((resolve) => {
    const powershell = path.win32.join(
      process.env.SystemRoot || 'C:\\Windows',
      'System32',
      'WindowsPowerShell',
      'v1.0',
      'powershell.exe'
    );
    execFile(
      powershell,
      ['-NoProfile', '-NonInteractive', '-Command', script],
      { windowsHide: true, timeout: 5_000, maxBuffer: 4_096 },
      (error, stdout) => resolve(error ? null : stdout.trim())
    );
  });

const withWindowsBackendProcess = (record: BackendProcessRecord, operation: string): string => {
  const image = Buffer.from(path.win32.normalize(record.binaryPath), 'utf8').toString('base64');
  return `
    $ErrorActionPreference = 'Stop'
    $backend = Get-Process -Id ${record.pid} -ErrorAction SilentlyContinue
    if ($null -eq $backend) { 'different'; exit }
    try {
      # Keep a process handle open through taskkill so the PID cannot be recycled.
      $null = $backend.Handle
      $expectedImage = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('${image}'))
      if (![string]::Equals($backend.Path, $expectedImage, [StringComparison]::OrdinalIgnoreCase)) {
        'different'; exit
      }
      $creationTime = $backend.StartTime.ToFileTimeUtc().ToString([Globalization.CultureInfo]::InvariantCulture)
      ${operation}
    } finally {
      $backend.Dispose()
    }
  `;
};

const isBackendProcessRecord = (value: unknown): value is BackendProcessRecord => {
  if (!value || typeof value !== 'object') {
    return false;
  }

  const record = value as Partial<BackendProcessRecord>;
  return (
    typeof record.pid === 'number' &&
    Number.isInteger(record.pid) &&
    record.pid > 0 &&
    typeof record.parentPid === 'number' &&
    typeof record.binaryPath === 'string' &&
    Array.isArray(record.args) &&
    record.args.every((arg) => typeof arg === 'string') &&
    typeof record.workingDir === 'string' &&
    typeof record.startedAt === 'string'
  );
};

const delay = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

const readRecords = async (registryPath: string): Promise<BackendProcessRecord[]> => {
  let contents: string;
  try {
    contents = await fs.readFile(registryPath, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
      return [];
    }
    throw error;
  }

  const parsed = JSON.parse(contents) as BackendProcessRegistryFile | BackendProcessRecord[];
  const records = Array.isArray(parsed) ? parsed : parsed.processes;
  if (!Array.isArray(records)) {
    return [];
  }
  return records.filter(isBackendProcessRecord);
};

const writeRecords = async (
  registryPath: string,
  records: BackendProcessRecord[]
): Promise<void> => {
  await fs.mkdir(path.dirname(registryPath), { recursive: true });
  const file: BackendProcessRegistryFile = {
    version: 1,
    processes: records,
  };
  const temporaryPath = path.join(
    path.dirname(registryPath),
    `.${path.basename(registryPath)}.${randomUUID()}.tmp`
  );
  let renamed = false;
  try {
    const descriptor = await fs.open(temporaryPath, 'wx', 0o600);
    try {
      await descriptor.writeFile(`${JSON.stringify(file, null, 2)}\n`, 'utf8');
      await descriptor.sync();
    } finally {
      await descriptor.close();
    }
    await fs.rename(temporaryPath, registryPath);
    renamed = true;
    if (process.platform !== 'win32') {
      const directory = await fs.open(path.dirname(registryPath), 'r');
      try {
        await directory.sync();
      } finally {
        await directory.close();
      }
    }
  } finally {
    if (!renamed) {
      await fs.rm(temporaryPath, { force: true }).catch(() => undefined);
    }
  }
};

const updateRecords = async (
  registryPath: string,
  update: (records: BackendProcessRecord[]) => BackendProcessRecord[]
): Promise<void> => {
  const previousUpdate = registryUpdateQueues.get(registryPath) ?? Promise.resolve();
  const nextUpdate = previousUpdate
    .catch(() => undefined)
    .then(async () => {
      await withProcessFileLock(registryPath, async () => {
        const records = await readRecords(registryPath);
        await writeRecords(registryPath, update(records));
      });
    });

  registryUpdateQueues.set(registryPath, nextUpdate);
  try {
    await nextUpdate;
  } finally {
    if (registryUpdateQueues.get(registryPath) === nextUpdate) {
      registryUpdateQueues.delete(registryPath);
    }
  }
};

export const registerBackendProcess = async (
  registryPath: string,
  record: BackendProcessRecord
): Promise<void> => {
  if (process.platform === 'win32' && isBackendProcessRecord(record)) {
    const creationTime = await runWindowsProcessQuery(
      withWindowsBackendProcess(record, '$creationTime')
    );
    if (creationTime && /^\d+$/.test(creationTime)) {
      record = { ...record, windowsCreationTime: creationTime };
    }
  }
  await updateRecords(registryPath, (records) => {
    const remaining = records.filter((existing) => existing.pid !== record.pid);
    return [...remaining, record];
  });
};

export const unregisterBackendProcess = async (
  registryPath: string,
  pid: number
): Promise<void> => {
  await updateRecords(registryPath, (records) => records.filter((record) => record.pid !== pid));
};

const isProcessRunning = (pid: number): boolean => {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
};

const commandLineForPid = (pid: number): Promise<string | null> => {
  return new Promise((resolve) => {
    const child = spawn('ps', ['-p', String(pid), '-o', 'command='], {
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    let stdout = '';
    child.stdout?.on('data', (data) => {
      stdout += data.toString();
    });
    child.on('error', () => resolve(null));
    child.on('close', (code) => {
      resolve(code === 0 ? stdout.trim() : null);
    });
  });
};

const isRecordedGoslingServeProcess = async (record: BackendProcessRecord): Promise<boolean> => {
  if (!isProcessRunning(record.pid)) {
    // A vanished leader cannot have been replaced by an unrelated process;
    // descendants may still own its recorded group.
    return process.platform !== 'win32' && isProcessRunning(-record.pid);
  }

  if (process.platform === 'win32') {
    return record.args[0] === 'serve' && record.args.includes('desktop');
  }

  const commandLine = await commandLineForPid(record.pid);
  if (!commandLine) {
    return false;
  }

  return (
    commandLine.includes(path.basename(record.binaryPath)) &&
    commandLine.includes(' serve') &&
    commandLine.includes('--platform') &&
    commandLine.includes('desktop')
  );
};

const waitForProcessExit = async (pid: number, timeoutMs: number): Promise<boolean> => {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!isProcessRunning(pid)) {
      return true;
    }
    await delay(POLL_INTERVAL_MS);
  }
  return !isProcessRunning(pid);
};

const terminateProcess = async (pid: number): Promise<void> => {
  const target = -pid;
  if (!isProcessRunning(target)) {
    return;
  }

  try {
    process.kill(target, 'SIGTERM');
  } catch {
    return;
  }

  if (await waitForProcessExit(target, TERMINATE_GRACE_MS)) {
    return;
  }

  try {
    process.kill(target, 'SIGKILL');
  } catch {
    return;
  }
  await waitForProcessExit(target, TERMINATE_GRACE_MS);
};

const terminateRecordedWindowsProcess = async (record: BackendProcessRecord) => {
  if (typeof record.windowsCreationTime !== 'string' || !/^\d+$/.test(record.windowsCreationTime)) {
    // Older records provide no proof that the live Windows PID still belongs to Gosling.
    return 'different';
  }
  return runWindowsProcessQuery(
    withWindowsBackendProcess(
      record,
      `if ($creationTime -ne '${record.windowsCreationTime}') { 'different'; exit }
       & "$env:SystemRoot\\System32\\taskkill.exe" /pid ${record.pid} /f /t | Out-Null
       if ($LASTEXITCODE -eq 0) { 'terminated' }`
    )
  );
};

export const cleanupRecordedBackendProcesses = async (
  registryPath: string,
  logger: Logger
): Promise<void> => {
  const records = await readRecords(registryPath);
  const stillRunning: BackendProcessRecord[] = [];

  for (const record of records) {
    if (!(await isRecordedGoslingServeProcess(record))) {
      continue;
    }

    // "Looks like a gosling serve process" is not the same as "orphaned." This
    // registry file lives under userData, which two Electron instances can share
    // (a dev build launched without GOSLING_PLAYWRIGHT_USER_DATA_DIR, or two
    // windows on the same install) — a live instance's own backend then matches
    // this predicate too. Only reclaim a process whose spawning parent has
    // actually exited; a record whose parent is still alive belongs to a running
    // owner and is kept as-is, not touched or dropped from the registry.
    //
    // A record naming this process as its parent is never another instance's:
    // at quit it is a backend of ours that outlived its own cleanup deadline
    // and is left here precisely so this sweep reclaims it, and at startup
    // (before anything is spawned) it can only be a recycled PID.
    if (record.parentPid !== process.pid && isProcessRunning(record.parentPid)) {
      stillRunning.push(record);
      continue;
    }

    if (process.platform === 'win32') {
      const outcome = await terminateRecordedWindowsProcess(record);
      if (outcome === 'terminated') {
        logger.info(`Cleaned up stale gosling serve process ${record.pid}`);
      } else if (outcome !== 'different') {
        logger.error(`Could not verify cleanup of stale gosling serve process ${record.pid}`);
        stillRunning.push(record);
      }
      continue;
    }

    logger.info(`Cleaning up stale gosling serve process ${record.pid}`);
    await terminateProcess(record.pid);
    if (isProcessRunning(-record.pid)) {
      logger.error(`Stale gosling serve process ${record.pid} is still running after cleanup`);
      stillRunning.push(record);
    }
  }

  await updateRecords(registryPath, (current) => [
    ...current.filter(
      (record) =>
        !records.some(
          (checked) => checked.pid === record.pid && checked.startedAt === record.startedAt
        )
    ),
    ...stillRunning.filter((record) =>
      current.some(
        (existing) => existing.pid === record.pid && existing.startedAt === record.startedAt
      )
    ),
  ]);
};
