// The desktop page's own forms: the code folder, the key screen and remote
// access (devices). The desktop entries import this (desktop/App.tsx), not
// the phone's. The Mac app's remote page has the first two (API 4); the
// Devices view is the local page's only (`caps.devices`: pairing is the
// user's, on the computer).

import { CodeFolder } from "../forms/CodeFolder";
import { Keys } from "../forms/Keys";
import type { Store } from "../store";
import type { Caps } from "../transport";
import type { OpenForm } from "../ui";
import { Devices } from "../views/Devices";

export function LocalForms({ store, form, caps }: { store: Store; form: OpenForm; caps: Caps }) {
  switch (form.kind) {
    case "setup":
      return caps.setup ? <CodeFolder store={store} /> : null;
    case "keys":
      return caps.keys ? (
        <Keys store={store} row={form.cmd?.cmd === "keys" ? form.cmd.row : ""} />
      ) : null;
    case "devices":
      return caps.devices ? <Devices store={store} /> : null;
    case "describe":
    case "fork":
      return null;
  }
}
