import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { dialog, type IpcMain, type IpcMainInvokeEvent, type WebContents } from 'electron';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { EmailRequest, EmailSnapshot } from '../types/email';
import { DesktopEmailWorker } from './emailIpc';

const { spawn } = vi.hoisted(() => ({ spawn: vi.fn() }));
vi.mock('node:child_process', () => ({ spawn, default: { spawn } }));
vi.mock('../goslingServe', () => ({ findGoslingBinaryPath: () => '/test/gosling' }));
vi.mock('electron', () => {
  const electron = {
    BrowserWindow: { fromWebContents: () => ({}) },
    dialog: { showMessageBox: vi.fn() },
  };
  return { ...electron, default: electron };
});

const unconfigured: EmailSnapshot = {
  revision: 0,
  account: null,
  activity: [],
  lastStatus: null,
};

describe('Desktop email IPC', () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it.each([0, 1])(
    'reviews the complete worker draft and binds approval to its digest (%i)',
    async (response) => {
      const commands: EmailRequest[] = [];
      const draft = {
        recipient: 'owner@example.com',
        subject: 'Re: Meeting',
        text: 'a'.repeat(7990) + 'final line',
        digest: 'reviewed-digest',
      };
      spawn.mockImplementation(() => {
        const child = Object.assign(new EventEmitter(), {
          stdin: new PassThrough(),
          stdout: new PassThrough(),
          kill: vi.fn(),
        });
        child.stdin.on('data', (line: Buffer) => {
          commands.push(JSON.parse(line.toString()));
          child.stdout.write(
            JSON.stringify({ data: { ...unconfigured, activity: [{ id: 'reply', draft }] } })
          );
          child.emit('close', 0);
        });
        return child;
      });
      vi.mocked(dialog.showMessageBox).mockResolvedValueOnce({ response, checkboxChecked: false });
      type Handle = (event: IpcMainInvokeEvent, request: EmailRequest) => Promise<EmailSnapshot>;
      const register = vi.fn<(_channel: string, handler: Handle) => void>();
      const worker = new DesktopEmailWorker({ isPackaged: false, resourcesPath: '' });
      worker.register({ handle: register } as unknown as IpcMain);
      const sender = { mainFrame: {} } as WebContents;
      worker.trustRenderer(sender);
      const event = { sender, senderFrame: sender.mainFrame } as IpcMainInvokeEvent;
      const request = { op: 'send', id: 'reply', revision: 0, draft_digest: 'untrusted' } as const;
      await register.mock.calls[0][1](event, request);
      await worker.stop();
      expect(dialog.showMessageBox).toHaveBeenLastCalledWith(
        {},
        expect.objectContaining({
          message: expect.stringContaining(draft.recipient),
          detail: `Subject: ${draft.subject}\n\n${draft.text}`,
        })
      );
      expect(commands).toEqual(
        response === 1
          ? [{ op: 'status' }, { ...request, draft_digest: draft.digest }]
          : [{ op: 'status' }]
      );
    }
  );

  it('cancels queued polling ahead of a settings change and rejects child frames', async () => {
    vi.stubEnv('HOME', '/test/home');
    vi.stubEnv('XDG_CONFIG_HOME', '/test/config');
    vi.stubEnv('SSL_CERT_FILE', '/test/ca.pem');
    vi.stubEnv('HTTPS_PROXY', 'http://proxy.example.test:8080');
    vi.stubEnv('OLLAMA_HOST', 'http://localhost:11434');
    vi.stubEnv('OPENAI_BASE_URL', 'https://models.example.test/v1');
    vi.stubEnv('GOSLING_PATH_ROOT', '/test/inherited-root');
    vi.stubEnv('GOSLING_DISABLE_KEYRING', '1');
    vi.stubEnv('GOSLING_KEYRING_NONINTERACTIVE', undefined);
    vi.stubEnv('OPENAI_API_KEY', 'test-provider-key');
    vi.stubEnv('GOSLING_SERVER__SECRET_KEY', 'test-backend-key');
    vi.stubEnv('UNRELATED_SERVICE_TOKEN', 'test-unrelated-token');
    vi.stubEnv('NODE_V8_COVERAGE', '/test/coverage');
    const commands: EmailRequest[] = [];
    const children: Array<{ finish: () => void }> = [];
    spawn.mockClear();
    spawn.mockImplementation(() => {
      const child = Object.assign(new EventEmitter(), {
        stdin: new PassThrough(),
        stdout: new PassThrough(),
        kill: vi.fn(),
      });
      child.stdin.on('data', (line: Buffer) => commands.push(JSON.parse(line.toString())));
      children.push({
        finish: () => {
          child.stdout.write(JSON.stringify({ data: unconfigured }));
          child.emit('close', 0);
        },
      });
      return child;
    });

    type Handle = (event: IpcMainInvokeEvent, request: EmailRequest) => Promise<EmailSnapshot>;
    const register = vi.fn<(_channel: string, handler: Handle) => void>();
    const worker = new DesktopEmailWorker({
      isPackaged: false,
      resourcesPath: '',
      pathRoot: '/test/mail-root',
    });
    worker.register({ handle: register } as unknown as IpcMain);
    const handle = register.mock.calls[0][1];
    const frame = {};
    const sender = { mainFrame: frame } as unknown as WebContents;
    const event = { sender, senderFrame: frame } as unknown as IpcMainInvokeEvent;
    worker.trustRenderer(sender);

    await expect(handle({ ...event, senderFrame: null }, { op: 'status' })).rejects.toThrow(
      'available from the Gosling window'
    );
    const loaded = handle(event, { op: 'status' });
    const poll = expect(handle(event, { op: 'poll' })).rejects.toThrow('cancelled');
    const paused = handle(event, { op: 'pause', revision: 0 });
    await vi.waitFor(() => expect(commands.map(({ op }) => op)).toEqual(['status']));
    const statusEnv: NodeJS.ProcessEnv = spawn.mock.calls[0][2].env;
    expect(statusEnv.HOME).toBe('/test/home');
    expect(statusEnv.XDG_CONFIG_HOME).toBe('/test/config');
    expect(statusEnv.SSL_CERT_FILE).toBe('/test/ca.pem');
    expect(statusEnv.HTTPS_PROXY).toBe('http://proxy.example.test:8080');
    expect(statusEnv.OLLAMA_HOST).toBe('http://localhost:11434');
    expect(statusEnv.OPENAI_BASE_URL).toBe('https://models.example.test/v1');
    expect(statusEnv.GOSLING_PATH_ROOT).toBe('/test/mail-root');
    expect(statusEnv.GOSLING_DISABLE_KEYRING).toBe('1');
    expect(statusEnv.GOSLING_KEYRING_NONINTERACTIVE).toBe('true');
    expect(statusEnv.OPENAI_API_KEY).toBeUndefined();
    expect(statusEnv.GOSLING_SERVER__SECRET_KEY).toBeUndefined();
    expect(statusEnv.UNRELATED_SERVICE_TOKEN).toBeUndefined();
    expect(Object.keys(statusEnv).includes('NODE_V8_COVERAGE')).toBe(true);
    expect(statusEnv.NODE_V8_COVERAGE).toBeUndefined();
    children[0].finish();
    await loaded;
    await poll;
    await vi.waitFor(() => expect(commands.map(({ op }) => op)).toEqual(['status', 'pause']));
    const pauseEnv: NodeJS.ProcessEnv = spawn.mock.calls[1][2].env;
    expect(pauseEnv.GOSLING_KEYRING_NONINTERACTIVE).toBeUndefined();
    children[1].finish();
    await paused;
    await worker.stop();
  });

  it('releases a worker that failed to start so later requests still run', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      spawn.mockImplementationOnce(() => {
        const child = Object.assign(new EventEmitter(), {
          stdin: new PassThrough(),
          stdout: new PassThrough(),
          kill: vi.fn(),
        });
        process.nextTick(() => child.emit('error', new Error('ENOENT')));
        return child;
      });
      spawn.mockImplementationOnce(() => {
        const child = Object.assign(new EventEmitter(), {
          stdin: new PassThrough(),
          stdout: new PassThrough(),
          kill: vi.fn(),
        });
        process.nextTick(() => {
          child.stdout.write(JSON.stringify({ data: unconfigured }));
          child.emit('close', 0);
        });
        return child;
      });

      type Handle = (event: IpcMainInvokeEvent, request: EmailRequest) => Promise<EmailSnapshot>;
      const register = vi.fn<(_channel: string, handler: Handle) => void>();
      const worker = new DesktopEmailWorker({ isPackaged: false, resourcesPath: '' });
      worker.register({ handle: register } as unknown as IpcMain);
      const handle = register.mock.calls[0][1];
      const frame = {};
      const sender = { mainFrame: frame } as unknown as WebContents;
      const event = { sender, senderFrame: frame } as unknown as IpcMainInvokeEvent;
      worker.trustRenderer(sender);

      await expect(handle(event, { op: 'status' })).rejects.toThrow('Could not start');
      expect(vi.getTimerCount()).toBe(0);
      await expect(handle(event, { op: 'status' })).resolves.toEqual(unconfigured);
      expect(vi.getTimerCount()).toBe(0);
      await worker.stop();
    } finally {
      vi.useRealTimers();
    }
  });

  it.skipIf(process.platform === 'win32')('cancels the Unix worker group on pause', async () => {
    const child = Object.assign(new EventEmitter(), {
      stdin: new PassThrough(),
      stdout: new PassThrough(),
      pid: 4242,
      kill: vi.fn(),
    });
    const kill = vi.spyOn(process, 'kill').mockReturnValue(true);
    spawn.mockImplementationOnce(() => child);
    spawn.mockImplementationOnce(() => {
      const next = Object.assign(new EventEmitter(), {
        stdin: new PassThrough(),
        stdout: new PassThrough(),
        kill: vi.fn(),
      });
      process.nextTick(() => {
        next.stdout.write(JSON.stringify({ data: unconfigured }));
        next.emit('close', 0);
      });
      return next;
    });
    try {
      type Handle = (event: IpcMainInvokeEvent, request: EmailRequest) => Promise<EmailSnapshot>;
      const register = vi.fn<(_channel: string, handler: Handle) => void>();
      const worker = new DesktopEmailWorker({ isPackaged: false, resourcesPath: '' });
      worker.register({ handle: register } as unknown as IpcMain);
      const handle = register.mock.calls[0][1];
      const frame = {};
      const sender = { mainFrame: frame } as unknown as WebContents;
      const event = { sender, senderFrame: frame } as unknown as IpcMainInvokeEvent;
      worker.trustRenderer(sender);
      const pollStarted = new Promise((resolve) => child.stdin.once('data', resolve));
      const poll = expect(handle(event, { op: 'poll' })).rejects.toThrow('could not complete');
      await pollStarted;
      const pause = handle(event, { op: 'pause', revision: 0 });
      expect(spawn).toHaveBeenCalledWith(
        '/test/gosling',
        ['desktop-email', '--supervised', '--keep-alive'],
        expect.objectContaining({ detached: true })
      );
      expect(kill).toHaveBeenCalledExactlyOnceWith(-child.pid, 'SIGKILL');
      expect(child.kill).not.toHaveBeenCalled();
      child.emit('exit', null, 'SIGKILL');
      child.emit('close', null);
      await poll;
      await expect(pause).resolves.toEqual(unconfigured);
      await worker.stop();
    } finally {
      kill.mockRestore();
    }
  });

  it('reuses one process for idle inbox checks and replaces it once it retires', async () => {
    const enabled = { ...unconfigured, account: { enabled: true } } as EmailSnapshot;
    const children: Array<EventEmitter & { stdin: PassThrough; stdout: PassThrough }> = [];
    const kill = vi.fn();
    let reply: object = { data: enabled };
    spawn.mockClear();
    spawn.mockImplementation(() => {
      const child = Object.assign(new EventEmitter(), {
        stdin: new PassThrough(),
        stdout: new PassThrough(),
        kill,
      });
      child.stdin.on('data', () => {
        child.stdout.write(`${JSON.stringify(reply)}\n`);
        if ('exiting' in reply) process.nextTick(() => child.emit('close', 0));
      });
      children.push(child);
      return child;
    });

    type Handle = (event: IpcMainInvokeEvent, request: EmailRequest) => Promise<EmailSnapshot>;
    const register = vi.fn<(_channel: string, handler: Handle) => void>();
    const worker = new DesktopEmailWorker({ isPackaged: false, resourcesPath: '' });
    worker.register({ handle: register } as unknown as IpcMain);
    const frame = {};
    const sender = { mainFrame: frame } as unknown as WebContents;
    worker.trustRenderer(sender);
    const event = { sender, senderFrame: frame } as unknown as IpcMainInvokeEvent;
    const poll = () => register.mock.calls[0][1](event, { op: 'poll' });

    await poll();
    await poll();
    expect(spawn).toHaveBeenCalledTimes(1);

    reply = { data: enabled, exiting: true };
    await expect(poll()).resolves.toEqual(enabled);
    reply = { error: 'Inbox check failed' };
    await expect(poll()).rejects.toThrow('Inbox check failed');
    expect(spawn).toHaveBeenCalledTimes(2);

    children[1].emit('close', 1);
    reply = { data: enabled };
    await poll();
    expect(spawn).toHaveBeenCalledTimes(3);
    expect(kill).not.toHaveBeenCalled();

    reply = { data: unconfigured };
    await poll();
    expect(kill).toHaveBeenCalledOnce();
    await poll();
    expect(spawn).toHaveBeenCalledTimes(4);
    await worker.stop();
  });
});
