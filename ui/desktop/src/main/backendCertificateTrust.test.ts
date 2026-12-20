// @vitest-environment node
import type { Certificate, Session } from 'electron';
import { describe, expect, it, vi } from 'vitest';
import {
  installBackendCertificateVerifier,
  normalizeFingerprint,
  pinnedBackendStatusFetch,
  trustBackendCertificate,
  verifyBackendCertificate,
} from './backendCertificateTrust';

const hex = 'ab'.repeat(32);
const formatted = Array(32).fill('AB').join(':');
const cert = { fingerprint: 'sha256/' + Buffer.from(hex, 'hex').toString('base64') } as Certificate;
const endpoint = new URL('https://LOCALHOST:8080');

describe('backend certificate trust', () => {
  it('normalizes SHA-256 hex, colon and base64 forms', () => {
    for (const fp of [hex, formatted, 'SHA256:' + formatted, cert.fingerprint]) {
      expect(normalizeFingerprint(fp)).toBe(hex.toUpperCase());
    }
  });

  it('rejects wildcard trust and malformed pins', () => {
    for (const fp of ['', 'AA:BB', 'sha256/!!!', 'x'.repeat(64)]) {
      expect(() => trustBackendCertificate(endpoint, fp)).toThrow('SHA-256');
    }
    expect(() => trustBackendCertificate(new URL('http://localhost:8080'), hex)).toThrow('TLS');
  });

  it('binds a live pin to its exact backend and port across HTTPS and WSS', () => {
    const trust = trustBackendCertificate(endpoint, formatted);
    const session = {} as Session;
    expect(
      verifyBackendCertificate(session, trust, new URL('wss://localhost:8080/acp'), cert)
    ).toBe(true);
    expect(verifyBackendCertificate(session, trust, new URL('https://localhost:8081'), cert)).toBe(
      false
    );
    expect(
      verifyBackendCertificate(session, trust, new URL('https://example.test:8080'), cert)
    ).toBe(false);
    expect(
      verifyBackendCertificate(session, trust, endpoint, {
        fingerprint: 'cd'.repeat(32),
      } as Certificate)
    ).toBe(false);
    trust.release();
    expect(verifyBackendCertificate(session, trust, endpoint, cert)).toBe(false);
  });

  it('never grants hostname-wide exceptions from the shared Chromium verifier', () => {
    const session = { setCertificateVerifyProc: vi.fn() };
    installBackendCertificateVerifier(session as unknown as Session);
    const check = session.setCertificateVerifyProc.mock.calls[0][0];
    const result = vi.fn();
    const request = { hostname: 'localhost', certificate: cert, errorCode: 0 };
    check(request, result);
    expect(result).toHaveBeenLastCalledWith(-3);
    const trust = trustBackendCertificate(endpoint, hex);
    try {
      check(request, result);
      expect(result).toHaveBeenLastCalledWith(-202);
      const otherPort = new URL('https://localhost:9080');
      const current = session as unknown as Session;
      expect(verifyBackendCertificate(current, trust, otherPort, cert)).toBe(true);
      expect(verifyBackendCertificate(current, undefined, endpoint, cert)).toBe(true);
      check({ ...request, errorCode: -202 }, result);
      expect(verifyBackendCertificate(current, trust, otherPort, cert)).toBe(false);
      expect(verifyBackendCertificate(current, undefined, endpoint, cert)).toBe(false);
      check({ ...request, hostname: 'example.test' }, result);
      expect(result).toHaveBeenLastCalledWith(-3);
    } finally {
      trust.release();
    }
  });

  it('only sends main-process health checks to the pinned origin without redirects', async () => {
    const trust = trustBackendCertificate(endpoint, hex);
    const session = {
      setCertificateVerifyProc: vi.fn(),
      fetch: vi.fn().mockResolvedValue(new Response()),
    };
    const fetch = await pinnedBackendStatusFetch(trust, async () => session as unknown as Session);
    const check = session.setCertificateVerifyProc.mock.calls[0][0];
    const result = vi.fn();
    check({ hostname: 'localhost', certificate: cert }, result);
    expect(result).toHaveBeenLastCalledWith(0);
    check({ hostname: 'localhost', certificate: { fingerprint: 'cd'.repeat(32) } }, result);
    expect(result).toHaveBeenLastCalledWith(-2);
    await expect(fetch('https://localhost:8081/status')).rejects.toThrow('origin');
    const url = 'https://localhost:8080/status';
    await fetch(url);
    expect(session.fetch).toHaveBeenCalledWith(url, { redirect: 'error' });
    trust.release();
    await expect(fetch(url)).rejects.toThrow('origin');
    expect(session.fetch).toHaveBeenCalledTimes(1);
  });
});
