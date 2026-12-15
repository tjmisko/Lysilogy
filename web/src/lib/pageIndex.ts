// The reader's searchable index of a copy, built from the extracted pages
// (`GET /api/copies/{copy}/pages`). Each page's text keeps Poppler's layout: words separated
// by a space, lines by a newline, blocks by a blank line. Pages are joined by a blank line.

import type { Highlight, PageWords, TextRect } from "../types";
import type { ReadingIndex, ReadingToken, SourceSelection, TextSpan } from "./readingIndex.ts";

const PAGE_SEPARATOR = "\n\n";
/**
 * A word as the server counts them: a run of characters that are not Unicode White_Space,
 * as Rust's `split_whitespace` splits. JavaScript's `\s` differs (it takes U+FEFF and not
 * U+0085), and one disagreement would shift every word index after it on the page.
 */
const SERVER_WORD = /[^\t-\r \u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]+/gu;

function rectOf([x_min, y_min, x_max, y_max]: readonly number[]): TextRect {
  return { x_min: x_min ?? 0, y_min: y_min ?? 0, x_max: x_max ?? 0, y_max: y_max ?? 0 };
}

function ranges(text: string, offset: number, pattern: RegExp): TextSpan[] {
  return Array.from(text.matchAll(pattern), (match) => ({ start: offset + match.index, end: offset + match.index + match[0].length }));
}

/**
 * The index the PDF reader's search, cursor and visual modes run on. Token `n` of a page is
 * its word `first_word + n`, so a selection maps back to the word range a highlight needs.
 * A page whose word boxes disagree with its text keeps its text but gets no tokens.
 */
export function readingIndexFromPages(pages: readonly PageWords[]): ReadingIndex {
  const index: ReadingIndex = {
    schema_version: 1,
    text: "",
    pages: [],
    tokens: [],
    objects: { word: [], WORD: [], sentence: [], paragraph: [] },
    figures: [],
    gaps: [],
  };
  const sentences = new Intl.Segmenter("en", { granularity: "sentence" });
  for (const page of [...pages].sort((left, right) => left.number - right.number)) {
    if (index.text.length > 0) index.text += PAGE_SEPARATOR;
    const offset = index.text.length;
    index.text += page.text;
    const words = Array.from(page.text.matchAll(SERVER_WORD));
    if (words.length === 0) index.gaps.push({ page: page.number, reason: "no text layer" });
    else if (words.length !== page.boxes.length) index.gaps.push({ page: page.number, reason: "word positions unavailable" });
    else {
      words.forEach((match, position) => {
        const start = offset + match.index;
        index.tokens.push({
          start, end: start + match[0].length, text: match[0], page: page.number, provenance: "native",
          rects: [rectOf(page.boxes[position] ?? [])], word: page.first_word + position,
        });
      });
    }
    index.pages.push({ number: page.number, width: page.width, height: page.height, start: offset, end: index.text.length,
      provenance: words.length === 0 ? "unavailable" : "native", confidence: null });
    index.objects.word.push(...ranges(page.text, offset, /[\p{L}\p{M}\p{N}_]+|[^\s\p{L}\p{M}\p{N}_]+/gu));
    index.objects.WORD.push(...ranges(page.text, offset, SERVER_WORD));
    for (const block of ranges(page.text, offset, /\S(?:[^\n]|\n(?!\s*\n))*/gu)) {
      index.objects.paragraph.push({ ...block, kind: "body" });
      const text = index.text.slice(block.start, block.end);
      for (const part of sentences.segment(text)) {
        const trimmed = part.segment.trimEnd();
        if (trimmed.length > 0) index.objects.sentence.push({ start: block.start + part.index, end: block.start + part.index + trimmed.length });
      }
    }
  }
  return index;
}

/** The tokens with a word index that `span` covers, in order. */
function wordTokens(index: ReadingIndex, span: TextSpan): ReadingToken[] {
  return index.tokens.filter((token) => token.word !== undefined && token.end > span.start && token.start < span.end);
}

export type WordRange = { page: number; start_word: number; end_word: number };

