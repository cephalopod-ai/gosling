import { spawn } from 'node:child_process';
import { BrowserWindow, dialog, type IpcMain, type WebContents } from 'electron';
import { findGoslingBinaryPath } from '../goslingServe';
import { desktopCommandChannels } from '../ipc/channels';
import type { EmailRequest, EmailSnapshot } from '../types/email';

const POLL_INTERVAL = 60_000;
// The worker bounds every network step itself; this only reaps a hung child. A three-message
// IMAP poll can legitimately spend several minutes across login, classification, moves and SMTP.
const WORKER_TIMEOUT = 10 * 60_000;
const MAX_REQUEST = 128 * 1024;
const MAX_RESPONSE = 10 * 1024 * 1024;
const WORKER_ENV_KEYS = [
  'HOME',
  'USERPROFILE',
  'APPDATA',
  'LOCALAPPDATA',
  'PROGRAMDATA',
  'SystemRoot',
  'PATH',
  'TMPDIR',
  'TMP',
  'TEMP',
  'XDG_CONFIG_HOME',
  'XDG_DATA_HOME',
  'XDG_STATE_HOME',
  'XDG_CACHE_HOME',
  'XDG_RUNTIME_DIR',
  'DBUS_SESSION_BUS_ADDRESS',
  'GOSLING_ADDITIONAL_CONFIG_FILES',
  'GOSLING_DISABLE_KEYRING',
  'GOSLING_KEYRING_NONINTERACTIVE',
  // Preserve explicit destinations so scrubbing credentials cannot reroute mail content.
  'ANTHROPIC_HOST',
  'AWS_REGION',
  'AZURE_OPENAI_ENDPOINT',
  'AZURE_OPENAI_DEPLOYMENT_NAME',
  'AZURE_OPENAI_API_VERSION',
  'DATABRICKS_HOST',
  'GCP_PROJECT_ID',
  'GCP_LOCATION',
  'GOOGLE_HOST',
  'LITELLM_HOST',
  'LITELLM_BASE_PATH',
  'OLLAMA_HOST',
  'OPENAI_BASE_URL',
  'OPENAI_HOST',
  'OPENAI_BASE_PATH',
  'OPENROUTER_HOST',
  'SAGEMAKER_ENDPOINT_NAME',
  'SNOWFLAKE_HOST',
  'TETRATE_HOST',
  'XAI_HOST',
  'SSL_CERT_FILE',
  'SSL_CERT_DIR',
  'HTTPS_PROXY',
  'HTTP_PROXY',
  'ALL_PROXY',
  'NO_PROXY',
  'https_proxy',
  'http_proxy',
  'all_proxy',
  'no_proxy',
] as const;
const OPERATIONS = new Set([
  'status',
  'save',
  'test',
  'enable',
  'pause',
  'disconnect',
  'forget',
  'poll',
  'reset',
  'send',
  'restore',
  'discard',
  'retryResearch',
]);

type WorkerRequest =
  | Exclude<EmailRequest, { op: 'send' }>
  | (Extract<EmailRequest, { op: 'send' }> & { draft_digest: string });

interface Options {
  isPackaged: boolean;
  resourcesPath: string;
  pathRoot?: string;
}

export class DesktopEmailWorker {
  private readonly renderers = new WeakSet<WebContents>();
  private pending: Promise<unknown> = Promise.resolve();
  private timer?: NodeJS.Timeout;
  private cancelChild?: () => void;
  private childOperation?: EmailRequest['op'];
  private stopped = false;
  private activePoll = false;
  private pollGeneration = 0;
  private enabled?: boolean;

  constructor(private readonly options: Options) {}

  trustRenderer(contents: WebContents): void {
    this.renderers.add(contents);
  }

  register(ipc: IpcMain): void {
    ipc.handle(desktopCommandChannels.emailRequest, async (event, request: EmailRequest) => {
      if (!this.renderers.has(event.sender) || event.senderFrame !== event.sender.mainFrame) {
        throw new Error('Email settings are available from the Gosling window');
      }
      if (!request || typeof request !== 'object' || !OPERATIONS.has(request.op)) {
        throw new Error('Invalid email operation');
      }
      const window = BrowserWindow.fromWebContents(event.sender);
      if (!window) throw new Error('Email settings window is unavailable');
      return await this.handle(window, request);
    });
  }

  start(): void {
    if (this.stopped || this.timer || process.env.ENABLE_PLAYWRIGHT) return;
    const tick = () => {
      if (this.enabled === false || this.activePoll) return;
      this.activePoll = true;
      void this.enqueue({ op: 'poll' })
        .catch(() => {
          // The worker records mailbox errors for the settings view.
        })
        .finally(() => {
          this.activePoll = false;
        });
    };
    tick();
    this.timer = setInterval(tick, POLL_INTERVAL);
    this.timer.unref();
  }

