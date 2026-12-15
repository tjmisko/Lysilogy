import type { CopyId, PageWords } from "../types";
import { readingIndexFromPages } from "./pageIndex.ts";
import type { ReadingIndex } from "./readingIndex";

/** Loads every extracted page of a copy. */
export type PageLoader = (copy: CopyId, signal: AbortSignal) => Promise<PageWords[]>;
type Entry = { index: ReadingIndex; bytes: number };
type CacheOptions = { maxEntries?: number; maxBytes?: number; timeoutMs?: number; loader: PageLoader };

/** Conservative parsed-object estimate, including coordinate/range overhead. */
function estimatedBytes(index: ReadingIndex): number {
  let bytes = 256 + index.text.length * 2 + index.pages.length * 160;
  for (const token of index.tokens) bytes += 192 + token.text.length * 2 + token.rects.length * 80;
  for (const ranges of Object.values(index.objects)) bytes += ranges.length * 64;
  for (const gap of index.gaps) bytes += 64 + gap.reason.length * 2;
  return bytes;
}

/**
 * Shared ownership is deliberate: a component disappearing never aborts a load or another
 * component's wait. A copy's pages do not change while it is open, so a loaded index is
 * reused until the bounded cache evicts it.
 */
export function createReadingIndexCache({ maxEntries = 16, maxBytes = 64 * 1024 * 1024, timeoutMs = 2 * 60 * 1000, loader }: CacheOptions) {
  const entries = new Map<CopyId, Entry>();
  const pending = new Map<CopyId, Promise<ReadingIndex>>();
  const entryLimit = Math.max(0, Math.floor(maxEntries));
  const byteLimit = Math.max(0, maxBytes);
  let retainedBytes = 0;

  const touch = (copy: CopyId): Entry | undefined => {
    const entry = entries.get(copy);
    if (entry !== undefined) { entries.delete(copy); entries.set(copy, entry); }
    return entry;
  };
  const remove = (copy: CopyId) => {
    const entry = entries.get(copy);
    if (entry !== undefined) { retainedBytes -= entry.bytes; entries.delete(copy); }
  };
  const remember = (copy: CopyId, index: ReadingIndex): ReadingIndex => {
    const bytes = estimatedBytes(index);
    remove(copy);
    // An oversized result remains available to its caller, but cannot displace
    // the bounded cache with an entry larger than its entire memory budget.
    if (bytes > byteLimit || entryLimit === 0) return index;
    entries.set(copy, { index, bytes });
    retainedBytes += bytes;
    while (entries.size > entryLimit || retainedBytes > byteLimit) {
      const oldest = entries.keys().next().value;
      if (oldest === undefined) break;
      remove(oldest);
    }
    return index;
  };

  const peek = (copy: CopyId): ReadingIndex | null => touch(copy)?.index ?? null;
  const load = (copy: CopyId): Promise<ReadingIndex> => {
    const inFlight = pending.get(copy);
    if (inFlight !== undefined) return inFlight;
    const cached = touch(copy);
    if (cached !== undefined) return Promise.resolve(cached.index);
    // The timeout belongs to the shared request, never to a mounted consumer. A finite
    // deadline also frees the pending slot if a loader ignores its AbortSignal.
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const deadline = new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        controller.abort();
        reject(new Error("Loading the paper's text timed out. Try again."));
      }, Math.max(1, timeoutMs));
    });
    const task = Promise.race([
      loader(copy, controller.signal).then((pages) => {
        controller.signal.throwIfAborted();
        return remember(copy, readingIndexFromPages(pages));
      }),
      deadline,
    ]).finally(() => {
      clearTimeout(timer);
      pending.delete(copy);
    });
    pending.set(copy, task);
    return task;
  };
  return { peek, load };
}
