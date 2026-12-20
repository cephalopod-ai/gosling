import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { writeJsonFileAtomicSync, readJsonFileWithRecoverySync } from './atomicJsonStore';

interface PersistedDirectoryGrants {
  schemaVersion: 1;
  roots: string[];
}

function isPersistedDirectoryGrants(value: unknown): value is PersistedDirectoryGrants {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  return (
    record.schemaVersion === 1 &&
    Array.isArray(record.roots) &&
    record.roots.length <= 256 &&
    record.roots.every((root) => typeof root === 'string' && root.length > 0 && root.length <= 4096)
  );
}

export function canonicalDirectory(selectedPath: string): string {
  const absolutePath = path.resolve(selectedPath);
  const selectedStats = fs.lstatSync(absolutePath);
  if (selectedStats.isSymbolicLink())
    throw new Error('Symbolic-link directory grants are not allowed');
  if (!selectedStats.isDirectory()) {
    throw new Error('The selected grant root is not a directory');
  }
  return fs.realpathSync.native(absolutePath);
}

export function directoryForNativeSelection(selectedPath: string): string {
  const selected = path.resolve(selectedPath);
  return canonicalDirectory(fs.lstatSync(selected).isFile() ? path.dirname(selected) : selected);
}

// macOS exposes the data volume a second time under this prefix through
// firmlinks, which realpath does not collapse, so `/System/Volumes/Data/Users`
// is a distinct canonical path that still contains every home directory.
const MACOS_DATA_VOLUME = '/System/Volumes/Data';

function withoutDataVolumeAlias(directory: string): string {
  if (process.platform !== 'darwin') return directory;
  if (directory === MACOS_DATA_VOLUME) return '/';
  return directory.startsWith(`${MACOS_DATA_VOLUME}/`)
    ? directory.slice(MACOS_DATA_VOLUME.length)
    : directory;
}

function containsOrEquals(root: string, candidate: string): boolean {
  const relative = path.relative(root, candidate);
  return relative === '' || (!relative.startsWith('..') && !path.isAbsolute(relative));
}

/// A grant on the home directory, anything that contains it, or a filesystem
/// root would subsume every other entry, so remembering it turns "folders you
/// approved" into "everything". Such a root still works for the window that
/// picked it in a native dialog; it is never stored, and never granted on a
/// renderer's say-so.
export function isOverlyBroadRoot(root: string): boolean {
  const candidate = withoutDataVolumeAlias(root);
  if (candidate === path.parse(candidate).root) return true;
  const home = path.resolve(os.homedir());
  let canonicalHome = home;
  try {
    canonicalHome = fs.realpathSync.native(home);
  } catch {
    // An unresolvable home is still compared by its literal path.
  }
  return [home, canonicalHome].some((homePath) =>
    containsOrEquals(candidate, withoutDataVolumeAlias(homePath))
  );
}

export function isSensitiveDirectory(root: string): boolean {
  const candidate = withoutDataVolumeAlias(root);
  const home = withoutDataVolumeAlias(fs.realpathSync.native(os.homedir()));
  const protectedRoots = [
    ...[
      '.ssh',
      '.aws',
      '.gnupg',
      '.azure',
      '.kube',
      '.docker',
      '.config',
      'Library',
      'AppData',
    ].map((directory) => path.join(home, directory)),
    ...(process.platform === 'win32'
      ? [
          path.join(path.parse(home).root, 'Windows'),
          path.join(path.parse(home).root, 'ProgramData'),
        ]
      : ['/etc', '/private/etc', '/usr', '/System', '/Library', '/var/lib', '/private/var/db']),
  ];
  return protectedRoots.some(
    (protectedRoot) =>
      containsOrEquals(protectedRoot, candidate) || containsOrEquals(candidate, protectedRoot)
  );
}

export class RendererDirectoryGrantRegistry {
  private readonly persistedRoots = new Set<string>();
  private readonly transientRoots = new Map<number, Set<string>>();

  constructor(private readonly storagePath: string) {}

  load(): void {
    this.persistedRoots.clear();
    const stored = readJsonFileWithRecoverySync(this.storagePath, isPersistedDirectoryGrants);
    if (!stored) return;

    for (const root of stored.value.roots) {
      try {
        const canonical = canonicalDirectory(root);
        // A stored approval is already canonical. Replacing the folder with
        // a file or redirecting an ancestor must not transfer that approval.
        if (canonical === root && !isOverlyBroadRoot(root)) this.persistedRoots.add(root);
      } catch {
        // Missing or moved roots remain untrusted until the user selects them again.
      }
    }

    if (this.persistedRoots.size !== stored.value.roots.length) this.persist();
  }

  grantSelectedPath(webContentsId: number, selectedPath: string, persist = true): string {
    const root = canonicalDirectory(selectedPath);
    // Zero denotes the app menu, which has no window lifetime to bind a grant to.
    if (webContentsId !== 0) {
      const roots = this.transientRoots.get(webContentsId) ?? new Set<string>();
      roots.add(root);
      this.transientRoots.set(webContentsId, roots);
    }
    if (persist && !isOverlyBroadRoot(root)) {
      this.persistedRoots.add(root);
      this.persist();
    }
    return root;
  }

  grantLaunchDirectory(webContentsId: number, directory: string): void {
    let root: string;
    try {
      root = canonicalDirectory(directory);
    } catch {
      return;
    }
    // Startup's fallback working directory is not a native-picker approval of the whole home.
    if (!isOverlyBroadRoot(root) && !isSensitiveDirectory(root)) {
      this.grantSelectedPath(webContentsId, root, false);
    }
  }

  /// Folders the user approved stay approved across restarts and windows.
  /// Scoping them to `webContentsId === 0` made the stored list inert for the UI,
  /// so every launch re-prompted for the same folders. `isOverlyBroadRoot` is what
  /// keeps that durable set from widening into the whole home directory.
  rootsFor(webContentsId: number): string[] {
    return [...this.persistedRoots, ...(this.transientRoots.get(webContentsId) ?? [])];
  }

  isGrantedDirectory(webContentsId: number, directoryPath: string): boolean {
    let candidate: string;
    try {
      candidate = canonicalDirectory(directoryPath);
    } catch {
      return false;
    }
    return this.rootsFor(webContentsId).some((root) => containsOrEquals(root, candidate));
  }

  approvedDirectory(webContentsId: number, directory: string): string | undefined {
    try {
      if (!path.isAbsolute(directory)) return;
      const root = canonicalDirectory(directory);
      if (isOverlyBroadRoot(root) || isSensitiveDirectory(root)) return;
      if (this.rootsFor(webContentsId).some((grant) => containsOrEquals(grant, root))) return root;
    } catch {
      // Missing and symlinked directories cannot confer authority on a later window.
    }
    return undefined;
  }

  clearTransient(webContentsId: number): void {
    this.transientRoots.delete(webContentsId);
  }

  private persist(): void {
    writeJsonFileAtomicSync(this.storagePath, {
      schemaVersion: 1,
      roots: [...this.persistedRoots].sort(),
    } satisfies PersistedDirectoryGrants);
  }
}
