// Vim-style two-key sequences and row movement for keyboard-driven pages.

export type SequenceAction =
  | "top" // gg
  | "fold-open" // zo
  | "fold-close" // zc
  | "fold-toggle" // za
  | "fold-open-all" // zR
  | "fold-close-all"; // zM

const SEQUENCES: Readonly<Record<string, SequenceAction>> = {
  gg: "top",
  zo: "fold-open",
  zc: "fold-close",
  za: "fold-toggle",
  zR: "fold-open-all",
  zM: "fold-close-all",
};

/** How long a half-typed sequence waits for its second key. */
export const SEQUENCE_TIMEOUT_MS = 800;

const PREFIXES: ReadonlySet<string> = new Set(["g", "z"]);

export type SequenceStep = {
  action: SequenceAction | null;
  /** The keys typed so far that still await a second. */
  pending: string;
  /** The key belongs to a sequence (or ended one); single-key handlers must not see it. */
  consumed: boolean;
};

/**
 * Feed one key to the sequence matcher. A second key that completes nothing cancels the
 * sequence and is swallowed, as in vim. `g` is also the app-level `g r` prefix, which the
 * app consumes before the page sees the second key.
 */
export function stepSequence(pending: string, key: string): SequenceStep {
  const candidate = pending + key;
  if (pending !== "" && Object.hasOwn(SEQUENCES, candidate)) {
    return { action: SEQUENCES[candidate] ?? null, pending: "", consumed: true };
  }
  if (pending !== "") return { action: null, pending: "", consumed: true };
  if (PREFIXES.has(key)) return { action: null, pending: key, consumed: true };
  return { action: null, pending: "", consumed: false };
}

/** The id `delta` rows from `current` in `ids`, clamped to the ends; the first id when `current` is unknown. */
export function moveSelection(ids: readonly string[], current: string | null, delta: number): string | null {
  if (ids.length === 0) return null;
  const at = current === null ? -1 : ids.indexOf(current);
  if (at < 0) return ids[delta < 0 ? ids.length - 1 : 0] ?? null;
  return ids[Math.max(0, Math.min(ids.length - 1, at + delta))] ?? null;
}
