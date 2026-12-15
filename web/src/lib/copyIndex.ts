import { api, PAGES_PER_REQUEST } from "./api";
import type { ReadingIndex } from "./readingIndex";
import { createReadingIndexCache } from "./readingIndexCache";
import type { CopyId, PageWords } from "../types";

/** Every extracted page of `copy`, fetched a hundred pages at a time. */
async function allPages(copy: CopyId, signal: AbortSignal): Promise<PageWords[]> {
  const pages: PageWords[] = [];
  for (let first = 1; ; first += PAGES_PER_REQUEST) {
    const batch = await api.pages(copy, first, first + PAGES_PER_REQUEST - 1, signal);
    pages.push(...batch);
    if (batch.length < PAGES_PER_REQUEST) return pages;
  }
}

const cache = createReadingIndexCache({ loader: allPages });

/** The copy's reading index if it is already loaded. */
export const peekCopyIndex = (copy: CopyId): ReadingIndex | null => cache.peek(copy);
/** The copy's reading index, loaded once and shared by every reader view. */
export const loadCopyIndex = (copy: CopyId): Promise<ReadingIndex> => cache.load(copy);
