import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import test from "node:test";

import { tryRunSlashCommand } from "./slashCommands.js";

const ctx = { cwd: mkdtempSync(join(tmpdir(), "gosling-slash-")) };

test("/exit and /quit exit locally", () => {
  assert.deepEqual(tryRunSlashCommand("/exit", ctx), {
    handled: true,
    exit: true,
  });
  assert.deepEqual(tryRunSlashCommand("  /QUIT ", ctx), {
    handled: true,
    exit: true,
  });
});

test("/help and /? show the command list locally", () => {
  for (const input of ["/help", "/?"]) {
    const result = tryRunSlashCommand(input, ctx);
    assert.ok(result.handled && "message" in result && result.message);
    assert.match(result.message, /\/diff/);
    assert.match(result.message, /\/exit/);
  }
});

test("unknown commands, typos and a bare slash are refused locally", () => {
  for (const input of ["/eixt", "/halp", "/model", "/mode auto", "/"]) {
    const result = tryRunSlashCommand(input, ctx);
    assert.ok(
      result.handled && "message" in result && result.message,
      `expected ${input} to be handled locally`,
    );
    assert.match(result.message, /unknown command/);
    assert.match(result.message, /\/help/);
  }
});

test("prompts that start with a filesystem path still go to the model", () => {
  assert.deepEqual(
    tryRunSlashCommand("/usr/local/bin/tool fails, why?", ctx),
    { handled: false },
  );
  assert.deepEqual(tryRunSlashCommand("explain /exit", ctx), {
    handled: false,
  });
});

test("/diff outside a git repository keeps its existing message", () => {
  assert.deepEqual(tryRunSlashCommand("/diff", ctx), {
    handled: true,
    message: `not a git repository: ${ctx.cwd}`,
  });
});

function diffWithFakeGit(diffScript: string) {
  const bin = mkdtempSync(join(tmpdir(), "gosling-git-"));
  const path = process.env.PATH;
  writeFileSync(
    join(bin, "git"),
    `#!/bin/sh\n[ "$1" = rev-parse ] && exit 0\n${diffScript}\n`,
    { mode: 0o700 },
  );
  try {
    process.env.PATH = `${bin}${delimiter}${path}`;
    return tryRunSlashCommand("/diff", ctx);
  } finally {
    process.env.PATH = path;
    rmSync(bin, { recursive: true, force: true });
  }
}

test(
  "/diff reports a git that was killed instead of a clean tree",
  { skip: process.platform === "win32" },
  () => {
    assert.deepEqual(diffWithFakeGit("kill -9 $$"), {
      handled: true,
      message: "failed to run `git diff`",
    });
  },
);

test(
  "/diff still shows the start of a diff that outgrows its buffer",
  { skip: process.platform === "win32" },
  () => {
    const result = diffWithFakeGit("exec head -c 40000000 /dev/zero");
    assert.ok(result.handled && "overlay" in result);
    assert.equal(result.overlay === "diff" && result.truncated, true);
  },
);
