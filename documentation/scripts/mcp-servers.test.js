const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

function browserModule(name, fetch) {
  const source = fs.readFileSync(
    path.join(__dirname, "../src/utils", name + ".ts"),
    "utf8",
  );
  const code = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  }).outputText;
  const exports = {};
  new Function("exports", "require", "fetch", code)(
    exports,
    (module) => browserModule(module, fetch),
    fetch,
  );
  return exports;
}

const goose = "https://goose-docs.ai/servers.json";
const registry = "https://registry.modelcontextprotocol.io/v0.1/servers";
const server = {
  name: "io.github.example/weather",
  version: "1.2.3",
  description: "Weather forecasts",
  packages: [{ registryType: "npm", identifier: "mcp-weather" }],
  command: "do not run",
  link: "javascript:void(0)",
  is_builtin: true,
  endorsed: true,
};

function catalog(...responses) {
  const urls = [];
  const api = browserModule("mcp-servers", async (url) => {
    urls.push(url);
    const next = responses.shift();
    return next === null
      ? new Response(null, { status: 404 })
      : Response.json(next);
  });
  return { ...api, urls };
}

test("local catalogs keep precedence, including converted Goose provenance", async () => {
  const api = catalog([
    { id: "local", command: "local" },
    { id: "converted", sourceCatalog: "goose", sourceCatalogUrl: goose },
  ]);
  const [converted, local] = await api.fetchMCPServers();
  assert.equal(local.sourceCatalog, "gosling");
  assert.equal(converted.sourceCatalogUrl, goose);
  assert.match(converted.compatibilityNote, /AAIF/);
  assert.deepEqual(api.urls, ["/servers.json"]);
});

test("empty local results still use the Goose adapter before the Registry", async () => {
  const api = catalog([], [{ id: "demo", command: "goose mcp demo" }]);
  const [entry] = await api.fetchMCPServers();
  assert.equal(entry.sourceCatalogUrl, goose);
  assert.equal(entry.command, "gosling mcp demo");
  assert.deepEqual(api.urls, ["/servers.json", goose]);
});

test("direct and wrapped local Registry metadata cannot create trusted install actions", async () => {
  for (const document of [
    server,
    { server },
    [{ server }],
    { servers: [{ server }] },
  ]) {
    const api = catalog(document);
    const [entry] = await api.searchMCPServers("FORECAST");
    assert.equal(entry.sourceCatalog, "gosling");
    assert.equal(entry.link, "/servers.json");
    assert.equal(entry.registryVersion, "1.2.3");
    assert.equal(entry.is_builtin, false);
    assert.equal(entry.endorsed, false);
    assert.equal(entry.show_install_command, false);
    assert.equal(entry.show_install_link, false);
    assert.equal(entry.command, undefined);
    assert.equal(entry.url, undefined);
    assert.deepEqual(api.urls, ["/servers.json"]);
  }
});

test("the Registry fallback keeps provenance and omits invalid, removed and duplicate entries", async () => {
  const api = catalog(null, null, {
    servers: [
      { server },
      { server },
      {
        server: { ...server, name: "io.github.example/removed" },
        _meta: {
          "io.modelcontextprotocol.registry/official": { status: "deleted" },
        },
      },
      { server: { ...server, name: "bad?query" } },
      { id: "untrusted", command: "ignored" },
    ],
    metadata: { count: 5 },
  });
  const entries = await api.fetchMCPServers();
  assert.equal(entries.length, 1);
  assert.equal(entries[0].sourceCatalog, "mcp-registry");
  assert.equal(
    entries[0].link,
    registry + "/io.github.example%2Fweather/versions/1.2.3",
  );
  assert.deepEqual(api.urls, [
    "/servers.json",
    goose,
    registry + "?version=latest&limit=30",
  ]);
});
