import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import test, { type TestContext } from "node:test";
import { setImmediate } from "node:timers/promises";
import { stripVTControlCharacters } from "node:util";
import { render } from "ink";
import type {
  GoslingClient,
  GoslingExtension,
  ProviderInventoryEntryDto,
} from "@repo-makeover/gosling-sdk";
import { ToolCallExpanded } from "./components/ToolCallExpanded.js";
import ConfigureScreen from "./configure.js";
import ExtensionsManager from "./extensions.js";
import { ProviderSelector } from "./onboarding.js";

async function terminal(t: TestContext, node: React.ReactNode, rows: number) {
  const stdout = Object.assign(new PassThrough(), { columns: 40, rows });
  const stdin = Object.assign(new PassThrough(), {
    isTTY: true,
    setRawMode() {},
    ref() {},
    unref() {},
  });
  let frame = "";
  stdout.on("data", (chunk) => {
    const text = stripVTControlCharacters(chunk.toString());
    if (text) frame = text;
  });
  const app = render(node, {
    stdout: stdout as unknown as NodeJS.WriteStream,
    stdin: stdin as unknown as NodeJS.ReadStream,
    debug: true,
    exitOnCtrlC: false,
    patchConsole: false,
  });
  t.after(() => app.unmount());
  // Ink attaches each frame's key listeners in a passive React effect.
  async function settle() {
    for (let turn = 0; turn < 20; turn++) {
      const previous = frame;
      await setImmediate();
      await setImmediate();
      if (frame === previous) return;
    }
    assert.fail("Ink did not settle");
  }
  await settle();
  return {
    async dismiss() {
      app.rerender(<></>);
      await settle();
    },
    async key(...inputs: string[]) {
      for (const input of inputs) {
        stdin.write(input);
        if (inputs.length > 1) stdin.emit("readable");
      }
      await settle();
    },
    frame() {
      const lines = frame.split("\n");
      assert.ok(lines.length <= rows, frame);
      assert.ok(
        lines.every(
          (line) => line.replaceAll("界", "xx").length <= stdout.columns,
        ),
        frame,
      );
      return frame;
    },
  };
}

const extensions: GoslingExtension[] = [
  {
    type: "mcp",
    server: {
      type: "http",
      name: "remote",
      url: "https://example.test",
      headers: [{ name: "X-Test", value: "one" }],
    },
    available_tools: ["read"],
    timeout: 20,
  },
  {
    type: "mcp",
    server: {
      name: "local",
      command: "tool",
      args: ["--test"],
      env: [{ name: "MODE", value: "test" }],
    },
    envKeys: ["MODE"],
  },
  { type: "platform", name: "platform", bundled: true },
  { type: "builtin", name: "builtin", available_tools: ["list"] },
];

test("two toggle keys before the next frame cannot activate an extension twice", async (t) => {
  let adds = 0;
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  const client = {
    gosling: {
      configExtensionsList_unstable: async () => ({
        extensions: [{ extension: extensions[0], enabled: false }],
      }),
      sessionExtensionsList_unstable: async () => ({
        extensions: adds ? [extensions[0]] : [],
      }),
      sessionExtensionsAdd_unstable: async () => {
        adds++;
        await pending;
      },
    },
  } as unknown as GoslingClient;
  const app = await terminal(
    t,
    <ExtensionsManager
      client={client}
      sessionId="s"
      height={10}
      onClose={() => {}}
    />,
    10,
  );
  await app.key(" ", "\r");
  finish();
  assert.equal(adds, 1);
});

test("toggle passes each extension unchanged and recognizes active MCP servers", async (t) => {
  const added: GoslingExtension[] = [];
  const removed: string[] = [];
  let active: GoslingExtension[] = [];
  const client = {
    gosling: {
      configExtensionsList_unstable: async () => ({
        extensions: extensions.map((extension) => ({
          extension,
          enabled: false,
        })),
        warnings: Array(12).fill("multi\nline warning"),
      }),
      sessionExtensionsList_unstable: async () => ({ extensions: active }),
      sessionExtensionsAdd_unstable: async ({
        extension,
      }: {
        extension: GoslingExtension;
      }) => {
        added.push(extension);
        active = [extension];
      },
      sessionExtensionsRemove_unstable: async ({ name }: { name: string }) => {
        removed.push(name);
        active = [];
      },
    },
  } as unknown as GoslingClient;
  const app = await terminal(
    t,
    <ExtensionsManager
      client={client}
      sessionId="s"
      height={10}
      onClose={() => {}}
    />,
    10,
  );
  assert.match(app.frame(), /Warnings \(2 of 12\)/);
  assert.match(app.frame(), /esc back/);
  for (const [index, extension] of extensions.entries()) {
    if (index) await app.key("\x1b[B");
    await app.key(" ");
    assert.equal(added.at(-1), extension);
    await app.key(" ");
  }
  assert.deepEqual(added, extensions);
  assert.deepEqual(removed, ["remote", "local", "platform", "builtin"]);
});

