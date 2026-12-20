import { app } from 'electron';
import { compareVersions, validateStrict } from 'compare-versions';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { writeFileAtomic } from './atomicFile';
import log from './logger';
import { safeJsonParse, errorMessage } from './conversionUtils';

interface GitHubRelease {
  tag_name: string;
  name: string;
  published_at: string;
  html_url: string;
  assets: Array<{
    name: string;
    browser_download_url: string;
    size: number;
    digest?: string;
  }>;
}

interface UpdateCheckResult {
  updateAvailable: boolean;
  latestVersion?: string;
  downloadUrl?: string;
  releaseUrl?: string;
  error?: string;
}

const MAX_ASSET_BYTES = 2 * 1024 * 1024 * 1024;
const GITHUB_ASSET_HOSTS = new Set([
  'release-assets.githubusercontent.com',
  'objects.githubusercontent.com',
]);

async function fetchReleaseAsset(downloadUrl: string): Promise<Response> {
  const signal = globalThis.AbortSignal.timeout(10 * 60 * 1000);
  let url = downloadUrl;
  for (let redirects = 0; redirects <= 3; redirects++) {
    const response = await fetch(url, { redirect: 'manual', signal });
    if (response.ok) return response;
    await response.body?.cancel();
    const location = response.headers.get('location');
    if (!location || ![301, 302, 303, 307, 308].includes(response.status)) {
      throw new Error('Update download failed with HTTP ' + response.status);
    }
    const next = new URL(location, url);
    if (
      next.protocol !== 'https:' ||
      !GITHUB_ASSET_HOSTS.has(next.host) ||
      next.username ||
      next.password
    ) {
      throw new Error('Refused untrusted update redirect');
    }
    url = next.href;
  }
  throw new Error('Too many update redirects');
}

export class GitHubUpdater {
  private checkGeneration = 0;
  private approvedAsset?: { url: string; version: string; size: number; sha256: string };
  private readonly owner = process.env.GITHUB_OWNER || 'cephalopod-ai';
  private readonly repo = process.env.GITHUB_REPO || 'gosling';
  private readonly bundleName = process.env.GOSLING_BUNDLE_NAME || 'Gosling';
  private readonly apiUrl = `https://api.github.com/repos/${this.owner}/${this.repo}/releases/latest`;

