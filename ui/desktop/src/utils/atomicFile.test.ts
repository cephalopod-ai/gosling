// @vitest-environment node
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { writeFileAtomic } from './atomicFile';

describe('atomic file replacement', () => {
  it('keeps the previous file visible until rename and removes staging files after failure', async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'gosling-atomic-'));
    const target = path.join(directory, 'existing.txt');
    try {
      await fs.writeFile(target, 'old', { mode: 0o640 });
      const rename = vi.spyOn(fs, 'rename').mockRejectedValueOnce(new Error('cannot rename'));
      try {
        await expect(
          writeFileAtomic(target, async (file) => {
            await file.writeFile('new');
            expect(await fs.readFile(target, 'utf8')).toBe('old');
          })
        ).rejects.toThrow('cannot rename');
      } finally {
        rename.mockRestore();
      }
      expect(await fs.readdir(directory)).toEqual(['existing.txt']);
      expect(await fs.readFile(target, 'utf8')).toBe('old');
      const mode = (await fs.stat(target)).mode;
      await writeFileAtomic(target, (file) => file.writeFile('complete'));
      expect(await fs.readFile(target, 'utf8')).toBe('complete');
      expect((await fs.stat(target)).mode).toBe(mode);
      expect(await fs.readdir(directory)).toEqual(['existing.txt']);
    } finally {
      await fs.rm(directory, { recursive: true, force: true });
    }
  });
});
