import { randomUUID } from 'node:crypto';
import fs, { type FileHandle } from 'node:fs/promises';
import path from 'node:path';

export async function writeFileAtomic(
  target: string,
  write: (handle: FileHandle) => Promise<void>
): Promise<void> {
  const directory = path.dirname(target);
  const existing = await fs.lstat(target).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
    return null;
  });
  if (existing && !existing.isFile()) throw new Error('The destination must be a regular file');

  const temporary = path.join(directory, `.gosling-${randomUUID()}.tmp`);
  const handle = await fs.open(temporary, 'wx', 0o600);
  try {
    try {
      await write(handle);
      if (existing) await handle.chmod(existing.mode & 0o777);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await fs.rename(temporary, target);
  } catch (error) {
    await fs.unlink(temporary).catch(() => {});
    throw error;
  }

  if (process.platform !== 'win32') {
    const parent = await fs.open(directory, 'r');
    try {
      await parent.sync().catch((error: NodeJS.ErrnoException) => {
        // Some backing filesystems do not implement fsync for directories.
        if (error.code !== 'EINVAL' && error.code !== 'ENOTSUP') throw error;
      });
    } finally {
      await parent.close();
    }
  }
}
