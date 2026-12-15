// The library as the reader lists it: one paper per library entry, opened through one copy.

import type { CopyCard, CopyId, LibraryEntry, ReadingStatus, WorkCard } from "../types";

export type LibraryPaper = {
  /** The copy the reader opens: the entry's first PDF, else its first file. */
  copy: CopyCard;
  /** Every file of the paper, the opened one first. */
  copies: CopyCard[];
  /** Null when no OpenAlex record was matched to the file. */
  work: WorkCard | null;
  title: string;
  /** The first authors the card carries; `authorCount` says how many there are. */
  authors: string[];
  authorCount: number;
  year: number | null;
  readingStatus: ReadingStatus | null;
};

/** The entries that have a file, as papers, in the server's title order. */
export function libraryPapers(entries: readonly LibraryEntry[]): LibraryPaper[] {
  return entries.flatMap((entry) => {
    const copy = entry.copies.find((candidate) => candidate.format === "pdf") ?? entry.copies[0];
    if (copy === undefined) return [];
    const authors = entry.work?.authors.map((author) => author.name) ?? [];
    return [{
      copy,
      copies: [copy, ...entry.copies.filter((candidate) => candidate.id !== copy.id)],
      work: entry.work,
      title: entry.title,
      authors,
      authorCount: Math.max(authors.length, entry.work?.author_count ?? 0),
      year: entry.work?.year ?? null,
      readingStatus: entry.reading_state?.status ?? null,
    }];
  });
}

/** The paper that opens `copy`, or holds it as another file. */
export function paperOfCopy(papers: readonly LibraryPaper[], copy: CopyId): LibraryPaper | undefined {
  return papers.find((paper) => paper.copy.id === copy) ?? papers.find((paper) => paper.copies.some((candidate) => candidate.id === copy));
}

/** The library paper of `work`, when one of its files is in the library. */
export function paperOfWork(papers: readonly LibraryPaper[], work: number): LibraryPaper | undefined {
  return papers.find((paper) => paper.work?.id === work);
}

/** "2 copies" when the paper has more than one file; null otherwise. */
export function copiesLabel(paper: Pick<LibraryPaper, "copies">): string | null {
  return paper.copies.length > 1 ? `${paper.copies.length} copies` : null;
}

/** "Smith, Jones and 4 more" style byline for cards and headings. */
export function bylineOf(paper: Pick<LibraryPaper, "authors" | "authorCount">): string {
  if (paper.authors.length === 0) return "Unknown author";
  const hidden = paper.authorCount - paper.authors.length;
  return hidden > 0 ? `${paper.authors.join(", ")} and ${hidden} more` : paper.authors.join(", ");
}

/** Where an `#copy=N` hash points, or null. */
export function copyFromHash(hash: string): CopyId | null {
  const value = new URLSearchParams(hash.replace(/^#/u, "")).get("copy");
  if (value === null || !/^[1-9]\d{0,15}$/u.test(value)) return null;
  return Number(value);
}
