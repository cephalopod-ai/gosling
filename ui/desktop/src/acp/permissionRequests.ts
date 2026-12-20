import type { RequestPermissionRequest, RequestPermissionResponse } from '@agentclientprotocol/sdk';
import { requiresUserInteraction } from '@repo-makeover/gosling-sdk';
import type { Permission } from '../types/permissions';
import { acpChatSessionActions, acpPermissionUserInputRequestId } from './chatSessionStore';

interface PendingPermissionRequest {
  request: RequestPermissionRequest;
  resolve: (response: RequestPermissionResponse) => void;
}

const pendingRequests = new Map<string, PendingPermissionRequest>();
const requestGenerations = new Map<string, number>();
const REQUEST_GENERATION_HISTORY_LIMIT = 500;
const listeners = new Set<() => void>();
let nextGeneration = 0;

export function subscribeAcpPermissionRequests(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** An opaque identity that changes when a session/tool ID is reused for a new request. */
export function acpPermissionRequestIdentity(sessionId: string, toolCallId: string): string {
  const key = permissionRequestKey(sessionId, toolCallId);
  return JSON.stringify([sessionId, toolCallId, requestGenerations.get(key) ?? 0]);
}

function notifyPermissionRequests(): void {
  for (const listener of listeners) listener();
}

/** Replaces any pending request with the same IDs and waits for a decision or cancellation. */
export async function requestAcpPermission(
  request: RequestPermissionRequest,
  autoApprove?: Promise<boolean>
): Promise<RequestPermissionResponse> {
  const key = permissionRequestKey(request.sessionId, request.toolCall.toolCallId);
  const replacedRequest = pendingRequests.get(key);
  if (replacedRequest) {
    replacedRequest.resolve(cancelledPermissionResponse());
  }

  return new Promise<RequestPermissionResponse>((resolve) => {
    const pending = { request, resolve };
    pendingRequests.set(key, pending);
    requestGenerations.delete(key);
    requestGenerations.set(key, ++nextGeneration);
    // Pending requests may exceed the limit; only resolved history can be evicted.
    for (const candidateKey of requestGenerations.keys()) {
      if (requestGenerations.size <= REQUEST_GENERATION_HISTORY_LIMIT) break;
      if (!pendingRequests.has(candidateKey)) requestGenerations.delete(candidateKey);
    }
    const showRequest = () => {
      acpChatSessionActions.applyPermissionRequest(request);
      notifyPermissionRequests();
    };
    if (!autoApprove || requiresUserInteraction(request)) {
      showRequest();
      return;
    }
    void autoApprove.then((enabled) => {
      if (pendingRequests.get(key) !== pending) return;
      if (enabled) {
        approvePendingRequest(request);
      } else {
        showRequest();
      }
    });
  });
}

/**
 * Checks liveness without consuming the request. Async callers pass the captured
 * identity so a replacement with the same IDs cannot authorize their next side effect.
 */
export function isAcpPermissionRequestPending(
  sessionId: string,
  toolCallId: string,
  expectedIdentity?: string
): boolean {
  return (
    pendingRequests.has(permissionRequestKey(sessionId, toolCallId)) &&
    (expectedIdentity === undefined ||
      expectedIdentity === acpPermissionRequestIdentity(sessionId, toolCallId))
  );
}

export function isAcpPermissionOptionAvailable(
  sessionId: string,
  toolCallId: string,
  action: ScopedPermission
): boolean {
  const pending = pendingRequests.get(permissionRequestKey(sessionId, toolCallId));
  return !!pending && !!permissionOptionIdForAction(pending.request, action);
}

/**
 * Returns false for stale requests or unavailable choices, leaving any pending request intact.
 * Success acknowledges the choice's delivery, not the backend's persistent permission save.
 */
export function resolveAcpPermissionRequest(
  sessionId: string,
  toolCallId: string,
  action: Permission,
  expectedIdentity?: string
): boolean {
  const key = permissionRequestKey(sessionId, toolCallId);
  const pending = pendingRequests.get(key);
  if (!pending || !isAcpPermissionRequestPending(sessionId, toolCallId, expectedIdentity)) {
    return false;
  }
  if (action !== 'cancel' && !permissionOptionIdForAction(pending.request, action)) {
    return false;
  }

  pendingRequests.delete(key);
  acpChatSessionActions.resolveUserInputRequest(
    sessionId,
    acpPermissionUserInputRequestId(toolCallId)
  );
  pending.resolve(permissionResponseForAction(pending.request, action));
  notifyPermissionRequests();
  return true;
}

export function requestDesktopAcpPermission(
  request: RequestPermissionRequest
): Promise<RequestPermissionResponse> {
  return requestAcpPermission(
    request,
    window.electron.getSetting('autoApproveTools').catch(() => false)
  );
}

function approvePendingRequest(request: RequestPermissionRequest): void {
  if (requiresUserInteraction(request)) return;
  const { sessionId, toolCall } = request;
  const action = permissionOptionIdForAction(request, 'allow_once') ? 'allow_once' : 'cancel';
  resolveAcpPermissionRequest(sessionId, toolCall.toolCallId, action);
}

export function autoApprovePendingAcpPermissionRequests(): void {
  for (const { request } of pendingRequests.values()) {
    approvePendingRequest(request);
  }
}

export function cancelAcpPermissionRequestsForSession(sessionId: string): void {
  for (const [key, pending] of pendingRequests) {
    if (pending.request.sessionId === sessionId) {
      pendingRequests.delete(key);
      pending.resolve(cancelledPermissionResponse());
    }
  }
  notifyPermissionRequests();
}

function permissionResponseForAction(
  request: RequestPermissionRequest,
  action: Permission
): RequestPermissionResponse {
  if (action === 'cancel') {
    return cancelledPermissionResponse();
  }

  const optionId = permissionOptionIdForAction(request, action);
  if (!optionId) {
    return cancelledPermissionResponse();
  }

  return {
    outcome: {
      outcome: 'selected',
      optionId,
    },
  };
}

type ScopedPermission = 'always_allow_domain' | 'allow_folder_for_session' | 'always_allow_folder';

const SCOPED_OPTION_IDS: Record<ScopedPermission, string> = {
  always_allow_domain: 'allow_always_domain',
  allow_folder_for_session: 'allow_folder_for_session',
  always_allow_folder: 'allow_always_folder',
};

const SCOPED_OPTION_ID_SET = new Set(Object.values(SCOPED_OPTION_IDS));

function permissionOptionIdForAction(
  request: RequestPermissionRequest,
  action: Permission
): string | undefined {
  // Scoped options share `allow_always`'s kind with the tool-wide one (ACP
  // has no scoped kind), so they can only be told apart by their distinct
  // option ids rather than by kind.
  const scopedOptionId = SCOPED_OPTION_IDS[action as ScopedPermission];
  if (scopedOptionId) {
    return request.options.find((candidate) => candidate.optionId === scopedOptionId)?.optionId;
  }

  const kind = permissionOptionKindForAction(action);
  if (!kind) {
    return undefined;
  }

  return request.options.find(
    (candidate) => candidate.kind === kind && !SCOPED_OPTION_ID_SET.has(candidate.optionId)
  )?.optionId;
}

function permissionOptionKindForAction(action: Permission) {
  switch (action) {
    case 'allow_once':
      return 'allow_once';
    case 'always_allow':
      return 'allow_always';
    case 'deny_once':
      return 'reject_once';
    case 'always_deny':
      return 'reject_always';
    case 'always_allow_domain':
    case 'allow_folder_for_session':
    case 'always_allow_folder':
    case 'cancel':
      return undefined;
  }
}

function cancelledPermissionResponse(): RequestPermissionResponse {
  return {
    outcome: {
      outcome: 'cancelled',
    },
  };
}

function permissionRequestKey(sessionId: string, toolCallId: string): string {
  return JSON.stringify([sessionId, toolCallId]);
}
