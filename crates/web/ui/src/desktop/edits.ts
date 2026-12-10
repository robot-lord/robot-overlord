// The details panel's rules (round 5 of docs/working/web-desktop.md),
// pure so they are unit-tested: the tags editor's (the TUI's
// `tagsform.rs`: one form for a tag, suggestions ranked the same way, a
// new tag asked about first), an edit that someone else changed meanwhile
// (the overlord keeps descriptions and notes too), and the favourite
// groups' order (the TUI's `p` and `J`/`K` on the group column).

/** What the details panel edits in place. */
export type Field = "name" | "description" | "notes" | "tags";

/** At most this many suggestions under the tags input (the TUI's). */
export const MAX_SUGGESTIONS = 6;

/** A tag as rlord stores it: no `#`, lower case, no spaces or commas. */
export function normalizeTag(t: string): string {
  return t.trim().replace(/^#+/, "").toLowerCase().replace(/[\s,]/g, "");
}

/** Whether `list` has `t`, ignoring case. */
export function hasTag(list: readonly string[], t: string): boolean {
  const l = t.toLowerCase();
  return list.some((x) => x.toLowerCase() === l);
}

function subsequence(q: string, t: string): boolean {
  let i = 0;
  for (const c of t) {
    if (c === q[i]) i += 1;
    if (i === q.length) return true;
  }
  return q.length === 0;
}

export interface KnownTag {
  tag: string;
  count: number;
}

/**
 * Known tags matching `query`, best first: the exact tag, prefixes,
 * substrings, then in-order matches; ties by how many sessions use it,
 * then by name. Tags in `exclude` (already on the session) are left out.
 */
export function suggestTags(
  query: string,
  known: readonly KnownTag[],
  exclude: readonly string[],
): string[] {
  const q = normalizeTag(query);
  if (!q) return [];
  const hits: [number, number, string][] = [];
  for (const { tag, count } of known) {
    if (!tag || hasTag(exclude, tag)) continue;
    const lt = tag.toLowerCase();
    const rank =
      lt === q ? 0 : lt.startsWith(q) ? 1 : lt.includes(q) ? 2 : subsequence(q, lt) ? 3 : -1;
    if (rank >= 0) hits.push([rank, count, tag]);
  }
  hits.sort((a, b) => a[0] - b[0] || b[1] - a[1] || (a[2] < b[2] ? -1 : a[2] > b[2] ? 1 : 0));
  return hits.slice(0, MAX_SUGGESTIONS).map((h) => h[2]);
}

/** A row under the tags input: what Enter adds when it is highlighted. */
export interface TagChoice {
  tag: string;
  /** Nobody uses it: adding it asks first. */
  fresh: boolean;
}

/**
 * The rows under the input, in order. The typed text comes first when it
 * isn't a known tag (as new), so the first row is what the text itself
 * adds. Empty, or a tag the session has: no rows.
 */
export function tagChoices(
  input: string,
  tags: readonly string[],
  known: readonly KnownTag[],
): TagChoice[] {
  const t = normalizeTag(input);
  if (!t || hasTag(tags, t)) return [];
  const out: TagChoice[] = suggestTags(t, known, tags).map((tag) => ({ tag, fresh: false }));
  if (!known.some((k) => k.tag.toLowerCase() === t)) out.unshift({ tag: t, fresh: true });
  return out;
}

/**
 * Saving an edit begun when the field was `base`: `null` when it can be
 * saved, else what is stored now (someone, likely the overlord, changed it
 * meanwhile, to something other than the draft): the page asks before
 * writing over it.
 */
export function changedMeanwhile(base: string, stored: string, draft: string): string | null {
  const now = stored.trim();
  if (now === base.trim() || now === draft.trim()) return null;
  return stored;
}

/**
 * What saving an edit does, all three as the field compares them: `base`
 * when it began, `stored` now, `text` to save. Done when the draft is the
 * base unchanged (nothing to write, and nothing to ask: writing it back
 * would undo a change made meanwhile) or already stored; the conflict to
 * ask about (unless `force`); else save.
 */
export function saveStep(
  base: string,
  stored: string,
  text: string,
  force: boolean,
): "done" | "save" | { conflict: string } {
  if (text === base) return "done";
  if (!force) {
    const other = changedMeanwhile(base, stored, text);
    if (other !== null) return { conflict: other };
  }
  return text === stored ? "done" : "save";
}

/** The favourites with `tag` added at the end, or taken out. Null for untagged (""). */
export function toggleFavourite(order: readonly string[], tag: string): string[] | null {
  if (!tag) return null;
  return order.includes(tag) ? order.filter((t) => t !== tag) : [...order, tag];
}

/** The favourites with `tag` moved `by` places (clamped). Null when it isn't a favourite. */
export function moveFavourite(order: readonly string[], tag: string, by: number): string[] | null {
  const i = order.indexOf(tag);
  if (i < 0) return null;
  const j = Math.max(0, Math.min(order.length - 1, i + by));
  const out = [...order];
  out.splice(i, 1);
  out.splice(j, 0, tag);
  return out;
}

/** A group's new name, or why it can't be one (a tag is one word). */
export function groupName(to: string): { tag: string } | { error: string } {
  const tag = to.trim().replace(/^#+/, "").toLowerCase();
  if (!tag) return { error: "a group needs a name" };
  if (/[\s,]/.test(tag)) return { error: "a group is one word (no spaces)" };
  return { tag };
}
