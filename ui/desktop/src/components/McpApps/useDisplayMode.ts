/**
 * useDisplayMode — Manages display mode state for MCP App containers.
 *
 * Encapsulates the display mode state machine, capability negotiation,
 * PiP movement and resizing, entrance animations, and app requests
 * for ui/initialize and ui/request-display-mode.
 */

import type { McpUiDisplayMode } from '@modelcontextprotocol/ext-apps/app-bridge';
import type { JSONRPCRequest } from '@modelcontextprotocol/sdk/types.js';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { usePipWindow } from './usePipWindow';
import type { GoslingDisplayMode, OnDisplayModeChange } from './types';

const DEFAULT_IFRAME_HEIGHT = 200;

const AVAILABLE_DISPLAY_MODES: McpUiDisplayMode[] = ['inline', 'fullscreen', 'pip'];

interface UseDisplayModeOptions {
  displayMode: GoslingDisplayMode;
  onDisplayModeChange?: OnDisplayModeChange;
  containerRef: React.RefObject<HTMLDivElement | null>;
}

export interface DisplayModeState extends ReturnType<typeof usePipWindow> {
  activeDisplayMode: GoslingDisplayMode;
  effectiveDisplayModes: McpUiDisplayMode[];
  isStandalone: boolean;
  isFullscreen: boolean;
  isPip: boolean;
  isFillsViewport: boolean;
  isInline: boolean;
  appSupportsFullscreen: boolean;
  appSupportsPip: boolean;
  appTitle: string | null;

  changeDisplayMode: (mode: GoslingDisplayMode) => void;
  onAppInitialize: (params: JSONRPCRequest['params']) => void;
  requestDisplayMode: (mode: McpUiDisplayMode) => McpUiDisplayMode;

  /** Remembered inline height for placeholders when detached. */
  inlineHeight: number;

  /** Ref for the fullscreen close button (auto-focused on enter). */
  fullscreenCloseRef: React.RefObject<HTMLButtonElement | null>;
}

export { AVAILABLE_DISPLAY_MODES };

export function useDisplayMode({
  displayMode,
  onDisplayModeChange,
  containerRef,
}: UseDisplayModeOptions): DisplayModeState {
  const [activeDisplayMode, setActiveDisplayMode] = useState<GoslingDisplayMode>(displayMode);

  useEffect(() => {
    setActiveDisplayMode(displayMode);
  }, [displayMode]);

  const isStandalone = displayMode === 'standalone';

  // Display modes the app declared support for during ui/initialize.
  // null = not yet known (controls stay hidden until initialize), empty = app didn't declare any.
  const [appDeclaredModes, setAppDeclaredModes] = useState<string[] | null>(null);

  // App-declared title from ui/initialize (highest priority in the title fallback chain).
  const [appTitle, setAppTitle] = useState<string | null>(null);

  const effectiveDisplayModes = useMemo((): McpUiDisplayMode[] => {
    if (!appDeclaredModes) return [];
    return AVAILABLE_DISPLAY_MODES.filter((m) => appDeclaredModes.includes(m));
  }, [appDeclaredModes]);

  // Snapshot of the container height captured when leaving inline mode.
  // Stored as state (not a ref) so consumers re-render with the correct value
  // for placeholders and for restoring the inline container on return.
  const [savedInlineHeight, setSavedInlineHeight] = useState(DEFAULT_IFRAME_HEIGHT);

  const enterAnimRef = useRef<string | null>(null);
  const fullscreenCloseRef = useRef<HTMLButtonElement>(null);

  // ── Mode transitions ──────────────────────────────────────────────────

  const changeDisplayMode = useCallback(
    (mode: GoslingDisplayMode) => {
      const el = containerRef.current;
      const prefersReducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

      if (activeDisplayMode === 'inline' && el) {
        setSavedInlineHeight(el.getBoundingClientRect().height || DEFAULT_IFRAME_HEIGHT);
      }

      if (enterAnimRef.current && el) {
        el.classList.remove(enterAnimRef.current);
        enterAnimRef.current = null;
      }

      setActiveDisplayMode(mode);
      onDisplayModeChange?.(mode);

      if (el && !prefersReducedMotion && mode !== activeDisplayMode) {
        const animClass =
          mode === 'pip'
            ? 'mcp-enter-pip'
            : mode === 'fullscreen'
              ? 'mcp-enter-fullscreen'
              : 'mcp-enter-inline';

        requestAnimationFrame(() => {
          el.classList.add(animClass);
          enterAnimRef.current = animClass;

          el.addEventListener(
            'animationend',
            () => {
              el.classList.remove(animClass);
              if (enterAnimRef.current === animClass) {
                enterAnimRef.current = null;
              }
            },
            { once: true }
          );
        });
      }
    },
    [onDisplayModeChange, activeDisplayMode, containerRef]
  );

  function onAppInitialize(params: JSONRPCRequest['params']) {
    if (isStandalone || !params) return;
    const caps = params.appCapabilities ?? params.capabilities;
    if (
      caps &&
      typeof caps === 'object' &&
      'availableDisplayModes' in caps &&
      Array.isArray(caps.availableDisplayModes)
    ) {
      setAppDeclaredModes(caps.availableDisplayModes);
    }
    const info = params.appInfo ?? params.clientInfo;
    if (
      info &&
      typeof info === 'object' &&
      'name' in info &&
      typeof info.name === 'string' &&
      info.name.trim()
    ) {
      setAppTitle(info.name.trim());
    }
  }

  function requestDisplayMode(requested: McpUiDisplayMode): McpUiDisplayMode {
    if (activeDisplayMode === 'standalone') return 'fullscreen';
    const allowed =
      effectiveDisplayModes.length > 0 ? effectiveDisplayModes : AVAILABLE_DISPLAY_MODES;
    if (!allowed.includes(requested)) return activeDisplayMode;
    changeDisplayMode(requested);
    return requested;
  }

  // Escape key exits fullscreen.
  useEffect(() => {
    if (activeDisplayMode !== 'fullscreen') return;
    fullscreenCloseRef.current?.focus();
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') changeDisplayMode('inline');
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [activeDisplayMode, changeDisplayMode]);

  // ── Derived state ─────────────────────────────────────────────────────

  const isFullscreen = activeDisplayMode === 'fullscreen';
  const isPip = activeDisplayMode === 'pip';
  const pip = usePipWindow(isPip);
  const isFillsViewport = isFullscreen || isStandalone;
  const isInline = !isFillsViewport && !isPip;

  const appSupportsFullscreen = effectiveDisplayModes.includes('fullscreen');
  const appSupportsPip = effectiveDisplayModes.includes('pip');

  return {
    activeDisplayMode,
    effectiveDisplayModes,
    isStandalone,
    isFullscreen,
    isPip,
    isFillsViewport,
    isInline,
    appSupportsFullscreen,
    appSupportsPip,
    appTitle,

    changeDisplayMode,
    onAppInitialize,
    requestDisplayMode,

    inlineHeight: savedInlineHeight,
    ...pip,
    fullscreenCloseRef,
  };
}
