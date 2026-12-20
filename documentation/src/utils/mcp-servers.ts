import type { MCPServer } from "../types/server";
import {
  GOOSE_SERVERS_URL,
  dedupeAndSortById,
  normalizeGooseServer,
  normalizeGoslingServer,
} from "./goose-compat";

const SERVERS_URL = "/servers.json";
const REGISTRY_URL = "https://registry.modelcontextprotocol.io/v0.1/servers";
const REGISTRY_PAGE = REGISTRY_URL + "?version=latest&limit=30";
const MAX_BYTES = 2 * 1024 * 1024;

async function fetchCatalog(url: string): Promise<unknown | null> {
  const response = await fetch(url, {
    signal: AbortSignal.timeout(10_000),
    credentials: url === SERVERS_URL ? "same-origin" : "omit",
    ...(url === REGISTRY_PAGE ? { redirect: "error" } : {}),
  });
  if (!response.ok || !response.body) {
    await response.body?.cancel();
    return null;
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let size = 0;
  let text = "";
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > MAX_BYTES) return null;
      text += decoder.decode(value, { stream: true });
    }
    return JSON.parse(text + decoder.decode());
  } finally {
    await reader.cancel().catch(() => {});
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

// Registry packages are untrusted. The directory advertises the metadata
// only. Desktop imports the selected transport into an editable review form.
function registryCard(entry: unknown, source: string): MCPServer[] {
  if (!record(entry)) return [];
  const server = entry.server ?? entry;
  if (!record(server)) return [];
  const meta =
    record(entry._meta) &&
    entry._meta["io.modelcontextprotocol.registry/official"];
  if (
    record(meta) &&
    ((meta.status && meta.status !== "active") || meta.isLatest === false)
  )
    return [];

  const { name, version, description } = server;
  if (
    typeof name !== "string" ||
    name.length > 200 ||
    !/^[a-zA-Z0-9][a-zA-Z0-9.-]*\/[a-zA-Z0-9][\w.-]*$/.test(name) ||
    typeof version !== "string" ||
    !/^[a-zA-Z0-9][\w.+-]{0,254}$/.test(version) ||
    typeof description !== "string" ||
    !description.trim() ||
    description.length > 500 ||
    /\p{C}/u.test(description) ||
    ![server.packages, server.remotes].some(
      (options) => Array.isArray(options) && options.some(record),
    )
  )
    return [];

  const remote = source === REGISTRY_PAGE;
  const link = remote
    ? REGISTRY_URL +
      "/" +
      encodeURIComponent(name) +
      "/versions/" +
      encodeURIComponent(version)
    : source;
  const note =
    "Review server.json in gosling Desktop under Settings → Extensions → Import MCP server.";
  return [
    {
      id: name,
      name,
      description,
      registryVersion: version,
      link,
      sourceCatalog: remote
        ? "mcp-registry"
        : source === GOOSE_SERVERS_URL
          ? "goose"
          : "gosling",
      sourceCatalogUrl: source,
      compatibilityNote: note,
      installation_notes: note,
      is_builtin: false,
      endorsed: false,
      show_install_link: false,
      show_install_command: false,
      environmentVariables: [],
    },
  ];
}

export async function fetchMCPServers(): Promise<MCPServer[]> {
  const catalogs = [
    { url: SERVERS_URL, normalize: normalizeGoslingServer },
    { url: GOOSE_SERVERS_URL, normalize: normalizeGooseServer },
    { url: REGISTRY_PAGE, normalize: null },
  ];

  for (const catalog of catalogs) {
    try {
      const data = await fetchCatalog(catalog.url);
      const entries =
        record(data) && Array.isArray(data.servers)
          ? data.servers
          : Array.isArray(data)
            ? data
            : [data];
      const normalized = dedupeAndSortById(
        entries.flatMap((entry: unknown) => {
          if (!record(entry)) return [];
          if (
            catalog.normalize &&
            Array.isArray(data) &&
            !("server" in entry || "packages" in entry || "remotes" in entry)
          ) {
            return [catalog.normalize(entry)];
          }
          return registryCard(entry, catalog.url);
        }),
      );
      if (normalized.length === 0) continue;

      return normalized;
    } catch (error) {
      console.error("Error fetching MCP servers:", catalog.url, error);
    }
  }

  return [];
}

export async function searchMCPServers(query: string): Promise<MCPServer[]> {
  const servers = await fetchMCPServers();
  const normalizedQuery = query.toLowerCase();

  return servers.filter((server) => {
    const normalizedName = server.name.toLowerCase();
    const normalizedDescription = server.description.toLowerCase();

    return (
      normalizedName.includes(normalizedQuery) ||
      normalizedDescription.includes(normalizedQuery)
    );
  });
}