const longName = "provider\n" + "界".repeat(70);
const models = Array.from({ length: 40 }, (_, i) => ({
  id: `model${i}-${longName}`,
  name: "model",
}));
const provider: ProviderInventoryEntryDto = {
  providerId: "test",
  providerName: longName,
  providerType: "Preferred",
  category: "model",
  configured: true,
  description: longName,
  defaultModel: models[20].id,
  configKeys: [],
  setupSteps: [],
  models,
  supportsRefresh: false,
  refreshing: false,
  stale: false,
};

for (const dismiss of [false, true]) {
  test(`model save runs once and completes only in the active picker (dismissed=${dismiss})`, async (t) => {
    let saves = 0;
    let completed = 0;
    const options: string[] = [];
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const client = {
      gosling: {
        providersList_unstable: async () => ({ entries: [provider] }),
        defaultsRead_unstable: async () => ({
          providerId: provider.providerId,
        }),
        providersConfigSave_unstable: async () => {
          saves++;
          await pending;
        },
      },
      setSessionConfigOption: async ({ configId }: { configId: string }) => {
        options.push(configId);
      },
    } as unknown as GoslingClient;
    const app = await terminal(
      t,
      <ConfigureScreen
        client={client}
        sessionId="s"
        width={40}
        height={10}
        initialIntent="model"
        onComplete={() => {
          completed++;
        }}
        onCancel={() => {}}
      />,
      10,
    );
    await app.key("\r", "\r");
    if (dismiss) await app.dismiss();
    finish();
    await setImmediate();
    assert.equal(completed, dismiss ? 0 : 1);
    assert.equal(saves, 1);
    assert.deepEqual(options, ["provider", "model"]);
  });
}

for (const height of [10, 24]) {
  test(`provider cards, scroll indicators and footer fit ${height} rows`, async (t) => {
    const providers = models.map((_, i) => ({
      ...provider,
      providerId: `provider${i}`,
      providerName: `item${i}-${longName}`,
    }));
    const app = await terminal(
      t,
      <ProviderSelector
        providers={providers}
        height={height}
        onSelect={() => {}}
        onBack={() => {}}
      />,
      height,
    );
    for (let i = 0; i < 4; i++) await app.key("\x1b[B");
    assert.match(app.frame(), /item4/);
    assert.match(app.frame(), /more above/);
    assert.match(app.frame(), /more below/);
    assert.match(app.frame(), /esc back/);
  });

  test(`model selector keeps its default and controls in ${height} rows`, async (t) => {
    const client = {
      gosling: {
        providersList_unstable: async () => ({ entries: [provider] }),
        defaultsRead_unstable: async () => ({
          providerId: provider.providerId,
        }),
      },
    } as unknown as GoslingClient;
    const app = await terminal(
      t,
      <ConfigureScreen
        client={client}
        sessionId="s"
        width={40}
        height={height}
        initialIntent="model"
        onComplete={() => {}}
        onCancel={() => {}}
      />,
      height,
    );
    assert.match(app.frame(), /model20.*\(default\)/);
    assert.match(app.frame(), /more above/);
    assert.match(app.frame(), /more below/);
    assert.match(app.frame(), /esc back/);
    await app.key("9");
    assert.match(app.frame(), /model9/);
  });
}

test("expanded tool clamps an old scroll position and scrolls down immediately", async (t) => {
  let offset = 1000;
  const app = await terminal(
    t,
    <ToolCallExpanded
      info={{
        toolCallId: "id",
        title: longName,
        status: "completed",
        rawOutput: longName,
      }}
      width={40}
      height={8}
      scrollOffset={offset}
      onScroll={(update) => {
        offset = update(offset);
      }}
      onClose={() => {}}
    />,
    8,
  );
  assert.match(app.frame(), /provider/);
  assert.match(app.frame(), /more/);
  await app.key("\x1b[A");
  const top = offset;
  assert.ok(top > 0 && top < 20);
  await app.key("\x1b[B");
  assert.equal(top - offset, 2, "ordinary scrolling must not skip hidden lines");
});
