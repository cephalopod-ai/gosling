import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import test from "node:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { appendAgentChunk } from "./responseItems.js";
import type { Turn } from "./types.js";
import { interactiveTerminalError } from "./utils.js";

const tuiEntry = fileURLToPath(new URL("./tui.tsx", import.meta.url));

test("interactive mode needs a TTY on stdin; --text mode does not", () => {
  assert.match(
    interactiveTerminalError(false, false) ?? "",
    /needs an interactive terminal/,
  );
  assert.equal(interactiveTerminalError(false, true), null);
  assert.equal(interactiveTerminalError(true, false), null);
});

test("tui with non-interactive stdin exits with one clear line instead of an Ink stack trace", () => {
  const result = spawnSync(process.execPath, ["--import", "tsx", tuiEntry], {
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, GOSLING_BINARY: "/usr/bin/false" },
    encoding: "utf8",
    timeout: 30_000,
  });

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /gosling tui needs an interactive terminal/);
  assert.doesNotMatch(result.stderr, /Raw mode is not supported/);
  assert.equal(result.stdout, "");
});

test(
  "text completion and failure reap an ACP child that ignores SIGTERM",
  { skip: process.platform === "win32" },
  () => {
    for (const fail of [false, true]) {
      const directory = fs.mkdtempSync(
        path.join(os.tmpdir(), "gosling-tui-shutdown-"),
      );
      const binary = path.join(directory, "acp-fixture");
      const pidFile = path.join(directory, "pid");
      fs.writeFileSync(
        binary,
        `#!${process.execPath}
const fs = require('node:fs');
process.on('SIGTERM', () => {});
fs.writeFileSync(process.env.GOSLING_TEST_CHILD_PID, String(process.pid));
setInterval(() => {}, 1000);
const lines = require('node:readline').createInterface({ input: process.stdin });
lines.on('line', line => {
  const request = JSON.parse(line);
  if (request.id === undefined) return;
  let result;
  if (request.method === 'initialize') result = { protocolVersion: 1, agentCapabilities: {} };
  if (request.method === 'session/new') result = { sessionId: 'fixture' };
  if (request.method === 'session/prompt') {
    if (${fail}) {
      console.log(JSON.stringify({ jsonrpc: '2.0', id: request.id, error: { code: -32603, message: 'fixture prompt failed' } }));
      return;
    }
    result = { stopReason: 'end_turn' };
  }
  console.log(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }));
});
`,
        { mode: 0o700 },
      );
      let pid: number | undefined;
      try {
        const started = Date.now();
        const result = spawnSync(
          process.execPath,
          ["--import", "tsx", tuiEntry, "--text", "fixture"],
          {
            stdio: ["ignore", "pipe", "pipe"],
            env: {
              ...process.env,
              GOSLING_BINARY: binary,
              GOSLING_TEST_CHILD_PID: pidFile,
            },
            encoding: "utf8",
            timeout: 15_000,
          },
        );
        pid = Number(fs.readFileSync(pidFile, "utf8"));
        assert.equal(result.status, fail ? 1 : 0, result.stderr);
        assert.ok(Date.now() - started < 10_000, "shutdown must be bounded");
        assert.throws(
          () => process.kill(pid!, 0),
          "ACP child survived TUI shutdown",
        );
        if (fail) assert.match(result.stderr, /fixture prompt failed/);
      } finally {
        if (pid) {
          try {
            process.kill(pid, "SIGKILL");
          } catch {}
        }
        fs.rmSync(directory, { recursive: true, force: true });
      }
    }
  },
);

test(
  "a prompt sent after session creation fails is kept and sent by a retry",
  { skip: process.platform === "win32" },
  async () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "gosling-tui-session-"),
    );
    const binary = path.join(directory, "acp-fixture");
    const log = path.join(directory, "requests");
    fs.writeFileSync(log, "");
    fs.writeFileSync(
      binary,
      `#!${process.execPath}
const fs = require('node:fs');
let sessions = 0;
const lines = require('node:readline').createInterface({ input: process.stdin });
lines.on('line', line => {
  const request = JSON.parse(line);
  if (request.id === undefined) return;
  const reply = body => console.log(JSON.stringify({ jsonrpc: '2.0', id: request.id, ...body }));
  if (request.method === 'initialize') return reply({ result: { protocolVersion: 1, agentCapabilities: {} } });
  if (request.method === 'session/new') {
    fs.appendFileSync(process.env.GOSLING_TEST_LOG, 'new\\n');
    if (++sessions <= 2) return reply({ error: { code: -32603, message: 'fixture refused' } });
    return reply({ result: { sessionId: 'fixture' } });
  }
  if (request.method === 'session/prompt') {
    fs.appendFileSync(process.env.GOSLING_TEST_LOG, 'prompt ' + request.params.prompt[0].text + '\\n');
    return reply({ result: { stopReason: 'end_turn' } });
  }
  reply({ result: { providerId: 'fixture' } });
});
`,
      { mode: 0o700 },
    );
    const child = spawn(
      process.execPath,
      [
        "--import",
        "tsx",
        "--import",
        "data:text/javascript,process.stdin.isTTY=true;process.stdin.setRawMode=()=>process.stdin",
        tuiEntry,
      ],
      {
        stdio: ["pipe", "pipe", "ignore"],
        env: {
          ...process.env,
          CI: "false",
          GOSLING_BINARY: binary,
          GOSLING_TEST_LOG: log,
        },
      },
    );
    let screen = "";
    child.stdout.on("data", (chunk) => (screen += chunk));
    const until = async (what: string, ready: () => boolean) => {
      for (let tries = 0; tries < 400; tries++) {
        if (ready()) return;
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      assert.fail(`${what}\n${fs.readFileSync(log, "utf8")}\n${screen.slice(-2000)}`);
    };
    const type = async (...keys: string[]) => {
      for (const key of keys) {
        child.stdin.write(key);
        await new Promise((resolve) => setTimeout(resolve, 150));
      }
    };
    const requests = () => fs.readFileSync(log, "utf8").trim().split("\n");
    try {
      await until("first session was not refused", () =>
        screen.includes("fixture refused"),
      );
      await type("unique draft", "\r");
      await until("submit did not retry", () => requests().length === 2);
      await until("draft is not shown as kept", () =>
        screen.includes("press enter to retry"),
      );
      await type("\r");
      await until("draft was not sent", () => requests().length === 4);
      assert.deepEqual(requests(), ["new", "new", "new", "prompt unique draft"]);
    } finally {
      child.kill("SIGKILL");
      fs.rmSync(directory, { recursive: true, force: true });
    }
  },
);

test("a quick answer keeps deep deltas together and preserves tool indexes", () => {
  let turn: Turn = {
    userText: "Check this",
    responseItems: [{ itemType: "tool_call", toolCallId: "check", title: "Check" }],
    toolCallsById: new Map([["check", 0]]),
  };
  for (const [segment, text] of [
    ["detailed_answer", "Detailed "],
    ["quick_answer", "Preliminary"],
    ["detailed_answer", "answer"],
    ["reconciliation", "Qualified"],
  ]) {
    turn = appendAgentChunk(turn, {
      content: { type: "text", text },
      _meta: { gosling: { progressive: { segment } } },
    });
  }
  assert.equal(turn.toolCallsById.get("check"), 1);
  assert.deepEqual(
    turn.responseItems.map((item) =>
      item.itemType === "content_chunk" && item.content.type === "text"
        ? item.content.text
        : item.itemType,
    ),
    ["Preliminary", "tool_call", "Detailed answer", "Qualified"],
  );
});
