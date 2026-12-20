import type { AnyMessage, Stream } from "@agentclientprotocol/sdk";

const ACP_CONNECTION_HEADER = "Acp-Connection-Id";
const ACP_SESSION_HEADER = "Acp-Session-Id";

const SENSITIVE_PROPERTY_NAMES = new Set([
  "apikey",
  "accesstoken",
  "refreshtoken",
  "password",
  "secret",
  "authorization",
  "cookie",
  "privatekey",
]);
const SECRET_ASSIGNMENT =
  /(["']?(?:api[_-]?key|access[_-]?token|refresh[_-]?token|password|secret|authorization|cookie|private[_-]?key|value)["']?\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;}\]]+)/gi;
const BEARER_TOKEN = /\bBearer\s+[^\s,;}\]]+/gi;
const PROVIDER_TOKEN = /\bsk-[A-Za-z0-9_-]{8,}\b/g;

export function redactAcpDebugPayload(payload: unknown): unknown {
  return redactDebugValue(payload, false, new WeakSet<object>());
}

function redactDebugValue(
  value: unknown,
  secretValue: boolean,
  visited: WeakSet<object>,
): unknown {
  if (typeof value === "string") {
    if (secretValue) return "[redacted]";
    return value
      .replace(SECRET_ASSIGNMENT, "$1[redacted]")
      .replace(BEARER_TOKEN, "Bearer [redacted]")
      .replace(PROVIDER_TOKEN, "[redacted]");
  }
  if (value === null || typeof value !== "object") return value;
  if (visited.has(value)) return "[circular]";
  visited.add(value);
  if (Array.isArray(value)) {
    return value.map((item) => redactDebugValue(item, secretValue, visited));
  }

  const source = value as Record<string, unknown>;
  const declaredSecretValue =
    source.secret === true ||
    (typeof source.key === "string" &&
      SENSITIVE_PROPERTY_NAMES.has(normalizePropertyName(source.key)));
  return Object.fromEntries(
    Object.entries(source).map(([key, item]) => {
      const normalizedKey = normalizePropertyName(key);
      if (normalizedKey === "secretfields") return [key, "[redacted]"];
      const redactItem =
        SENSITIVE_PROPERTY_NAMES.has(normalizedKey) ||
        (normalizedKey === "value" && (secretValue || declaredSecretValue));
      return [key, redactDebugValue(item, redactItem, visited)];
    }),
  );
}

function normalizePropertyName(value: string): string {
  return value.toLowerCase().replace(/[^a-z]/g, "");
}

export function acpDebug(label: string, payload: unknown): void {
  const g = globalThis as {
    ACP_DEBUG?: unknown;
    localStorage?: { getItem?: (k: string) => string | null };
    process?: { env?: Record<string, string | undefined> };
  };
  const on =
    g.ACP_DEBUG === true ||
    g.ACP_DEBUG === "1" ||
    !!g.localStorage?.getItem?.("ACP_DEBUG") ||
    !!g.process?.env?.ACP_DEBUG;
  if (!on) return;
  // eslint-disable-next-line no-console
  console.debug(`[acp] ${label}`, redactAcpDebugPayload(payload));
}

const SESSION_SCOPED_METHODS = new Set<string>([
  "session/prompt",
  "session/cancel",
  "session/load",
  "session/set_mode",
  "session/set_model",
]);

function messageMethod(msg: AnyMessage): string | null {
  const m = msg as { method?: unknown };
  return typeof m.method === "string" ? m.method : null;
}

function messageParams(msg: AnyMessage): unknown {
  return (msg as { params?: unknown }).params;
}

function messageResult(msg: AnyMessage): unknown {
  return (msg as { result?: unknown }).result;
}

function isRequest(msg: AnyMessage): boolean {
  const m = msg as { method?: unknown; id?: unknown };
  return typeof m.method === "string" && m.id !== undefined && m.id !== null;
}

function isNotification(msg: AnyMessage): boolean {
  const m = msg as { method?: unknown; id?: unknown };
  return typeof m.method === "string" && (m.id === undefined || m.id === null);
}

function isResponse(msg: AnyMessage): boolean {
  const m = msg as {
    method?: unknown;
    id?: unknown;
    result?: unknown;
    error?: unknown;
  };
  return (
    m.method === undefined &&
    m.id !== undefined &&
    m.id !== null &&
    (m.result !== undefined || m.error !== undefined)
  );
}

