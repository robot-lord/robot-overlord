// A form this connection doesn't have never opens: the switcher doesn't
// offer it and `open` refuses it (the Mac app's remote page has no
// Devices screen; an undrawn form would take every key).

import { describe, expect, it } from "vitest";
import { Nav } from "../src/desktop/nav";
import { Store } from "../src/store";
import { type Caps, LOCAL_CAPS, MAC_REMOTE_CAPS, REMOTE_CAPS } from "../src/transport";
import { type FormKind, hasForm, NOT_HERE } from "../src/ui";
import { open } from "../src/views/List";

const ALL: FormKind[] = ["describe", "fork", "setup", "keys", "devices"];

function ids(caps: Caps): string[] {
  return new Nav(new Store(), null, null, caps).commands().map((c) => c.id);
}

describe("a form's cap", () => {
  it("names the forms each connection has", () => {
    expect(ALL.filter((k) => hasForm(k, LOCAL_CAPS))).toEqual(ALL);
    expect(ALL.filter((k) => hasForm(k, MAC_REMOTE_CAPS))).toEqual([
      "describe",
      "fork",
      "setup",
      "keys",
    ]);
    expect(ALL.filter((k) => hasForm(k, REMOTE_CAPS))).toEqual(["describe", "fork"]);
  });

  it("keeps the switcher from offering a screen the page lacks", () => {
    const local = ids(LOCAL_CAPS);
    for (const id of ["setup", "keys", "devices"]) expect(local).toContain(id);
    const mac = ids(MAC_REMOTE_CAPS);
    expect(mac).toContain("setup");
    expect(mac).toContain("keys");
    expect(mac).not.toContain("devices");
  });

  it("refuses to open one, with a toast, from the switcher or directly", () => {
    const store = new Store();
    const nav = new Nav(store, null, null, MAC_REMOTE_CAPS);
    nav.command("devices");
    expect(store.form.value).toBeNull();
    expect(store.toast.value).toBe(NOT_HERE);
    store.toast.value = null;
    open(store, "devices", MAC_REMOTE_CAPS);
    expect(store.form.value).toBeNull();
    expect(store.toast.value).toBe(NOT_HERE);
    // One it has opens.
    nav.command("keys");
    expect(store.form.value?.kind).toBe("keys");
    // The local page opens Devices.
    const local = new Store();
    open(local, "devices", LOCAL_CAPS);
    expect(local.form.value?.kind).toBe("devices");
  });
});
