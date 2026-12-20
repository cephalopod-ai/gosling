import type { SaveDialogOptions, SaveDialogReturnValue } from 'electron';
import { Buffer } from 'node:buffer';
import { constants } from 'node:fs';
import fs from 'node:fs/promises';
import { writeFileAtomic } from './atomicFile';
import path from 'node:path';
import type { ArtifactSaveRequest, ArtifactSaveResponse } from '../types/artifactRouter';

export const MAX_ARTIFACT_CONTENT_LENGTH = 256 * 1024 * 1024;

interface ArtifactSaveDependencies {
  maxContentLength?: number;
  resolveSource(path: string, baseDirectory?: string): Promise<string>;
  showSaveDialog(options: SaveDialogOptions): Promise<SaveDialogReturnValue>;
}

function decodeBase64(content: string): Buffer {
  const normalized = content.replace(/\s/g, '');
  if (
    normalized.length % 4 === 1 ||
    !/^[a-zA-Z0-9+/]*={0,2}$/.test(normalized) ||
    /=/.test(normalized.slice(0, -2))
  ) {
    throw new Error('The artifact contains invalid base64 data');
  }
  const decoded = Buffer.from(normalized, 'base64');
  if (decoded.toString('base64').replace(/=+$/g, '') !== normalized.replace(/=+$/g, '')) {
    throw new Error('The artifact contains invalid base64 data');
  }
  return decoded;
}

export async function saveArtifactWithDialog(
  request: ArtifactSaveRequest,
  dependencies: ArtifactSaveDependencies
): Promise<ArtifactSaveResponse> {
  if (
    request.source.type === 'content' &&
    request.source.content.length > (dependencies.maxContentLength ?? MAX_ARTIFACT_CONTENT_LENGTH)
  ) {
    throw new Error('The in-memory artifact is too large to save safely');
  }
  const result = await dependencies.showSaveDialog({
    defaultPath: request.defaultPath,
    filters: request.filters,
    title: request.title,
  });
  if (result.canceled || !result.filePath) return { canceled: true };

  const targetPath = path.resolve(result.filePath);
  if (request.source.type === 'file') {
    const sourcePath = await dependencies.resolveSource(
      request.source.path,
      request.source.baseDirectory
    );
    if (path.resolve(sourcePath) !== targetPath) {
      const source = await fs.open(
        sourcePath,
        constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK
      );
      try {
        if (!(await source.stat()).isFile()) throw new Error('The selected output is not a file');
        await writeFileAtomic(targetPath, async (file) => {
          for await (const chunk of source.createReadStream({ autoClose: false })) {
            await file.writeFile(chunk);
          }
        });
      } finally {
        await source.close();
      }
    }
  } else {
    const content =
      request.source.encoding === 'base64'
        ? decodeBase64(request.source.content)
        : request.source.content;
    await writeFileAtomic(targetPath, (file) => file.writeFile(content));
  }
  return { canceled: false, filePath: targetPath };
}
