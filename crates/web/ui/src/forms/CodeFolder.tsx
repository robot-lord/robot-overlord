// The code-folder form (`:setup` in the TUI): the folder the user keeps
// repos in (the repo finder scans it; new repos go there) and what else
// the finder scans. It goes to the overlord (an optional description, the
// rest as hints), which checks the folder, asks the user there if it must,
// and saves it (`set_code_folder`). The page lands in the overlord.

import { useEffect, useState } from "preact/hooks";
import { Modal } from "../components/Modal";
import { ViewOnly } from "../components/ViewOnly";
import type { FormSetup } from "../proto";
import { href } from "../route";
import type { Store } from "../store";
import { fromSetup, rootsLabel, rootsOptions, type SetupForm, saveCall, setFolder } from "./setup";

export function CodeFolder({ store }: { store: Store }) {
  const [f, setF] = useState<SetupForm | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    store.form.value = null;
  };
  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const a = await store.request<FormSetup>("form.setup");
        if (!live) return;
        setF(fromSetup(a, Boolean(store.snapshot.value?.overlord)));
      } catch (e) {
        if (live) setError(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      live = false;
    };
  }, []);
  const title = "Code folder";
  if (!f) {
    return (
      <Modal title={title} onClose={close}>
        <p class="hint">{error ?? "finding where your projects are…"}</p>
      </Modal>
    );
  }
  const edit = (next: SetupForm) => {
    setF(next);
    setError(null);
    const open = store.form.value;
    if (open && !open.touched) store.form.value = { ...open, touched: true };
  };
  // Made view-only while open: it stays, and can't send.
  const viewOnly = !store.input.value;
  const send = async () => {
    if (viewOnly) return;
    const c = saveCall(f);
    if ("error" in c) {
      setError(c.error);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await store.request(c.op, c.args);
      close();
      location.hash = href({ kind: "overlord" });
    } catch (e) {
      // The form stays, with what the user typed.
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const options = rootsOptions(f);
  const dir = f.codeDir.trim();
  return (
    <Modal title={title} onClose={close} busy={busy}>
      <p class="dim small form-lead">
        Sends this to the overlord, which checks the folder and updates your settings.
      </p>
      <form
        class="form"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        {f.describe !== null && (
          <label class="field wide">
            <span class="field-name">
              Where is your code? <span class="optional">optional</span>
            </span>
            <textarea
              rows={2}
              value={f.describe}
              placeholder="e.g. my repos are in ~/src, also scan ~/work"
              onInput={(e) => edit({ ...f, describe: e.currentTarget.value })}
            />
          </label>
        )}
        <label class="field">
          <span class="field-name">Code folder</span>
          <input
            type="text"
            value={f.codeDir}
            placeholder="the folder you keep your repos in"
            onInput={(e) => edit(setFolder(f, e.currentTarget.value))}
          />
        </label>
        {f.choices.length > 0 && (
          <div class="field">
            <span class="field-name dim small">rlord suggests</span>
            <span class="field-value">
              {f.choices.map((c) => (
                <button
                  type="button"
                  class={c === dir ? "on" : ""}
                  onClick={() => edit(setFolder(f, c))}
                >
                  {c}
                </button>
              ))}
            </span>
          </div>
        )}
        {f.current && <p class="dim small hints-note">now: {f.current}</p>}
        <label class="field">
          <span class="field-name">The repo finder scans</span>
          <select
            value={JSON.stringify(f.roots)}
            onChange={(e) => {
              const v = options.find((o) => JSON.stringify(o) === e.currentTarget.value);
              if (v) edit({ ...f, roots: v, rootsFromDefault: false });
            }}
          >
            {options.map((o) => (
              <option value={JSON.stringify(o)}>{rootsLabel(o)}</option>
            ))}
          </select>
        </label>
        {error && <p class="err">{error}</p>}
        <div class="buttons">
          <button type="submit" class="primary" disabled={viewOnly || busy}>
            {busy ? "sending…" : "Send to the overlord"}
          </button>
          <button type="button" onClick={close} disabled={busy}>
            Cancel
          </button>
          {viewOnly && <ViewOnly />}
        </div>
      </form>
    </Modal>
  );
}
