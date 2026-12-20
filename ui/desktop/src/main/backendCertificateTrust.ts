import type { Certificate, Session } from 'electron';
import { Buffer } from 'node:buffer';
import { createHash } from 'node:crypto';

export interface BackendCertificateTrustRegistration {
  readonly endpoint: URL;
  readonly fingerprint: string;
  release: () => void;
}

const trustedBackendCertificates = new Set<BackendCertificateTrustRegistration>();
const platformVerified = new WeakMap<Session, Set<string>>();
const ERR_CERT_AUTHORITY_INVALID = -202;

export function normalizeFingerprint(fp: string): string {
  const value = fp.trim();
  if (/^sha256\/[a-zA-Z0-9+/]{43}=?$/i.test(value)) {
    return Buffer.from(value.slice('sha256/'.length), 'base64').toString('hex').toUpperCase();
  }
  const hex = value.replace(/^sha256:\s*/i, '').replace(/:/g, '');
  return /^[a-f0-9]{64}$/i.test(hex) ? hex.toUpperCase() : '';
}

function certificateFingerprint(cert: Certificate & { fingerprint256?: string }): string {
  return normalizeFingerprint(cert.fingerprint256 ?? cert.fingerprint);
}

export function trustBackendCertificate(
  endpoint: URL,
  fingerprint: string
): BackendCertificateTrustRegistration {
  const pin = normalizeFingerprint(fingerprint);
  if (!pin || !['https:', 'wss:'].includes(endpoint.protocol)) {
    throw new Error('Expected a TLS backend and a SHA-256 certificate fingerprint');
  }
  const trust: BackendCertificateTrustRegistration = {
    endpoint,
    fingerprint: pin,
    release: () => trustedBackendCertificates.delete(trust),
  };
  trustedBackendCertificates.add(trust);
  return trust;
}

export function verifyBackendCertificate(
  session: Session,
  trust: BackendCertificateTrustRegistration | undefined,
  url: URL,
  certificate: Certificate
): boolean {
  if (url.protocol !== 'https:' && url.protocol !== 'wss:') return false;
  const actual = certificateFingerprint(certificate);
  if (!actual) return false;
  if (trust && url.host === trust.endpoint.host) {
    return trustedBackendCertificates.has(trust) && actual === trust.fingerprint;
  }
  // Other ports and windows on the same host retain the original Chromium result.
  return platformVerified.get(session)?.has(url.hostname + '/' + actual) ?? false;
}

export function installBackendCertificateVerifier(targetSession: Session): void {
  if (platformVerified.has(targetSession)) return;
  const validated = new Set<string>();
  platformVerified.set(targetSession, validated);
  targetSession.setCertificateVerifyProc((request, callback) => {
    // The cached verifier lacks both port and window. Ask Electron to deliver
    // the URL to certificate-error before accepting even a CA-valid pin.
    const hostname = request.hostname.toLowerCase();
    const key = hostname + '/' + certificateFingerprint(request.certificate);
    const pinned = [...trustedBackendCertificates].some(
      ({ endpoint }) => endpoint.hostname === hostname
    );
    if (pinned && request.errorCode === 0) {
      validated.add(key);
      callback(ERR_CERT_AUTHORITY_INVALID);
    } else {
      validated.delete(key);
      callback(-3);
    }
  });
}

// Main-process fetch has no WebContents and does not emit certificate-error.
// Isolate each pin in a probe session that can contact only its exact origin.
export async function pinnedBackendStatusFetch(
  trust: BackendCertificateTrustRegistration,
  getSession: (partition: string) => Promise<Session>
): Promise<typeof globalThis.fetch> {
  const origin = trust.endpoint.origin;
  const id = createHash('sha256').update(origin).update(trust.fingerprint).digest('hex');
  const probe = await getSession('gosling-status-' + id);
  probe.setCertificateVerifyProc((request, callback) => {
    const match =
      request.hostname.toLowerCase() === trust.endpoint.hostname &&
      certificateFingerprint(request.certificate) === trust.fingerprint;
    callback(match ? 0 : -2);
  });
  const fetch = probe.fetch.bind(probe) as unknown as typeof globalThis.fetch;
  return async (input, init) => {
    if (
      !trustedBackendCertificates.has(trust) ||
      typeof input !== 'string' ||
      new URL(input).origin !== origin
    ) {
      throw new Error('TLS probe requires the configured backend origin');
    }
    return fetch(input, { ...init, redirect: 'error' });
  };
}
