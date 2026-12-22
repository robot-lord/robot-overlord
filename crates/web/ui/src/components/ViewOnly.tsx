// What a view-only device sees by a control it can't use: the control
// stays, disabled, with these words beside it (the user's call: greyed
// out rather than hidden). The one wording everywhere (`VIEW_ONLY`, as
// the pane's bar says it).

import { VIEW_ONLY } from "../ui";

export function ViewOnly() {
  return <span class="view-only">{VIEW_ONLY}</span>;
}
