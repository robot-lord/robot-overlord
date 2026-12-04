// `?` on the desktop page: every key (from the same bindings the page
// acts on, so the two can't drift) and every status the list shows.

import { Modal } from "../components/Modal";
import { Status, type Shown } from "../components/Status";
import { helpSections, type Keymap } from "./keymap";

/** Each status the list draws, and what it means (the TUI's legend, `statustext.rs`). */
const STATUSES: { s: Shown; means: string }[] = [
  { s: { status: "working", status_label: "working" }, means: "the agent is working" },
  {
    s: { status: "waiting_input", status_label: "needs you" },
    means: "blocked on a permission prompt or a question",
  },
  {
    s: { status: "idle", status_label: "your turn" },
    means: "it finished; the next prompt is yours",
  },
  {
    s: { status: "working", status_label: "", shown_status: "background", async_tasks: 2 },
    means: "turn over, background subagents still running",
  },
  {
    s: {
      status: "stopped",
      status_label: "",
      shown_status: "limited",
      limit: { resets_at: 0, until: "14:05", reset: false, kind: null, resume: true },
    },
    means: "stopped on a usage limit until then (↻: resumes)",
  },
  { s: { status: "starting", status_label: "starting" }, means: "the agent is starting" },
  { s: { status: "stopped", status_label: "stopped" }, means: "not running (can be resumed)" },
  { s: { status: "error", status_label: "error" }, means: "the agent failed" },
];

export function Help({
  keys,
  kept,
  close,
}: {
  keys: Keymap | null;
  /** Which keys the browser keeps from the page (calls.ts `keptKeys`). */
  kept: string;
  close: () => void;
}) {
  const mac = /Mac|iPhone|iPad/.test(navigator.platform);
  return (
    <Modal title="Keys and symbols" onClose={close}>
      <div class="help">
        {!keys && <p class="hint">loading the keys…</p>}
        {keys &&
          helpSections(keys, mac).map((sec) => (
            <section>
              <h3>{sec.title}</h3>
              <table class="keys">
                <tbody>
                  {sec.lines.map((l) => (
                    <tr>
                      <td>
                        <kbd>{l.keys}</kbd>
                      </td>
                      <td>{l.does}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </section>
          ))}
        <section>
          <h3>Status</h3>
          <table class="keys">
            <tbody>
              {STATUSES.map((x) => (
                <tr>
                  <td>
                    <Status s={x.s} />
                  </td>
                  <td>{x.means}</td>
                </tr>
              ))}
              <tr>
                <td>
                  <span class="dim">Controlled by …</span>
                </td>
                <td>another screen holds the pane: take over to type</td>
              </tr>
            </tbody>
          </table>
        </section>
        <p class="note kept">{kept}</p>
        <p class="note">
          Keys are rlord's own, from config.toml; change them in a terminal (:keys).
        </p>
      </div>
    </Modal>
  );
}
