/** Keep pending actions available when the settings panel is briefly unmounted. */
export function createUndoWindow() {
  const listeners = new Set<() => void>();
  type Finish = () => boolean | void | Promise<boolean | void>;
  let current: { cancel: () => void; finish?: Finish; timer: ReturnType<typeof setTimeout> } | null = null;
  let committing: Promise<boolean> | null = null;
  function clear() {
    if (current) clearTimeout(current.timer);
    current = null;
    listeners.forEach((listener) => listener());
  }
  function flush(): Promise<boolean> {
    if (!current) return committing ?? Promise.resolve(true);
    const { finish } = current;
    clear();
    if (!finish) return Promise.resolve(true);
    // A quit arriving after the timer fires must wait for the same native write.
    const result = (async () => (await finish()) !== false)().catch(() => false);
    committing = result;
    void result.then(() => {
      if (committing === result) committing = null;
    });
    return result;
  }
  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    active: () => current !== null,
    start(cancel: () => void, finish?: Finish) {
      if (current) clearTimeout(current.timer);
      current = {
        cancel,
        finish,
        timer: setTimeout(flush, 5000),
      };
      listeners.forEach((listener) => listener());
    },
    undo() {
      const cancel = current?.cancel;
      clear();
      cancel?.();
    },
    flush,
  };
}
