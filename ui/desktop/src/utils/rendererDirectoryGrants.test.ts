import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  RendererDirectoryGrantRegistry,
  isOverlyBroadRoot,
  isSensitiveDirectory,
} from './rendererDirectoryGrants';

const temporaryDirectories: string[] = [];

function fixture() {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'gosling-renderer-grants-'));
  temporaryDirectories.push(directory);
  const approved = path.join(directory, 'approved');
  const denied = path.join(directory, 'denied');
  fs.mkdirSync(approved);
  fs.mkdirSync(denied);
  return {
    approved,
    denied,
    storePath: path.join(directory, 'config', 'renderer-directory-grants.json'),
  };
}

afterEach(() => {
  for (const directory of temporaryDirectories.splice(0)) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

describe('RendererDirectoryGrantRegistry', () => {
  it('blocks credential and system roots, including descendants and platform aliases', () => {
    const home = fs.realpathSync.native(os.homedir());
    for (const root of ['.ssh', '.aws', '.gnupg', '.config', 'Library', 'AppData']) {
      expect(isSensitiveDirectory(path.join(home, root))).toBe(true);
      expect(isSensitiveDirectory(path.join(home, root, 'nested'))).toBe(true);
    }
    if (process.platform !== 'win32') {
      expect(isSensitiveDirectory('/etc')).toBe(true);
      expect(isSensitiveDirectory('/private/etc')).toBe(true);
      expect(isSensitiveDirectory('/usr')).toBe(true);
    }
    expect(isSensitiveDirectory(path.join(home, 'Work'))).toBe(false);
    expect(isSensitiveDirectory(path.join(home, '.ssh-backup'))).toBe(false);
    if (process.platform === 'darwin') {
      expect(isSensitiveDirectory(`/System/Volumes/Data${home}/.ssh`)).toBe(true);
    }
  });
  it('keeps a picked folder approved across windows and restarts, and nothing else', () => {
    const { approved, denied, storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);

    expect(registry.isGrantedDirectory(10, denied)).toBe(false);
    registry.grantSelectedPath(10, approved);
    expect(registry.isGrantedDirectory(10, approved)).toBe(true);
    expect(registry.isGrantedDirectory(11, approved)).toBe(true);
    expect(registry.isGrantedDirectory(0, approved)).toBe(true);
    expect(registry.isGrantedDirectory(10, denied)).toBe(false);

    // A restart used to drop the stored roots for every window, which is why the
    // app re-prompted for the same folders on every launch.
    const reloaded = new RendererDirectoryGrantRegistry(storePath);
    reloaded.load();
    expect(reloaded.isGrantedDirectory(99, approved)).toBe(true);
    expect(reloaded.isGrantedDirectory(0, approved)).toBe(true);
    expect(reloaded.isGrantedDirectory(99, denied)).toBe(false);
  });

  it('never stores the home directory or a filesystem root', () => {
    const { approved, storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);
    const home = path.resolve(os.homedir());

    registry.grantSelectedPath(10, home);
    registry.grantSelectedPath(10, approved);

    // The picking window still gets what it asked for.
    expect(registry.isGrantedDirectory(10, home)).toBe(true);
    // No other window inherits it, and it does not outlive the run.
    expect(registry.isGrantedDirectory(11, home)).toBe(false);
    const stored = JSON.parse(fs.readFileSync(storePath, 'utf8')) as { roots: string[] };
    expect(stored.roots).toEqual([fs.realpathSync.native(approved)]);
  });

  it('does not turn an unowned native selection into a global recent-menu grant', () => {
    const { storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);
    registry.grantSelectedPath(0, os.homedir());
    expect(registry.rootsFor(0)).toEqual([]);
  });

  it('rejects regular files as directory grants', () => {
    const { approved, storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);
    const file = path.join(approved, 'report.txt');
    fs.writeFileSync(file, 'report');
    expect(() => registry.grantSelectedPath(7, file)).toThrow('not a directory');
    expect(registry.rootsFor(7)).toEqual([]);
  });

  it('drops a stored directory replaced by a file without approving its parent', () => {
    const { approved, denied, storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);
    registry.grantSelectedPath(7, approved);
    fs.rmdirSync(approved);
    fs.writeFileSync(approved, 'no longer a directory');

    const reloaded = new RendererDirectoryGrantRegistry(storePath);
    reloaded.load();
    expect(reloaded.isGrantedDirectory(8, denied)).toBe(false);
    expect(reloaded.rootsFor(8)).toEqual([]);
  });

  it.skipIf(process.platform === 'win32')(
    'drops a persisted root if a parent directory is redirected before restart',
    () => {
      const { approved, denied, storePath } = fixture();
      const nested = path.join(approved, 'nested');
      fs.mkdirSync(nested);
      fs.mkdirSync(path.join(denied, 'nested'));
      new RendererDirectoryGrantRegistry(storePath).grantSelectedPath(7, nested);
      fs.renameSync(approved, approved + '-old');
      fs.symlinkSync(denied, approved, 'dir');
      const reloaded = new RendererDirectoryGrantRegistry(storePath);
      reloaded.load();
      expect(reloaded.rootsFor(9)).toEqual([]);
    }
  );

  it('prunes an overly broad root already stored by an earlier version', () => {
    const { approved, storePath } = fixture();
    fs.mkdirSync(path.dirname(storePath), { recursive: true });
    fs.writeFileSync(
      storePath,
      JSON.stringify({
        schemaVersion: 1,
        roots: [
          path.resolve(os.homedir()),
          path.parse(approved).root,
          fs.realpathSync.native(approved),
        ],
      })
    );

    const registry = new RendererDirectoryGrantRegistry(storePath);
    registry.load();

    expect(registry.isGrantedDirectory(99, approved)).toBe(true);
    expect(registry.isGrantedDirectory(99, path.resolve(os.homedir()))).toBe(false);
    const stored = JSON.parse(fs.readFileSync(storePath, 'utf8')) as { roots: string[] };
    expect(stored.roots).toEqual([fs.realpathSync.native(approved)]);
  });

  it('refuses sensitive and non-directory launch and recovery roots while preserving native picks', () => {
    const { approved, denied, storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);
    const home = vi.spyOn(os, 'homedir').mockReturnValue(denied);
    try {
      const credentials = path.join(denied, '.ssh');
      fs.mkdirSync(credentials);
      registry.grantLaunchDirectory(10, credentials);
      expect(registry.rootsFor(10)).toEqual([]);
      registry.grantSelectedPath(10, credentials, false);
      expect(registry.isGrantedDirectory(10, credentials)).toBe(true);
      expect(registry.approvedDirectory(10, credentials)).toBeUndefined();
      const file = path.join(approved, 'report.txt');
      fs.writeFileSync(file, 'text');
      registry.grantLaunchDirectory(10, file);
      expect(registry.isGrantedDirectory(10, approved)).toBe(false);
      registry.grantLaunchDirectory(10, approved);
      expect(registry.approvedDirectory(10, approved)).toBe(fs.realpathSync.native(approved));
      expect(registry.approvedDirectory(10, file)).toBeUndefined();
      expect(registry.approvedDirectory(11, approved)).toBeUndefined();
    } finally {
      home.mockRestore();
    }
  });

  it('keeps trusted launch roots transient and scoped to one renderer', () => {
    const { approved, storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);

    registry.grantLaunchDirectory(10, approved);
    expect(registry.isGrantedDirectory(10, approved)).toBe(true);
    expect(registry.isGrantedDirectory(11, approved)).toBe(false);
    registry.clearTransient(10);
    expect(registry.isGrantedDirectory(10, approved)).toBe(false);
    expect(fs.existsSync(storePath)).toBe(false);
  });

  it('does not grant home or ancestor roots just because a window starts there', () => {
    const { storePath } = fixture();
    const registry = new RendererDirectoryGrantRegistry(storePath);
    const home = fs.realpathSync.native(os.homedir());

    for (const root of [home, path.dirname(home), path.parse(home).root]) {
      registry.grantLaunchDirectory(10, root);
    }
    expect(registry.rootsFor(10)).toEqual([]);
    expect(fs.existsSync(storePath)).toBe(false);

    registry.grantSelectedPath(10, home);
    expect(registry.isGrantedDirectory(10, home)).toBe(true);
    expect(registry.rootsFor(11)).toEqual([]);
  });

  it('rejects symlink grant roots', () => {
    if (process.platform === 'win32') return;
    const { approved, storePath } = fixture();
    const symlink = `${approved}-link`;
    fs.symlinkSync(approved, symlink, 'dir');
    const registry = new RendererDirectoryGrantRegistry(storePath);

    expect(() => registry.grantSelectedPath(10, symlink)).toThrow(/Symbolic-link/);
  });

  it('treats anything that contains the home directory as overly broad', () => {
    const home = fs.realpathSync.native(os.homedir());
    expect(isOverlyBroadRoot(home)).toBe(true);
    expect(isOverlyBroadRoot(path.dirname(home))).toBe(true);
    expect(isOverlyBroadRoot(path.parse(home).root)).toBe(true);
    expect(isOverlyBroadRoot(path.join(home, 'Work'))).toBe(false);
    // A sibling that merely shares the home directory's name as a prefix.
    expect(isOverlyBroadRoot(`${home}-backup`)).toBe(false);
  });

  it.skipIf(process.platform !== 'darwin')(
    'sees through the macOS data-volume alias of the home directory',
    () => {
      const home = fs.realpathSync.native(os.homedir());
      expect(isOverlyBroadRoot('/System/Volumes/Data')).toBe(true);
      expect(isOverlyBroadRoot(`/System/Volumes/Data${path.dirname(home)}`)).toBe(true);
      expect(isOverlyBroadRoot(`/System/Volumes/Data${home}`)).toBe(true);
      expect(isOverlyBroadRoot(`/System/Volumes/Data${path.join(home, 'Work')}`)).toBe(false);
    }
  );
});