/**
 * The words a selection covers, as a highlight stores them. A highlight lives on one page,
 * so a selection that crosses a page break keeps its first page's part.
 */
export function selectionWords(index: ReadingIndex, selection: SourceSelection): WordRange | null {
  const tokens = (selection.spans ?? [selection]).flatMap((span) => wordTokens(index, span));
  const first = tokens[0];
  if (first?.word === undefined) return null;
  const onPage = tokens.filter((token) => token.page === first.page);
  const last = onPage.at(-1)?.word ?? first.word;
  return { page: first.page, start_word: first.word, end_word: last };
}

/**
 * The words whose centres fall inside `rects` (page points from the top left), as a highlight
 * stores them: on the first page the rectangles touch.
 */
export function wordsInRects(index: ReadingIndex, rects: readonly { page: number; rect: TextRect }[]): WordRange | null {
  const page = rects[0]?.page;
  if (page === undefined) return null;
  const onPage = rects.filter((item) => item.page === page).map((item) => item.rect);
  const words = index.tokens.filter((token) => token.page === page && token.word !== undefined && token.rects.some((box) => {
    const x = (box.x_min + box.x_max) / 2;
    const y = (box.y_min + box.y_max) / 2;
    return onPage.some((rect) => x >= rect.x_min && x <= rect.x_max && y >= rect.y_min && y <= rect.y_max);
  }));
  const first = words[0]?.word;
  const last = words.at(-1)?.word;
  return first === undefined || last === undefined ? null : { page, start_word: first, end_word: last };
}

/** Where a highlight's words sit in the index text, or null when they are not indexed. */
export function highlightSpan(index: ReadingIndex, highlight: Pick<Highlight, "passage">): TextSpan | null {
  const { start_word, end_word } = highlight.passage;
  let start: number | null = null;
  let end: number | null = null;
  for (const token of index.tokens) {
    if (token.word === undefined || token.word < start_word || token.word > end_word) continue;
    start ??= token.start;
    end = token.end;
  }
  return start === null || end === null ? null : { start, end };
}

/** The highlights a word range overlaps. */
export function overlappingHighlights<T extends Pick<Highlight, "passage">>(highlights: readonly T[], range: WordRange): T[] {
  return highlights.filter((highlight) => highlight.passage.page === range.page
    && highlight.passage.start_word <= range.end_word && highlight.passage.end_word >= range.start_word);
}

/** A sentence the Overview's mark mode can highlight, with one rectangle per line. */
export type MarkableSentence = WordRange & { id: string; text: string; rects: TextRect[] };

function lineRects(tokens: readonly ReadingToken[]): TextRect[] {
  const rects: TextRect[] = [];
  for (const token of tokens) {
    const rect = token.rects[0];
    if (rect === undefined) continue;
    const last = rects.at(-1);
    const sameLine = last !== undefined && Math.abs((rect.y_min + rect.y_max - last.y_min - last.y_max) / 2) < (rect.y_max - rect.y_min) * 0.6
      && rect.x_min >= last.x_min;
    if (sameLine) {
      last.x_max = Math.max(last.x_max, rect.x_max);
      last.y_min = Math.min(last.y_min, rect.y_min);
      last.y_max = Math.max(last.y_max, rect.y_max);
    } else rects.push({ ...rect });
  }
  return rects;
}

/** The index's sentences on `page` that hold words, for marking in the page grid. */
export function pageSentences(index: ReadingIndex, page: number): MarkableSentence[] {
  const bounds = index.pages.find((item) => item.number === page);
  if (bounds === undefined) return [];
  return index.objects.sentence.flatMap((sentence) => {
    if (sentence.start < bounds.start || sentence.end > bounds.end) return [];
    const tokens = wordTokens(index, sentence);
    const first = tokens[0]?.word;
    const last = tokens.at(-1)?.word;
    if (first === undefined || last === undefined) return [];
    return [{ id: `${page}:${first}`, page, start_word: first, end_word: last,
      text: index.text.slice(sentence.start, sentence.end), rects: lineRects(tokens) }];
  });
}