  async stop(): Promise<void> {
    this.stopped = true;
    clearInterval(this.timer);
    this.cancelChild?.();
    await this.pending;
  }

  private async handle(window: BrowserWindow, request: EmailRequest): Promise<EmailSnapshot> {
    if (request.op === 'send') {
      const snapshot = await this.enqueue({ op: 'status' });
      const item = snapshot.activity.find((entry) => entry.id === request.id);
      if (snapshot.revision !== request.revision || !item?.draft?.digest || !item.draft.subject) {
        throw new Error('This reply changed. Refresh Email settings and try again');
      }
      const decision = await dialog.showMessageBox(window, {
        type: 'question',
        title: 'Send email reply',
        message: `Send a reply to ${item.draft.recipient}?`,
        detail: `Subject: ${item.draft.subject}\n\n${item.draft.text}`,
        buttons: ['Cancel', 'Send reply'],
        defaultId: 0,
        cancelId: 0,
      });
      if (decision.response !== 1) return snapshot;
      return await this.enqueue({
        op: 'send',
        id: item.id,
        revision: snapshot.revision,
        draft_digest: item.draft.digest,
      });
    }
    if (['save', 'pause', 'disconnect', 'forget'].includes(request.op)) {
      this.pollGeneration += 1;
      if (this.childOperation === 'poll') this.cancelChild?.();
    }
    return await this.enqueue(request);
  }

  private enqueue(request: WorkerRequest): Promise<EmailSnapshot> {
    const generation = this.pollGeneration;
    const result = this.pending.then(async () => {
      if (this.stopped) throw new Error('Email worker is stopping');
      if (request.op === 'poll' && generation !== this.pollGeneration) {
        throw new Error('Inbox check was cancelled for an email settings change');
      }
      const snapshot = await this.run(request);
      this.enabled = snapshot.account?.enabled ?? false;
      return snapshot;
    });
    this.pending = result.catch(() => undefined);
    return result;
  }

  private async run(request: WorkerRequest): Promise<EmailSnapshot> {
    const payload = JSON.stringify(request);
    if (Buffer.byteLength(payload) >= MAX_REQUEST) throw new Error('Email request is too large');
    const binary = findGoslingBinaryPath(this.options);
    return await new Promise((resolve, reject) => {
      // Node otherwise copies this variable even when spawn receives an explicit environment.
      const env: NodeJS.ProcessEnv = { NODE_V8_COVERAGE: undefined };
      for (const key of WORKER_ENV_KEYS) {
        const value = process.env[key];
        if (value !== undefined) env[key] = value;
      }
      if (this.options.pathRoot) env.GOSLING_PATH_ROOT = this.options.pathRoot;
      if (request.op === 'poll' || request.op === 'status')
        env.GOSLING_KEYRING_NONINTERACTIVE = 'true';
      const child = spawn(binary, ['desktop-email', '--supervised'], {
        detached: process.platform !== 'win32',
        windowsHide: true,
        stdio: ['pipe', 'pipe', 'ignore'],
        env,
      });
      const group = process.platform === 'win32' ? undefined : child.pid;
      let groupReaped = false;
      const reapGroup = (): boolean => {
        if (group === undefined) return false;
        if (!groupReaped) {
          try {
            process.kill(-group, 'SIGKILL');
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== 'ESRCH') return false;
          }
          groupReaped = true;
        }
        return true;
      };
      const cancel = () => {
        if (!reapGroup()) child.kill();
      };
      this.cancelChild = cancel;
      this.childOperation = request.op;
      const chunks: Buffer[] = [];
      let size = 0;
      const timer = setTimeout(cancel, WORKER_TIMEOUT);
      const release = () => {
        clearTimeout(timer);
        if (this.cancelChild === cancel) {
          this.cancelChild = undefined;
          this.childOperation = undefined;
        }
      };
      child.stdout.on('data', (chunk: Buffer) => {
        size += chunk.length;
        if (size > MAX_RESPONSE) {
          cancel();
          return;
        }
        chunks.push(chunk);
      });
      child.stdin.on('error', () => {
        // Child close reports unsupported and prematurely ended requests.
      });
      child.once('error', () => {
        release();
        reject(new Error('Could not start the local Gosling email worker'));
      });
      child.once('exit', reapGroup);
      child.once('close', (code) => {
        release();
        child.stdin.destroy();
        if (code !== 0 || size > MAX_RESPONSE) {
          reject(new Error('The local Gosling binary could not complete the email operation'));
          return;
        }
        try {
          const response = JSON.parse(Buffer.concat(chunks).toString('utf8')) as {
            data?: EmailSnapshot;
            error?: string;
          };
          if (response.data) resolve(response.data);
          else reject(new Error(response.error || 'Invalid response from the email worker'));
        } catch {
          reject(new Error('Invalid response from the email worker'));
        }
      });
      child.stdin.write(`${payload}\n`);
    });
  }
}
