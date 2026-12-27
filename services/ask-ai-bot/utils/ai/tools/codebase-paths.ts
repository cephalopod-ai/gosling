import fs from "fs";
import path from "path";

export const BROWSABLE_DIRS = ["ui", "crates"] as const;

export function getCodebaseDir(): string {
  return path.resolve(
    process.env.CODEBASE_PATH || path.join(process.cwd(), "../.."),
  );
}

/**
 * Resolves a path the model asked for. Discord users choose these paths, and a
 * bot run from a checkout has its own `.env` under the repository root, so only
 * the published source folders are readable and hidden files never are.
 */
export function resolveBrowsablePath(requestedPath: string): string {
  const baseDir = getCodebaseDir();
  const fullPath = path.resolve(path.join(baseDir, requestedPath));
  assertBrowsable(baseDir, fullPath);

  // A link inside a published folder can point anywhere, so its target is held
  // to the same rule as the path that was asked for.
  if (fs.existsSync(fullPath)) {
    assertBrowsable(fs.realpathSync(baseDir), fs.realpathSync(fullPath));
  }

  return fullPath;
}

function assertBrowsable(baseDir: string, fullPath: string): void {
  const [topLevel, ...rest] = path.relative(baseDir, fullPath).split(path.sep);

  if (
    !BROWSABLE_DIRS.some((dir) => dir === topLevel) ||
    rest.some((segment) => segment.startsWith("."))
  ) {
    throw new Error(
      `Invalid path - only visible files within ${BROWSABLE_DIRS.map((dir) => `${dir}/`).join(" and ")} are available`,
    );
  }
}
