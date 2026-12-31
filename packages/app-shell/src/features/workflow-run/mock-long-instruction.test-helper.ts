import { vi } from "vitest";
/** Simulate a ten-line Markdown block without relying on layout in jsdom. */
export function mockLongInstruction() {
  const disconnect = vi.fn();
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly notify: ResizeObserverCallback) {}
      observe(target: HTMLElement) {
        target.style.lineHeight = "24px";
        this.notify(
          [
            {
              target,
              contentRect: new DOMRect(0, 0, 320, 240),
              borderBoxSize: [],
              contentBoxSize: [],
              devicePixelContentBoxSize: [],
            },
          ],
          this,
        );
      }
      unobserve() {}
      disconnect = disconnect;
    },
  );
  return disconnect;
}
