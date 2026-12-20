import fs from 'node:fs/promises';
import path from 'node:path';
import { assertPathWithinRoots, canonicalizePotentialPath } from './rendererFileAccess';

const ARTIFACT_CAPABILITY_EXTENSIONS = new Set([
  '.csv',
  '.doc',
  '.docx',
  '.json',
  '.jsonl',
  '.md',
  '.markdown',
  '.mdown',
  '.ods',
  '.odt',
  '.pdf',
  '.ppt',
  '.pptx',
  '.rtf',
  '.tsv',
  '.txt',
  '.xls',
  '.xlsx',
]);

const OPENABLE_ARTIFACT_EXTENSIONS = new Set([
  ...ARTIFACT_CAPABILITY_EXTENSIONS,
  '.gif',
  '.jpeg',
  '.jpg',
  '.png',
  '.webp',
  '.mp3',
  '.wav',
  '.m4a',
  '.mp4',
  '.mov',
  '.webm',
]);

export async function canOpenArtifact(filePath: string): Promise<boolean> {
  if (!OPENABLE_ARTIFACT_EXTENSIONS.has(path.extname(filePath).toLowerCase())) return false;
  const stats = await fs.lstat(filePath);
  return stats.isFile() && (process.platform === 'win32' || (stats.mode & 0o111) === 0);
}

export async function resolveArtifactFileCapability(
  filePath: string,
  approvedRoots: string[]
): Promise<string | null> {
  if (!ARTIFACT_CAPABILITY_EXTENSIONS.has(path.extname(filePath).toLowerCase())) return null;
  try {
    const resolvedPath = await assertPathWithinRoots(filePath, approvedRoots);
    return (await fs.lstat(resolvedPath)).isFile() ? resolvedPath : null;
  } catch {
    return null;
  }
}

export async function assertArtifactFileAccess(
  filePath: string,
  baseDirectory: string | undefined,
  approvedRoots: string[],
  grantedFiles: Set<string>
): Promise<string> {
  const candidate =
    baseDirectory && !path.isAbsolute(filePath) ? path.join(baseDirectory, filePath) : filePath;
  const resolvedPath = await canonicalizePotentialPath(candidate);
  if (grantedFiles.has(resolvedPath)) return resolvedPath;
  return assertPathWithinRoots(resolvedPath, approvedRoots);
}
