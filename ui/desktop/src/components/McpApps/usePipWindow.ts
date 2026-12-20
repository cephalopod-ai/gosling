import { useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';

// Leave room above the chat input when first entering PiP.
const defaultPosition = { right: 16, bottom: 140 };
const defaultBounds = { ...defaultPosition, width: 400, height: 300 };
type Bounds = typeof defaultBounds;
type Operation = 'move' | 'resize';

function fitViewport(bounds: Bounds): Bounds {
  const width = Math.min(window.innerWidth, Math.max(240, bounds.width));
  const height = Math.min(window.innerHeight, Math.max(160, bounds.height));
  return {
    width,
    height,
    right: Math.max(0, Math.min(window.innerWidth - width, bounds.right)),
    bottom: Math.max(0, Math.min(window.innerHeight - height, bounds.bottom)),
  };
}

function adjust(bounds: Bounds, operation: Operation, dx: number, dy: number): Bounds {
  const { width, height, right, bottom } = bounds;
  if (operation === 'move') {
    return fitViewport({ ...bounds, right: right - dx, bottom: bottom - dy });
  }
  // Resize from the upper left so a window parked in the lower right can grow.
  return fitViewport({
    ...bounds,
    width: Math.min(window.innerWidth - right, width - dx),
    height: Math.min(window.innerHeight - bottom, height - dy),
  });
}

export function usePipWindow(active: boolean) {
  const [bounds, setBounds] = useState(() => fitViewport(defaultBounds));
  const drag = useRef<{ id: number; x: number; y: number; start: Bounds } | null>(null);

  useLayoutEffect(() => {
    if (!active) return;
    setBounds((current) => fitViewport({ ...current, ...defaultPosition }));
    const fit = () => setBounds(fitViewport);
    window.addEventListener('resize', fit);
    return () => {
      window.removeEventListener('resize', fit);
      drag.current = null;
    };
  }, [active]);

  function stop(event: PointerEvent) {
    if (event.pointerId === drag.current?.id) drag.current = null;
  }

  function handlers(operation: Operation) {
    return {
      onPointerDown(event: PointerEvent) {
        if (event.button !== 0 || drag.current) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        drag.current = {
          id: event.pointerId,
          x: event.clientX,
          y: event.clientY,
          start: bounds,
        };
      },
      onPointerMove(event: PointerEvent) {
        const current = drag.current;
        if (!current || event.pointerId !== current.id) return;
        setBounds(
          adjust(current.start, operation, event.clientX - current.x, event.clientY - current.y)
        );
      },
      onPointerUp: stop,
      onPointerCancel: stop,
      onLostPointerCapture: stop,
      onKeyDown(event: KeyboardEvent) {
        const step = event.shiftKey ? 32 : 8;
        const dx = event.key === 'ArrowLeft' ? -step : event.key === 'ArrowRight' ? step : 0;
        const dy = event.key === 'ArrowUp' ? -step : event.key === 'ArrowDown' ? step : 0;
        if (!dx && !dy) return;
        event.preventDefault();
        setBounds((current) => adjust(current, operation, dx, dy));
      },
    };
  }

  return {
    pipBounds: bounds,
    pipHandlers: handlers('move'),
    pipResizeHandlers: handlers('resize'),
  };
}
