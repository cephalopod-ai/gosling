// @vitest-environment node
import fs from 'node:fs';
import fsPromises from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  acpTokenSubprotocol,
  buildLocalServeUrls,
  findGoslingBinaryPath,
  startGoslingServe,
} from './goslingServe';

const binaryName = process.platform === 'win32' ? 'gosling.exe' : 'gosling';
const tempDirs: string[] = [];
const originalCwd = process.cwd();
type ReadinessFetchInit = Parameters<typeof globalThis.fetch>[1];

function makeTempDir(): string {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'gosling-serve-test-'));
  tempDirs.push(tempDir);
  return tempDir;
}

function makeFile(filePath: string): string {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, '');
  fs.chmodSync(filePath, 0o755);
  return filePath;
}

function makeExecutable(filePath: string, contents: string): string {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, contents);
  fs.chmodSync(filePath, 0o755);
  return filePath;
}

// Fixture scripts must publish with `mv`: a plain redirect creates the file
// before its content is complete, and this would return a partial read.
async function waitForFileLines(filePath: string): Promise<string[]> {
  for (let attempt = 0; attempt < 500; attempt += 1) {
    if (fs.existsSync(filePath)) {
      const contents = fs.readFileSync(filePath, 'utf8').trim();
      if (contents) {
        return contents.split('\n');
      }
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error(`Timed out waiting for ${filePath}`);
}

describe('findGoslingBinaryPath', () => {
  afterEach(() => {
    vi.unstubAllEnvs();
    process.chdir(originalCwd);

    while (tempDirs.length > 0) {
      const tempDir = tempDirs.pop();
      if (tempDir) {
        fs.rmSync(tempDir, { recursive: true, force: true });
      }
    }
  });

  it('uses GOSLING_BINARY in development builds', () => {
    const tempDir = makeTempDir();
    const overridePath = makeFile(path.join(tempDir, 'override-gosling'));
    vi.stubEnv('GOSLING_BINARY', overridePath);

    expect(findGoslingBinaryPath({ isPackaged: false })).toBe(overridePath);
  });

  it('rejects GOSLING_BINARY in packaged builds', () => {
    const tempDir = makeTempDir();
    const resourcesPath = path.join(tempDir, 'resources');
    const overridePath = makeFile(path.join(tempDir, 'override-gosling'));
    makeFile(path.join(resourcesPath, 'bin', binaryName));
    vi.stubEnv('GOSLING_BINARY', overridePath);

    expect(() => findGoslingBinaryPath({ isPackaged: true, resourcesPath })).toThrow(
      'GOSLING_BINARY is only supported in development builds'
    );
  });

  it('prefers the staged binary over target builds in development builds', () => {
    const tempDir = makeTempDir();
    const desktopDir = path.join(tempDir, 'ui', 'desktop');
    const stagedPath = makeFile(path.join(desktopDir, 'src', 'bin', binaryName));
    const debugPath = makeFile(path.join(tempDir, 'target', 'debug', binaryName));
    const releasePath = makeFile(path.join(tempDir, 'target', 'release', binaryName));
    process.chdir(desktopDir);

    const resolvedPath = findGoslingBinaryPath({ isPackaged: false });
    expect(fs.realpathSync(resolvedPath)).toBe(fs.realpathSync(stagedPath));
    expect(fs.realpathSync(resolvedPath)).not.toBe(fs.realpathSync(releasePath));
    expect(fs.realpathSync(resolvedPath)).not.toBe(fs.realpathSync(debugPath));
  });

  it('uses the bundled gosling binary in packaged builds', () => {
    const tempDir = makeTempDir();
    const resourcesPath = path.join(tempDir, 'resources');
    const bundledPath = makeFile(path.join(resourcesPath, 'bin', binaryName));

    expect(findGoslingBinaryPath({ isPackaged: true, resourcesPath })).toBe(bundledPath);
  });
});

describe('buildLocalServeUrls', () => {
  // The secret must not appear in any URL: these strings reach logs, crash
  // reports, and startup diagnostics (SEC-GOS-001).
  it('builds HTTP and WS URLs without a credential', () => {
    expect(buildLocalServeUrls(1234, 'http')).toEqual({
      httpBaseUrl: 'http://127.0.0.1:1234',
      statusUrl: 'http://127.0.0.1:1234/status',
      healthUrl: 'http://127.0.0.1:1234/health',
      acpUrl: 'ws://127.0.0.1:1234/acp',
      redactedAcpUrl: 'ws://127.0.0.1:1234/acp',
    });
  });

  it('builds HTTPS and WSS URLs without a credential', () => {
    expect(buildLocalServeUrls(1234, 'https')).toEqual({
      httpBaseUrl: 'https://127.0.0.1:1234',
      statusUrl: 'https://127.0.0.1:1234/status',
      healthUrl: 'https://127.0.0.1:1234/health',
      acpUrl: 'wss://127.0.0.1:1234/acp',
      redactedAcpUrl: 'wss://127.0.0.1:1234/acp',
    });
  });

  it('carries the secret in the subprotocol instead', () => {
    expect(acpTokenSubprotocol('secret')).toBe('gosling.token.secret');
  });
});

describe('startGoslingServe', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
    process.chdir(originalCwd);

    while (tempDirs.length > 0) {
      const tempDir = tempDirs.pop();
      if (tempDir) {
        fs.rmSync(tempDir, { recursive: true, force: true });
      }
    }
  });

  it.skipIf(process.platform === 'win32')(
    'observes an early exit while registry publication is delayed',
    async () => {
      const tempDir = makeTempDir();
      const marker = path.join(tempDir, 'started');
      const processRegistryPath = path.join(tempDir, 'backend-processes.json');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        `#!/usr/bin/env sh\nprintf started > '${marker}'\nexit 7\n`
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);
      const rename = fsPromises.rename.bind(fsPromises);
      let release!: () => void;
      const blocked = new Promise<void>((resolve) => {
        release = resolve;
      });
      vi.spyOn(fsPromises, 'rename').mockImplementationOnce(async (source, destination) => {
        await blocked;
        await rename(source, destination);
      });
      const logger = { info: vi.fn(), error: vi.fn() };
      const startup = startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        processRegistryPath,
        logger,
        readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
      });
      let exitWasObserved = false;
      try {
        await waitForFileLines(marker);
        for (let attempt = 0; attempt < 20; attempt += 1) {
          exitWasObserved = logger.info.mock.calls.some((call) =>
            String(call[0]).includes('process exited')
          );
          if (exitWasObserved) break;
          await new Promise((resolve) => setTimeout(resolve, 10));
        }
      } finally {
        release();
      }
      await expect(startup).rejects.toThrow('Process exited with code 7');
      expect(exitWasObserved).toBe(true);
      expect(JSON.parse(fs.readFileSync(processRegistryPath, 'utf8')).processes).toEqual([]);
    }
  );

  it.skipIf(process.platform === 'win32')(
    'finishes cleanup when spawning fails before a child exists',
    async () => {
      const tempDir = makeTempDir();
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        '#!/missing-gosling-test-interpreter\n'
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);
      await expect(
        startGoslingServe({
          serverSecret: 'test-secret',
          dir: tempDir,
          logger: { info: vi.fn(), error: vi.fn() },
        })
      ).rejects.toThrow('did not become ready');
    }
  );

  it.skipIf(process.platform === 'win32')(
    'retries observed bind collisions at most three times',
    async () => {
      const tempDir = makeTempDir();
      const marker = path.join(tempDir, 'attempts');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        `#!/usr/bin/env sh
printf 'attempt\n' >> '${marker}'
while [ "$#" -gt 0 ]; do
  if [ "$1" = '--port' ]; then shift; port="$1"; fi
  shift
done
printf 'gosling serve could not use http://127.0.0.1:%s: Address already in use (os error 48)\n' "$port" >&2
exit 1
`
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);
      await expect(
        startGoslingServe({
          serverSecret: 'test-secret',
          dir: tempDir,
          logger: { info: vi.fn(), error: vi.fn() },
          readinessFetch: vi.fn(async () => new Response(null, { status: 503 })),
        })
      ).rejects.toThrow('Address already in use');
      expect(fs.readFileSync(marker, 'utf8').trim().split('\n')).toHaveLength(3);
    }
  );

  it.skipIf(process.platform === 'win32')('uses the injected readiness fetch', async () => {
    const tempDir = makeTempDir();
    const goslingPath = makeExecutable(
      path.join(tempDir, 'gosling'),
      '#!/usr/bin/env sh\nwhile true; do sleep 1; done\n'
    );
    vi.stubEnv('GOSLING_BINARY', goslingPath);

    const readinessUrls: string[] = [];
    const readinessFetch = vi.fn(async (input: string, _init?: ReadinessFetchInit) => {
      readinessUrls.push(input);
      return new Response(null, { status: 200 });
    });

    const result = await startGoslingServe({
      serverSecret: 'test-secret',
      dir: tempDir,
      readinessFetch,
    });

    try {
      expect(readinessFetch).toHaveBeenCalledTimes(1);
      expect(readinessUrls[0]).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/status$/);
    } finally {
      await result.cleanup();
    }
  });

  it.skipIf(process.platform === 'win32')(
    'records and unregisters the launched backend process',
    async () => {
      const tempDir = makeTempDir();
      const processRegistryPath = path.join(tempDir, 'backend-processes.json');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        '#!/usr/bin/env sh\nwhile true; do sleep 1; done\n'
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        processRegistryPath,
        readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
      });

      try {
        const registry = JSON.parse(fs.readFileSync(processRegistryPath, 'utf8'));
        expect(registry.processes).toHaveLength(1);
        expect(registry.processes[0]).toMatchObject({
          pid: result.process.pid,
          binaryPath: goslingPath,
          args: expect.arrayContaining(['serve', '--platform', 'desktop']),
          workingDir: tempDir,
        });
      } finally {
        await result.cleanup();
      }

      const registryAfterCleanup = JSON.parse(fs.readFileSync(processRegistryPath, 'utf8'));
      expect(registryAfterCleanup.processes).toEqual([]);
    }
  );

  it.skipIf(process.platform === 'win32')(
    'passes a shell identity and independent runtime namespace to the backend',
    async () => {
      const tempDir = makeTempDir();
      const argsPath = path.join(tempDir, 'args.txt');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        [
          '#!/usr/bin/env sh',
          'printf "%s\\n" "$@" > "$TEST_ARGS_PATH.tmp" && mv "$TEST_ARGS_PATH.tmp" "$TEST_ARGS_PATH"',
          'while true; do sleep 1; done',
          '',
        ].join('\n')
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        shell: {
          id: 'math_mcp',
          displayName: 'Math',
          version: '2',
          runtimeNamespace: 'math_mcp',
          provisioningPath: '/profiles/math.json',
        },
        env: { TEST_ARGS_PATH: argsPath },
        readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
      });

      try {
        const args = await waitForFileLines(argsPath);
        expect(args).toEqual(
          expect.arrayContaining([
            '--shell-id',
            'math_mcp',
            '--shell-display-name',
            'Math',
            '--shell-version',
            '2',
            '--shell-runtime-namespace',
            'math_mcp',
            '--shell-provisioning',
            '/profiles/math.json',
          ])
        );
      } finally {
        await result.cleanup();
      }
    }
  );

  it.skipIf(process.platform === 'win32')(
    'passes its own pid to the subprocess as the supervising parent pid',
    async () => {
      const tempDir = makeTempDir();
      const parentPidPath = path.join(tempDir, 'parent-pid.txt');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        [
          '#!/usr/bin/env sh',
          'printf "%s" "$GOSLING_SERVER__PARENT_PID" > "$TEST_PARENT_PID_PATH.tmp" && mv "$TEST_PARENT_PID_PATH.tmp" "$TEST_PARENT_PID_PATH"',
          'while true; do sleep 1; done',
          '',
        ].join('\n')
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        env: {
          TEST_PARENT_PID_PATH: parentPidPath,
        },
        readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
      });

      try {
        await expect(waitForFileLines(parentPidPath)).resolves.toEqual([String(process.pid)]);
      } finally {
        await result.cleanup();
      }
    }
  );

  it.skipIf(process.platform === 'win32')(
    'disables interactive credential-store prompts in the managed backend',
    async () => {
      const tempDir = makeTempDir();
      const keyringModePath = path.join(tempDir, 'keyring-mode.txt');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        [
          '#!/usr/bin/env sh',
          'printf "%s" "$GOSLING_KEYRING_NONINTERACTIVE" > "$TEST_KEYRING_MODE_PATH.tmp" && mv "$TEST_KEYRING_MODE_PATH.tmp" "$TEST_KEYRING_MODE_PATH"',
          'while true; do sleep 1; done',
          '',
        ].join('\n')
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        env: {
          GOSLING_KEYRING_NONINTERACTIVE: 'false',
          TEST_KEYRING_MODE_PATH: keyringModePath,
        },
        readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
      });

      try {
        await expect(waitForFileLines(keyringModePath)).resolves.toEqual(['true']);
      } finally {
        await result.cleanup();
      }
    }
  );

  it.skipIf(process.platform === 'win32')('captures the TLS fingerprint from stdout', async () => {
    const tempDir = makeTempDir();
    const goslingPath = makeExecutable(
      path.join(tempDir, 'gosling'),
      [
        '#!/usr/bin/env sh',
        'printf "GOSLINGD_CERT_FINGERPRINT=AA:BB:CC\\n"',
        'while true; do sleep 1; done',
        '',
      ].join('\n')
    );
    vi.stubEnv('GOSLING_BINARY', goslingPath);

    let fingerprintLogged!: () => void;
    const fingerprintSeen = new Promise<void>((resolve) => {
      fingerprintLogged = resolve;
    });
    const logger = {
      info: vi.fn((message: unknown) => {
        if (String(message).includes('Pinned cert fingerprint')) {
          fingerprintLogged();
        }
      }),
      error: vi.fn(),
    };
    const readinessFetch = vi.fn(async () => {
      await fingerprintSeen;
      return new Response(null, { status: 200 });
    });

    const result = await startGoslingServe({
      serverSecret: 'test-secret',
      dir: tempDir,
      logger,
      readinessFetch,
    });

    try {
      expect(result.certFingerprint).toBe('AA:BB:CC');
    } finally {
      await result.cleanup();
    }
  });

  it.skipIf(process.platform === 'win32')(
    'uses TLS URLs and args when TLS is enabled',
    async () => {
      const tempDir = makeTempDir();
      const argsPath = path.join(tempDir, 'args.txt');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        [
          '#!/usr/bin/env sh',
          'printf "%s\\n" "$@" > "$TEST_ARGS_PATH.tmp" && mv "$TEST_ARGS_PATH.tmp" "$TEST_ARGS_PATH"',
          'printf "GOSLINGD_CERT_FINGERPRINT=DD:EE:FF\\n"',
          'while true; do sleep 1; done',
          '',
        ].join('\n')
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const readinessUrls: string[] = [];
      const logger = {
        info: vi.fn(),
        error: vi.fn(),
      };
      const readinessFetch = vi.fn(async (input: string, _init?: ReadinessFetchInit) => {
        readinessUrls.push(input);
        return new Response(null, { status: 200 });
      });

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        tls: true,
        env: {
          TEST_ARGS_PATH: argsPath,
        },
        logger,
        readinessFetch,
      });

      try {
        expect(readinessUrls[0]).toMatch(/^https:\/\/127\.0\.0\.1:\d+\/status$/);
        expect(result.acpUrl).toMatch(/^wss:\/\/127\.0\.0\.1:\d+\/acp$/);
        expect(result.acpSubprotocol).toBe('gosling.token.test-secret');
        expect(result.certFingerprint).toBe('DD:EE:FF');
        await expect(waitForFileLines(argsPath)).resolves.toContain('--tls');
      } finally {
        await result.cleanup();
      }
    }
  );

  it.skipIf(process.platform === 'win32')('allows the packaged file origin', async () => {
    const tempDir = makeTempDir();
    const resourcesPath = path.join(tempDir, 'resources');
    const argsPath = path.join(tempDir, 'args.txt');
    makeExecutable(
      path.join(resourcesPath, 'bin', binaryName),
      [
        '#!/usr/bin/env sh',
        'printf "%s\\n" "$@" > "$TEST_ARGS_PATH.tmp" && mv "$TEST_ARGS_PATH.tmp" "$TEST_ARGS_PATH"',
        'printf "GOSLINGD_CERT_FINGERPRINT=DD:EE:FF\\n"',
        'while true; do sleep 1; done',
        '',
      ].join('\n')
    );

    const result = await startGoslingServe({
      serverSecret: 'test-secret',
      dir: tempDir,
      tls: true,
      env: {
        TEST_ARGS_PATH: argsPath,
      },
      isPackaged: true,
      resourcesPath,
      readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
    });

    try {
      const args = await waitForFileLines(argsPath);
      expect(args).toContain('--allowed-origin');
      expect(args).toContain('null');
      expect(args).toContain('file://');
    } finally {
      await result.cleanup();
    }
  });

  it.skipIf(process.platform === 'win32')(
    'waits for TLS fingerprint after readiness succeeds',
    async () => {
      const tempDir = makeTempDir();
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        [
          '#!/usr/bin/env sh',
          'sleep 0.1',
          'printf "GOSLINGD_CERT_FINGERPRINT=11:22:33\\n"',
          'while true; do sleep 1; done',
          '',
        ].join('\n')
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const readinessFetch = vi.fn(async () => new Response(null, { status: 200 }));

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        tls: true,
        readinessFetch,
      });

      try {
        expect(readinessFetch).toHaveBeenCalled();
        expect(result.certFingerprint).toBe('11:22:33');
      } finally {
        await result.cleanup();
      }
    }
  );

  it.skipIf(process.platform === 'win32')(
    'escalates termination and keeps the process registered until it exits',
    async () => {
      const tempDir = makeTempDir();
      const processRegistryPath = path.join(tempDir, 'backend-processes.json');
      const goslingPath = makeExecutable(
        path.join(tempDir, 'gosling'),
        '#!/usr/bin/env sh\ntrap "" TERM\nexec sleep 30\n'
      );
      vi.stubEnv('GOSLING_BINARY', goslingPath);

      const result = await startGoslingServe({
        serverSecret: 'test-secret',
        dir: tempDir,
        processRegistryPath,
        readinessFetch: vi.fn(async () => new Response(null, { status: 200 })),
      });

      try {
        await result.cleanup();
        expect(result.hasExited()).toBe(true);
        const registry = JSON.parse(fs.readFileSync(processRegistryPath, 'utf8'));
        expect(registry.processes).toEqual([]);
      } finally {
        if (!result.hasExited() && result.process.pid) {
          process.kill(result.process.pid, 'SIGKILL');
        }
      }
    },
    15000
  );
});
