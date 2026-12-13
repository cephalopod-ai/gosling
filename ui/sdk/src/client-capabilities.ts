import type { RequestPermissionRequest } from "@agentclientprotocol/sdk";
import type { GoslingMcpHostCapabilities } from "./mcp-apps.js";

export interface GoslingClientCapabilitiesMeta {
  gosling?: {
    mcpHostCapabilities?: GoslingMcpHostCapabilities;
    customNotifications?: boolean;
  };
}

/** A protected ACP request must be presented to a person or declined. */
export function requiresUserInteraction(request: RequestPermissionRequest): boolean {
  const metadata = request.toolCall._meta?.gosling;
  if (!metadata || typeof metadata !== "object" || !("permission" in metadata)) {
    return false;
  }
  const permission = metadata.permission;
  return Boolean(
    permission &&
      typeof permission === "object" &&
      "requiresUserInteraction" in permission &&
      permission.requiresUserInteraction === true,
  );
}
