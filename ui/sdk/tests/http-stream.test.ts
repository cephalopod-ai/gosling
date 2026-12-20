import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { setImmediate } from "node:timers/promises";
import { ClientSideConnection } from "@agentclientprotocol/sdk";
import { createHttpStream } from "../src/http-stream.js";

const initialize = { jsonrpc: "2.0", id: 1, method: "initialize" } as const;
const prompt = {
  jsonrpc: "2.0",
  id: 3,
  method: "session/prompt",
  params: { sessionId: "session" },
} as const;

function transport(t: TestContext, connectionStatus = 200) {
  let connection!: ReadableStreamDefaultController<Uint8Array>;
  const events = new ReadableStream<Uint8Array>({
    start(controller) {
      connection = controller;
    },
  });
  let openSession!: (response: Response) => void;
  const session = new Promise<Response>((resolve) => {
    openSession = resolve;
  });
  const sessionRequests: RequestInit[] = [];
  const posts: string[] = [];
  const deletes: (string | null)[] = [];
  t.mock.method(
    globalThis,
    "fetch",
    async (_url: string, init: RequestInit) => {
      const headers = new Headers(init.headers);
      if (init.method === "DELETE") {
        deletes.push(headers.get("Acp-Connection-Id"));
        return new Response(null, { status: 204 });
      }
      if (init.method === "GET") {
        if (headers.has("Acp-Session-Id")) {
          sessionRequests.push(init);
          return session;
        }
        return new Response(events, { status: connectionStatus });
      }
      const message = JSON.parse(String(init.body));
      if (message.method === "initialize") {
        return Response.json(
          {
            jsonrpc: "2.0",
            id: message.id,
            result: { protocolVersion: 1, agentCapabilities: {} },
          },
          { headers: { "Acp-Connection-Id": "connection" } },
        );
      }
      posts.push(message.method);
      return new Response(null, { status: 202 });
    },
  );
  const stream = createHttpStream("http://localhost");
  const writer = stream.writable.getWriter();
  const reader = stream.readable.getReader();

  async function connectClient() {
    reader.releaseLock();
    writer.releaseLock();
    const client = new ClientSideConnection(
      () => ({
        sessionUpdate: async () => {},
        requestPermission: async () => ({ outcome: { outcome: "cancelled" } }),
      }),
      stream,
    );
    await client.initialize({ protocolVersion: 1 });
    return client;
  }

  async function startSession() {
    await writer.write(initialize);
    await reader.read();
    const response = {
      jsonrpc: "2.0",
      id: 2,
      result: { sessionId: "session" },
    };
    connection.enqueue(
      new TextEncoder().encode(`data: ${JSON.stringify(response)}\n\n`),
    );
    assert.deepEqual((await reader.read()).value, response);
  }

  return {
    connection,
    openSession,
    sessionRequests,
    posts,
    deletes,
    connectClient,
    reader,
    writer,
    startSession,
  };
}

test(
  "connection EOF rejects outstanding ACP calls and settles closed",
  { timeout: 3000 },
  async (t) => {
    const http = transport(t);
    const client = await http.connectClient();
    const pending = client.newSession({ cwd: "/", mcpServers: [] });
    await setImmediate();
    assert.deepEqual(http.posts, ["session/new"]);
    http.connection.close();
    await assert.rejects(pending, /connection closed/i);
    await client.closed;
  },
);

test("a first session/load awaits its session stream", async (t) => {
  const http = transport(t);
  await http.writer.write(initialize);
  await http.reader.read();
  const writing = http.writer.write({ ...prompt, method: "session/load" });
  await setImmediate();
  assert.equal(http.sessionRequests.length, 1);
  assert.deepEqual(http.posts, []);
  http.openSession(new Response(new ReadableStream()));
  await writing;
  assert.deepEqual(http.posts, ["session/load"]);
  await http.writer.close();
});

for (const failure of ["EOF", "error"]) {
  test(
    `session SSE ${failure} rejects prompts even if connection SSE is open`,
    { timeout: 3000 },
    async (t) => {
      const http = transport(t);
      const client = await http.connectClient();
      let events!: ReadableStreamDefaultController<Uint8Array>;
      http.openSession(
        new Response(
          new ReadableStream<Uint8Array>({
            start(controller) {
              events = controller;
            },
          }),
        ),
      );
      const pending = client.prompt({
        sessionId: "session",
        prompt: [{ type: "text", text: "hello" }],
      });
      await setImmediate();
      assert.deepEqual(http.posts, ["session/prompt"]);
      if (failure === "EOF") events.close();
      else events.error(new Error("session read error"));
      await assert.rejects(
        pending,
        failure === "EOF" ? /connection closed/i : /session read error/,
      );
      await client.closed;
      assert.deepEqual(http.deletes, ["connection"]);
    },
  );
}

test(
  "connection EOF wakes readers and aborts session streams",
  { timeout: 3000 },
  async (t) => {
    const http = transport(t);
    await http.startSession();
    http.openSession(new Response(new ReadableStream()));
    await http.writer.write(prompt);
    const pending = http.reader.read();
    http.connection.close();
    assert.equal((await pending).done, true);
    assert.ok(http.sessionRequests[0].signal?.aborted);
    await assert.rejects(http.writer.write(prompt));
    assert.deepEqual(http.posts, ["session/prompt"]);
  },
);

test(
  "connection failures propagate to an idle reader",
  { timeout: 3000 },
  async (t) => {
    const http = transport(t);
    await http.writer.write(initialize);
    await http.reader.read();
    const pending = http.reader.read();
    http.connection.error(new Error("lost connection"));
    await assert.rejects(pending, /lost connection/);
  },
);

test("failed connection GET releases the allocated id without delivering initialize", async (t) => {
  const http = transport(t, 503);
  await assert.rejects(http.writer.write(initialize), /503/);
  assert.deepEqual(http.deletes, ["connection"]);
  await assert.rejects(http.reader.read(), /503/);
});

test("a prompt joins the speculative session GET before posting", async (t) => {
  const http = transport(t);
  await http.startSession();
  const writing = http.writer.write(prompt);
  await setImmediate();
  assert.equal(http.sessionRequests.length, 1);
  assert.deepEqual(http.posts, []);
  http.openSession(new Response(new ReadableStream()));
  await writing;
  assert.deepEqual(http.posts, ["session/prompt"]);
  await http.writer.close();
  assert.equal((await http.reader.read()).done, true);
  assert.deepEqual(http.deletes, ["connection"]);
});

test("a failed session GET rejects the prompt without posting", async (t) => {
  t.mock.method(console, "error", () => {});
  const http = transport(t);
  await http.startSession();
  const writing = http.writer.write(prompt);
  await setImmediate();
  http.openSession(new Response(null, { status: 503 }));
  await assert.rejects(writing, /503/);
  assert.deepEqual(http.posts, []);
  await assert.rejects(http.reader.read(), /503/);
});
