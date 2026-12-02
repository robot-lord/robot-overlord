// A yes/no question before a key's action (archive asks, as in the TUI):
// `y` or Enter is yes, any other key no (nav.ts reads the keys).

import type { Ask as Question } from "./nav";

export function Ask({ q, yes, no }: { q: Question; yes: () => void; no: () => void }) {
  return (
    <div
      class="modal-back"
      onClick={(e) => {
        if (e.target === e.currentTarget) no();
      }}
    >
      <div class="modal ask" role="alertdialog" aria-modal="true" aria-label={q.question}>
        <p>{q.question}</p>
        <div class="ask-buttons">
          <button type="button" class="danger" onClick={yes}>
            Yes <kbd>y</kbd>
          </button>
          <button type="button" onClick={no}>
            No
          </button>
        </div>
      </div>
    </div>
  );
}