function extractSessionId(value: unknown): string | null {
  if (value && typeof value === "object" && "sessionId" in value) {
    const sid = (value as { sessionId?: unknown }).sessionId;
    if (typeof sid === "string") return sid;
  }
  return null;
}

/**
 * Stream that speaks the ACP Streamable HTTP transport: a connection-scoped
 * GET SSE stream plus a session-scoped stream per active `sessionId`.
 */
export function createHttpStream(serverUrl: string): Stream {
  const base = serverUrl.replace(/\/+$/, "");
  const endpoint = `${base}/acp`;

  let connectionId: string | null = null;
  const lifetime = new AbortController();
  const sessionStreams = new Map<string, Promise<void>>();
  const readers = new Set<ReadableStreamDefaultReader<Uint8Array>>();
  let inbound: ReadableStreamDefaultController<AnyMessage> | null = null;

  async function openGetStream(id: string, sessionId?: string) {
    lifetime.signal.throwIfAborted();
    const response = await fetch(endpoint, {
      method: "GET",
      headers: {
        Accept: "text/event-stream",
        [ACP_CONNECTION_HEADER]: id,
        ...(sessionId ? { [ACP_SESSION_HEADER]: sessionId } : {}),
      },
      signal: lifetime.signal,
    });

    const type = response.headers
      .get("content-type")
      ?.split(";")[0]
      .trim()
      .toLowerCase();
    if (
      lifetime.signal.aborted ||
      !response.ok ||
      !response.body ||
      (type && type !== "text/event-stream")
    ) {
      void response.body?.cancel().catch(() => {});
      lifetime.signal.throwIfAborted();
      const scope = sessionId
        ? `session-scoped GET stream for ${sessionId}`
        : "connection-scoped GET stream";
      throw new Error(
        `Failed to open ACP ${scope}: ${response.status} ${response.statusText}, expected text/event-stream`,
      );
    }
    return response.body;
  }

  function ensureSessionGetStream(sessionId: string): Promise<void> {
    const existing = sessionStreams.get(sessionId);
    if (existing) return existing;

    // A session/new response can start the handshake before the first prompt.
    // Keep sharing the same promise until the stream itself terminates.
    const opening = openSessionGetStream(sessionId).catch((error) => {
      sessionStreams.delete(sessionId);
      throw error;
    });
    sessionStreams.set(sessionId, opening);
    return opening;
  }

  async function openSessionGetStream(sessionId: string) {
    if (!connectionId) throw new Error("ACP transport is closed");
    const events = await openGetStream(connectionId, sessionId);
    acpDebug("session GET stream open", { sessionId });
    listen(events, `session:${sessionId}`);
  }

  function listen(body: ReadableStream<Uint8Array>, label: string) {
    // A response is routed to exactly one SSE stream. Losing any stream
    // can strand pending RPCs that only the ACP connection can reject.
    void consumeSSE(body, label).then(
      () => shutdown(),
      (error) => shutdown(error),
    );
  }

  async function consumeSSE(body: ReadableStream<Uint8Array>, label: string) {
    const reader = body.getReader();
    readers.add(reader);
    const decoder = new TextDecoder();
    let buffer = "";

    try {
      while (!lifetime.signal.aborted) {
        const { done, value } = await reader.read();
        if (lifetime.signal.aborted) return;
        if (done) break;
        buffer += decoder.decode(value, { stream: true });

        let boundary: RegExpExecArray | null;
        while ((boundary = /\r?\n\r?\n/.exec(buffer))) {
          const event = buffer.slice(0, boundary.index);
          buffer = buffer.slice(boundary.index + boundary[0].length);
          handleSseEvent(event, label);
        }
      }
      if (buffer.length > 0) handleSseEvent(buffer, label);
    } finally {
      readers.delete(reader);
      reader.releaseLock();
    }
  }

  function handleSseEvent(event: string, label: string) {
    const dataLines: string[] = [];
    for (const line of event.split(/\r?\n/)) {
      if (line.startsWith("data:")) {
        dataLines.push(line.slice(5).replace(/^ /, ""));
      }
    }
    if (dataLines.length === 0) return;
    const data = dataLines.join("\n");
    let msg: AnyMessage;
    try {
      msg = JSON.parse(data) as AnyMessage;
    } catch {
      return;
    }

    acpDebug(`SSE → client (${label})`, msg);
    handleInbound(msg);
  }

  function handleInbound(msg: AnyMessage) {
    if (isResponse(msg)) {
      const sid = extractSessionId(messageResult(msg));
      if (sid && !sessionStreams.has(sid)) {
        ensureSessionGetStream(sid).catch((err) => {
          if (lifetime.signal.aborted) return;
          // eslint-disable-next-line no-console
          console.error("Failed to open session GET stream:", err);
        });
      }
    }

    inbound?.enqueue(msg);
  }

  async function sendInitialize(msg: AnyMessage) {
    acpDebug("initialize → agent", msg);
    const response = await fetch(endpoint, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      signal: lifetime.signal,
      body: JSON.stringify(msg),
    });

    if (!response.ok) {
      throw new Error(
        `ACP initialize failed: ${response.status} ${response.statusText}`,
      );
    }

    const connId = response.headers.get(ACP_CONNECTION_HEADER);
    if (!connId) {
      throw new Error(
        `ACP initialize response missing ${ACP_CONNECTION_HEADER} header`,
      );
    }
    try {
      const body = (await response.json()) as AnyMessage;
      acpDebug("initialize response", body);
      const events = await openGetStream(connId);
      lifetime.signal.throwIfAborted();
      connectionId = connId;
      inbound?.enqueue(body);
      listen(events, "connection");
    } catch (error) {
      void sendDelete(connId);
      throw error;
    }
  }

  async function sendPost(msg: AnyMessage) {
    if (!connectionId) {
      throw new Error("ACP POST attempted before initialize");
    }

    const headers: Record<string, string> = {
      "Content-Type": "application/json",
      Accept: "application/json",
      [ACP_CONNECTION_HEADER]: connectionId,
    };

    let outboundSessionId: string | null = null;
    if (isRequest(msg) || isNotification(msg)) {
      outboundSessionId = extractSessionId(messageParams(msg));
      if (outboundSessionId) {
        headers[ACP_SESSION_HEADER] = outboundSessionId;
      } else if (isRequest(msg)) {
        const method = messageMethod(msg);
        if (method && SESSION_SCOPED_METHODS.has(method)) {
          throw new Error(`ACP method ${method} requires sessionId in params`);
        }
      }
    }

    if (outboundSessionId) {
      await ensureSessionGetStream(outboundSessionId);
      lifetime.signal.throwIfAborted();
    }

    acpDebug("POST → agent", msg);
    const response = await fetch(endpoint, {
      method: "POST",
      headers,
      signal: lifetime.signal,
      body: JSON.stringify(msg),
    });

    if (response.status !== 202 && !response.ok) {
      throw new Error(
        `ACP POST failed: ${response.status} ${response.statusText}`,
      );
    }
    await response.arrayBuffer().catch(() => undefined);
  }

  async function sendDelete(id: string) {
    try {
      await fetch(endpoint, {
        method: "DELETE",
        headers: { [ACP_CONNECTION_HEADER]: id },
        signal: AbortSignal.timeout(5000),
      });
    } catch {
      // best-effort
    }
  }

  function shutdown(error?: unknown) {
    if (lifetime.signal.aborted) return;
    lifetime.abort();
    for (const reader of readers) void reader.cancel().catch(() => {});
    sessionStreams.clear();
    const id = connectionId;
    connectionId = null;
    if (error === undefined) inbound?.close();
    else inbound?.error(error);
    inbound = null;
    if (id) void sendDelete(id);
  }

  const readable = new ReadableStream<AnyMessage>({
    start(controller) {
      inbound = controller;
    },
    cancel() {
      inbound = null;
      return shutdown();
    },
  });

  const writable = new WritableStream<AnyMessage>({
    start(controller) {
      // The sink's abort callback waits for an in-flight write to finish.
      controller.signal.addEventListener("abort", () => shutdown(), {
        once: true,
        signal: lifetime.signal,
      });
    },
    async write(msg) {
      lifetime.signal.throwIfAborted();
      try {
        if (!connectionId) {
          if (!isRequest(msg) || messageMethod(msg) !== "initialize") {
            throw new Error(
              "ACP transport: first outgoing message must be `initialize`",
            );
          }
          await sendInitialize(msg);
        } else {
          await sendPost(msg);
        }
      } catch (error) {
        void shutdown(error);
        throw error;
      }
    },
    close: () => shutdown(),
    abort: () => shutdown(),
  });

  return { readable, writable };
}