  async checkForUpdates(): Promise<UpdateCheckResult> {
    const generation = ++this.checkGeneration;
    this.approvedAsset = undefined;
    try {
      if (
        !/^[\w-]+$/.test(this.owner) ||
        !/^[\w-][\w.-]*$/.test(this.repo) ||
        !/^[\w-][\w. -]*$/.test(this.bundleName)
      ) {
        throw new Error('Invalid GitHub update configuration');
      }
      const response = await fetch(this.apiUrl, {
        headers: {
          Accept: 'application/vnd.github.v3+json',
          'User-Agent': `Gosling-Desktop/${app.getVersion()}`,
        },
        signal: globalThis.AbortSignal.timeout(30000),
        redirect: 'error',
      });
      if (!response.ok) {
        await response.body?.cancel();
        throw new Error('GitHub API returned HTTP ' + response.status);
      }

      const release: GitHubRelease = await safeJsonParse<GitHubRelease>(
        response,
        'Failed to get GitHub release information'
      );
      if (generation !== this.checkGeneration)
        throw new Error('Superseded by a newer update check');
      const latestVersion = release.tag_name.replace(/^v/, '');
      if (latestVersion.length > 128 || !validateStrict(latestVersion)) {
        throw new Error('Invalid update version');
      }
      const updateAvailable = compareVersions(latestVersion, app.getVersion()) > 0;
      if (!updateAvailable) {
        return {
          updateAvailable: false,
          latestVersion,
        };
      }

      // Find the appropriate download URL based on platform
      const platform = process.platform;
      const arch = process.arch;
      let assetName: string;

      if (platform === 'darwin') {
        // macOS
        if (arch === 'arm64') {
          assetName = `${this.bundleName}.zip`;
        } else {
          assetName = `${this.bundleName}_intel_mac.zip`;
        }
      } else if (platform === 'win32') {
        // Windows - for future support
        assetName = `${this.bundleName}-win32-x64.zip`;
      } else {
        // Linux - for future support
        assetName = `${this.bundleName}-linux-${arch}.zip`;
      }

      const asset = release.assets.find((a) => a.name.toLowerCase() === assetName.toLowerCase());
      if (!asset) throw new Error('No matching GitHub release asset');
      const releaseRoot = `https://github.com/${this.owner}/${this.repo}/releases`;
      const tag = encodeURIComponent(release.tag_name);
      const downloadUrl = `${releaseRoot}/download/${tag}/${encodeURIComponent(asset.name)}`;
      if (asset.browser_download_url !== downloadUrl) {
        throw new Error('Invalid GitHub release download URL');
      }
      if (!Number.isSafeInteger(asset.size) || asset.size <= 0 || asset.size > MAX_ASSET_BYTES) {
        throw new Error('Invalid update size');
      }
      const digest = asset.digest?.match(/^sha256:([a-f0-9]{64})$/i);
      if (!digest) throw new Error('Missing or invalid SHA-256 digest for update');
      this.approvedAsset = {
        url: downloadUrl,
        version: latestVersion,
        size: asset.size,
        sha256: digest[1].toLowerCase(),
      };
      return {
        updateAvailable: true,
        latestVersion,
        downloadUrl,
        releaseUrl: `${releaseRoot}/tag/${tag}`,
      };
    } catch (error) {
      log.error('GitHubUpdater: Error checking for updates:', error);
      return { updateAvailable: false, error: errorMessage(error, 'Unknown error') };
    }
  }

  async downloadUpdate(
    downloadUrl: string,
    latestVersion: string,
    onProgress?: (percent: number) => void
  ): Promise<{ success: boolean; downloadPath?: string; error?: string }> {
    try {
      const asset = this.approvedAsset;
      if (!asset || asset.url !== downloadUrl || asset.version !== latestVersion) {
        throw new Error('The update does not match the checked GitHub release');
      }
      const downloadsDir = app.getPath('downloads');
      const downloadPath = path.join(downloadsDir, `${this.bundleName}-${latestVersion}.zip`);
      const response = await fetchReleaseAsset(downloadUrl);
      if (!response.body) throw new Error('Update download is empty');
      const reader = response.body.getReader();
      try {
        const length = response.headers.get('content-length');
        if (length !== null && Number(length) !== asset.size) {
          throw new Error('Update size does not match the release');
        }
        await writeFileAtomic(downloadPath, async (file) => {
          const hash = createHash('sha256');
          let size = 0;
          let lastProgress = -1;
          while (true) {
            const { done, value } = await reader.read();
            if (this.approvedAsset !== asset)
              throw new Error('The release approval changed during download');
            if (done) break;
            size += value.byteLength;
            if (size > asset.size) throw new Error('Update exceeds the declared size');
            hash.update(value);
            await file.writeFile(value);
            const percent = Math.floor((size / asset.size) * 100);
            if (percent !== lastProgress && percent < 100) onProgress?.(percent);
            lastProgress = percent;
          }
          if (size !== asset.size || hash.digest('hex') !== asset.sha256) {
            throw new Error('Update size or SHA-256 digest does not match the release');
          }
        });
      } finally {
        await reader.cancel().catch(() => {});
      }
      if (this.approvedAsset !== asset)
        throw new Error('The release approval changed during download');
      onProgress?.(100);
      return { success: true, downloadPath };
    } catch (error) {
      log.error('GitHubUpdater: Error downloading update:', error);
      return {
        success: false,
        error: errorMessage(error, 'Unknown error'),
      };
    }
  }
}

// Create singleton instance
export const githubUpdater = new GitHubUpdater();
