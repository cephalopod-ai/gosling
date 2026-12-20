// @vitest-environment node
import { app } from 'electron';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { GitHubUpdater } from './githubUpdater';

vi.mock('electron', () => ({ app: { getVersion: () => '1.0.0', getPath: vi.fn() } }));
vi.mock('./logger', () => ({ default: { error: vi.fn() } }));

const name =
  process.platform === 'darwin'
    ? process.arch === 'arm64'
      ? 'Gosling.zip'
      : 'Gosling_intel_mac.zip'
    : process.platform === 'win32'
      ? 'Gosling-win32-x64.zip'
      : 'Gosling-linux-' + process.arch + '.zip';
const downloadUrl = 'https://github.com/example/gosling/releases/download/v2.0.0/' + name;
const contents = 'verified download';
const asset = {
  name,
  browser_download_url: downloadUrl,
  size: contents.length,
  digest: 'sha256:' + createHash('sha256').update(contents).digest('hex'),
};

describe('GitHub release downloads', () => {
  const fetch = vi.fn();
  let updater: GitHubUpdater;
  let directory: string;

  beforeEach(async () => {
    directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-updater-'));
    vi.mocked(app.getPath).mockReturnValue(directory);
    vi.stubEnv('GITHUB_OWNER', 'example');
    vi.stubEnv('GITHUB_REPO', 'gosling');
    vi.stubEnv('GOSLING_BUNDLE_NAME', 'Gosling');
    vi.stubGlobal('fetch', fetch.mockReset());
    updater = new GitHubUpdater();
  });
  afterEach(async () => {
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
    await fs.rm(directory, { recursive: true, force: true });
  });

  async function check(overrides = {}, tag = 'v2.0.0') {
    fetch.mockResolvedValueOnce(
      Response.json({ tag_name: tag, assets: [{ ...asset, ...overrides }] })
    );
    return updater.checkForUpdates();
  }

  it('streams an approved asset through a trusted CDN and verifies its digest before completion', async () => {
    expect(await check()).toMatchObject({ updateAvailable: true, downloadUrl });
    fetch.mockResolvedValueOnce(
      Response.redirect('https://release-assets.githubusercontent.com/asset')
    );
    fetch.mockResolvedValueOnce(
      new Response(
        new ReadableStream({
          start(controller) {
            controller.enqueue(Buffer.from(contents.slice(0, 8)));
            controller.enqueue(Buffer.from(contents.slice(8)));
            controller.close();
          },
        })
      )
    );
    const progress = vi.fn();
    const result = await updater.downloadUpdate(downloadUrl, '2.0.0', progress);
    expect(result.success).toBe(true);
    expect(result).not.toHaveProperty('extractedPath');
    expect(await fs.readFile(result.downloadPath!, 'utf8')).toBe(contents);
    expect(progress).toHaveBeenLastCalledWith(100);
    expect(fetch).toHaveBeenCalledWith(downloadUrl, {
      signal: expect.any(globalThis.AbortSignal),
      redirect: 'manual',
    });
  });

  it('does not restore an obsolete approval when metadata requests finish out of order', async () => {
    let finish!: (response: Response) => void;
    fetch.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          finish = resolve;
        })
    );
    const pending = updater.checkForUpdates();
    expect((await check({ digest: undefined })).updateAvailable).toBe(false);
    finish(Response.json({ tag_name: 'v2.0.0', assets: [asset] }));
    expect((await pending).updateAvailable).toBe(false);
    expect((await updater.downloadUpdate(downloadUrl, '2.0.0')).success).toBe(false);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('does not publish an in-flight asset after the release approval changes', async () => {
    await check();
    let finish!: (response: Response) => void;
    fetch.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          finish = resolve;
        })
    );
    const progress = vi.fn();
    const pending = updater.downloadUpdate(downloadUrl, '2.0.0', progress);
    expect((await check({ digest: undefined })).updateAvailable).toBe(false);
    finish(new Response(contents));
    expect((await pending).success).toBe(false);
    expect(progress).not.toHaveBeenCalledWith(100);
    expect(await fs.readdir(directory)).toEqual([]);
  });

  it('rejects invalid versions, origins, sizes and absent digests', async () => {
    for (const [overrides, tag] of [
      [{}, 'v2.0.0/../../payload'],
      [{ browser_download_url: 'https://github.com.example.test/download' }],
      [{ digest: undefined }],
      [{ size: 2 ** 31 + 1 }],
      [{ size: 0 }],
    ] as const) {
      expect(await check(overrides, tag)).toMatchObject({
        updateAvailable: false,
        error: expect.any(String),
      });
    }
    expect(await fs.readdir(directory)).toEqual([]);
  });

  it('refuses URL and version substitution and untrusted redirects before reading them', async () => {
    await check();
    expect((await updater.downloadUpdate('https://example.test', '2.0.0')).success).toBe(false);
    expect((await updater.downloadUpdate(downloadUrl, '../payload')).success).toBe(false);
    expect(fetch).toHaveBeenCalledTimes(1);
    fetch.mockResolvedValueOnce(Response.redirect('https://example.test/payload'));
    expect((await updater.downloadUpdate(downloadUrl, '2.0.0')).success).toBe(false);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it.each([contents + 'x', contents.slice(1), 'x'.repeat(contents.length)])(
    'preserves a prior download and removes partial files on a bad payload (%s)',
    async (payload) => {
      await check();
      const target = path.join(directory, 'Gosling-2.0.0.zip');
      await fs.writeFile(target, 'prior');
      fetch.mockResolvedValueOnce(new Response(payload));
      const progress = vi.fn();
      const result = await updater.downloadUpdate(downloadUrl, '2.0.0', progress);
      expect(result.success).toBe(false);
      expect(progress).not.toHaveBeenCalledWith(100);
      expect(await fs.readFile(target, 'utf8')).toBe('prior');
      expect(await fs.readdir(directory)).toEqual([path.basename(target)]);
    }
  );
});
