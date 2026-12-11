import type { PaperOverview } from "../types.ts";

type PaperLocation = Pick<PaperOverview, "relative_path" | "duplicate_paths">;

/** Every current path of a paper: the copy that is read, then its duplicates. */
export function paperPaths(paper: PaperLocation): string[] {
  return [paper.relative_path, ...(paper.duplicate_paths ?? [])];
}

/** "2 copies" when byte-identical PDFs exist at other paths; null otherwise. */
export function copiesLabel(paper: PaperLocation): string | null {
  const copies = paperPaths(paper).length;
  return copies > 1 ? `${copies} copies` : null;
}
