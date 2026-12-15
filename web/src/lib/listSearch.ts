// Fuzzy search over list names for the list picker.

/** PaperSwitcher's scorer: higher is better, null is no match. */
export function fuzzyScore(query: string, candidate: string): number | null {
  const needle = query.toLocaleLowerCase().replaceAll(/\s+/gu, "");
  const haystack = candidate.toLocaleLowerCase();
  if (needle.length === 0) return 0;
  let score = 0;
  let cursor = -1;
  for (const character of needle) {
    const next = haystack.indexOf(character, cursor + 1);
    if (next < 0) return null;
    const boundary = next === 0 || /[\s\-—/]/u.test(haystack[next - 1] ?? "");
    score += boundary ? 8 : 2;
    score += next === cursor + 1 ? 5 : Math.max(-8, cursor - next + 1);
    cursor = next;
  }
  return score - haystack.length / 200;
}

/** Items whose name matches, best first. A blank query keeps the given order. */
export function rankByName<T extends { name: string }>(items: readonly T[], query: string): T[] {
  if (query.trim() === "") return [...items];
  const scored = items.flatMap((item, index) => {
    const score = fuzzyScore(query, item.name);
    return score === null ? [] : [{ item, score, index }];
  });
  return scored.sort((left, right) => right.score - left.score || left.index - right.index).map((entry) => entry.item);
}
