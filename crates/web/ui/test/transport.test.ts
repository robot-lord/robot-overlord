import { describe, expect, it } from "vitest";
import { LocalTransport } from "../src/api";
import { RemoteTransport } from "../src/remote";
import { LOCAL_CAPS, MAC_REMOTE_CAPS, menu, REMOTE_CAPS, tells } from "../src/transport";
import { FakeSock } from "./fake";

describe("caps", () => {
  it("the local page can do everything but hold an outbox", () => {
    const t = new LocalTransport(
      "ws://127.0.0.1:1/ws",
      "a".repeat(64),
      {
        state: () => {},
        hello: () => {},
        changed: () => {},
      },
      (url) => new FakeSock(url),
    );
    expect(t.caps).toEqual({
      panes: true,
      tell: true,
      setup: true,
      keys: true,
      devices: true,
      pending: false,
      details: true,
      groups: true,
      theme: true,
      history: true,
    });
    expect(menu(t.caps)).toEqual(["setup", "keys", "devices"]);
    t.stop();
  });

  it("the phone gets panes and its own screens, none of the desktop page's", () => {
    expect(REMOTE_CAPS).toEqual({
      panes: true,
      tell: false,
      setup: false,
      keys: false,
      devices: false,
      pending: true,
      details: false,
      groups: false,
      theme: false,
      history: false,
    });
    expect(menu(REMOTE_CAPS)).toEqual([]);
    expect(menu({ ...LOCAL_CAPS, keys: false })).toEqual(["setup", "devices"]);
  });

  it("the Mac app's remote page has the desktop page's, but devices", () => {
    expect(MAC_REMOTE_CAPS).toEqual({
      panes: true,
      tell: true,
      setup: true,
      keys: true,
      devices: false,
      pending: true,
      details: true,
      groups: true,
      theme: true,
      history: true,
    });
    expect(menu(MAC_REMOTE_CAPS)).toEqual(["setup", "keys"]);
    // The transport carries the caps it was made with (the phone's by default).
    const bridge = { send: () => {}, listen: () => {} };
    const on = { state: () => {}, hello: () => {}, changed: () => {}, app: () => {} };
    expect(new RemoteTransport(bridge, on).caps).toBe(REMOTE_CAPS);
    expect(new RemoteTransport(bridge, on, 1, MAC_REMOTE_CAPS).caps).toBe(MAC_REMOTE_CAPS);
  });

  it("the overlord box shows only where the screen may type", () => {
    expect(tells(LOCAL_CAPS, true)).toBe(true);
    expect(tells(MAC_REMOTE_CAPS, true)).toBe(true);
    // A view-only device (`hello.input: false`).
    expect(tells(MAC_REMOTE_CAPS, false)).toBe(false);
    expect(tells(REMOTE_CAPS, true)).toBe(false);
  });
});
