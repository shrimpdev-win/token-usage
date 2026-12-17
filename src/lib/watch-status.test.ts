import { describe, expect, it, vi } from "vitest";
import { watchStatus } from "./desktop";
import type { StatusData } from "./types";

const status = (revision: number) => ({ revision }) as StatusData;

describe("status subscription", () => {
  it("keeps the newer push during the initial read", async () => {
    const receive = vi.fn();
    const off = vi.fn();
    const stop = watchStatus(
      receive,
      vi.fn(),
      async (handler) => {
        handler(status(3));
        return off;
      },
      async () => status(2),
    );
    await vi.waitFor(() => expect(receive).toHaveBeenCalled());
    await Promise.resolve();
    expect(receive.mock.calls).toEqual([[status(3)]]);
    stop();
    await vi.waitFor(() => expect(off).toHaveBeenCalledTimes(1));
  });
  it.each([true, false])("handles a rejected initial read after a valid push: %s", async (pushed) => {
    let reject!: (error: Error) => void;
    const initial = new Promise<StatusData>((_, fail) => {
      reject = fail;
    });
    const receive = vi.fn(),
      failed = vi.fn(),
      read = vi.fn(() => initial);
    let push!: (snapshot: StatusData) => void;
    const stop = watchStatus(
      receive,
      failed,
      async (handler) => {
        push = handler;
        return () => {};
      },
      read,
    );
    await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(1));
    if (pushed) push(status(3));
    const reason = Error("initial read failed");
    reject(reason);
    await initial.catch(() => {});
    expect(receive.mock.calls).toEqual(pushed ? [[status(3)]] : []);
    expect(failed.mock.calls).toEqual(pushed ? [] : [[reason]]);
    stop();
  });
  it("cleans up a late registration without reading after unmount", async () => {
    const off = vi.fn(),
      read = vi.fn();
    const stop = watchStatus(vi.fn(), vi.fn(), async () => off, read);
    stop();
    await vi.waitFor(() => expect(off).toHaveBeenCalledTimes(1));
    expect(read).not.toHaveBeenCalled();
  });
  it("reports a failed registration", async () => {
    const failed = vi.fn();
    const stop = watchStatus(
      vi.fn(),
      failed,
      async () => {
        throw Error("offline");
      },
      vi.fn(),
    );
    await vi.waitFor(() => expect(failed).toHaveBeenCalled());
    stop();
  });
});
